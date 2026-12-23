//! RN‑5 con luces dinámicas: el dibujo por lotes debe dar la misma imagen que el directo.
//!
//! Requiere una GPU con origen de instancia en el dibujo indirecto, por eso está ignorada en
//! `cargo test --workspace`. Usa la grabación del pase de mundo y las subidas de producción.

use vx_render::atmosphere::{AtmosphereConfig, DEFAULT_QUALITY_WHITE_POINT, QUALITY_ALL};
use vx_render::horizon::Depth;
use vx_render::lights::{DynamicLight, LightId, LightKind, LightsConfig, SECTION_UNIFORM_BYTES};
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::occlusion::OcclusionVolume;
use vx_render::{MeshVertex, SectionKey};
use wgpu::*;

use crate::atmosphere::AtmosphereRuntime;
use crate::frustum::TerrainSections;
use crate::lights::LightsRuntime;
use crate::origins::{Origins, ORIGIN_USAGE};
use crate::resident::ResidentGeometry;
use crate::terrain_batch::{BatchPass, TerrainBatch};
use crate::{test_gpu, world_pipeline, DrawScene, DrawSections, GpuSection};

const SIDE: u32 = 512;
const GRID: i32 = 5;
const FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;

/// Suelo y dos paredes, con luz de cielo y de bloque distintas para cubrir ambos términos.
fn mesh() -> (Vec<LitVertex>, Vec<u32>) {
    let quads: [([[u16; 3]; 4], u8, u8, u8); 3] = [
        ([[0, 0, 0], [32, 0, 0], [32, 0, 32], [0, 0, 32]], 2, 15, 0),
        ([[0, 0, 8], [32, 0, 8], [32, 9, 8], [0, 9, 8]], 4, 7, 3),
        ([[12, 0, 0], [12, 0, 32], [12, 6, 32], [12, 6, 0]], 0, 3, 11),
    ];
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    for (corners, normal, sky, block) in quads {
        let light = VertexLight::new(sky, block, 3, 0).expect("luz de fixture");
        let base = vertices.len() as u32;
        vertices.extend(
            corners.map(|corner| LitVertex::new(MeshVertex::new(corner, normal, 0), light)),
        );
        indices.extend([0, 1, 2, 0, 2, 3].map(|index| index + base));
    }
    (vertices, indices)
}

fn torch(id: u32, position: [f32; 3]) -> DynamicLight {
    DynamicLight::new(
        LightId::new(id).expect("id"),
        LightKind::Stress,
        position,
        14.0,
        [1.0, 0.72, 0.42],
        1.0,
    )
    .expect("luz de fixture")
}

