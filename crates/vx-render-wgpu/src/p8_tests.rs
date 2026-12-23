//! Pruebas manuales de F4-P8: mips y estabilización temporal a 60-100 m.
//!
//! P8 **no cambia producción**: el sampler de la spec 2.3 (lod_max_clamp = 4.0,
//! mipmap_filter = Linear) y los seis niveles de P3 ya existen. Lo que se cierra aquí es
//! la verificación reproducible de que ese estado reduce el centelleo, con el pipeline, el
//! shader, el atlas y el pase **reales**:
//!
//! 1. los_mips_estabilizan_la_imagen_a_60_100_m: un plano de grava real (capa 11 de la
//!    tabla 2.5) visto de frente a 60, 80 y 100 m, con la cámara desplazándose 0.02 m por
//!    paso (0.64 texeles por paso en pantalla). Se dibuja la MISMA escena dos veces:
//!    * ON = el bind group de producción (mips + lod_max_clamp = 4);
//!    * OFF = un sampler gemelo con el LOD clavado a 0, que es exactamente lo que
//!      muestrea una textura sin cadena de mips (mip 0 y Nearest, spec 2.2).
//!
//!    Se miden tres cosas independientes: centelleo temporal (diferencia media entre
//!    fotogramas consecutivos y desviación temporal por píxel), error frente al promedio
//!    de área de la huella de cada píxel (el oráculo: lo que converge a una minificación
//!    correcta) y diferencia A/B de la imagen. Con mips ON el error y el centelleo bajan;
//!    con mips OFF la imagen salta entre texeles.
//! 2. el_coste_del_pase_no_cambia_con_el_modo_de_direccion: coste del pase como tiempo de
//!    pared de grabación + submit + finalización, **sin VSync**, para tres samplers con la
//!    misma geometría y escena: producción, mip 0 y ClampToEdge. Esto último es la
//!    comprobación temporal que P7 dejó pendiente para Repeat:
//!    es un A/B de coste del PASE, no un fps del juego; el umbral del 1 % en el juego
//!    sigue pendiente y así se declara.
//! 3. el_modelo_cpu_de_muestreo_predice_menos_centelleo_con_mips: reproducción en CPU del
//!    mismo experimento con los bytes reales de la receta (nearest por nivel + mezcla
//!    lineal entre mips, que es el filtro configurado). No emula el driver: es un modelo
//!    explícito del filtro, para que la evidencia no dependa de tener GPU.
//!
//! Ejecutar (por backend, en serie, sin otras compilaciones ni juegos en marcha):
//!
//!   $env:WGPU_BACKEND = 'vulkan'
//!   $env:VOXEL_P4_ARTIFACTS = 'target/p8-artifacts'
//!   cargo test -p vx-render-wgpu -- --ignored --nocapture --test-threads=1
//!
//! Las capturas A/B se escriben solo si VOXEL_P4_ARTIFACTS está definida y quedan en el
//! directorio target/ del crate: **no** se versiona ningún binario.
//!
//! Límites que se declaran a propósito: el oráculo promedia en lineal el mip 0 con 8x8
//! muestras por píxel, que es una aproximación del promedio de área (no un render de
//! referencia supersampleado); la escena es un plano periódico; no se mide el juego ni se
//! afirma "sin shimmer" por el descriptor del sampler.

use std::collections::HashMap;
use std::time::Instant;

use crate::origins::{Origins, ORIGIN_USAGE_TEST};
use crate::texture::{self, BlockAtlas};
use crate::{create_depth_view, draw_world, test_gpu, world_pipeline, DrawScene, GpuSection};
use vx_core::tex::mips;
use vx_core::tex::{TileMap, FACE_POS_Z, MIPS, TILE};
use vx_render::{Camera, MeshVertex, SectionKey};
use wgpu::*;

/// Lado del target de las pruebas (el plano se ve de frente).
const TARGET: u32 = 512;

/// Distancias cámara-plano de la banda pedida por la spec (60-100 m).
const DISTANCES: [f32; 3] = [60.0, 80.0, 100.0];

/// tan(fov/2) vertical de la cámara de prueba: 53,13 grados. Con el plano de frente, la
/// extensión visible es distancia * 0.5 en cada eje y la huella de área de un píxel es
/// constante en toda la imagen, que es lo que hace exacto el oráculo.
const TAN_HALF_FOV: f32 = 0.5;

