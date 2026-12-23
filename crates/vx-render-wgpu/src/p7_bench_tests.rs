//! Arnés manual A/B de F4-P7: throughput de una escena fija de quads greedy 8x4.
//!
//! ## Qué mide y qué NO mide
//!
//! El criterio temporal de P7 es «fps antes/después, ≤1 % de diferencia». Este módulo mide
//! el **ritmo sostenido del camino de render** (encode + submit + dibujo) con la escena,
//! la cámara, el atlas, el pipeline, el shader y el pase de producción, en un target
//! **offscreen** de 1280x720. No hay ventana, swapchain, present, VSync, streaming ni
//! generación de geometría durante la medición: la escena se sube una vez y se dibuja N
//! veces. Por tanto **no** equivale a los fps globales del juego: es una comparación
//! controlada del coste del pase del mundo, el lugar donde P7 (Repeat en quads greedy)
//! podría influir. El documento de F4-P7 fija el alcance y las limitaciones.
//!
//! El arnés está pensado para ejecutarse sobre **dos revisiones exportadas** (ANTES y
//! DESPUÉS) con este mismo archivo inyectado byte a byte. El script portable
//! `tools/p7-ab-bench.ps1` / `tools/p7-ab-bench.sh` hace las exportaciones, las
//! compilaciones release y las rondas A/B alternadas.
//!
//! ## Contrato de ejecución
//!
//! - `VOXEL_P7_BENCH_OUT`: directorio de salida (obligatorio; sin él la prueba se omite).
//! - `VOXEL_P7_BENCH_LABEL`: etiqueta de la revisión (`A`/`B`), usada en los nombres.
//! - `VOXEL_P7_BENCH_RUN`: identificador de la ejecución (`r01`, ...), usado en los nombres.
//! - `VOXEL_P7_BENCH_BLOCKS` (defecto 8), `VOXEL_P7_BENCH_FRAMES` (defecto 1024),
//!   `VOXEL_P7_BENCH_WARMUP` (defecto 2): tamaño del experimento; se registran en el meta.
//! - `VOXEL_P7_BENCH_HARNESS_SHA256`: hash que calcula el script; se registra tal cual
//!   para probar que el arnés es el mismo en ambas revisiones.
//!
//! Salidas crudas por ejecución: `<label>-<run>.csv` (una fila por bloque medido con
//! `block,elapsed_ms,frames,fps`) y `<label>-<run>.meta.txt` (`clave=valor` con
//! adaptador, backend, resolución, escena, conteos, huella de la imagen y parámetros).
//! Nada de esto se escribe dentro del diff: el script usa rutas bajo `target/`.
//!
//! Ejecución manual de una sola punta (para depurar):
//!
//! PowerShell: `$env:WGPU_BACKEND='vulkan'; $env:VOXEL_P7_BENCH_OUT='target/p7-ab/raw'; $env:VOXEL_P7_BENCH_LABEL='A'; $env:VOXEL_P7_BENCH_RUN='r00'; cargo test --release -p vx-render-wgpu p7_bench -- --ignored --nocapture --test-threads=1`
//!
//! POSIX: `WGPU_BACKEND=vulkan VOXEL_P7_BENCH_OUT=target/p7-ab/raw VOXEL_P7_BENCH_LABEL=A VOXEL_P7_BENCH_RUN=r00 cargo test --release -p vx-render-wgpu p7_bench -- --ignored --nocapture --test-threads=1`
//!
//! ## Escena fija
//!
//! 16x16 secciones (256) en el plano y=0; cada sección tiene 32 quads greedy de 8x4
//! bloques que teselan su suelo de 32x32, con la normal +Y y una capa del catálogo
//! elegida por una mezcla determinista de la semilla y las coordenadas de la sección
//! (capas 1, 2 y 3). Total: 8 192 quads, 16 384 triángulos, 262 144 B de vértices
//! (4 vértices de 8 B por quad) y 196 608 B de índices (6 índices de 4 B por quad).
//! La cámara es una perspectiva fija (60° vertical, 16:9) en picado sobre el centro del
//! plano: los 256 AABB caben en el frustum, no hay culling variable y el pase dibuja
//! siempre las 256 secciones. Es una vista sintética para fijar la carga, no una vista
//! típica del juego; lo que se mide es el coste del pase con Repeat y mips, no la jugabilidad.
//! La geometría se genera con el formato real de producción (`MeshVertex` de 8 B) y se
//! sube con `upload_section_gpu`; el dibujo usa `draw_world` y el pipeline/atlas reales.
//!
//! La escena no depende de `vx-mesh` ni del mesher: es una carga sintética **fija** que
//! sobrerrepresenta quads greedy texturizados respecto de una escena concreta del juego,
//! pero mantiene el mismo orden de magnitud (256 draws y ~16k triángulos visibles frente
//! a las ventanas de P10: 39-255 draws y 14k-34k triángulos). No se afirma que sea el
//! mundo real ni que sus fps absolutos sean los del juego.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::origins::{Origins, ORIGIN_USAGE_TEST};
use crate::test_gpu;
use crate::texture::BlockAtlas;
use crate::world_pipeline;
use crate::{DrawScene, GpuSection};
use vx_core::tex::FACE_POS_Y;
use vx_render::{aabb_culled, frustum_planes, Camera, MeshVertex, SectionKey};
use wgpu::*;

