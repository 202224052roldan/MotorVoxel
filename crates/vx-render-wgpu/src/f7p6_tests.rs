//! Pruebas manuales de GPU de las luces dinámicas (F7-P6).
//!
//! Ejecutar explícitamente (no entran en cargo test --workspace):
//!
//!   $env:WGPU_BACKEND='vulkan'; $env:VOXEL_P6_ARTIFACTS='target/f7-p6/artifacts'
//!   cargo test -p vx-render-wgpu f7p6_tests -- --ignored --nocapture
//!
//! Usan el pipeline de producción (world_pipeline::create_lit_lights), el camino de
//! selección/updates de LightsRuntime y la grabación real (draw_world_with_lights).
//! Descubren errores de packing con índices altos y más de 8 luces.

use std::collections::HashMap;

use vx_core::tex::{foliage as tile, FACE_POS_X, FACE_POS_Y};
use vx_render::lights::{
    DynamicLight, LightId, LightKind, LightsConfig, SectionLightData, GLOBAL_LIGHTS_BYTES,
    MAX_GLOBAL_INPUT_LIGHTS, SECTION_UNIFORM_BYTES,
};
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{Camera, MeshVertex, SectionKey};
use wgpu::*;

use crate::lights::LightsRuntime;
use crate::origins::ORIGIN_USAGE_TEST;
use crate::world_pipeline;
use crate::{
    create_depth_view, draw_world_with_lights, test_gpu, upload_section_lit_gpu, BlockAtlas,
    DrawScene, GpuSection, Origins,
};

const WIDTH: u32 = 128;
const HEIGHT: u32 = 128;

struct Fixture {
    device: Device,
    queue: Queue,
    atlas: BlockAtlas,
    world: world_pipeline::WorldPipeline,
    camera_buf: Buffer,
    camera_bg: BindGroup,
    origins: Origins,
    sections: HashMap<SectionKey, GpuSection>,
    runtime: LightsRuntime,
}

type LitSectionInput = (SectionKey, Vec<LitVertex>, Vec<u32>);