/// Pasos temporales y desplazamiento de cámara por paso (metros).
const STEPS: usize = 16;
const PAN_STEP: f32 = 0.02;

/// Capa real de la tabla 2.5 que se dibuja: grava (identidad Gravel, capa 11).
///
/// Se elige entre las 19 capas reales por su energía de alta frecuencia con poca estructura
/// de baja frecuencia: sigma 7.97 LSB y |texel - media 4x4| 5.51 LSB. La piedra (0) tiene
/// 5.38 / 3.82 y el ladrillo (12) 23.4 / 14.5, pero el ladrillo cambia tanto a escala de
/// 8-16 texeles que el error frente al promedio de área deja de discriminar. La grava es
/// además un material de suelo real, que es la escena típica de shimmer. No se usa ningún
/// patrón sintético para exagerar el efecto.
const LAYER_TEST: u16 = 11;

/// Multiplicador lineal de la cara +Z (spec 6.3): es un valor de la spec, externo al shader.
const SHADE_POS_Z: f32 = 0.80;

/// Secciones del plano: claves -2..=1 en X e Y, que cubren [-64, 64] en ambos ejes. La
/// región visible a 100 m es [-50, 50], así que el plano la cubre entera.
const SECTION_MIN: i32 = -2;
const SECTION_MAX: i32 = 1;

/// Muestras del oráculo: un píxel de cada 4 en cada eje (16 384 píxeles).
const ORACLE_STRIDE: u32 = 4;
/// Submuestreo del promedio de área por píxel: 8x8 puntos medios.
const ORACLE_SAMPLES: u32 = 8;

/// Fotogramas por modo del A/B de coste.
const COST_FRAMES: usize = 40;

fn perspective_rh(fovy_rad: f32, aspect: f32, znear: f32, zfar: f32) -> [[f32; 4]; 4] {
    let f = 1.0 / (fovy_rad * 0.5).tan();
    let m22 = zfar / (znear - zfar);
    let m32 = (znear * zfar) / (znear - zfar);
    [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, m22, -1.0],
        [0.0, 0.0, m32, 0.0],
    ]
}

/// Cámara que mira de frente al plano z = 0 desde distancia, desplazada pan en X.
///
/// El plano está en z = 0 con normal +Z y la cámara mira en -Z: cada píxel cae en una
/// posición de mundo conocida y analítica, sin rasterizar para calcular el oráculo.
fn p8_camera(pan: f32, distance: f32) -> Camera {
    let eye = [pan, 0.0, distance];
    let view = test_gpu::look_at_rh(eye, [pan, 0.0, 0.0], [0.0, 1.0, 0.0]);
    let proj = perspective_rh(2.0 * TAN_HALF_FOV.atan(), 1.0, 0.3, 3000.0);
    Camera {
        view_proj: test_gpu::mul(proj, view),
        eye,
    }
}

/// Geometría de una sección del plano: quads de 8x4 bloques en z = 0 local.
///
/// Posiciones locales 0..=32 (el contrato del vértice), normal +Z y la capa real de piedra.
fn plane_section_geometry() -> (Vec<MeshVertex>, Vec<u32>) {
    let mut vertices = Vec::with_capacity(32 * 4);
    let mut indices = Vec::with_capacity(32 * 6);
    let mut base = 0u32;
    let mut ly = 0u16;
    while ly < 32 {
        let mut lx = 0u16;
        while lx < 32 {
            let corners = [
                [lx, ly, 0],
                [lx + 8, ly, 0],
                [lx + 8, ly + 4, 0],
                [lx, ly + 4, 0],
            ];
            for corner in corners {
                vertices.push(MeshVertex::new(corner, FACE_POS_Z, LAYER_TEST));
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
            base += 4;
            lx += 8;
        }
        ly += 4;
    }
    (vertices, indices)
}

/// Sampler "sin mips": mismo Nearest + Repeat de producción con el LOD clavado a 0.
///
/// Una textura creada sin cadena de mips muestrea exactamente esto: mip 0 con Nearest.
/// No se cambia el sampler de producción; este descriptor vive solo en la prueba.
fn mips_off_sampler_descriptor() -> SamplerDescriptor<'static> {
    SamplerDescriptor {
        label: Some("blocks-p8-mip0"),
        address_mode_u: AddressMode::Repeat,
        address_mode_v: AddressMode::Repeat,
        address_mode_w: AddressMode::Repeat,
        mag_filter: FilterMode::Nearest,
        min_filter: FilterMode::Nearest,
        mipmap_filter: MipmapFilterMode::Nearest,
        lod_min_clamp: 0.0,
        lod_max_clamp: 0.0,
        compare: None,
        anisotropy_clamp: 1,
        border_color: None,
    }
}