/// Resolución del target offscreen: la misma que la ventana de referencia de F4 (720p).
const TARGET_WIDTH: u32 = 1280;
/// Resolución del target offscreen: la misma que la ventana de referencia de F4 (720p).
const TARGET_HEIGHT: u32 = 720;

/// Secciones del plano en X y en Z (16x16 = 256 secciones de 32x32 bloques).
const SECTIONS_X: i32 = 16;
/// Secciones del plano en X y en Z (16x16 = 256 secciones de 32x32 bloques).
const SECTIONS_Z: i32 = 16;

/// Celdas de 8 bloques por lado del quad greedy que teselan una sección en X.
const QUADS_U: usize = 4;
/// Celdas de 4 bloques por lado del quad greedy que teselan una sección en Z.
const QUADS_V: usize = 8;

const QUADS_PER_SECTION: usize = QUADS_U * QUADS_V;
const TOTAL_SECTIONS: usize = (SECTIONS_X * SECTIONS_Z) as usize;
/// Quads de la escena fija (constante que el meta contrasta con el pase).
pub(crate) const TOTAL_QUADS: usize = TOTAL_SECTIONS * QUADS_PER_SECTION;
/// Triángulos de la escena fija (2 por quad).
pub(crate) const TOTAL_TRIS: usize = TOTAL_QUADS * 2;

/// Semilla de la escena: elige la capa del catálogo de cada sección de forma determinista.
const SCENE_SEED: u64 = 0x5EED_0F4D_0007_2026;

/// Cámara fija del arnés (perspectiva en picado sobre el centro del plano).
const CAMERA_EYE: [f32; 3] = [256.0, 520.0, 256.0];
/// Punto al que mira la cámara fija.
const CAMERA_LOOK: [f32; 3] = [256.0, 0.0, 256.0];
/// Vector «arriba» de la cámara fija (el norte del plano queda arriba en pantalla).
const CAMERA_UP: [f32; 3] = [0.0, 0.0, 1.0];
/// Campo de visión vertical de la cámara fija, en grados.
const FOV_Y_DEG: f32 = 60.0;
/// Plano cercano de la cámara fija.
const NEAR_PLANE: f32 = 0.5;
/// Plano lejano de la cámara fija.
const FAR_PLANE: f32 = 1200.0;

/// Valores por defecto del experimento; el script los puede ajustar y quedan en el meta.
const DEFAULT_BLOCKS: u32 = 8;
const DEFAULT_FRAMES: u32 = 1024;
const DEFAULT_WARMUP_BLOCKS: u32 = 2;

const _: () = assert!((TARGET_WIDTH * 4).is_multiple_of(test_gpu::COPY_ALIGN));

/// Conteos del pase calculados por el arnés con el mismo culling de producción.
///
/// Se calculan aquí (y no con el valor de retorno de `draw_world`) porque la firma de
/// `draw_world` cambió entre revisiones: en la base P7 devuelve `(u32, u32)` y en main
/// devuelve `DrawCounts`. La comprobación es independiente y usa las mismas funciones
/// públicas de frustum/AABB que el pase real.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FrameCounts {
    draws_visible: u32,
    tris: u32,
    vb_bytes_visible: u64,
    ib_bytes_visible: u64,
}