fn compare_batched_and_direct(occlusion: bool) {
    let (device, queue) = test_gpu::device_with(Features::INDIRECT_FIRST_INSTANCE);
    let atlas = crate::texture::BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas");
    let depth_mode = Depth::Standard;
    let world = world_pipeline::create_for_horizon(
        &device,
        FORMAT,
        &atlas.layout,
        true,
        true,
        occlusion,
        depth_mode,
    );
    let mut batch = TerrainBatch::new(world_pipeline::create_rn5_pipeline(
        &device,
        FORMAT,
        &atlas.layout,
        &world,
        depth_mode,
    ));
    let atmosphere = AtmosphereRuntime::new(
        &device,
        AtmosphereConfig::for_stream_radius(6)
            .expect("radio")
            .with_quality(QUALITY_ALL)
            .expect("calidad")
            .with_quality_white_point(DEFAULT_QUALITY_WHITE_POINT)
            .expect("punto blanco"),
    )
    .expect("atmósfera");
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group_atmosphere_quality(
        &device,
        &world.camera_layout,
        atmosphere.params(),
        atmosphere.frame(),
        atmosphere.quality(),
        atmosphere.emissive(),
    );
    let lights_layout = world.lights_layout.as_ref().expect("grupo de luces");
    let mut lights = if occlusion {
        let mut runtime =
            LightsRuntime::new_with_occlusion(&device, lights_layout, LightsConfig::default())
                .expect("luces con oclusión");
        runtime
            .upload_occlusion_full(&queue, &OcclusionVolume::new([0, 0, 0]))
            .expect("volumen");
        runtime
    } else {
        LightsRuntime::new(&device, lights_layout, LightsConfig::default()).expect("luces")
    };
    let mut origins = Origins::new_with_binding(
        &device,
        &world.section_layout,
        ORIGIN_USAGE | BufferUsages::VERTEX,
        SECTION_UNIFORM_BYTES as u64,
    );

    let (vertices, indices) = mesh();
    let mut sections = TerrainSections::<GpuSection>::default();
    let mut resident = ResidentGeometry::default();
    let mut upload = |key: [i32; 3], scale: f32| {
        crate::upload_section_lit_scaled_tracked(
            &device,
            &queue,
            &mut origins,
            &mut sections,
            &mut resident,
            &world.section_layout,
            SectionKey(key),
            &vertices,
            &indices,
            scale,
            Some(&mut batch),
            false,
        );
    };
    for x in 0..GRID {
        for z in 0..GRID {
            upload([x, 0, z], 1.0);
        }
    }
    // Una malla ×2 al fondo: nunca entra en lotes y obliga a alternar pipelines.
    upload([0, 0, -2], 2.0);
    let detail = (GRID * GRID) as usize;

    let middle = GRID as f32 * 16.0;
    let camera = test_gpu::camera_ortografica(
        [middle, 70.0, middle + 60.0],
        [middle, 0.0, middle],
        [0.0, 1.0, 0.0],
        96.0,
    );
    queue.write_buffer(&camera_buf, 0, bytemuck::cast_slice(&[camera.view_proj]));
    atmosphere.write_frame(&queue, camera, (SIDE, SIDE), 1.5);

    let near = torch(1, [middle, 5.0, middle + 6.0]);
    let moved = torch(1, [middle + 40.0, 5.0, middle + 6.0]);
    let far = torch(2, [20.0, 4.0, 20.0]);
    let scenes: [(&str, &[DynamicLight]); 5] = [
        ("sin luces", &[]),
        ("antorcha", &[near]),
        ("antorcha movida", &[moved]),
        ("dos luces", &[moved, far]),
        ("apagadas", &[]),
    ];
    let mut images = Vec::new();
    for (name, scene_lights) in scenes {
        lights.set_lights(scene_lights).expect("luces válidas");
        lights
            .prepare(&queue, &origins, &sections, &camera)
            .expect("selección");
        let lit = lights.lit_slots().len();
        assert_eq!(lit == 0, scene_lights.is_empty(), "{name}");
        assert!(lit < detail, "{name}: queda alguna sección para el lote");

        let mut draw = |with_batch: bool| {
            let color = device.create_texture(&TextureDescriptor {
                label: Some("rn5-lights-color"),
                size: Extent3d {
                    width: SIDE,
                    height: SIDE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let readback = device.create_buffer(&BufferDescriptor {
                label: Some("rn5-lights-readback"),
                size: u64::from(SIDE * SIDE * 4),
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
            let counts = crate::draw_world_timed(
                &mut encoder,
                &color.create_view(&TextureViewDescriptor::default()),
                &crate::create_depth_view(&device, SIDE, SIDE),
                &DrawScene {
                    pipeline: &world.pipeline,
                    camera_bg: &camera_bg,
                    blocks_bg: &atlas.bind_group,
                    origins_bg: origins.bind_group(),
                    sections: DrawSections::Regions(&sections),
                },
                &camera,
                None,
                None,
                world.sky_pipeline.as_ref(),
                Some(lights.bind_group()),
                None,
                None,
                None,
                None,
                None,
                with_batch.then(|| BatchPass {
                    runtime: &mut batch,
                    device: &device,
                    queue: &queue,
                    origins: origins.buffer(),
                    lit_slots: lights.lit_slots(),
                }),
                None,
                None,
            );
            encoder.copy_texture_to_buffer(
                color.as_image_copy(),
                TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(SIDE * 4),
                        rows_per_image: Some(SIDE),
                    },
                },
                color.size(),
            );
            queue.submit([encoder.finish()]);
            (counts, test_gpu::map_read(&device, &readback))
        };
        let (direct_counts, direct) = test_gpu::sin_errores_de_validacion(&device, || draw(false));
        let (batch_counts, batched) = test_gpu::sin_errores_de_validacion(&device, || draw(true));

        assert_eq!(batch.batched_sections(), detail - lit, "{name}");
        assert_eq!(
            direct_counts.terrain_sections_drawn, batch_counts.terrain_sections_drawn,
            "{name}: ninguna sección se pierde ni se repite"
        );
        assert_eq!(direct_counts.tris, batch_counts.tris, "{name}");
        let different = direct
            .chunks_exact(4)
            .zip(batched.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count();
        println!("[rn5-luces] {name}: {lit} secciones con luz, {different} píxeles distintos");
        assert_eq!(different, 0, "{name}: la imagen cambia al usar lotes");
        images.push(batched);
    }
    // La prueba no sirve si las luces no se ven o si dejan rastro al apagarse.
    assert_ne!(images[0], images[1], "la antorcha se ve");
    assert_ne!(images[1], images[2], "la antorcha se mueve");
    assert_eq!(images[0], images[4], "apagar las luces restaura la imagen");
}

#[test]
#[ignore = "requiere GPU con INDIRECT_FIRST_INSTANCE"]
fn lotes_y_dibujo_directo_dan_la_misma_imagen_con_luces() {
    compare_batched_and_direct(false);
}

#[test]
#[ignore = "requiere GPU con INDIRECT_FIRST_INSTANCE"]
fn lotes_y_dibujo_directo_dan_la_misma_imagen_con_oclusion_de_luces() {
    compare_batched_and_direct(true);
}