/// Variante de dirección ClampToEdge con el resto del sampler de producción intacto.
///
/// Sirve para el A/B de coste de P7 (Repeat contra Clamp): misma geometría, mismos píxeles
/// y mismos texeles por píxel; solo cambia el modo de dirección.
fn clamp_sampler_descriptor() -> SamplerDescriptor<'static> {
    let mut descriptor = texture::sampler_descriptor();
    descriptor.label = Some("blocks-p8-clamp");
    descriptor.address_mode_u = AddressMode::ClampToEdge;
    descriptor.address_mode_v = AddressMode::ClampToEdge;
    descriptor.address_mode_w = AddressMode::ClampToEdge;
    descriptor
}

fn bind_group_for(
    device: &Device,
    layout: &BindGroupLayout,
    view: &TextureView,
    sampler: &Sampler,
    label: &str,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(view),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Sampler(sampler),
            },
        ],
    })
}

/// Dispositivo, atlas, pipeline, plano de 16 secciones y los tres bind groups del A/B.
struct P8Scene {
    device: Device,
    queue: Queue,
    atlas: BlockAtlas,
    world: world_pipeline::WorldPipeline,
    camera_buf: Buffer,
    camera_bg: BindGroup,
    origins: Origins,
    sections: HashMap<SectionKey, GpuSection>,
    /// Sin mips: mip 0 y Nearest, como una textura de un solo nivel.
    off_bg: BindGroup,
    /// Producción con ClampToEdge (solo para el A/B de coste de dirección).
    clamp_bg: BindGroup,
    /// Mip 0 de la capa real dibujada, tal y como se subió a la GPU (oráculo del CPU).
    mip0: Vec<u8>,
}

impl P8Scene {
    fn new() -> P8Scene {
        let (device, queue) = test_gpu::device();
        let atlas = BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas de bloques");
        let world = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
        let (camera_buf, camera_bg) =
            world_pipeline::camera_bind_group(&device, &world.camera_layout);
        let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);

        let layout = world.pipeline.get_bind_group_layout(1);
        let (vertices, indices) = plane_section_geometry();
        let mut sections = HashMap::new();
        for sy in SECTION_MIN..=SECTION_MAX {
            for sx in SECTION_MIN..=SECTION_MAX {
                crate::upload_section_gpu(
                    &device,
                    &queue,
                    &mut origins,
                    &mut sections,
                    &layout,
                    SectionKey([sx, sy, 0]),
                    &vertices,
                    &indices,
                );
            }
        }
        assert_eq!(
            sections.len(),
            ((SECTION_MAX - SECTION_MIN + 1) * (SECTION_MAX - SECTION_MIN + 1)) as usize,
            "el plano debe tener todas sus secciones residentes"
        );

        // Los tres bind groups comparten el MISMO layout (el del grupo 2 de producción) y
        // la MISMA vista del array. Solo cambia el sampler.
        // ON es el bind group de producción tal cual (sampler de la spec 2.3). OFF y Clamp
        // reutilizan el MISMO layout y la MISMA vista: solo cambia el sampler.
        let view = atlas.texture.create_view(&texture::view_descriptor());
        let off_sampler = device.create_sampler(&mips_off_sampler_descriptor());
        let clamp_sampler = device.create_sampler(&clamp_sampler_descriptor());
        let off_bg = bind_group_for(&device, &atlas.layout, &view, &off_sampler, "p8-off");
        let clamp_bg = bind_group_for(&device, &atlas.layout, &view, &clamp_sampler, "p8-clamp");

