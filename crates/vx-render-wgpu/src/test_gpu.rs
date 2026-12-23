//! Utilidades compartidas por las pruebas manuales de GPU (F4 · P4).
//!
//! El backend real pide una superficie (ventana); las pruebas montan un dispositivo sin
//! ventana con los MISMOS límites del adaptador y reutilizan el código de producción:
//! el pipeline de `world_pipeline`, el array de `texture`, los orígenes de `origins` y la
//! grabación del pase de `draw_world`. No hay una segunda implementación de dibujo.
//!
//! Ejecutar (Vulkan en esta máquina; en POSIX la variable se prefija al comando):
//!
//!   PowerShell:  $env:WGPU_BACKEND='vulkan'; cargo test -p vx-render-wgpu -- --ignored --nocapture
//!   POSIX:       WGPU_BACKEND=vulkan cargo test -p vx-render-wgpu -- --ignored --nocapture
//!
//! Con --ignored también se ejecuta el test de timestamps de F3, que necesita
//! TIMESTAMP_QUERY (Vulkan, DX12 y GL de esta máquina lo tienen).
//!
//! Los tests que necesitan GPU están marcados `#[ignore]`: no imponen una GPU al resto del
//! workspace y se ejecutan a mano, como el test de timestamps de F3.

use std::collections::HashMap;
use std::sync::mpsc;

use vx_core::tex::{FACE_NEG_X, FACE_NEG_Y, FACE_POS_X, FACE_POS_Y, FACE_POS_Z};
use vx_render::{Camera, MeshVertex, SectionKey};
use wgpu::*;

use crate::{create_depth_view, draw_world, DrawScene, GpuSection};

/// Formato del target fuera de pantalla: el mismo sRGB que usa la swapchain en producción.
pub(crate) const TARGET_FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;

/// Ancho de los targets de prueba: 64 px x 4 B = 256 B de fila (alineado para el readback).
pub(crate) const SMALL: u32 = 64;

/// Backend del adaptador que usarán las pruebas (mismos backends y preferencia que [`device`]).
pub(crate) fn adapter_backend() -> Option<Backend> {
    let instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
    pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        ..Default::default()
    }))
    .ok()
    .map(|adapter| adapter.get_info().backend)
}

/// Dispositivo sin ventana con los límites que publica el adaptador.
///
/// Falla con un mensaje explícito si la máquina no tiene GPU: estas pruebas son manuales.
pub(crate) fn device() -> (Device, Queue) {
    device_with(Features::empty())
}

/// Igual que [`device`], pidiendo además características opcionales del adaptador.
pub(crate) fn device_with(required_features: Features) -> (Device, Queue) {
    let instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        ..Default::default()
    }))
    .expect("esta prueba manual requiere una GPU; ejecutar con --ignored");
    let info = adapter.get_info();
    println!(
        "[gpu] {} ({:?}, {:?})",
        info.name, info.backend, info.device_type
    );
    let limits = adapter.limits();
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        label: Some("vx-render-wgpu-test"),
        required_features,
        required_limits: limits,
        ..Default::default()
    }))
    .expect("no se pudo crear el device de prueba");
    (device, queue)
}

/// Escena a dibujar con la grabación de producción.
pub(crate) struct Scene<'a> {
    pub(crate) pipeline: &'a RenderPipeline,
    pub(crate) camera_buf: &'a Buffer,
    pub(crate) camera_bg: &'a BindGroup,
    pub(crate) blocks_bg: &'a BindGroup,
    pub(crate) origins_bg: &'a BindGroup,
    pub(crate) sections: &'a HashMap<SectionKey, GpuSection>,
}

impl<'a> From<&'a HashMap<SectionKey, GpuSection>> for crate::DrawSections<'a> {
    fn from(sections: &'a HashMap<SectionKey, GpuSection>) -> Self {
        Self::Flat(sections)
    }
}

