//! Prueba manual de GPU de F4-P10: la contabilidad de memoria coincide con los buffers reales.
//!
//! Se usa el alta de producción (`upload_section_tracked` / `remove_section_tracked`) y el
//! pase real (`draw_world`) sobre un dispositivo sin ventana, y se contrasta el acumulado
//! O(1) con la suma bruta de los tamaños de buffer de las secciones vivas:
//!
//! * altas, reemplazos (más y menos geometría), sección vacía y baja;
//! * residente = todas las secciones con geometría (aunque el culling no las dibuje);
//! * visible = solo las secciones dibujadas en el pase, con sus bytes reales.
//!
//! Ejecutar (por backend, en serie):
//!
//!   $env:WGPU_BACKEND = 'vulkan'
//!   cargo test -p vx-render-wgpu p10_tests -- --ignored --nocapture --test-threads=1

use crate::frustum::TerrainSections;
use crate::origins::{Origins, ORIGIN_USAGE_TEST};
use crate::resident::{ResidentGeometry, SectionBytes};
use crate::texture::BlockAtlas;
use crate::{
    draw_world, remove_section_tracked, test_gpu, upload_section_tracked, world_pipeline,
    DrawScene, DrawSections, GpuSection,
};
use vx_core::tex::FACE_POS_Z;
use vx_render::{MeshVertex, Plane, SectionKey};
use wgpu::*;

/// Lado del target de la prueba: 64 px x 4 B = 256 B de fila (no se lee, solo se dibuja).
const TARGET: u32 = 64;