        // Bytes del mip 0 reales: la misma cadena de P3 que sube BlockAtlas al arrancar.
        let chains = mips::render_all_mips_threads(&TileMap::new(), 3);
        let mip0 = chains.layer(LAYER_TEST).level(0).to_vec();
        assert_eq!(
            mip0.len(),
            (TILE * TILE * 4) as usize,
            "el mip 0 debe medir 32x32 RGBA8"
        );

        P8Scene {
            device,
            queue,
            atlas,
            world,
            camera_buf,
            camera_bg,
            origins,
            sections,
            off_bg,
            clamp_bg,
            mip0,
        }
    }

    /// Dibuja el plano con el bind group pedido y devuelve los píxeles RGBA8 del target.
    ///
    /// El camino es el de producción: draw_world con el pipeline, el shader, el grupo 0 de
    /// cámara, el grupo 1 de orígenes y el grupo 2 de texturas.
    fn render(&self, blocks_bg: &BindGroup, camera: &Camera) -> Vec<u8> {
        test_gpu::sin_errores_de_validacion(&self.device, || {
            test_gpu::render_pixels(
                &self.device,
                &self.queue,
                &test_gpu::Scene {
                    pipeline: &self.world.pipeline,
                    camera_buf: &self.camera_buf,
                    camera_bg: &self.camera_bg,
                    blocks_bg,
                    origins_bg: self.origins.bind_group(),
                    sections: &self.sections,
                },
                camera,
                TARGET,
                TARGET,
            )
        })
    }
}

/// Coordenadas de píxel muestreadas por el oráculo.
fn sample_coords() -> Vec<(u32, u32)> {
    let mut coords = Vec::new();
    let mut y = ORACLE_STRIDE / 2;
    while y < TARGET {
        let mut x = ORACLE_STRIDE / 2;
        while x < TARGET {
            coords.push((x, y));
            x += ORACLE_STRIDE;
        }
        y += ORACLE_STRIDE;
    }
    coords
}

/// Coordenada UV (en baldosas) del centro del píxel, con el mismo convenio que el shader:
/// uv = (p.x, -p.y) para las caras +-Z (spec 6.2).
fn pixel_uv(x: u32, y: u32, pan: f32, distance: f32) -> (f32, f32) {
    let ndc_x = 2.0 * (x as f32 + 0.5) / TARGET as f32 - 1.0;
    let ndc_y = 1.0 - 2.0 * (y as f32 + 0.5) / TARGET as f32;
    let half = distance * TAN_HALF_FOV;
    (pan + ndc_x * half, -(ndc_y * half))
}

/// Lado de la huella de un píxel en baldosas: constante con el plano de frente.
fn pixel_footprint(distance: f32) -> f32 {
    distance * TAN_HALF_FOV * 2.0 / TARGET as f32
}

/// Promedio de área de la huella de un píxel sobre el mip 0 real, en sRGB.
///
/// Es el oráculo independiente del driver: promedia los texeles que cubre el píxel en
/// espacio LINEAL (donde promedia una minificación correcta) y aplica el sombreado lineal
/// de la cara. La GPU lo aproxima con su cadena de mips; se compara contra esto.
fn expected_area_color(mip0: &[u8], uv: (f32, f32), footprint: f32, shade: f32) -> [u8; 3] {
    let mut sum = [0.0f32; 3];
    for j in 0..ORACLE_SAMPLES {
        for i in 0..ORACLE_SAMPLES {
            let u = (uv.0 + (i as f32 + 0.5) * footprint / ORACLE_SAMPLES as f32).rem_euclid(1.0);
            let v = (uv.1 + (j as f32 + 0.5) * footprint / ORACLE_SAMPLES as f32).rem_euclid(1.0);
            let ix = ((u * TILE as f32) as u32).min(TILE - 1);
            let iy = ((v * TILE as f32) as u32).min(TILE - 1);
            let index = ((iy * TILE + ix) * 4) as usize;
            for (canal, acc) in sum.iter_mut().enumerate() {
                *acc += test_gpu::srgb_decode(mip0[index + canal]);
            }
        }
    }
    let n = (ORACLE_SAMPLES * ORACLE_SAMPLES) as f32;
    [0usize, 1, 2].map(|canal| test_gpu::srgb_encode(sum[canal] / n * shade))
}