/// Resultado de construir el dispositivo sin ventana, con los datos del adaptador.
struct BenchGpu {
    device: Device,
    queue: Queue,
    info: AdapterInfo,
    limits: Limits,
}

/// Crea el dispositivo sin ventana con el mismo patrón que `test_gpu::device`.
///
/// Se repite aquí (unas 20 líneas) para conservar `AdapterInfo`, que el meta necesita
/// para documentar hardware y backend. No hay diferencias de configuración: mismas
/// preferencias, mismos límites del adaptador y `Features::empty()`.
fn create_gpu() -> BenchGpu {
    let instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        ..Default::default()
    }))
    .expect("el arnés A/B de P7 requiere una GPU; ejecutar con --ignored y un WGPU_BACKEND válido");
    let info = adapter.get_info();
    if info.device_type == DeviceType::Cpu {
        panic!(
            "el arnés A/B de P7 exige una GPU real; el adaptador elegido es CPU ({}). Revisa WGPU_BACKEND y el stack Vulkan/GL/DX12",
            info.name
        );
    }
    let limits = adapter.limits();
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        label: Some("vx-render-wgpu-p7-bench"),
        required_features: Features::empty(),
        required_limits: limits.clone(),
        ..Default::default()
    }))
    .expect("no se pudo crear el device del arnés A/B de P7");
    BenchGpu {
        device,
        queue,
        info,
        limits,
    }
}

/// Capa del catálogo (1, 2 o 3) para una sección, mezclando semilla y coordenadas.
///
/// Es determinista y no usa `HashMap` ni RNG: la misma entrada da la misma escena en
/// las dos revisiones y en todas las ejecuciones.
fn layer_of(seed: u64, sx: i32, sz: i32) -> u16 {
    let mut hash = seed ^ (u64::from(sx as u32) << 32) ^ (u64::from(sz as u32) << 16);
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    hash ^= hash >> 33;
    match hash % 3 {
        0 => 1,
        1 => 2,
        _ => 3,
    }
}

/// Construye la escena fija: por sección, 32 quads de 8x4 que teselan su suelo de 32x32.
///
/// Devuelve vértices e índices en el formato de producción y con posiciones locales a la
/// sección (0..=32), que es lo que espera `upload_section_gpu`.
fn build_scene(seed: u64) -> Vec<(SectionKey, Vec<MeshVertex>, Vec<u32>)> {
    let mut scene = Vec::with_capacity(TOTAL_SECTIONS);
    for sx in 0..SECTIONS_X {
        for sz in 0..SECTIONS_Z {
            let key = SectionKey([sx, 0, sz]);
            let layer = layer_of(seed, sx, sz);
            let mut vertices = Vec::with_capacity(QUADS_PER_SECTION * 4);
            let mut indices = Vec::with_capacity(QUADS_PER_SECTION * 6);
            for cell_u in 0..QUADS_U {
                for cell_v in 0..QUADS_V {
                    let x0 = (cell_u * 8) as u16;
                    let x1 = x0 + 8;
                    let z0 = (cell_v * 4) as u16;
                    let z1 = z0 + 4;
                    let base = u32::try_from(vertices.len()).expect("quad fuera de u32");
                    for corner in [[x0, 0, z0], [x0, 0, z1], [x1, 0, z1], [x1, 0, z0]] {
                        vertices.push(MeshVertex::new(corner, FACE_POS_Y, layer));
                    }
                    indices.extend_from_slice(&[
                        base,
                        base + 1,
                        base + 2,
                        base,
                        base + 2,
                        base + 3,
                    ]);
                }
            }
            scene.push((key, vertices, indices));
        }
    }
    scene
}

/// Matriz de proyección perspectiva right-handed con profundidad 0..1 (convenio WebGPU).
fn perspective_rh(fov_y_rad: f32, aspect: f32, near: f32, far: f32) -> [[f32; 4]; 4] {
    let f = 1.0 / (fov_y_rad * 0.5).tan();
    [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, far / (near - far), -1.0],
        [0.0, 0.0, near * far / (near - far), 0.0],
    ]
}

