//! Prueba manual de GPU de F4-P9: recarga aislada de una capa del atlas.
//!
//! Comprueba dos cosas sobre la textura **real** (mismo descriptor y mismo layout de grupo 2
//! que producción):
//!
//! 1. **Byte a byte**: tras recargar una capa con `reload::upload_layer` (el mismo camino que
//!    usa el backend), el readback de la GPU coincide con el estado de arranque **salvo** esa
//!    capa, cuyos seis niveles son exactamente la cadena nueva. Ninguna otra capa cambia.
//! 2. **Visible en el siguiente submit**: se dibuja un quad con esa capa antes y después de la
//!    recarga, sin esperas ni pasos intermedios. La imagen cambia y el cambio aparece en el
//!    primer submit posterior a las `write_texture`: el orden de cola de wgpu lo garantiza y aquí
//!    se verifica con readback. No se mide latencia de GPU (la prueba espera a propósito).
//!
//! Ejecutar (por backend, en serie):
//!
//!   $env:WGPU_BACKEND = 'vulkan'
//!   cargo test -p vx-render-wgpu p9_tests -- --ignored --nocapture --test-threads=1

use std::collections::HashMap;

use crate::origins::{Origins, ORIGIN_USAGE_TEST};
use crate::test_gpu;
use crate::texture::{
    self, texture_descriptor, upload_layers, upload_plan, UploadCall, TEXTURE_USAGE,
};
use crate::{reload, world_pipeline};
use vx_core::tex::mips::{self, TileMipImages};
use vx_core::tex::{TileMap, FACE_POS_Z, LAYERS, MIPS};
use vx_render::{Camera, MeshVertex, SectionKey};
use wgpu::*;

/// Capa legacy que se recarga: hierba alta (identidad `TallGrass`, capa 18 de 0..18).
const LAYER: u16 = 18;

/// Variante de sesión con la que se recarga (0 reproduciría el arranque).
const VARIANT: u64 = 1;

/// Target de la prueba: 64 px x 4 B = 256 B de fila, alineado para el readback.
const TARGET: u32 = 64;

/// Cadenas de P3 con el mismo camino que el arranque del backend.
fn cadenas() -> TileMipImages {
    let map = TileMap::new();
    mips::render_all_mips_threads(&map, 3)
}

/// Copia a CPU todas las capas y niveles de la textura, con filas alineadas a 256 B.
///
/// Devuelve el buffer y los offsets de cada llamada del plan, para poder comparar por capa.
fn readback(
    device: &Device,
    queue: &Queue,
    texture: &Texture,
    images: &TileMipImages,
) -> (Vec<u8>, Vec<UploadCall>, Vec<u64>) {
    let plan = upload_plan(images);
    let region = |call: &UploadCall| u64::from(call.size) * u64::from(test_gpu::COPY_ALIGN);
    let total: u64 = plan.iter().map(region).sum();
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("p9-readback"),
        size: total,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("p9-copy"),
    });
    let mut offsets = Vec::with_capacity(plan.len());
    let mut offset = 0u64;
    for call in &plan {
        offsets.push(offset);
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture,
                mip_level: call.mip,
                origin: Origin3d {
                    x: 0,
                    y: 0,
                    z: u32::from(call.layer),
                },
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    offset,
                    bytes_per_row: Some(test_gpu::COPY_ALIGN),
                    rows_per_image: Some(call.size),
                },
            },
            Extent3d {
                width: call.size,
                height: call.size,
                depth_or_array_layers: 1,
            },
        );
        offset += region(call);
    }
    queue.submit([encoder.finish()]);
    (test_gpu::map_read(device, &buffer), plan, offsets)
}

/// Buffer esperado tras recargar `layer`: el de arranque con los niveles de esa capa sustituidos.
fn expected_after_reload(
    baseline: &[u8],
    plan: &[UploadCall],
    offsets: &[u64],
    layer: u16,
    chain: &vx_core::tex::mips::TileMips,
) -> Vec<u8> {
    let mut expected = baseline.to_vec();
    for (call, offset) in plan.iter().zip(offsets.iter()) {
        if call.layer != layer {
            continue;
        }
        let level = chain.level(call.mip);
        let width = (call.size * 4) as usize;
        for row in 0..call.size as usize {
            let dst = *offset as usize + row * test_gpu::COPY_ALIGN as usize;
            expected[dst..dst + width].copy_from_slice(&level[row * width..(row + 1) * width]);
        }
    }
    expected
}

/// Quad unidad en z = 1 con la normal +Z y la capa pedida.
fn quad_with_layer(layer: u16) -> (Vec<MeshVertex>, Vec<u32>) {
    let corners = [[0, 0, 1], [0, 1, 1], [1, 1, 1], [1, 0, 1]];
    let vertices = corners
        .iter()
        .map(|corner| MeshVertex::new(*corner, FACE_POS_Z, layer))
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// Bind group del grupo 2 sobre la textura de la prueba (mismo layout y sampler que producción).
fn blocks_bind_group(device: &Device, layout: &BindGroupLayout, view: &TextureView) -> BindGroup {
    let sampler = device.create_sampler(&texture::sampler_descriptor());
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("p9-blocks"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(view),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Sampler(&sampler),
            },
        ],
    })
}

fn max_abs_diff(a: &[u8], b: &[u8]) -> u8 {
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap_or(0)
}