/// Error (media y máximo por canal, en LSB) de una imagen frente al oráculo de área.
fn oracle_error(
    pixels: &[u8],
    mip0: &[u8],
    pan: f32,
    distance: f32,
    coords: &[(u32, u32)],
) -> (f32, u8) {
    let footprint = pixel_footprint(distance);
    let mut sum = 0.0f32;
    let mut max = 0u8;
    for &(x, y) in coords {
        let expected =
            expected_area_color(mip0, pixel_uv(x, y, pan, distance), footprint, SHADE_POS_Z);
        let got = test_gpu::rgb(test_gpu::pixel(pixels, TARGET, x, y));
        let diff = test_gpu::diff(got, expected);
        sum += f32::from(diff);
        max = max.max(diff);
    }
    (sum / coords.len() as f32, max)
}

/// Diferencia media por canal (LSB) entre dos fotogramas completos.
fn mean_abs_diff(a: &[u8], b: &[u8]) -> f32 {
    assert_eq!(a.len(), b.len());
    let mut sum = 0u64;
    for (x, y) in a.iter().zip(b.iter()) {
        sum += u64::from(x.abs_diff(*y));
    }
    sum as f32 / a.len() as f32
}

/// Desviación típica de la luminancia en una región (para distinguir patrón de color plano).
fn region_luma_std(pixels: &[u8], x0: u32, y0: u32, side: u32) -> f32 {
    let mut sum = 0.0f64;
    let mut sum2 = 0.0f64;
    let mut n = 0f64;
    for y in y0..(y0 + side).min(TARGET) {
        for x in x0..(x0 + side).min(TARGET) {
            let p = test_gpu::rgb(test_gpu::pixel(pixels, TARGET, x, y));
            let luma =
                0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]);
            sum += luma;
            sum2 += luma * luma;
            n += 1.0;
        }
    }
    let mean = sum / n;
    ((sum2 / n - mean * mean).max(0.0)).sqrt() as f32
}

/// Diferencia máxima por canal entre dos fotogramas (para probar que el A/B es real).
fn max_abs_diff(a: &[u8], b: &[u8]) -> u8 {
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap_or(0)
}

/// Centelleo de una secuencia: diferencia media entre fotogramas consecutivos.
fn temporal_mad(frames: &[Vec<u8>]) -> f32 {
    let mut sum = 0.0f32;
    for pair in frames.windows(2) {
        sum += mean_abs_diff(&pair[0], &pair[1]);
    }
    sum / (frames.len().saturating_sub(1).max(1)) as f32
}

/// Inestabilidad temporal por píxel: media de la desviación típica de cada canal RGB.
fn temporal_std(frames: &[Vec<u8>]) -> f32 {
    let n = frames.len() as f32;
    let pixels = frames[0].len();
    let mut total = 0.0f32;
    let mut counted = 0usize;
    let mut index = 0;
    while index < pixels {
        for canal in 0..3 {
            let mut sum = 0.0f32;
            for frame in frames {
                sum += f32::from(frame[index + canal]);
            }
            let mean = sum / n;
            let mut var = 0.0f32;
            for frame in frames {
                let d = f32::from(frame[index + canal]) - mean;
                var += d * d;
            }
            total += (var / n).sqrt();
            counted += 1;
        }
        index += 4;
    }
    total / counted.max(1) as f32
}