/// Quad unidad en z = 1, con la normal +Z y la capa 0.
fn quad(dx: u16) -> (Vec<MeshVertex>, Vec<u32>) {
    let corners = [[dx, 0, 1], [dx, 1, 1], [dx + 1, 1, 1], [dx + 1, 0, 1]];
    let vertices = corners
        .iter()
        .map(|corner| MeshVertex::new(*corner, FACE_POS_Z, 0))
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// Geometría de varios quads separados, como una sección re-mesheada más grande.
fn quads(count: u16) -> (Vec<MeshVertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for step in 0..count {
        let (mut v, i) = quad(step * 2);
        let base = vertices.len() as u32;
        let mut mapped: Vec<u32> = i.iter().map(|index| index + base).collect();
        indices.append(&mut mapped);
        vertices.append(&mut v);
    }
    (vertices, indices)
}

/// Suma bruta de los buffers de las secciones vivas: el oráculo del acumulado.
fn brute_force(sections: &TerrainSections<GpuSection>) -> SectionBytes {
    let mut total = SectionBytes::default();
    for (_, section) in sections.iter() {
        let bytes = section.byte_sizes();
        total.vb += bytes.vb;
        total.ib += bytes.ib;
    }
    total
}

fn assert_coherente(resident: &ResidentGeometry, sections: &TerrainSections<GpuSection>) {
    let esperado = brute_force(sections);
    assert_eq!(
        (resident.vb(), resident.ib()),
        (esperado.vb, esperado.ib),
        "el acumulado O(1) debe igualar la suma bruta de los buffers"
    );
}

fn terrain_draws(sections: &TerrainSections<GpuSection>) -> Vec<(SectionKey, u32)> {
    let open = Plane {
        n: [0.0; 3],
        d: 1.0,
    };
    sections
        .collect(&[open; 6], [0.0; 3])
        .0
        .into_iter()
        .map(|(_, key, section)| (key, section.index_count))
        .collect()
}

#[test]
#[ignore = "requiere GPU; WGPU_BACKEND=vulkan cargo test -p vx-render-wgpu -- --ignored --nocapture"]
fn la_contabilidad_residente_coincide_con_los_buffers_y_el_visible_es_el_dibujado() {
    let (device, queue) = test_gpu::device();
    let atlas = BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas de bloques");
    let world = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
    let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);
    let layout = world.pipeline.get_bind_group_layout(1);

    let mut sections = TerrainSections::default();
    let mut resident = ResidentGeometry::default();
    let (un_quad_v, un_quad_i) = quads(1);
    let (tres_quads_v, tres_quads_i) = quads(3);

    // Alta de una sección de un quad: 4 vértices * 8 B = 32 B y 6 índices * 4 B = 24 B.
    let cerca = SectionKey([0, 0, 0]);
    upload_section_tracked(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &mut resident,
        &layout,
        cerca,
        &un_quad_v,
        &un_quad_i,
    );
    assert_eq!((resident.vb(), resident.ib()), (32, 24));
    assert_coherente(&resident, &sections);
    assert_eq!(terrain_draws(&sections), [(cerca, 6)], "alta visible");

    // Alta de una sección más grande y lejana.
    let lejos = SectionKey([100, 0, 0]);
    upload_section_tracked(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &mut resident,
        &layout,
        lejos,
        &tres_quads_v,
        &tres_quads_i,
    );
    assert_eq!((resident.vb(), resident.ib()), (32 + 96, 24 + 72));
    assert_coherente(&resident, &sections);

    // Reemplazo de la de un quad por otra con dos quads (re-mesh con más geometría).
    let (dos_quads_v, dos_quads_i) = quads(2);
    upload_section_tracked(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &mut resident,
        &layout,
        cerca,
        &dos_quads_v,
        &dos_quads_i,
    );
    assert_eq!((resident.vb(), resident.ib()), (64 + 96, 48 + 72));
    assert_coherente(&resident, &sections);

    // Reemplazo no vacío por menos geometría: descuenta la capacidad anterior.
    upload_section_tracked(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &mut resident,
        &layout,
        cerca,
        &un_quad_v,
        &un_quad_i,
    );
    assert_eq!((resident.vb(), resident.ib()), (32 + 96, 24 + 72));
    assert_coherente(&resident, &sections);

    // Reemplazo por una sección vacía: desaparece del mapa y no cuenta.
    upload_section_tracked(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &mut resident,
        &layout,
        lejos,
        &[],
        &[],
    );
    assert_eq!((resident.vb(), resident.ib()), (32, 24));
    assert!(sections.get(&lejos).is_none());
    assert_coherente(&resident, &sections);
    assert_eq!(
        terrain_draws(&sections),
        [(cerca, 6)],
        "la malla vacía sale del recorrido"
    );

    // Baja explícita de la sección que quedaba.
    remove_section_tracked(&mut origins, &mut sections, &mut resident, cerca);
    assert_eq!((resident.vb(), resident.ib()), (0, 0));
    assert!(sections.is_empty());
    assert!(terrain_draws(&sections).is_empty(), "baja visible");

    // Baja de una sección ausente: no rompe ni descuadra la contabilidad.
    remove_section_tracked(&mut origins, &mut sections, &mut resident, lejos);
    assert_eq!(resident.total(), 0);

    // Pase real: una sección a la vista (cerca) y otra fuera del frustum (lejos). El
    // residente suma las dos; el visible solo cuenta la dibujada.
    let (un_quad_v, un_quad_i) = quads(1);
    let (tres_quads_v, tres_quads_i) = quads(3);
    upload_section_tracked(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &mut resident,
        &layout,
        cerca,
        &un_quad_v,
        &un_quad_i,
    );
    upload_section_tracked(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &mut resident,
        &layout,
        lejos,
        &tres_quads_v,
        &tres_quads_i,
    );
    assert_eq!((resident.vb(), resident.ib()), (32 + 96, 24 + 72));

    let (camera, _) = test_gpu::face_camera(FACE_POS_Z);
    let color = device.create_texture(&TextureDescriptor {
        label: Some("p10-color"),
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
    let depth = crate::create_depth_view(&device, TARGET, TARGET);
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group(&device, &world.camera_layout);
    queue.write_buffer(&camera_buf, 0, bytemuck::cast_slice(&[camera.view_proj]));
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("p10-frame"),
    });
    let counts = {
        let scene = DrawScene {
            pipeline: &world.pipeline,
            camera_bg: &camera_bg,
            blocks_bg: &atlas.bind_group,
            origins_bg: origins.bind_group(),
            sections: DrawSections::Regions(&sections),
        };
        draw_world(&mut encoder, &color_view, &depth, &scene, &camera, None)
    };
    queue.submit([encoder.finish()]);

    assert_eq!(counts.draws_visible, 1, "solo la sección cercana se dibuja");
    assert_eq!(counts.tris, 2, "un quad = 2 triángulos");
    assert_eq!(counts.vb_bytes_visible, 32, "bytes visibles del VB real");
    assert_eq!(counts.ib_bytes_visible, 24, "bytes visibles del IB real");
    assert_eq!(
        (resident.vb(), resident.ib()),
        (128, 96),
        "el residente incluye la sección culled"
    );
    assert!(
        counts.vb_bytes_visible < resident.vb(),
        "los visibles son un subconjunto estricto cuando hay culling"
    );
    assert_coherente(&resident, &sections);

    println!(
        "[p10] residente VB {} B / IB {} B · visible VB {} B / IB {} B · draws {} · tris {}",
        resident.vb(),
        resident.ib(),
        counts.vb_bytes_visible,
        counts.ib_bytes_visible,
        counts.draws_visible,
        counts.tris
    );
}
