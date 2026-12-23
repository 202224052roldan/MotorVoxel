//! Oráculos GPU independientes del mesher: decodificación exacta y cobertura fraccional.
use super::*;
use crate::{origins::ORIGIN_USAGE_TEST, test_gpu};
use std::collections::HashMap;

struct Fixture {
    device: wgpu::Device,
    queue: wgpu::Queue,
    atlas: BlockAtlas,
    world: world_pipeline::WorldPipeline,
    camera_buf: wgpu::Buffer,
    camera_bg: wgpu::BindGroup,
    origins: Origins,
    sections: HashMap<SectionKey, GpuSection>,
}
impl Fixture {
    fn new() -> Self {
        let (device, queue) = test_gpu::device();
        let atlas = BlockAtlas::new(&device, &queue, &device.limits()).unwrap();
        let world = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
        let (camera_buf, camera_bg) =
            world_pipeline::camera_bind_group(&device, &world.camera_layout);
        let origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);
        Self {
            device,
            queue,
            atlas,
            world,
            camera_buf,
            camera_bg,
            origins,
            sections: HashMap::new(),
        }
    }
    fn render(
        &mut self,
        key: SectionKey,
        vertices: &[MeshVertex],
        indices: &[u32],
        camera: &Camera,
    ) -> Vec<u8> {
        self.sections.clear();
        let layout = self.world.pipeline.get_bind_group_layout(1);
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
            pipeline: &self.world.pipeline,
            camera_buf: &self.camera_buf,
            camera_bg: &self.camera_bg,
            blocks_bg: &self.atlas.bind_group,
            origins_bg: self.origins.bind_group(),
            sections: &self.sections,
        };
        test_gpu::render_pixels(&self.device, &self.queue, &scene, camera, 64, 64)
    }
}
fn fine(vertices: &[MeshVertex], scale: [u16; 3]) -> Vec<MeshVertex> {
    vertices
        .iter()
        .map(|v| {
            let mut pos = std::array::from_fn(|i| v.pos[i] * scale[i]);
            pos[0] |= vx_core::boxels::POSITION_FLAG;
            MeshVertex { pos, meta: v.meta }
        })
        .collect()
}
fn mask(image: &[u8]) -> Vec<bool> {
    let background = &image[..4];
    image.chunks_exact(4).map(|p| p != background).collect()
}

#[test]
#[ignore = "requiere GPU: escala fina, las seis normales y extremos locales 0..256"]
fn fine_unit_faces_keep_pixels_uv_layers_and_negative_section_origins() {
    let mut f = Fixture::new();
    for key in [
        SectionKey([0; 3]),
        SectionKey([-1; 3]),
        SectionKey([2, -1, 3]),
    ] {
        for normal in 0..6 {
            let (mut vertices, indices) = test_gpu::face_quad(normal);
            for v in &mut vertices {
                v.pos = v.pos.map(|p| p + 31);
            }
            let eighths = fine(&vertices, [8; 3]);
            let (camera, look) = test_gpu::face_camera(normal);
            let offset = key.origin().map(|v| v + 31.0);
            let eye = std::array::from_fn(|i| camera.eye[i] + offset[i]);
            let look = std::array::from_fn(|i| look[i] + offset[i]);
            let up = if matches!(normal, 2 | 3) {
                [0., 0., 1.]
            } else {
                [0., 1., 0.]
            };
            let camera = test_gpu::camera_at(eye, look, up);
            let legacy = f.render(key, &vertices, &indices, &camera);
            let fine = f.render(key, &eighths, &indices, &camera);
            assert_eq!(legacy, fine, "normal {normal}, sección {key:?}");
            assert!(
                mask(&fine).iter().filter(|&&p| p).count() > 1024,
                "comparación vacía"
            );
        }
    }
}

#[test]
#[ignore = "requiere GPU: poste 4x10x4/16, cobertura contra proyección independiente"]
fn a_thin_tall_face_has_fractional_coverage_instead_of_a_full_cube() {
    let mut f = Fixture::new();
    let key = SectionKey([0; 3]);
    let (vertices, indices) = test_gpu::face_quad(4);
    let (camera, _) = test_gpu::face_camera(4);
    // 2/8 × 5/8 × 2/8: ancho 4, altura 10, fondo 4 en unidades de 1/16.
    let fine_vertices = fine(&vertices, [2, 5, 2]);
    let actual = f.render(key, &fine_vertices, &indices, &camera);
    let unit = f.render(key, &vertices, &indices, &camera);
    // Referencia independiente de la marca: escala solo la proyección de vértices legacy.
    let mut scaled = camera;
    for (axis, scale) in [0.25, 0.625, 0.25].into_iter().enumerate() {
        for component in &mut scaled.view_proj[axis] {
            *component *= scale;
        }
    }
    let expected = f.render(key, &vertices, &indices, &scaled);
    assert_eq!(mask(&actual), mask(&expected));
    // Mismo punto de pantalla = mismo punto (x,y) y UV que el quad unidad, sin estirar.
    // La profundidad Z no interviene en las UV de esta cara; tolerancia de un nivel sRGB.
    for ((a, b), visible) in actual
        .chunks_exact(4)
        .zip(unit.chunks_exact(4))
        .zip(mask(&actual))
    {
        if visible {
            assert!(
                a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1),
                "UV estirada o desfasada: {a:?} / {b:?}"
            );
        }
    }
    let pixels = mask(&actual).iter().filter(|&&v| v).count();
    let full = mask(&unit).iter().filter(|&&v| v).count();
    assert!(
        pixels > 64 && pixels * 5 < full && pixels * 10 > full,
        "cobertura fina {pixels}, unidad {full}"
    );
    if let Some(directory) = test_gpu::artifact_dir() {
        test_gpu::guardar_bmp(&directory.join("f6-poste-4x10x4.bmp"), &actual, 64, 64);
    }
}
