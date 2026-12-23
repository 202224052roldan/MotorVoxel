//! Pruebas manuales de GPU de la ruta iluminada (F7-P4).
//!
//! Ejecutar explícitamente (no entran en cargo test --workspace):
//!
//!   $env:WGPU_BACKEND='vulkan'; $env:VOXEL_P4_ARTIFACTS='target/f7-p4/artifacts'
//!   cargo test -p vx-render-wgpu lit_tests -- --ignored --nocapture
//!
//! Usan el pipeline de producción de 12 B (world_pipeline::create_lit), el mismo array de
//! texturas y la misma grabación (draw_world). Guardan BMP reales si VOXEL_P4_ARTIFACTS
//! apunta a una carpeta.

use std::collections::HashMap;

use vx_core::tex::{foliage as tile, TileMap, FACE_POS_Y};
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{Camera, MeshVertex, SectionKey};
use wgpu::*;

use crate::{origins::ORIGIN_USAGE_TEST, test_gpu, world_pipeline};
use crate::{upload_section_gpu, upload_section_lit_gpu, BlockAtlas, GpuSection, Origins};

struct Fixture {
    device: Device,
    queue: Queue,
    atlas: BlockAtlas,
    legacy: world_pipeline::WorldPipeline,
    lit: world_pipeline::WorldPipeline,
    camera_buf: Buffer,
    camera_bg: BindGroup,
    origins: Origins,
    sections: HashMap<SectionKey, GpuSection>,
}