/// Dibuja la escena en un target sRGB y devuelve los píxeles RGBA8 leídos por readback.
pub(crate) fn render_pixels(
    device: &Device,
    queue: &Queue,
    scene: &Scene<'_>,
    camera: &Camera,
    width: u32,
    height: u32,
) -> Vec<u8> {
    assert_eq!(
        (width * 4) % COPY_ALIGN,
        0,
        "bytes_per_row debe ser múltiplo de 256 para copy_texture_to_buffer"
    );
    queue.write_buffer(
        scene.camera_buf,
        0,
        bytemuck::cast_slice(&[camera.view_proj]),
    );

    let depth = create_depth_view(device, width, height);
    render_pixels_con_profundidad(device, queue, scene, camera, width, height, &depth)
}

/// Igual que render_pixels, pero con la vista de profundidad que ya tiene el llamante.
///
/// La prueba de reconfiguración le pasa Viewport::depth(): así dibuja con la profundidad
/// que produce el mismo camino que usa WgpuBackend::resize.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_pixels_con_profundidad(
    device: &Device,
    queue: &Queue,
    scene: &Scene<'_>,
    camera: &Camera,
    width: u32,
    height: u32,
    depth_view: &TextureView,
) -> Vec<u8> {
    assert_eq!(
        (width * 4) % COPY_ALIGN,
        0,
        "bytes_per_row debe ser múltiplo de 256 para copy_texture_to_buffer"
    );
    queue.write_buffer(
        scene.camera_buf,
        0,
        bytemuck::cast_slice(&[camera.view_proj]),
    );

    let color = device.create_texture(&TextureDescriptor {
        label: Some("test-color"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TARGET_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let color_view = color.create_view(&TextureViewDescriptor::default());

    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("test-readback"),
        size: u64::from(width) * u64::from(height) * 4,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("test-frame"),
    });
    {
        let draw_scene = DrawScene {
            pipeline: scene.pipeline,
            camera_bg: scene.camera_bg,
            blocks_bg: scene.blocks_bg,
            origins_bg: scene.origins_bg,
            sections: crate::DrawSections::Flat(scene.sections),
        };
        draw_world(
            &mut encoder,
            &color_view,
            depth_view,
            &draw_scene,
            camera,
            None,
        );
    }
    encoder.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            texture: &color,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        TexelCopyBufferInfo {
            buffer: &readback,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
        },
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    map_read(device, &readback)
}

/// Alineación de fila que exige copy_texture_to_buffer / copy_buffer_to_texture.
pub(crate) const COPY_ALIGN: u32 = 256;

/// Copia `len` bytes de un buffer de GPU a memoria y los devuelve.
pub(crate) fn read_buffer(device: &Device, queue: &Queue, source: &Buffer, len: u64) -> Vec<u8> {
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("test-buffer-readback"),
        size: len,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("test-buffer-copy"),
    });
    encoder.copy_buffer_to_buffer(source, 0, &readback, 0, len);
    queue.submit([encoder.finish()]);
    map_read(device, &readback)
}

pub(crate) fn map_read(device: &Device, buffer: &Buffer) -> Vec<u8> {
    let slice = buffer.slice(..);
    let (tx, rx) = mpsc::channel();
    slice.map_async(MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    // Solo las pruebas esperan a la GPU; el backend nunca lo hace en producción.
    device
        .poll(PollType::wait_indefinitely())
        .expect("poll de la prueba");
    rx.recv().expect("callback de map_async").expect("map");
    let data = slice.get_mapped_range().expect("rango mapeado").to_vec();
    buffer.unmap();
    data
}

/// Ejecuta `f` dentro de un error scope de validación y falla si wgpu reporta alguno.
pub(crate) fn sin_errores_de_validacion<T>(device: &Device, f: impl FnOnce() -> T) -> T {
    let guard = device.push_error_scope(ErrorFilter::Validation);
    let value = f();
    let error = pollster::block_on(guard.pop());
    assert!(
        error.is_none(),
        "wgpu reportó un error de validación: {error:?}"
    );
    value
}

/// Píxel RGBA de un readback.
pub(crate) fn pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let index = ((y * width + x) * 4) as usize;
    [
        pixels[index],
        pixels[index + 1],
        pixels[index + 2],
        pixels[index + 3],
    ]
}