/// Cámara fija: mira desde el borde sur del plano hacia el centro, con perspectiva 60°.
fn bench_camera() -> Camera {
    let view = test_gpu::look_at_rh(CAMERA_EYE, CAMERA_LOOK, CAMERA_UP);
    let proj = perspective_rh(
        FOV_Y_DEG.to_radians(),
        TARGET_WIDTH as f32 / TARGET_HEIGHT as f32,
        NEAR_PLANE,
        FAR_PLANE,
    );
    Camera {
        view_proj: test_gpu::mul(proj, view),
        eye: CAMERA_EYE,
    }
}

/// Escena completa del arnés: dispositivo, atlas, pipeline, secciones y target offscreen.
struct BenchScene {
    gpu: BenchGpu,
    atlas: BlockAtlas,
    world: world_pipeline::WorldPipeline,
    camera_buf: Buffer,
    camera_bg: BindGroup,
    origins: Origins,
    sections: HashMap<SectionKey, GpuSection>,
    camera: Camera,
    color: Texture,
    color_view: TextureView,
    depth: TextureView,
}

impl BenchScene {
    /// Monta la escena una sola vez (fuera del cronómetro): atlas, pipeline, altas y target.
    fn new() -> Self {
        let gpu = create_gpu();
        let atlas = BlockAtlas::new(&gpu.device, &gpu.queue, &gpu.limits)
            .expect("atlas de bloques del arnés A/B");
        let world = world_pipeline::create(&gpu.device, test_gpu::TARGET_FORMAT, &atlas.layout);
        let (camera_buf, camera_bg) =
            world_pipeline::camera_bind_group(&gpu.device, &world.camera_layout);
        let mut origins = Origins::new(&gpu.device, &world.section_layout, ORIGIN_USAGE_TEST);
        let mut sections = HashMap::with_capacity(TOTAL_SECTIONS);
        let section_layout = world.pipeline.get_bind_group_layout(1);
        for (key, vertices, indices) in build_scene(SCENE_SEED) {
            crate::upload_section_gpu(
                &gpu.device,
                &gpu.queue,
                &mut origins,
                &mut sections,
                &section_layout,
                key,
                &vertices,
                &indices,
            );
        }
        assert_eq!(
            sections.len(),
            TOTAL_SECTIONS,
            "la escena fija debe dejar residentes todas las secciones"
        );
        let color = gpu.device.create_texture(&TextureDescriptor {
            label: Some("p7-bench-color"),
            size: Extent3d {
                width: TARGET_WIDTH,
                height: TARGET_HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: test_gpu::TARGET_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color.create_view(&TextureViewDescriptor::default());
        let depth = crate::create_depth_view(&gpu.device, TARGET_WIDTH, TARGET_HEIGHT);
        let camera = bench_camera();
        gpu.queue
            .write_buffer(&camera_buf, 0, bytemuck::cast_slice(&[camera.view_proj]));
        Self {
            gpu,
            atlas,
            world,
            camera_buf,
            camera_bg,
            origins,
            sections,
            camera,
            color,
            color_view,
            depth,
        }
    }

    /// Graba y envía un frame con el camino de producción (`draw_world`), sin present.
    ///
    /// La escritura de la cámara se incluye a propósito: es lo que hace `render()` en
    /// producción en cada frame, aunque aquí la matriz no cambie.
    fn draw_frame(&self) {
        self.gpu.queue.write_buffer(
            &self.camera_buf,
            0,
            bytemuck::cast_slice(&[self.camera.view_proj]),
        );
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("p7-bench-frame"),
            });
        {
            let scene = DrawScene {
                pipeline: &self.world.pipeline,
                camera_bg: &self.camera_bg,
                blocks_bg: &self.atlas.bind_group,
                origins_bg: self.origins.bind_group(),
                // El arnés también se inyecta en revisiones que reciben el mapa directamente.
                sections: (&self.sections).into(),
            };
            // El valor de retorno cambia entre revisiones (tupla en P7, DrawCounts en
            // main); el arnés no depende de él y cuenta por su cuenta.
            let _ = crate::draw_world(
                &mut encoder,
                &self.color_view,
                &self.depth,
                &scene,
                &self.camera,
                None,
            );
        }
        self.gpu.queue.submit([encoder.finish()]);
    }

    /// Cuenta secciones visibles y triángulos con el mismo culling que usa el pase.
    ///
    /// Sirve de comprobación independiente de que la escena fija se dibuja entera y de
    /// que el trabajo medido es el declarado. No altera el frame.
    fn visible_counts(&self) -> FrameCounts {
        let planes = frustum_planes(&self.camera.view_proj);
        let mut counts = FrameCounts::default();
        for section in self.sections.values() {
            if aabb_culled(&planes, section.aabb_min, section.aabb_max) {
                continue;
            }
            counts.draws_visible += 1;
            counts.tris += section.index_count / 3;
            counts.vb_bytes_visible += section.byte_sizes().vb;
            counts.ib_bytes_visible += section.byte_sizes().ib;
        }
        counts
    }

    /// Cronometra un bloque de `frames` frames y espera a que la GPU termine.
    ///
    /// El cronómetro rodea el bucle de encode+submit y un único `poll(wait)` al final:
    /// mide el ritmo sostenido del camino de render (CPU y GPU solapadas), no el coste
    /// aislado de una llamada ni el tiempo hasta el present.
    fn timed_block(&self, frames: u32) -> f64 {
        let started = Instant::now();
        for _ in 0..frames {
            self.draw_frame();
        }
        self.gpu
            .device
            .poll(PollType::wait_indefinitely())
            .expect("poll del arnés A/B");
        started.elapsed().as_secs_f64() * 1000.0
    }

    /// Lee el frame actual y devuelve (FNV-1a de los RGBA, fracción de píxeles no cielo).
    ///
    /// La huella permite comprobar que las dos revisiones dibujaron la misma imagen, y la
    /// cobertura evita dar por buena una escena vacía. Se ejecuta una sola vez, fuera de
    /// los bloques medidos.
    fn image_fingerprint(&self) -> (u64, f64) {
        let size = u64::from(TARGET_WIDTH) * u64::from(TARGET_HEIGHT) * 4;
        let readback = self.gpu.device.create_buffer(&BufferDescriptor {
            label: Some("p7-bench-readback"),
            size,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("p7-bench-readback"),
            });
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture: &self.color,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: &readback,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(TARGET_WIDTH * 4),
                    rows_per_image: Some(TARGET_HEIGHT),
                },
            },
            Extent3d {
                width: TARGET_WIDTH,
                height: TARGET_HEIGHT,
                depth_or_array_layers: 1,
            },
        );
        self.gpu.queue.submit([encoder.finish()]);
        let pixels = test_gpu::map_read(&self.gpu.device, &readback);
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for byte in &pixels {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let sky = test_gpu::pixel(&pixels, TARGET_WIDTH, 0, 0);
        let mut non_sky = 0_u64;
        for y in 0..TARGET_HEIGHT {
            for x in 0..TARGET_WIDTH {
                if test_gpu::pixel(&pixels, TARGET_WIDTH, x, y) != sky {
                    non_sky += 1;
                }
            }
        }
        let total = u64::from(TARGET_WIDTH) * u64::from(TARGET_HEIGHT);
        if let Some(dir) = test_gpu::artifact_dir() {
            test_gpu::guardar_bmp(
                &dir.join("p7-bench-escena.bmp"),
                &pixels,
                TARGET_WIDTH,
                TARGET_HEIGHT,
            );
            for (x, y) in [(0, 0), (640, 60), (640, 360), (640, 700), (100, 700)] {
                println!(
                    "[p7-bench] pixel ({x},{y}) = {:?}",
                    test_gpu::pixel(&pixels, TARGET_WIDTH, x, y)
                );
            }
        }
        (hash, non_sky as f64 / total as f64)
    }
}