impl Fixture {
    fn new() -> Self {
        let (device, queue) = test_gpu::device();
        let atlas = BlockAtlas::new(&device, &queue, &device.limits()).unwrap();
        let map = TileMap::new();
        crate::foliage::upload(&queue, &atlas.texture, &map).expect("capa cutout");
        let legacy = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
        let lit = world_pipeline::create_lit(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
        let (camera_buf, camera_bg) =
            world_pipeline::camera_bind_group(&device, &legacy.camera_layout);
        let origins = Origins::new(&device, &legacy.section_layout, ORIGIN_USAGE_TEST);
        Self {
            device,
            queue,
            atlas,
            legacy,
            lit,
            camera_buf,
            camera_bg,
            origins,
            sections: HashMap::new(),
        }
    }

    fn render_legacy(
        &mut self,
        key: SectionKey,
        vertices: &[MeshVertex],
        indices: &[u32],
        camera: &Camera,
    ) -> Vec<u8> {
        self.sections.clear();
        let layout = self.legacy.pipeline.get_bind_group_layout(1);
        upload_section_gpu(
            &self.device,
            &self.queue,
            &mut self.origins,
            &mut self.sections,
            &layout,
            key,
            vertices,
            indices,
        );
        let scene = test_gpu::Scene {
            pipeline: &self.legacy.pipeline,
            camera_buf: &self.camera_buf,
            camera_bg: &self.camera_bg,
            blocks_bg: &self.atlas.bind_group,
            origins_bg: self.origins.bind_group(),
            sections: &self.sections,
        };
        test_gpu::render_pixels(&self.device, &self.queue, &scene, camera, 64, 64)
    }

    fn render_lit(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
        camera: &Camera,
    ) -> Vec<u8> {
        self.sections.clear();
        let layout = self.lit.pipeline.get_bind_group_layout(1);
        upload_section_lit_gpu(
            &self.device,
            &self.queue,
            &mut self.origins,
            &mut self.sections,
            &layout,
            key,
            vertices,
            indices,
        );
        let scene = test_gpu::Scene {
            pipeline: &self.lit.pipeline,
            camera_buf: &self.camera_buf,
            camera_bg: &self.camera_bg,
            blocks_bg: &self.atlas.bind_group,
            origins_bg: self.origins.bind_group(),
            sections: &self.sections,
        };
        test_gpu::render_pixels(&self.device, &self.queue, &scene, camera, 64, 64)
    }
}

/// Quad unidad con la luz pedida (misma geometría para legacy y lit).
fn lit_quad(normal: u8, sky: u8, block: u8, ao: u8) -> (Vec<LitVertex>, Vec<u32>) {
    let (vertices, indices) = test_gpu::face_quad(normal);
    let light = VertexLight::new(sky, block, ao, 0).expect("luz válida");
    let vertices = vertices
        .into_iter()
        .map(|mesh| LitVertex::new(mesh, light))
        .collect();
    (vertices, indices)
}

fn luma(pixel: [u8; 4]) -> f32 {
    let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(test_gpu::srgb_decode);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Píxel central de un render 64x64.
fn center(image: &[u8]) -> [u8; 4] {
    test_gpu::pixel(image, 64, 31, 31)
}

fn guardar(nombre: &str, image: &[u8]) {
    if let Some(directory) = test_gpu::artifact_dir() {
        test_gpu::guardar_bmp(&directory.join(nombre), image, 64, 64);
    }
}

#[test]
#[ignore = "requiere GPU: pipeline de 12 B, cielo 0 vs 15 y canal block"]
fn lit_pipeline_decodes_sky_and_block_channels() {
    let mut fixture = Fixture::new();
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let key = SectionKey([0; 3]);

    let (bright, indices) = lit_quad(FACE_POS_Y, 15, 0, 3);
    let image_sky15 = fixture.render_lit(key, &bright, &indices, &camera);
    let (dark, _) = lit_quad(FACE_POS_Y, 0, 0, 3);
    let image_sky0 = fixture.render_lit(key, &dark, &indices, &camera);
    guardar("p4-sky15.bmp", &image_sky15);
    guardar("p4-sky0.bmp", &image_sky0);

    let bright_luma = luma(center(&image_sky15));
    let dark_luma = luma(center(&image_sky0));
    assert!(
        bright_luma > 0.05 && dark_luma < bright_luma * 0.1,
        "cielo 15 ({bright_luma}) debe ser claramente mayor que cielo 0 ({dark_luma})"
    );

    // Canal block: con cielo 0, un bloque 15 debe iluminar con tinte cálido. Si el shader
    // no decodificara el canal, esta imagen sería indistinguible de la oscura.
    let (blocked, _) = lit_quad(FACE_POS_Y, 0, 15, 3);
    let image_block = fixture.render_lit(key, &blocked, &indices, &camera);
    guardar("p4-block15.bmp", &image_block);
    let block_pixel = center(&image_block);
    assert!(
        luma(block_pixel) > dark_luma + 0.02,
        "el canal block no se decodifica: {block_pixel:?} vs {dark_luma}"
    );
    assert!(
        block_pixel[0] > block_pixel[2],
        "el bloque debe ser cálido (R>B): {block_pixel:?}"
    );
}

#[test]
#[ignore = "requiere GPU: AO abierto vs ocluido oscurece en lineal"]
fn lit_ao_darkens_open_vs_occluded_without_double_srgb() {
    let mut fixture = Fixture::new();
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let key = SectionKey([0; 3]);
    let (open, indices) = lit_quad(FACE_POS_Y, 15, 0, 3);
    let image_open = fixture.render_lit(key, &open, &indices, &camera);
    let (occluded, _) = lit_quad(FACE_POS_Y, 15, 0, 0);
    let image_occluded = fixture.render_lit(key, &occluded, &indices, &camera);
    guardar("p4-ao-open.bmp", &image_open);
    guardar("p4-ao-occluded.bmp", &image_occluded);

    let open_luma = luma(center(&image_open));
    let occluded_luma = luma(center(&image_occluded));
    assert!(open_luma > 0.05, "la cara abierta debe verse");
    let ratio = occluded_luma / open_luma;
    assert!(
        (0.35..=0.55).contains(&ratio),
        "AO 0 debe multiplicar por ~0.45 en lineal; ratio medido {ratio}"
    );
}

#[test]
#[ignore = "requiere GPU: misma escena legacy vs lit, textura y factor lineal"]
fn lit_path_matches_legacy_texture_and_linear_factor() {
    let mut fixture = Fixture::new();
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let key = SectionKey([0; 3]);
    let (vertices, indices) = test_gpu::face_quad(FACE_POS_Y);
    let legacy = fixture.render_legacy(key, &vertices, &indices, &camera);

    let light = VertexLight::new(15, 0, 3, 0).expect("luz válida");
    let lit: Vec<LitVertex> = vertices
        .iter()
        .map(|mesh| LitVertex::new(*mesh, light))
        .collect();
    let image = fixture.render_lit(key, &lit, &indices, &camera);
    guardar("p4-legacy.bmp", &legacy);
    guardar("p4-lit.bmp", &image);
    assert_eq!(image.len(), legacy.len());

    // El fondo es el mismo clear; se comparan solo los píxeles cubiertos por el quad.
    let mut compared = 0;
    let mut max_ratio_error = 0.0f32;
    for (a, b) in legacy.chunks_exact(4).zip(image.chunks_exact(4)) {
        let background = legacy[..4].to_vec();
        if a.to_vec() == background {
            continue;
        }
        let legacy_linear = [a[0], a[1], a[2]].map(test_gpu::srgb_decode);
        let lit_linear = [b[0], b[1], b[2]].map(test_gpu::srgb_decode);
        for channel in 0..3 {
            let expected = legacy_linear[channel] * 0.91;
            if expected > 0.01 {
                let error = (lit_linear[channel] - expected).abs() / expected;
                max_ratio_error = max_ratio_error.max(error);
            }
        }
        compared += 1;
    }
    assert!(compared > 1024, "comparación insuficiente: {compared}");
    assert!(
        max_ratio_error < 0.08,
        "el factor lineal de +Y con cielo 15 y sol debería ser 0.91; error máx {max_ratio_error}"
    );
}

#[test]
#[ignore = "requiere GPU: cutout de plantas y marca fina F6 en la ruta 12 B"]
fn lit_keeps_foliage_cutout_and_f6_fine_positions() {
    let mut fixture = Fixture::new();
    let key = SectionKey([0; 3]);

    // Dos planos cruzados como los del mesher de follaje, capa auxiliar 19.
    let layer = tile::LAYER;
    let light = VertexLight::new(15, 0, 3, 0).expect("luz válida");
    let mut plant_vertices = Vec::new();
    let mut indices = Vec::new();
    for (direccion, corners) in [
        (6u8, [[0u16, 0, 0], [1, 0, 1], [1, 1, 1], [0, 1, 0]]),
        (7u8, [[0u16, 0, 1], [1, 0, 0], [1, 1, 0], [0, 1, 1]]),
    ] {
        let base = plant_vertices.len() as u32;
        for corner in corners {
            plant_vertices.push(LitVertex::new(
                MeshVertex::new(corner, direccion, layer),
                light,
            ));
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    let camera = test_gpu::camera_at([0.5, 1.5, 4.0], [0.5, 1.5, 0.5], [0.0, 1.0, 0.0]);
    let plant = fixture.render_lit(key, &plant_vertices, &indices, &camera);
    guardar("p4-planta-cutout.bmp", &plant);
    let visible = plant
        .chunks_exact(4)
        .filter(|pixel| *pixel != &plant[..4])
        .count();
    assert!(visible > 16, "las plantas no deben desaparecer: {visible}");

    // La misma geometría con una capa opaca cubre más píxeles: prueba de que el discard
    // por alfa sigue activo en la ruta iluminada.
    let opaque: Vec<LitVertex> = plant_vertices
        .iter()
        .map(|vertex| {
            let mesh = vertex.mesh();
            let normal = (mesh.meta >> 13) as u8;
            LitVertex::new(MeshVertex::new(mesh.pos, normal, 0), light)
        })
        .collect();
    let opaque_image = fixture.render_lit(key, &opaque, &indices, &camera);
    let opaque_visible = opaque_image
        .chunks_exact(4)
        .filter(|pixel| *pixel != &opaque_image[..4])
        .count();
    // La planta cutout descarta texeles: debe cubrir estrictamente menos píxeles.
    assert!(
        visible < opaque_visible,
        "cutout {visible} vs opaco {opaque_visible}"
    );

    // F6: las mismas posiciones en octavos con la marca fina deben dibujar el mismo quad
    // que la ruta gruesa (pos * 8 y luego * 0.125 en el shader). Se compara píxel a píxel.
    let mut fine = Vec::new();
    for vertex in &plant_vertices {
        let mut mesh = vertex.mesh();
        mesh.pos = mesh.pos.map(|value| value * 8);
        mesh.pos[0] |= vx_core::boxels::POSITION_FLAG;
        fine.push(LitVertex::new(mesh, light));
    }
    let image_fine = fixture.render_lit(key, &fine, &indices, &camera);
    guardar("p4-f6-fino.bmp", &image_fine);
    let coarse = fixture.render_lit(key, &plant_vertices, &indices, &camera);
    let mut max_diff = 0u8;
    for (a, b) in coarse.chunks_exact(4).zip(image_fine.chunks_exact(4)) {
        for channel in 0..4 {
            max_diff = max_diff.max(a[channel].abs_diff(b[channel]));
        }
    }
    assert!(
        max_diff <= 1,
        "la marca F6 debe decodificar la misma geometría; diferencia máxima {max_diff}"
    );
}