/// Media de los canales RGB de un píxel.
pub(crate) fn rgb(p: [u8; 4]) -> [u8; 3] {
    [p[0], p[1], p[2]]
}

/// Diferencia máxima por canal entre dos colores RGB.
pub(crate) fn diff(a: [u8; 3], b: [u8; 3]) -> u8 {
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap_or(0)
}

/// Vector de 3 componentes.
pub(crate) fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(a: [f32; 3]) -> [f32; 3] {
    let len = dot(a, a).sqrt().max(1e-6);
    [a[0] / len, a[1] / len, a[2] / len]
}

/// Vista `look_at` en column-major (mismo convenio que la cámara del juego).
pub(crate) fn look_at_rh(eye: [f32; 3], center: [f32; 3], up: [f32; 3]) -> [[f32; 4]; 4] {
    let f = normalize(sub(center, eye));
    let s = normalize(cross(f, up));
    let u = cross(s, f);
    [
        [s[0], u[0], -f[0], 0.0],
        [s[1], u[1], -f[1], 0.0],
        [s[2], u[2], -f[2], 0.0],
        [-dot(s, eye), -dot(u, eye), dot(f, eye), 1.0],
    ]
}

/// Proyección ortográfica con profundidad 0..1 (WebGPU) y vista cuadrada.
pub(crate) fn ortho_rh(half_extent: f32, near: f32, far: f32) -> [[f32; 4]; 4] {
    let scale = 1.0 / half_extent;
    let m22 = 1.0 / (near - far);
    let m32 = near / (near - far);
    [
        [scale, 0.0, 0.0, 0.0],
        [0.0, scale, 0.0, 0.0],
        [0.0, 0.0, m22, 0.0],
        [0.0, 0.0, m32, 1.0],
    ]
}

/// Producto de matrices column-major: `a * b`.
pub(crate) fn mul(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for col in 0..4 {
        for row in 0..4 {
            let mut sum = 0.0;
            for k in 0..4 {
                sum += a[k][row] * b[col][k];
            }
            out[col][row] = sum;
        }
    }
    out
}

/// Cámara que mira de frente a una cara del cubo unidad desde ese eje.
pub(crate) fn face_camera(normal: u8) -> (Camera, [f32; 3]) {
    let (eye, look, up) = match normal {
        FACE_POS_Y => ([0.51, 20.0, 0.51], [0.51, 1.0, 0.51], [0.0, 0.0, 1.0]),
        FACE_NEG_Y => ([0.51, -20.0, 0.51], [0.51, 0.0, 0.51], [0.0, 0.0, 1.0]),
        FACE_POS_X => ([20.0, 0.51, 0.51], [1.0, 0.51, 0.51], [0.0, 1.0, 0.0]),
        FACE_NEG_X => ([-20.0, 0.51, 0.51], [0.0, 0.51, 0.51], [0.0, 1.0, 0.0]),
        FACE_POS_Z => ([0.51, 0.51, 20.0], [0.51, 0.51, 1.0], [0.0, 1.0, 0.0]),
        _ => ([0.51, 0.51, -20.0], [0.51, 0.51, 0.0], [0.0, 1.0, 0.0]),
    };
    let view_proj = mul(ortho_rh(VISTA_MEDIA, 0.1, 100.0), look_at_rh(eye, look, up));
    (Camera { view_proj, eye }, look)
}

/// Carpeta opcional para dejar artefactos revisables fuera del diff.
///
/// Se activa con la variable de entorno `VOXEL_P4_ARTIFACTS` (por ejemplo
/// `target/p4-artifacts`); sin ella las pruebas no escriben nada en disco.
pub(crate) fn artifact_dir() -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("VOXEL_P4_ARTIFACTS")?;
    let path = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&path).ok()?;
    Some(path)
}

/// Guarda un bitmap BMP de 24 bits (sin dependencias) para revisar un render a ojo.
pub(crate) fn guardar_bmp(path: &std::path::Path, pixels: &[u8], width: u32, height: u32) {
    let _ = std::fs::write(path, bmp_bytes(pixels, width, height));
}