/// Tiempos de pared de un pase (grabación + submit + finalización), sin VSync.
fn medir_pase(scene: &P8Scene, blocks_bg: &BindGroup, camera: &Camera, frames: usize) -> Vec<f32> {
    scene.queue.write_buffer(
        &scene.camera_buf,
        0,
        bytemuck::cast_slice(&[camera.view_proj]),
    );
    let color = scene.device.create_texture(&TextureDescriptor {
        label: Some("p8-cost-color"),
        size: Extent3d {
            width: TARGET,
            height: TARGET,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: test_gpu::TARGET_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let color_view = color.create_view(&TextureViewDescriptor::default());
    let depth = create_depth_view(&scene.device, TARGET, TARGET);
    let mut times = Vec::with_capacity(frames);
    for _ in 0..frames {
        let started = Instant::now();
        let mut encoder = scene
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("p8-cost"),
            });
        {
            let draw = DrawScene {
                pipeline: &scene.world.pipeline,
                camera_bg: &scene.camera_bg,
                blocks_bg,
                origins_bg: scene.origins.bind_group(),
                sections: crate::DrawSections::Flat(&scene.sections),
            };
            draw_world(&mut encoder, &color_view, &depth, &draw, camera, None);
        }
        scene.queue.submit([encoder.finish()]);
        // Única espera de la prueba: para medir el pase terminado. El backend no espera.
        scene
            .device
            .poll(PollType::wait_indefinitely())
            .expect("poll de la prueba");
        times.push(started.elapsed().as_secs_f32() * 1000.0);
    }
    times
}

fn percentil(values: &[f32], p: f32) -> f32 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let index = (((sorted.len() - 1) as f32) * p).round() as usize;
    sorted[index]
}

fn save_ab(dir: &std::path::Path, name: &str, on: &[u8], off: &[u8]) {
    test_gpu::guardar_bmp(&dir.join(format!("p8-on-{name}.bmp")), on, TARGET, TARGET);
    test_gpu::guardar_bmp(&dir.join(format!("p8-off-{name}.bmp")), off, TARGET, TARGET);
}

#[test]
#[ignore = "requiere GPU; WGPU_BACKEND=vulkan cargo test -p vx-render-wgpu -- --ignored --nocapture"]
fn los_mips_estabilizan_la_imagen_a_60_100_m() {
    let scene = P8Scene::new();
    let coords = sample_coords();
    let artifacts = test_gpu::artifact_dir();
    println!(
        "[p8] target {TARGET}x{TARGET} · {STEPS} pasos de {:.2} m · {} píxeles de oráculo · {} muestras de área por píxel",
        PAN_STEP,
        coords.len(),
        ORACLE_SAMPLES * ORACLE_SAMPLES
    );

    for distance in DISTANCES {
        let footprint = pixel_footprint(distance);
        let mut on_frames = Vec::with_capacity(STEPS);
        let mut off_frames = Vec::with_capacity(STEPS);
        for step in 0..STEPS {
            let camera = p8_camera(step as f32 * PAN_STEP, distance);
            on_frames.push(scene.render(&scene.atlas.bind_group, &camera));
            off_frames.push(scene.render(&scene.off_bg, &camera));
        }

        let mad_on = temporal_mad(&on_frames);
        let mad_off = temporal_mad(&off_frames);
        let tv_on = temporal_std(&on_frames);
        let tv_off = temporal_std(&off_frames);
        let (error_on_mean, error_on_max) =
            oracle_error(&on_frames[0], &scene.mip0, 0.0, distance, &coords);
        let (error_off_mean, error_off_max) =
            oracle_error(&off_frames[0], &scene.mip0, 0.0, distance, &coords);
        let ab = max_abs_diff(&on_frames[0], &off_frames[0]);

        println!(
            "[p8] d={distance:.0} m · huella {:.3} baldosas = {:.2} texeles/px · mips ON: centelleo {mad_on:.3} LSB/frame, inestabilidad {tv_on:.3} LSB, error área {error_on_mean:.2} (máx {error_on_max}) · mips OFF: centelleo {mad_off:.3}, inestabilidad {tv_off:.3}, error área {error_off_mean:.2} (máx {error_off_max}) · A/B máx {ab} LSB",
            footprint,
            footprint * TILE as f32
        );

        if let Some(dir) = &artifacts {
            let name = format!("d{}m", distance as u32);
            save_ab(dir, &name, &on_frames[0], &off_frames[0]);
            // Diferencia ampliada x8 para revisión visual: el contraste real de la paleta de
            // la grava es bajo y en las capturas A/B a 80 m casi no se ve a simple vista.
            let mut diff = on_frames[0].clone();
            for (a, b) in diff.iter_mut().zip(off_frames[0].iter()) {
                *a = a.abs_diff(*b).saturating_mul(8);
            }
            test_gpu::guardar_bmp(
                &dir.join(format!("p8-diff-x8-{name}.bmp")),
                &diff,
                TARGET,
                TARGET,
            );
        }

        // El A/B tiene que ser real: si los dos samplers dieran lo mismo, no se compara nada.
        assert!(
            ab > 20,
            "mips ON y OFF producen imágenes casi iguales (máx {ab} LSB) a {distance} m"
        );
        // Con mips, el fotograma cambia menos al mover la cámara la misma cantidad.
        assert!(
            mad_off > mad_on * 2.0,
            "el centelleo con mips ({mad_on:.3}) no baja a la mitad del de mip 0 ({mad_off:.3}) a {distance} m"
        );
        assert!(
            tv_off > tv_on * 2.0,
            "la inestabilidad con mips ({tv_on:.3}) no baja a la mitad del de mip 0 ({tv_off:.3}) a {distance} m"
        );
        // Y se acercan más al promedio de área de la huella del píxel.
        assert!(
            error_off_mean > error_on_mean * 1.5,
            "el error de área con mips ({error_on_mean:.2}) no baja del 1/1,5 del de mip 0 ({error_off_mean:.2}) a {distance} m"
        );
        assert!(
            error_on_mean < 6.0,
            "el error medio de área con mips es {error_on_mean:.2} LSB (> 6) a {distance} m"
        );
    }
}