impl Fixture {
    fn new(sections: &[LitSectionInput], config: LightsConfig) -> Self {
        let (device, queue) = test_gpu::device();
        let atlas = BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas");
        let map = vx_core::tex::TileMap::new();
        crate::foliage::upload(&queue, &atlas.texture, &map).expect("cutout");
        let world =
            world_pipeline::create_lit_lights(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
        let (camera_buf, camera_bg) =
            world_pipeline::camera_bind_group(&device, &world.camera_layout);
        let lights_layout = world.lights_layout.as_ref().expect("grupo 3");
        let runtime = LightsRuntime::new(&device, lights_layout, config).expect("runtime");
        let mut origins = Origins::new_with_binding(
            &device,
            &world.section_layout,
            ORIGIN_USAGE_TEST,
            SECTION_UNIFORM_BYTES as u64,
        );
        let mut map_sections = HashMap::new();
        let layout = world.pipeline.get_bind_group_layout(1);
        for (key, vertices, indices) in sections {
            upload_section_lit_gpu(
                &device,
                &queue,
                &mut origins,
                &mut map_sections,
                &layout,
                *key,
                vertices,
                indices,
            );
        }
        Self {
            device,
            queue,
            atlas,
            world,
            camera_buf,
            camera_bg,
            origins,
            sections: map_sections,
            runtime,
        }
    }

    /// Prepara cámara, set_lights acotado y selección/escritura de payloads.
    fn prepare(
        &mut self,
        camera: &Camera,
        lights: &[DynamicLight],
    ) -> Result<(), vx_render::RenderError> {
        let Self {
            queue,
            camera_buf,
            origins,
            sections,
            runtime,
            ..
        } = self;
        queue.write_buffer(camera_buf, 0, bytemuck::cast_slice(&[camera.view_proj]));
        runtime.set_lights(lights)?;
        runtime
            .prepare(queue, origins, sections, camera)
            .map(|_| ())
    }

    /// Render normal: prepara y dibuja.
    fn render(&mut self, camera: &Camera, lights: &[DynamicLight]) -> Vec<u8> {
        self.prepare(camera, lights).expect("preparar luces");
        self.draw(camera)
    }

    /// Dibuja el estado preparado (permite forzar un payload entre prepare y draw en
    /// pruebas de robustez del shader).
    fn draw(&mut self, camera: &Camera) -> Vec<u8> {
        let Self {
            device,
            queue,
            atlas,
            world,
            camera_bg,
            origins,
            sections,
            runtime,
            ..
        } = self;

        let color = device.create_texture(&TextureDescriptor {
            label: Some("p6-test-color"),
            size: Extent3d {
                width: WIDTH,
                height: HEIGHT,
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
        let depth = create_depth_view(device, WIDTH, HEIGHT);
        let row_bytes = WIDTH * 4;
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("p6-test-readback"),
            size: u64::from(row_bytes) * u64::from(HEIGHT),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("p6-test-frame"),
        });
        {
            let scene = DrawScene {
                pipeline: &world.pipeline,
                camera_bg,
                blocks_bg: &atlas.bind_group,
                origins_bg: origins.bind_group(),
                sections: crate::DrawSections::Flat(sections),
            };
            draw_world_with_lights(
                &mut encoder,
                &color_view,
                &depth,
                &scene,
                camera,
                None,
                runtime.bind_group(),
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
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(HEIGHT),
                },
            },
            Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        test_gpu::map_read(device, &readback)
    }

    fn slot(&self, key: SectionKey) -> u32 {
        self.origins.slot_of(key).expect("slot de la sección")
    }

    fn force_payload(&self, key: SectionKey, payload: &SectionLightData) {
        let slot = self.slot(key);
        assert!(
            self.origins
                .write_bytes(&self.queue, slot, 16, payload.bytes()),
            "payload forzado en el slot"
        );
    }

    fn payload_slot(&self, slot: u32) -> Vec<u8> {
        let buffer = self.origins.buffer();
        let offset = u64::from(slot) * 256;
        let mut bytes = vec![0u8; 256];
        // Copia solo el slot pedido.
        let readback = self.device.create_buffer(&BufferDescriptor {
            label: Some("p6-slot-readback"),
            size: 256,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("p6-slot-copy"),
            });
        encoder.copy_buffer_to_buffer(buffer, offset, &readback, 0, 256);
        self.queue.submit([encoder.finish()]);
        bytes.copy_from_slice(&test_gpu::map_read(&self.device, &readback));
        bytes
    }
}

fn lit_quad(normal: u8, sky: u8, block: u8, ao: u8) -> LitSectionInput {
    let (mesh, indices) = test_gpu::face_quad(normal);
    let light = VertexLight::new(sky, block, ao, 0).expect("luz de vértice");
    let vertices = mesh
        .into_iter()
        .map(|vertex| LitVertex::new(vertex, light))
        .collect();
    (SectionKey([0; 3]), vertices, indices)
}

fn light(
    value: u32,
    position: [f32; 3],
    radius: f32,
    color: [f32; 3],
    intensity: f32,
) -> DynamicLight {
    DynamicLight::new(
        LightId::new(value).expect("id"),
        LightKind::Stress,
        position,
        radius,
        color,
        intensity,
    )
    .expect("luz válida")
}

fn center(image: &[u8]) -> [u8; 4] {
    test_gpu::pixel(image, WIDTH, WIDTH / 2, HEIGHT / 2)
}

fn luma(pixel: [u8; 4]) -> f32 {
    let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(test_gpu::srgb_decode);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn center_luma(image: &[u8]) -> f32 {
    luma(center(image))
}

fn max_diff(a: &[u8], b: &[u8]) -> u8 {
    a.iter()
        .zip(b.iter())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0)
}

fn guardar(name: &str, image: &[u8]) {
    let Some(directory) = std::env::var_os("VOXEL_P6_ARTIFACTS").map(std::path::PathBuf::from)
    else {
        return;
    };
    if std::fs::create_dir_all(&directory).is_ok() {
        test_gpu::guardar_bmp(&directory.join(name), image, WIDTH, HEIGHT);
    }
}

#[test]
#[ignore = "requiere GPU: el shader de luces compila y con 0 luces reproduce P5"]
fn luces_a_cero_reproducen_p5_byte_a_byte() {
    let (key, vertices, indices) = lit_quad(FACE_POS_Y, 10, 8, 3);
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let p5 = crate::offscreen::render_lit(
        WIDTH,
        HEIGHT,
        key,
        &vertices,
        &indices,
        camera,
        &crate::texture_source::TextureSource::Classic,
    )
    .expect("render P5");
    let mut fixture = Fixture::new(&[(key, vertices, indices)], LightsConfig::default());
    let limits = fixture.device.limits();
    assert_eq!(
        SECTION_UNIFORM_BYTES as u64 % limits.min_uniform_buffer_offset_alignment.max(1) as u64,
        0,
        "160 B de binding no es múltiplo de la alineación del device"
    );
    assert_eq!(
        256u64 % limits.min_uniform_buffer_offset_alignment.max(1) as u64,
        0,
        "el stride de 256 B no respeta min_uniform_buffer_offset_alignment"
    );
    assert!(
        GLOBAL_LIGHTS_BYTES as u64 <= limits.max_uniform_buffer_binding_size,
        "el UBO global no cabe en max_uniform_buffer_binding_size"
    );
    assert!(
        SECTION_UNIFORM_BYTES as u64 <= limits.max_uniform_buffer_binding_size,
        "el binding de sección no cabe en max_uniform_buffer_binding_size"
    );
    let device = fixture.device.clone();
    let zero = test_gpu::sin_errores_de_validacion(&device, || fixture.render(&camera, &[]));
    guardar("p6-luces0-vs-p5.bmp", &zero);
    assert_eq!(zero.len(), p5.len());
    let diff = max_diff(&zero, &p5);
    assert!(
        diff <= 1,
        "con 0 luces la imagen debe ser P5; diferencia máxima {diff}"
    );
    // Y el píxel central del quad tiene la luz estática de P5 (no negro).
    assert!(
        center_luma(&zero) > 0.02,
        "la escena de control está oscura"
    );
}

#[test]
#[ignore = "requiere GPU: una luz enciende y moverla/retirarla cambia la imagen"]
fn una_luz_movida_y_retirada_cambia_la_superficie() {
    let (key, vertices, indices) = lit_quad(FACE_POS_Y, 0, 0, 3);
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let mut fixture = Fixture::new(&[(key, vertices, indices)], LightsConfig::default());
    let baseline = fixture.render(&camera, &[]);
    let left = fixture.render(
        &camera,
        &[light(10, [0.2, 1.5, 0.5], 2.0, [0.4, 0.7, 1.0], 3.0)],
    );
    let right = fixture.render(
        &camera,
        &[light(10, [0.8, 1.5, 0.5], 2.0, [1.0, 0.4, 0.2], 3.0)],
    );
    let removed = fixture.render(&camera, &[]);
    guardar("p6-luz-izquierda.bmp", &left);
    guardar("p6-luz-derecha.bmp", &right);
    guardar("p6-apagada.bmp", &removed);

    assert!(
        center_luma(&left) > center_luma(&baseline) + 0.01,
        "la luz no ilumina"
    );
    assert!(
        center_luma(&right) > center_luma(&baseline) + 0.01,
        "la luz derecha no ilumina"
    );
    let moved = max_diff(&left, &right);
    assert!(moved > 8, "mover la luz no cambia la superficie: {moved}");
    assert!(
        max_diff(&removed, &baseline) <= 1,
        "retirar la luz deja residuo: {}",
        max_diff(&removed, &baseline)
    );
    // El payload de la sección vuelve a count 0.
    let payload = fixture.payload_slot(0);
    assert_eq!(
        u32::from_le_bytes(payload[144..148].try_into().unwrap()),
        0,
        "el slot conserva índices tras apagar"
    );
}

#[test]
#[ignore = "requiere GPU: índice 63, 64 luces y payload real del slot"]
fn indice_63_y_64_luces_se_empaquetan_correctamente() {
    let (key, vertices, indices) = lit_quad(FACE_POS_Y, 0, 0, 3);
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let mut fixture = Fixture::new(
        &[(key, vertices, indices)],
        LightsConfig {
            per_section: 1,
            hysteresis: 0.2,
        },
    );
    let baseline = fixture.render(&camera, &[]);
    // 63 señuelos dentro del frustum y de la sección, pero débiles: no se seleccionan.
    // El id 64 queda en el índice 63 del UBO global (orden por id) y es la única luz.
    let mut lights = Vec::new();
    for value in 1..=63u32 {
        let x = 0.3 + (value % 7) as f32 * 0.1;
        let z = 0.3 + ((value / 7) % 7) as f32 * 0.1;
        lights.push(light(
            value,
            [x, 1.8 + (value % 3) as f32 * 0.05, z],
            0.25,
            [1.0, 1.0, 1.0],
            0.001,
        ));
    }
    lights.push(light(64, [0.5, 1.5, 0.5], 2.0, [1.0, 0.8, 0.2], 8.0));
    let image = fixture.render(&camera, &lights);
    guardar("p6-indice63.bmp", &image);
    assert!(
        center_luma(&image) > center_luma(&baseline) + 0.02,
        "la luz del índice 63 no ilumina"
    );

    let stats = fixture.runtime.stats();
    assert_eq!(stats.active, 64);
    assert_eq!(stats.section_refs, 1);
    let payload = fixture.payload_slot(0);
    assert_eq!(
        u32::from_le_bytes(payload[16..20].try_into().unwrap()),
        63,
        "el índice empaquetado en el slot debe ser 63"
    );
    assert_eq!(
        u32::from_le_bytes(payload[144..148].try_into().unwrap()),
        1,
        "el count deve ir en el offset 144 del slot"
    );
    assert_eq!(&payload[148..160], &[0u8; 12], "el relleno debe ser cero");

    let global = test_gpu::read_buffer(
        &fixture.device,
        &fixture.queue,
        fixture.runtime.buffer(),
        vx_render::lights::GLOBAL_LIGHTS_BYTES as u64,
    );
    assert_eq!(u32::from_le_bytes(global[0..4].try_into().unwrap()), 64);
    let entry = 16 + 63 * 32;
    assert_eq!(
        f32::from_ne_bytes(global[entry..entry + 4].try_into().unwrap()),
        0.5,
        "posición X de la luz 64"
    );
    assert_eq!(
        f32::from_ne_bytes(global[entry + 12..entry + 16].try_into().unwrap()),
        2.0,
        "radio de la luz 64"
    );
}

#[test]
#[ignore = "requiere GPU: N>8 y tier 32 seleccionan y dibujan varias luces"]
fn mas_de_ocho_luces_y_tier_32() {
    let (key, vertices, indices) = lit_quad(FACE_POS_Y, 0, 0, 3);
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let config = LightsConfig {
        per_section: 32,
        hysteresis: 0.2,
    };
    let mut fixture = Fixture::new(&[(key, vertices, indices)], config);
    let baseline = fixture.render(&camera, &[]);
    let one = fixture.render(
        &camera,
        &[light(10, [0.5, 1.5, 0.5], 2.0, [1.0, 0.8, 0.2], 2.0)],
    );
    let mut many = Vec::new();
    for value in 1..=12u32 {
        let angle = value as f32 * 0.7;
        let position = [
            0.5 + angle.cos() * 0.25,
            1.3 + 0.02 * value as f32,
            0.5 + angle.sin() * 0.25,
        ];
        many.push(light(
            100 + value,
            position,
            1.2,
            [0.3 + 0.05 * value as f32, 0.6, 1.0],
            1.0,
        ));
    }
    let image = fixture.render(&camera, &many);
    guardar("p6-doce-luces.bmp", &image);
    let stats = fixture.runtime.stats();
    assert_eq!(stats.active, 12);
    assert_eq!(stats.section_refs, 12);
    let payload = fixture.payload_slot(0);
    assert_eq!(
        u32::from_le_bytes(payload[144..148].try_into().unwrap()),
        12,
        "count de 12 índices"
    );
    assert!(
        center_luma(&image) > center_luma(&one) + 0.02,
        "más luces deben sumar: una {:.4}, doce {:.4}",
        center_luma(&one),
        center_luma(&image)
    );
    assert!(center_luma(&one) > center_luma(&baseline));
}

#[test]
#[ignore = "requiere GPU: planta cutout y F6 fino con luz dinámica"]
fn plantas_y_f6_con_luz_dinamica() {
    let key = SectionKey([0; 3]);
    let layer = tile::LAYER;
    let vertex_light = VertexLight::new(0, 0, 3, 0).expect("luz");
    let mut plant_vertices = Vec::new();
    let mut indices = Vec::new();
    for (normal, corners) in [
        (6u8, [[0u16, 0, 0], [1, 0, 1], [1, 1, 1], [0, 1, 0]]),
        (7u8, [[0u16, 0, 1], [1, 0, 0], [1, 1, 0], [0, 1, 1]]),
    ] {
        let base = plant_vertices.len() as u32;
        for corner in corners {
            plant_vertices.push(LitVertex::new(
                MeshVertex::new(corner, normal, layer),
                vertex_light,
            ));
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    let camera = test_gpu::camera_at([0.5, 1.5, 4.0], [0.5, 1.5, 0.5], [0.0, 1.0, 0.0]);
    let mut fixture = Fixture::new(
        &[(key, plant_vertices.clone(), indices.clone())],
        LightsConfig::default(),
    );
    let light_above = [light(10, [0.5, 2.0, 0.5], 3.0, [1.0, 0.8, 0.3], 3.0)];
    let dark = fixture.render(&camera, &[]);
    let lit = fixture.render(&camera, &light_above);
    guardar("p6-planta-luz.bmp", &lit);
    let visible = |image: &[u8]| {
        image
            .chunks_exact(4)
            .filter(|pixel| *pixel != &image[..4])
            .count()
    };
    assert!(visible(&lit) > 16, "la planta cutout no se dibuja");
    assert!(visible(&lit) <= visible(&dark), "el cutout no debe crecer");
    assert!(center_luma(&lit) >= center_luma(&dark));

    // F6: mismas posiciones en octavos con la marca fina y la misma luz.
    let mut fine = Vec::new();
    for vertex in &plant_vertices {
        let mut mesh = vertex.mesh();
        mesh.pos = mesh.pos.map(|value| value * 8);
        mesh.pos[0] |= vx_core::boxels::POSITION_FLAG;
        fine.push(LitVertex::new(mesh, vertex.light()));
    }
    let coarse_image = fixture.render(&camera, &light_above);
    let mut fine_fixture = Fixture::new(&[(key, fine, indices)], LightsConfig::default());
    let fine_image = fine_fixture.render(&camera, &light_above);
    let diff = max_diff(&coarse_image, &fine_image);
    assert!(diff <= 1, "F6 fino difiere del grueso: {diff}");
}

#[test]
#[ignore = "requiere GPU: sky/block estáticos y luz dinámica se suman"]
fn luz_estatica_y_dinamica_se_suman() {
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let (key, sky, sky_indices) = lit_quad(FACE_POS_Y, 15, 0, 3);
    let light_above = [light(10, [0.5, 1.5, 0.5], 2.0, [1.0, 0.8, 0.2], 2.0)];
    let mut fixture = Fixture::new(&[(key, sky, sky_indices)], LightsConfig::default());
    let static_only = fixture.render(&camera, &[]);
    let mixed = fixture.render(&camera, &light_above);
    guardar("p6-sky-mas-luz.bmp", &mixed);
    assert!(
        center_luma(&mixed) > center_luma(&static_only) + 0.02,
        "la luz no se suma al cielo"
    );

    let (key, block, block_indices) = lit_quad(FACE_POS_Y, 0, 15, 3);
    let mut block_fixture = Fixture::new(&[(key, block, block_indices)], LightsConfig::default());
    let block_only = block_fixture.render(&camera, &[]);
    let block_mixed = block_fixture.render(&camera, &light_above);
    assert!(
        center_luma(&block_mixed) > center_luma(&block_only) + 0.02,
        "la luz no se suma al canal block"
    );
    let pixel = center(&block_mixed);
    assert!(
        pixel[0] >= pixel[2],
        "el bloque debe conservar el tinte cálido"
    );
}

#[test]
#[ignore = "requiere GPU: luz en el centro exacto del quad, d²=0 sin NaN"]
fn luz_en_el_centro_no_produce_nan_por_d2_cero() {
    let (key, vertices, indices) = lit_quad(FACE_POS_Y, 0, 0, 3);
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let mut fixture = Fixture::new(&[(key, vertices, indices)], LightsConfig::default());
    let baseline = fixture.render(&camera, &[]);
    // Centro del quad = (0.5, 1.0, 0.5): el fragmento central tiene d²=0. El shader no
    // debe llamar a inverseSqrt en ese caso; si lo hiciera, 0*inf daría NaN.
    let image = fixture.render(
        &camera,
        &[light(10, [0.5, 1.0, 0.5], 2.0, [1.0, 0.9, 0.7], 4.0)],
    );
    guardar("p6-d2-cero.bmp", &image);
    let pixel = center(&image);
    assert!(
        luma(pixel) > luma(center(&baseline)) + 0.05,
        "la luz en d²=0 debe iluminar sin NaN: {pixel:?}"
    );
    assert_eq!(pixel[3], 255, "el píxel debe ser opaco");
}

#[test]
#[ignore = "requiere GPU: N·L usa la normal real de la cara, no una constante"]
fn n_dot_l_usa_la_normal_real_de_la_cara() {
    let (key, vertices, indices) = lit_quad(FACE_POS_X, 0, 0, 3);
    let (camera, _) = test_gpu::face_camera(FACE_POS_X);
    let mut fixture = Fixture::new(&[(key, vertices, indices)], LightsConfig::default());
    let front = fixture.render(
        &camera,
        &[light(10, [3.0, 0.5, 0.5], 2.5, [1.0, 0.8, 0.5], 3.0)],
    );
    let behind = fixture.render(
        &camera,
        &[light(10, [-1.0, 0.5, 0.5], 2.5, [1.0, 0.8, 0.5], 3.0)],
    );
    guardar("p6-normal-cara.bmp", &front);
    let front_luma = center_luma(&front);
    let behind_luma = center_luma(&behind);
    // Misma distancia y radio; delante N·L=1 (factor 1.0), detrás N·L=0 (factor 0.35).
    assert!(
        front_luma > behind_luma + 0.01,
        "la normal real no se usa: delante {front_luma:.4}, detrás {behind_luma:.4}"
    );
}

#[test]
#[ignore = "requiere GPU: crecimiento del buffer conserva las luces de las secciones vivas"]
fn luces_sobreviven_al_crecimiento_del_buffer_de_origenes() {
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let (key, vertices, indices) = lit_quad(FACE_POS_Y, 0, 0, 3);
    let lights = [light(10, [0.5, 1.5, 0.5], 2.0, [1.0, 0.8, 0.2], 2.0)];
    let mut fixture = Fixture::new(&[(key, vertices, indices)], LightsConfig::default());
    let before = fixture.render(&camera, &lights);
    assert!(center_luma(&before) > 0.05);
    let layout = fixture.world.pipeline.get_bind_group_layout(1);
    for index in 1..=crate::origins::ORIGIN_INITIAL_CAP {
        let dummy = SectionKey([10_000 + index as i32, 0, 0]);
        fixture
            .origins
            .alloc(&fixture.device, &fixture.queue, &layout, dummy);
    }
    let after = fixture.render(&camera, &lights);
    assert!(
        before == after,
        "el crecimiento perdió payloads de luz cacheados: luma {} -> {}",
        center_luma(&before),
        center_luma(&after)
    );
}

#[test]
#[ignore = "requiere GPU: tras crecer, los payloads se reescriben aunque la sección estuviera oculta"]
fn payloads_se_reescriben_tras_crecer_aunque_la_seccion_estuviera_oculta() {
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let (key, vertices, indices) = lit_quad(FACE_POS_Y, 0, 0, 3);
    let lights = [light(10, [0.5, 1.5, 0.5], 2.0, [1.0, 0.8, 0.2], 2.0)];
    let mut fixture = Fixture::new(&[(key, vertices, indices)], LightsConfig::default());
    let before = fixture.render(&camera, &lights);
    let layout = fixture.world.pipeline.get_bind_group_layout(1);
    for index in 1..=crate::origins::ORIGIN_INITIAL_CAP {
        let dummy = SectionKey([10_000 + index as i32, 0, 0]);
        fixture
            .origins
            .alloc(&fixture.device, &fixture.queue, &layout, dummy);
    }
    // Frame con la sección fuera del frustum: el crecimiento se detecta sin escribir
    // payloads visibles; la caché debe quedar invalidada igualmente.
    let hidden_camera = test_gpu::camera_at(
        [1000.0, 1000.0, 1000.0],
        [1001.0, 1000.0, 1000.0],
        [0.0, 1.0, 0.0],
    );
    fixture
        .prepare(&hidden_camera, &lights)
        .expect("prepare oculto");
    assert_eq!(fixture.runtime.stats().sections_visible, 0);
    let after = fixture.render(&camera, &lights);
    assert!(
        before == after,
        "el payload no se reescribió al volver a ser visible: luma {} -> {}",
        center_luma(&before),
        center_luma(&after)
    );
}

#[test]
#[ignore = "requiere GPU: slot liberado/reutilizado no hereda payload; escribe count 0"]
fn slot_reutilizado_no_hereda_payload_de_la_seccion_anterior() {
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let (key, vertices, indices) = lit_quad(FACE_POS_Y, 0, 0, 3);
    let lights = [light(10, [0.5, 1.5, 0.5], 2.0, [1.0, 0.8, 0.2], 2.0)];
    let mut fixture = Fixture::new(
        &[(key, vertices.clone(), indices.clone())],
        LightsConfig::default(),
    );
    let lit = fixture.render(&camera, &lights);
    let slot = fixture.slot(key);
    assert_eq!(
        u32::from_le_bytes(fixture.payload_slot(slot)[144..148].try_into().unwrap()),
        1
    );

    fixture.sections.clear();
    fixture.origins.free(key);
    fixture.runtime.forget_section(key);
    let layout = fixture.world.pipeline.get_bind_group_layout(1);
    upload_section_lit_gpu(
        &fixture.device,
        &fixture.queue,
        &mut fixture.origins,
        &mut fixture.sections,
        &layout,
        key,
        &vertices,
        &indices,
    );
    assert_eq!(
        fixture.slot(key),
        slot,
        "el slot liberado debe reutilizarse"
    );
    let off = fixture.render(&camera, &[]);
    assert_eq!(
        u32::from_le_bytes(fixture.payload_slot(slot)[144..148].try_into().unwrap()),
        0,
        "un slot reutilizado debe empezar con count 0"
    );
    assert!(
        center_luma(&off) < center_luma(&lit),
        "el payload viejo no puede seguir iluminando"
    );
    let relit = fixture.render(&camera, &lights);
    assert_eq!(
        u32::from_le_bytes(fixture.payload_slot(slot)[144..148].try_into().unwrap()),
        1
    );
    assert!(center_luma(&relit) > center_luma(&off) + 0.05);
}

#[test]
#[ignore = "requiere GPU: tier 32 lee de verdad el slot 31 de la lista local"]
fn tier32_lee_el_slot31_de_la_lista_local() {
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let (key, vertices, indices) = lit_quad(FACE_POS_Y, 0, 0, 3);
    // 31 luces fuertes dentro de la sección y del frustum, pero con radio mínimo y
    // lejos del píxel: ocupan los slots 0..30 y no contribuyen a la imagen.
    let mut lights = Vec::new();
    for index in 0..31u32 {
        let x = 0.5 + (index % 3) as f32 * 0.1;
        let z = 0.5 + ((index / 3) % 3) as f32 * 0.1;
        lights.push(light(
            300 + index,
            [x, 20.0 + (index % 5) as f32 * 0.1, z],
            0.25,
            [1.0, 1.0, 1.0],
            16.0,
        ));
    }
    // La débil visible queda última por puntuación e id; con tier 32 ocupa el slot 31.
    lights.push(light(999, [0.5, 1.5, 0.5], 2.0, [1.0, 1.0, 1.0], 1.0));
    let mut only31 = Fixture::new(
        &[(key, vertices.clone(), indices.clone())],
        LightsConfig {
            per_section: 31,
            hysteresis: 0.2,
        },
    );
    let baseline = only31.render(&camera, &[]);
    let image31 = only31.render(&camera, &lights);
    let slot = only31.slot(key);
    let payload31 = only31.payload_slot(slot);
    assert_eq!(
        u32::from_le_bytes(payload31[144..148].try_into().unwrap()),
        31,
        "el tier 31 debe llenar 31 slots"
    );
    assert_eq!(
        max_diff(&image31, &baseline),
        0,
        "las 31 luces fuertes no deben alterar el píxel"
    );

    let mut both = Fixture::new(
        &[(key, vertices, indices)],
        LightsConfig {
            per_section: 32,
            hysteresis: 0.2,
        },
    );
    let _ = both.render(&camera, &[]);
    let image32 = both.render(&camera, &lights);
    let payload32 = both.payload_slot(both.slot(key));
    assert_eq!(
        u32::from_le_bytes(payload32[144..148].try_into().unwrap()),
        32,
        "el tier 32 debe llenar 32 slots"
    );
    assert_eq!(
        u32::from_le_bytes(payload32[16 + 31 * 4..20 + 31 * 4].try_into().unwrap()),
        31,
        "la luz débil debe ser el índice 31 de la lista local"
    );
    assert!(
        center_luma(&image32) > center_luma(&image31) + 0.05,
        "el shader no está leyendo el slot 31: {:.4} vs {:.4}",
        center_luma(&image31),
        center_luma(&image32)
    );
}

#[test]
#[ignore = "requiere GPU: un índice obsoleto se ignora, no se convierte en otra luz"]
fn indice_obsoleto_no_se_convierte_en_otra_luz() {
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let (key, vertices, indices) = lit_quad(FACE_POS_Y, 0, 0, 3);
    let mut fixture = Fixture::new(&[(key, vertices, indices)], LightsConfig::default());
    let baseline = fixture.render(&camera, &[]);
    let lights = [light(10, [0.5, 1.5, 0.5], 2.0, [1.0, 0.8, 0.2], 2.0)];
    fixture.prepare(&camera, &lights).expect("prepare");

    // Índice 1 con count global 1: apunta fuera del prefijo activo del UBO. El shader
    // debe ignorarlo, no leer la entrada 1 (retirada) ni convertir 63 en otra luz.
    fixture.force_payload(key, &SectionLightData::new(&[1]).expect("payload"));
    let stale = fixture.draw(&camera);
    assert!(
        max_diff(&stale, &baseline) <= 1,
        "índice 1 obsoleto iluminó"
    );
    fixture.force_payload(key, &SectionLightData::new(&[63]).expect("payload"));
    let stale63 = fixture.draw(&camera);
    assert!(
        max_diff(&stale63, &baseline) <= 1,
        "índice 63 obsoleto iluminó"
    );
    // Control: el índice válido 0 sí ilumina.
    fixture.force_payload(key, &SectionLightData::new(&[0]).expect("payload"));
    let valid = fixture.draw(&camera);
    assert!(center_luma(&valid) > center_luma(&baseline) + 0.05);
}

#[test]
#[ignore = "requiere GPU: set_lights rechaza saturación antes de copiar y conserva estado"]
fn set_lights_rechaza_saturacion_y_conserva_la_lista_anterior() {
    let (camera, _) = test_gpu::face_camera(FACE_POS_Y);
    let (key, vertices, indices) = lit_quad(FACE_POS_Y, 0, 0, 3);
    let mut fixture = Fixture::new(&[(key, vertices, indices)], LightsConfig::default());
    let lights = [light(10, [0.5, 1.5, 0.5], 2.0, [1.0, 0.8, 0.2], 2.0)];
    let before = fixture.render(&camera, &lights);
    assert!(fixture.runtime.pending_len() <= MAX_GLOBAL_INPUT_LIGHTS);

    let huge: Vec<DynamicLight> = (0..MAX_GLOBAL_INPUT_LIGHTS + 16)
        .map(|index| {
            light(
                5000 + index as u32,
                [0.5, 1.5, 0.5],
                2.0,
                [1.0, 1.0, 1.0],
                1.0,
            )
        })
        .collect();
    let error = fixture.runtime.set_lights(&huge);
    assert!(error.is_err(), "un slice sobre el tope debe rechazarse");
    assert_eq!(
        fixture.runtime.pending_len(),
        1,
        "el rechazo debe conservar la lista anterior"
    );
    assert!(
        fixture.runtime.pending_capacity() <= MAX_GLOBAL_INPUT_LIGHTS,
        "la capacidad retenida debe quedar acotada: {}",
        fixture.runtime.pending_capacity()
    );
    let after = fixture.draw(&camera);
    assert!(
        max_diff(&after, &before) <= 1,
        "el estado previo no se conserva"
    );
    // La ruta normal sigue funcionando tras el rechazo.
    fixture.prepare(&camera, &[]).expect("lista normal");
    assert_eq!(fixture.runtime.pending_len(), 0);
}