/// Lee un entero de entorno, o el defecto si falta o no es un entero.
fn safe_id(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

#[test]
fn p7_bench_output_ids_cannot_escape_the_artifact_directory() {
    for value in ["A", "B", "r01p1", "review-gl"] {
        assert!(safe_id(value));
    }
    for value in [
        "",
        "..",
        "../outside",
        "a/b",
        "a\\b",
        "C:\\outside",
        "bad id",
    ] {
        assert!(!safe_id(value));
    }
}

fn env_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(default)
}

/// Escribe el CSV crudo de una ejecución: una fila por bloque medido.
fn write_samples_csv(path: &Path, frames: u32, samples: &[(u32, f64)]) {
    let file = std::fs::File::create(path).expect("no se pudo crear el CSV del arnés");
    let mut out = std::io::BufWriter::new(file);
    writeln!(out, "block,elapsed_ms,frames,fps").expect("cabecera del CSV");
    for (block, elapsed_ms) in samples {
        writeln!(
            out,
            "{block},{elapsed_ms:.6},{frames},{:.3}",
            f64::from(frames) * 1000.0 / elapsed_ms
        )
        .expect("fila del CSV");
    }
    out.flush().expect("flush del CSV");
}

/// Escribe el meta de una ejecución (`clave=valor`), incluidos hardware y escena.
#[allow(clippy::too_many_arguments)]
fn write_meta(
    path: &Path,
    scene: &BenchScene,
    label: &str,
    run: &str,
    blocks: u32,
    frames: u32,
    warmup: u32,
    samples: &[(u32, f64)],
    counts: FrameCounts,
    image_hash: u64,
    coverage: f64,
    harness_sha: &str,
    total_ms: f64,
    warmup_total_ms: f64,
) {
    let info = &scene.gpu.info;
    let total_frames = u64::from(blocks) * u64::from(frames);
    let fps = total_frames as f64 / (total_ms / 1000.0);
    let mean_block = total_ms / f64::from(blocks);
    let variance = if blocks > 1 {
        samples
            .iter()
            .map(|(_, ms)| (ms - mean_block).powi(2))
            .sum::<f64>()
            / f64::from(blocks - 1)
    } else {
        0.0
    };
    let sd_block = variance.sqrt();
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut text = String::new();
    let _ = writeln!(text, "label={label}");
    let _ = writeln!(text, "run={run}");
    let _ = writeln!(text, "harness_sha256={harness_sha}");
    let _ = writeln!(text, "adapter_name={}", info.name);
    let _ = writeln!(text, "adapter_backend={:?}", info.backend);
    let _ = writeln!(text, "adapter_device_type={:?}", info.device_type);
    let _ = writeln!(text, "adapter_driver={}", info.driver);
    let _ = writeln!(text, "adapter_driver_info={}", info.driver_info);
    let _ = writeln!(text, "adapter_vendor={:#06x}", info.vendor);
    let _ = writeln!(text, "adapter_device={:#06x}", info.device);
    let _ = writeln!(text, "width={TARGET_WIDTH}");
    let _ = writeln!(text, "height={TARGET_HEIGHT}");
    let _ = writeln!(
        text,
        "wgpu_backend_env={:?}",
        std::env::var("WGPU_BACKEND").ok()
    );
    let _ = writeln!(text, "target_format={:?}", test_gpu::TARGET_FORMAT);
    let _ = writeln!(text, "depth_format={:?}", crate::DEPTH_FORMAT);
    let _ = writeln!(
        text,
        "profile={}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    let _ = writeln!(text, "warmup_blocks={warmup}");
    let _ = writeln!(text, "warmup_total_ms={warmup_total_ms:.6}");
    let _ = writeln!(text, "blocks={blocks}");
    let _ = writeln!(text, "frames_per_block={frames}");
    let _ = writeln!(text, "total_frames={total_frames}");
    let _ = writeln!(text, "scene_seed={SCENE_SEED:#018x}");
    let _ = writeln!(text, "sections={TOTAL_SECTIONS}");
    let _ = writeln!(text, "quads={TOTAL_QUADS}");
    let _ = writeln!(text, "quads_per_section={QUADS_PER_SECTION}");
    let _ = writeln!(text, "quads_u={QUADS_U}");
    let _ = writeln!(text, "quads_v={QUADS_V}");
    let _ = writeln!(
        text,
        "camera_eye={},{},{}",
        CAMERA_EYE[0], CAMERA_EYE[1], CAMERA_EYE[2]
    );
    let _ = writeln!(
        text,
        "camera_look={},{},{}",
        CAMERA_LOOK[0], CAMERA_LOOK[1], CAMERA_LOOK[2]
    );
    let _ = writeln!(
        text,
        "camera_up={},{},{}",
        CAMERA_UP[0], CAMERA_UP[1], CAMERA_UP[2]
    );
    let _ = writeln!(text, "fov_y_deg={FOV_Y_DEG}");
    let _ = writeln!(text, "near_plane={NEAR_PLANE}");
    let _ = writeln!(text, "far_plane={FAR_PLANE}");
    let _ = writeln!(text, "draws_scene_total={TOTAL_SECTIONS}");
    let _ = writeln!(text, "tris_scene_total={TOTAL_TRIS}");
    let _ = writeln!(text, "tris_drawn={}", counts.tris);
    let _ = writeln!(text, "draws_visible={}", counts.draws_visible);
    let _ = writeln!(text, "vb_bytes_visible={}", counts.vb_bytes_visible);
    let _ = writeln!(text, "ib_bytes_visible={}", counts.ib_bytes_visible);
    let _ = writeln!(text, "image_hash={image_hash:#018x}");
    let _ = writeln!(text, "image_coverage={coverage:.6}");
    let _ = writeln!(text, "measurement_total_ms={total_ms:.6}");
    let _ = writeln!(text, "throughput_fps={fps:.6}");
    let _ = writeln!(text, "block_ms_mean={mean_block:.6}");
    let _ = writeln!(text, "block_ms_sd={sd_block:.6}");
    let _ = writeln!(text, "started_unix_s={started}");
    std::fs::write(path, text).expect("no se pudo escribir el meta del arnés");
}

/// Comprueba la escena sin GPU: topología, posiciones locales y reparto de capas.
///
/// Es una prueba normal (no `#[ignore]`) para que `cargo test --workspace` fije los
/// invariantes que el arnés da por sentados.
#[test]
fn p7_bench_scene_geometry_is_fixed() {
    let scene = build_scene(SCENE_SEED);
    assert_eq!(scene.len(), TOTAL_SECTIONS);
    let mut total_quads = 0_usize;
    let mut layers = [0_usize; 4];
    for (key, vertices, indices) in &scene {
        assert_eq!(vertices.len(), QUADS_PER_SECTION * 4);
        assert_eq!(indices.len(), QUADS_PER_SECTION * 6);
        for vertex in vertices {
            assert!(vertex.pos[0] <= 32 && vertex.pos[1] <= 32 && vertex.pos[2] <= 32);
            assert_eq!(vertex.meta >> 13, u16::from(FACE_POS_Y));
            layers[usize::from(vertex.meta & 0x1FFF)] += 1;
        }
        for quad in 0..QUADS_PER_SECTION {
            let base = quad * 4;
            let corners = &vertices[base..base + 4];
            let xs = corners.iter().map(|v| v.pos[0]);
            let zs = corners.iter().map(|v| v.pos[2]);
            let (xmin, xmax) = (xs.clone().min().unwrap(), xs.max().unwrap());
            let (zmin, zmax) = (zs.clone().min().unwrap(), zs.max().unwrap());
            assert_eq!(xmax - xmin, 8, "quad greedy de 8 bloques en X");
            assert_eq!(zmax - zmin, 4, "quad greedy de 4 bloques en Z");
            assert!(corners.iter().all(|v| v.pos[1] == 0));
        }
        assert_eq!(key.0[1], 0);
        total_quads += QUADS_PER_SECTION;
    }
    assert_eq!(total_quads, TOTAL_QUADS);
    assert_eq!(TOTAL_TRIS, TOTAL_QUADS * 2);
    assert!(
        layers[1] > 0 && layers[2] > 0 && layers[3] > 0,
        "las tres capas deben aparecer"
    );
    assert_eq!(layers[0], 0, "la escena no usa la capa 0");
    println!(
        "[p7-bench] escena fija: {TOTAL_SECTIONS} secciones, {TOTAL_QUADS} quads, {TOTAL_TRIS} triángulos"
    );
}

/// Arnés A/B manual: mide una punta (ANTES o DESPUÉS) con la escena fija.
///
/// Se ejecuta desde el script portable, que exporta las revisiones, inyecta este mismo
/// archivo y alterna las ejecuciones A/B. Sin `VOXEL_P7_BENCH_OUT` no hace nada: así una
/// corrida genérica de `--ignored` no falla si no se preparó el experimento.
#[test]
#[ignore = "arnés GPU manual de F4-P7; requiere VOXEL_P7_BENCH_OUT y una GPU con WGPU_BACKEND"]
fn p7_bench_fixed_scene_ab() {
    let Some(out_dir) = std::env::var_os("VOXEL_P7_BENCH_OUT").map(PathBuf::from) else {
        println!("[p7-bench] omitido: define VOXEL_P7_BENCH_OUT para ejecutar el arnés A/B de P7");
        return;
    };
    let label = std::env::var("VOXEL_P7_BENCH_LABEL").unwrap_or_else(|_| "X".to_string());
    let run = std::env::var("VOXEL_P7_BENCH_RUN").unwrap_or_else(|_| "r00".to_string());
    assert!(
        safe_id(&label) && safe_id(&run),
        "etiqueta y run deben usar letras ASCII, números, guion o guion bajo"
    );
    let harness_sha = std::env::var("VOXEL_P7_BENCH_HARNESS_SHA256").unwrap_or_default();
    let blocks = env_u32("VOXEL_P7_BENCH_BLOCKS", DEFAULT_BLOCKS).max(1);
    let frames = env_u32("VOXEL_P7_BENCH_FRAMES", DEFAULT_FRAMES).max(16);
    let warmup = env_u32("VOXEL_P7_BENCH_WARMUP", DEFAULT_WARMUP_BLOCKS);

    let scene = BenchScene::new();
    let info = &scene.gpu.info;
    println!(
        "[p7-bench] label={label} run={run} · {} · {:?} · {:?} · {}x{} · bloques={blocks} frames={frames} warmup={warmup}",
        info.name,
        info.backend,
        info.device_type,
        TARGET_WIDTH,
        TARGET_HEIGHT
    );
    println!(
        "[p7-bench] escena: {TOTAL_SECTIONS} secciones, {TOTAL_QUADS} quads, {TOTAL_TRIS} triángulos, semilla {SCENE_SEED:#018x}, hará {frames}×({warmup}+{blocks}) frames"
    );

    // Calentamiento: deja el driver y los relojes en régimen antes de medir.
    let mut warmup_total_ms = 0.0;
    for _ in 0..warmup {
        warmup_total_ms += scene.timed_block(frames);
    }

    // Conteos esperados del pase, calculados con el mismo culling que producción.
    let counts = scene.visible_counts();
    assert_eq!(
        counts.draws_visible, TOTAL_SECTIONS as u32,
        "la cámara fija debe ver las {TOTAL_SECTIONS} secciones"
    );
    assert_eq!(
        counts.tris, TOTAL_TRIS as u32,
        "la escena fija debe dibujar exactamente {TOTAL_TRIS} triángulos"
    );

    let mut samples = Vec::with_capacity(blocks as usize);
    let measured_start = Instant::now();
    for block in 0..blocks {
        let elapsed_ms = scene.timed_block(frames);
        println!("[p7-bench] bloque {block}: {elapsed_ms:.3} ms");
        samples.push((block, elapsed_ms));
    }
    let measurement_total_ms = measured_start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(
        counts.draws_visible, TOTAL_SECTIONS as u32,
        "la cámara fija debe ver las {TOTAL_SECTIONS} secciones"
    );
    assert_eq!(
        counts.tris, TOTAL_TRIS as u32,
        "la escena fija debe dibujar exactamente {TOTAL_TRIS} triángulos"
    );

    let (image_hash, coverage) = scene.image_fingerprint();
    assert!(
        coverage > 0.05,
        "la imagen no puede estar casi vacía: cobertura {coverage:.3}"
    );

    std::fs::create_dir_all(&out_dir).expect("no se pudo crear el directorio de salida");
    let stem = format!("{label}-{run}");
    write_samples_csv(&out_dir.join(format!("{stem}.csv")), frames, &samples);
    write_meta(
        &out_dir.join(format!("{stem}.meta.txt")),
        &scene,
        &label,
        &run,
        blocks,
        frames,
        warmup,
        &samples,
        counts,
        image_hash,
        coverage,
        &harness_sha,
        measurement_total_ms,
        warmup_total_ms,
    );

    let total_frames = u64::from(blocks) * u64::from(frames);
    let fps = total_frames as f64 / (measurement_total_ms / 1000.0);
    println!(
        "[p7-bench] resumen label={label} run={run} frames={total_frames} total_ms={measurement_total_ms:.3} fps={fps:.3} image_hash={image_hash:#018x} coverage={coverage:.3} harness_sha256={harness_sha}"
    );
}