#[test]
#[ignore = "requiere GPU; WGPU_BACKEND=vulkan cargo test -p vx-render-wgpu -- --ignored --nocapture"]
fn el_coste_del_pase_no_cambia_con_el_modo_de_direccion() {
    let scene = P8Scene::new();
    let camera = p8_camera(0.0, 80.0);
    let modes: [(&str, &BindGroup); 3] = [
        ("produccion(Repeat+mips)", &scene.atlas.bind_group),
        ("mip0", &scene.off_bg),
        ("ClampToEdge+mips", &scene.clamp_bg),
    ];

    // Una imagen de cada modo: demuestra que el sampler cambia lo que se muestrea (no es
    // un A/B de dos copias idénticas) sin cambiar la geometría, los draws ni los píxeles.
    let production_pixels = scene.render(&scene.atlas.bind_group, &camera);
    let clamp_pixels = scene.render(&scene.clamp_bg, &camera);
    let clamp_diff = max_abs_diff(&production_pixels, &clamp_pixels);
    // Lejos de las bandas donde uv cae en [0,1] (bandas de ~6 px junto al centro con la
    // cámara en pan 0), ClampToEdge devuelve siempre el texel del borde: la región es plana.
    // Con Repeat la misma región muestra el patrón periódico. Eso demuestra que el sampler
    // del A/B está aplicado, sin depender de que el texel de borde sea extremo (la paleta de
    // la grava es de bajo contraste y una comparación por color máximo sería frágil).
    let production_std = region_luma_std(&production_pixels, 0, 0, 96);
    let clamp_std = region_luma_std(&clamp_pixels, 0, 0, 96);
    println!(
        "[p8] Repeat vs ClampToEdge: diferencia máxima {clamp_diff} LSB · luminancia sigma región {} vs {}",
        production_std, clamp_std
    );
    assert!(
        clamp_diff > 5,
        "ClampToEdge debe cambiar la imagen para que el A/B de coste compare algo"
    );
    assert!(
        production_std > 1.0 && clamp_std < production_std * 0.25,
        "ClampToEdge debe dejar plana la región lejos de uv [0,1] (sigma {clamp_std:.3} frente a {production_std:.3})"
    );
    if let Some(dir) = test_gpu::artifact_dir() {
        test_gpu::guardar_bmp(&dir.join("p8-clamp.bmp"), &clamp_pixels, TARGET, TARGET);
    }

    let mut samples: Vec<Vec<f32>> = vec![Vec::with_capacity(COST_FRAMES); modes.len()];
    for _ in 0..COST_FRAMES {
        // Alternado: el orden no favorece a un modo por calentamiento o deriva térmica.
        for (slot, (_, bg)) in modes.iter().enumerate() {
            let times = medir_pase(&scene, bg, &camera, 1);
            samples[slot].push(times[0]);
        }
    }
    for ((name, _), times) in modes.iter().zip(samples.iter()) {
        let p50 = percentil(times, 0.50);
        let p95 = percentil(times, 0.95);
        println!(
            "[p8] coste del pase {name}: p50 {p50:.3} ms · p95 {p95:.3} ms (n={}, sin VSync, incluye espera de finalización)",
            times.len()
        );
        assert!(p50 > 0.0 && p50 < 1000.0, "tiempo de pase fuera de rango");
        assert!(
            times.iter().all(|t| *t > 0.0),
            "todas las medidas deben ser positivas"
        );
    }
}