#[test]
#[ignore = "requiere GPU; WGPU_BACKEND=vulkan cargo test -p vx-render-wgpu -- --ignored --nocapture"]
fn la_recarga_de_una_capa_cambia_solo_su_cadena_y_se_ve_en_el_siguiente_submit() {
    let (device, queue) = test_gpu::device();
    let map = TileMap::new();
    let images = cadenas();
    assert_eq!(images.len(), usize::from(LAYERS));
    assert_eq!(images.byte_len(), mips::LAYERS_MIP_BYTES);

    // Textura gemela del descriptor de producción, con COPY_SRC para el readback.
    let texture =
        device.create_texture(&texture_descriptor(TEXTURE_USAGE | TextureUsages::COPY_SRC));
    let report = upload_layers(&queue, &texture, &images);
    assert_eq!(report.calls, usize::from(LAYERS) * MIPS as usize);
    let (baseline, plan, offsets) = readback(&device, &queue, &texture, &images);

    // Cadena nueva de una sola capa con la variante de sesión, por el camino público.
    let new_chain =
        reload::render_layer_mips(&map, LAYER, VARIANT).expect("la capa legacy debe recargarse");
    assert_eq!(new_chain.byte_len(), mips::TILE_MIP_BYTES);
    assert_ne!(
        new_chain.bytes(),
        images.layer(LAYER).bytes(),
        "la variante 1 debe cambiar los bytes de la capa"
    );
    let levels: Vec<&[u8]> = (0..MIPS).map(|mip| new_chain.level(mip)).collect();
    let capacity = texture.size().depth_or_array_layers;
    reload::validate_layer(LAYER, capacity, &levels).expect("la cadena nueva cumple el contrato");

    // Escena mínima con el pipeline y el pase reales: un quad con la capa que se recarga.
    let blocks_layout = texture::bind_group_layout(&device);
    let world = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &blocks_layout);
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group(&device, &world.camera_layout);
    let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);
    let mut sections = HashMap::new();
    let (vertices, indices) = quad_with_layer(LAYER);
    let section_layout = world.pipeline.get_bind_group_layout(1);
    crate::upload_section_gpu(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &section_layout,
        SectionKey([0, 0, 0]),
        &vertices,
        &indices,
    );
    let view = texture.create_view(&texture::view_descriptor());
    let blocks_bg = blocks_bind_group(&device, &blocks_layout, &view);
    let camera: Camera = test_gpu::face_camera(FACE_POS_Z).0;
    let render = |camera: &Camera| {
        test_gpu::render_pixels(
            &device,
            &queue,
            &test_gpu::Scene {
                pipeline: &world.pipeline,
                camera_buf: &camera_buf,
                camera_bg: &camera_bg,
                blocks_bg: &blocks_bg,
                origins_bg: origins.bind_group(),
                sections: &sections,
            },
            camera,
            TARGET,
            TARGET,
        )
    };
    let before = render(&camera);

    // Recarga: seis write_texture sobre la capa 18, sin tocar nada más.
    let started = std::time::Instant::now();
    let upload = reload::upload_layer(&queue, &texture, LAYER, &levels);
    let upload_ms = started.elapsed().as_secs_f32() * 1000.0;
    assert_eq!(upload.calls, MIPS as usize);
    assert_eq!(upload.bytes, mips::TILE_MIP_BYTES);
    println!(
        "[p9] recarga capa {LAYER} variante {VARIANT}: {} llamadas · {} B · staging CPU {:.3} ms (sin espera de GPU)",
        upload.calls, upload.bytes, upload_ms
    );

    // El primer submit posterior ya dibuja con el contenido nuevo.
    let after = render(&camera);
    let visible = max_abs_diff(&before, &after);
    println!("[p9] primer submit tras la recarga: diferencia máxima {visible} LSB");
    assert!(
        visible > 5,
        "el primer submit posterior a la recarga debe muestrear la capa nueva (máx {visible} LSB)"
    );

    // Y el estado de la GPU es exactamente el de arranque salvo la capa recargada.
    let (updated, _, _) = readback(&device, &queue, &texture, &images);
    let expected = expected_after_reload(&baseline, &plan, &offsets, LAYER, &new_chain);
    assert_eq!(updated.len(), expected.len());
    if updated != expected {
        let index = updated
            .iter()
            .zip(expected.iter())
            .position(|(a, b)| a != b)
            .expect("hay diferencias");
        panic!(
            "el readback difiere del estado esperado en el byte {index}: GPU {} esperado {}",
            updated[index], expected[index]
        );
    }
    // Las otras 18 capas conservan sus bytes (el buffer esperado solo cambió en LAYER).
    let mut untouched = 0usize;
    for (call, offset) in plan.iter().zip(offsets.iter()) {
        if call.layer == LAYER {
            continue;
        }
        let width = (call.size * 4) as usize;
        for row in 0..call.size as usize {
            let start = *offset as usize + row * test_gpu::COPY_ALIGN as usize;
            assert_eq!(
                &updated[start..start + width],
                &baseline[start..start + width],
                "capa {} mip {} cambió sin pedirlo",
                call.layer,
                call.mip
            );
            untouched += 1;
        }
    }
    // 63 filas por capa (32 + 16 + 8 + 4 + 2 + 1) x las 18 capas que no se recargan.
    assert_eq!(
        untouched,
        (usize::from(LAYERS) - 1) * 63,
        "filas comprobadas de las 18 capas intactas"
    );
    println!(
        "[p9] readback completo: 19 capas x 6 mips; solo la capa {LAYER} cambió; {} filas de las otras 18 intactas",
        untouched
    );
}