fn bmp_bytes(pixels: &[u8], width: u32, height: u32) -> Vec<u8> {
    let row_bytes = (width * 3) as usize;
    let padding = (4 - row_bytes % 4) % 4;
    let image_size = (row_bytes + padding) * height as usize;
    let mut out = Vec::with_capacity(54 + image_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((54 + image_size) as u32).to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(image_size as u32).to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    // Dos u32: colores de paleta usados e importantes. El píxel empieza en byte 54.
    out.extend_from_slice(&[0u8; 8]);
    for y in (0..height).rev() {
        for x in 0..width {
            let index = ((y * width + x) * 4) as usize;
            out.push(pixels[index + 2]);
            out.push(pixels[index + 1]);
            out.push(pixels[index]);
        }
        out.extend(std::iter::repeat_n(0u8, padding));
    }
    out
}

#[test]
fn el_bmp_de_evidencia_conserva_el_offset_y_los_canales_de_color() {
    let bytes = bmp_bytes(&[12, 34, 56, 255], 1, 1);
    assert_eq!(&bytes[..2], b"BM");
    assert_eq!(u32::from_le_bytes(bytes[2..6].try_into().unwrap()), 58);
    assert_eq!(u32::from_le_bytes(bytes[10..14].try_into().unwrap()), 54);
    assert_eq!(bytes.len(), 58);
    assert_eq!(&bytes[54..], &[56, 34, 12, 0], "BGR más padding");
}

/// Media extensión de la vista ortográfica: cubre 1.5 unidades.
///
/// El quad de prueba mide 1 unidad, así que sobran 0.25 unidades por lado: el píxel (0,0)
/// queda FUERA del quad (cielo real) y no a menos de un píxel del borde.
const VISTA_MEDIA: f32 = 0.75;

/// Cámara ortográfica mirando de frente a un punto (para secciones con origen).
pub(crate) fn camera_at(eye: [f32; 3], look: [f32; 3], up: [f32; 3]) -> Camera {
    Camera {
        view_proj: mul(ortho_rh(VISTA_MEDIA, 0.1, 100.0), look_at_rh(eye, look, up)),
        eye,
    }
}

/// Cámara ortográfica con media extensión explícita (para ver varias secciones a la vez).
pub(crate) fn camera_ortografica(
    eye: [f32; 3],
    look: [f32; 3],
    up: [f32; 3],
    media: f32,
) -> Camera {
    Camera {
        view_proj: mul(ortho_rh(media, 0.1, 200.0), look_at_rh(eye, look, up)),
        eye,
    }
}

/// Quad unidad de piedra (capa 0) con la normal pedida, en el cubo [0,1]^3.
pub(crate) fn face_quad(normal: u8) -> (Vec<MeshVertex>, Vec<u32>) {
    let corners: [[u16; 3]; 4] = match normal {
        FACE_POS_Y => [[0, 1, 0], [1, 1, 0], [1, 1, 1], [0, 1, 1]],
        FACE_NEG_Y => [[0, 0, 0], [0, 0, 1], [1, 0, 1], [1, 0, 0]],
        FACE_POS_X => [[1, 0, 0], [1, 0, 1], [1, 1, 1], [1, 1, 0]],
        FACE_NEG_X => [[0, 0, 0], [0, 1, 0], [0, 1, 1], [0, 0, 1]],
        FACE_POS_Z => [[0, 0, 1], [0, 1, 1], [1, 1, 1], [1, 0, 1]],
        _ => [[0, 0, 0], [1, 0, 0], [1, 1, 0], [0, 1, 0]],
    };
    let vertices = corners
        .iter()
        .map(|corner| MeshVertex::new(*corner, normal, 0))
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// lineal -> sRGB (solo para calcular el color esperado en las pruebas).
pub(crate) fn srgb_encode(linear: f32) -> u8 {
    let value = if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// sRGB -> lineal (para comparar el texel de la cadena de P3 en espacio lineal).
pub(crate) fn srgb_decode(byte: u8) -> f32 {
    let value = f32::from(byte) / 255.0;
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}