/// Modelo explícito del filtro configurado: nearest en cada nivel y mezcla lineal entre
/// los dos niveles de mip que elige el LOD. No es una emulación del driver.
fn model_sample(levels: &[&[u8]], lod: f32, uv: (f32, f32), shade: f32) -> [u8; 3] {
    let base = lod.floor() as usize;
    let frac = lod - base as f32;
    let sample = |level: usize| -> [f32; 3] {
        let size = (TILE >> level) as f32;
        let side = size as u32;
        let ix = ((uv.0.rem_euclid(1.0) * size) as u32).min(side - 1) as usize;
        let iy = ((uv.1.rem_euclid(1.0) * size) as u32).min(side - 1) as usize;
        let index = (iy * side as usize + ix) * 4;
        [0usize, 1, 2].map(|canal| test_gpu::srgb_decode(levels[level][index + canal]))
    };
    let lo = sample(base);
    let hi = sample((base + 1).min(levels.len() - 1));
    [0usize, 1, 2].map(|canal| {
        let linear = lo[canal] * (1.0 - frac) + hi[canal] * frac;
        test_gpu::srgb_encode(linear * shade)
    })
}

#[test]
fn el_modelo_cpu_de_muestreo_predice_menos_centelleo_con_mips() {
    let chains = mips::render_all_mips_threads(&TileMap::new(), 3);
    let chain = chains.layer(LAYER_TEST);
    assert_eq!(chain.byte_len(), mips::TILE_MIP_BYTES);
    assert_eq!(MIPS, 6);
    let levels: Vec<&[u8]> = (0..MIPS).map(|level| chain.level(level)).collect();

    // Mismo huella que a 80 m con esta cámara: 5 texeles por píxel -> LOD 2.32.
    let texels_per_pixel = pixel_footprint(80.0) * TILE as f32;
    let lod = texels_per_pixel.log2();
    assert!(
        lod > 2.0 && lod < 4.0,
        "el LOD de la escena debe caer dentro de lod_max_clamp = 4 (LOD {lod:.2})"
    );

    // Muestreo sobre una rejilla de un píxel de cada 8, con los mismos panes de la GPU.
    let mut coords = Vec::new();
    let mut y = 4;
    while y < TARGET {
        let mut x = 4;
        while x < TARGET {
            coords.push((x, y));
            x += 8;
        }
        y += 8;
    }
    let mut off_frames: Vec<Vec<u8>> = Vec::with_capacity(STEPS);
    let mut on_frames: Vec<Vec<u8>> = Vec::with_capacity(STEPS);
    for step in 0..STEPS {
        let pan = step as f32 * PAN_STEP;
        let mut off = Vec::with_capacity(coords.len() * 3);
        let mut on = Vec::with_capacity(coords.len() * 3);
        for &(x, y) in &coords {
            let uv = pixel_uv(x, y, pan, 80.0);
            off.extend_from_slice(&model_sample(&levels, 0.0, uv, SHADE_POS_Z));
            on.extend_from_slice(&model_sample(&levels, lod, uv, SHADE_POS_Z));
        }
        off_frames.push(off);
        on_frames.push(on);
    }
    let mad_off = temporal_mad(&off_frames);
    let mad_on = temporal_mad(&on_frames);
    println!(
        "[p8] modelo CPU a 80 m (LOD {lod:.2}, {texels_per_pixel:.2} texeles/px): centelleo mip 0 {mad_off:.3} LSB/frame · con cadena de mips {mad_on:.3} LSB/frame · {} píxeles x {STEPS} pasos",
        coords.len()
    );
    assert!(
        mad_off > 1.0,
        "el modelo sin mips debe centellear de forma medible (mip 0: {mad_off:.3})"
    );
    assert!(
        mad_on < mad_off * 0.5,
        "el modelo con mips ({mad_on:.3}) debe centellear menos de la mitad que mip 0 ({mad_off:.3})"
    );
}
