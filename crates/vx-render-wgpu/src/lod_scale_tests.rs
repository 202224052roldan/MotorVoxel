//! Regresión GPU opt-in de PR 2 (LOD): escala por sección (`origin.w`) y niebla vertical.
//!
//! Requiere un adaptador gráfico; se ejecuta a mano (Vulkan y GL 4.3):
//!
//!   cargo test -p vx-render-wgpu --lib -- --ignored lod_scale --test-threads=1
//!
//! Comprueba:
//! 1. Con `w = 1.0`, la imagen es byte a byte idéntica a la ruta actual (en `world_lit`,
//!    atmósfera base, atmósfera con luces y rutas de calidad, con vértices gruesos y finos F6).
//! 2. Con `w = 2.0`, una malla 16×16 cubre el doble por eje en pantalla (~4× píxeles) y
//!    coincide byte a byte con la malla equivalente 32×32 a escala 1.0 (posición y UV de mundo).
//! 3. Con `w > 1.0`, la niebla vertical (F13-P8c) no actúa en ninguna ruta con atmósfera,
//!    mientras que la niebla horizontal sigue fundiendo el horizonte con el cielo.
//! 4. Al crecer `Origins` por encima de 512 slots, cada sección viva conserva su `origin.w`.

use vx_core::boxels::POSITION_FLAG;
use vx_core::tex::FACE_POS_Y;
use vx_render::atmosphere::{
    AtmosphereConfig, DEFAULT_QUALITY_WHITE_POINT, QUALITY_ALL, QUALITY_FOG_HEIGHT,
};
use vx_render::lights::LightsConfig;
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{Camera, MeshVertex, SectionKey};

use crate::offscreen::{
    render_lit, render_lit_atmosphere, render_lit_atmosphere_scaled, render_lit_scaled,
    render_lit_scene_with_lights_atmosphere, render_lit_scene_with_lights_atmosphere_scaled,
    LitSection, ScaledLitSection,
};
use crate::origins::{Origins, ORIGIN_STRIDE, ORIGIN_USAGE_TEST};
use crate::texture::BlockAtlas;
use crate::{test_gpu, texture_source::TextureSource, world_pipeline};

const WIDTH: u32 = 64;
const HEIGHT: u32 = 64;
const VERTICAL_CUT: f32 = 96.0;

/// Quad horizontal `+Y` en `[0..side] × [0..side]` a altura `y = 0` con luz de cielo plena.
fn floor_quad(side: u16) -> (Vec<LitVertex>, Vec<u32>) {
    let light = VertexLight::new(15, 0, 3, 0).expect("luz válida");
    let corners = [[0u16, 0, 0], [side, 0, 0], [side, 0, side], [0, 0, side]];
    let vertices = corners
        .into_iter()
        .map(|pos| LitVertex::new(MeshVertex::new(pos, FACE_POS_Y, 0), light))
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// Malla mixta con un quad grueso y una pieza fina F6 (`POSITION_FLAG`) para validar ambas
/// ramas de `select(scale, 0.125 * scale, fine)`.
fn mixed_coarse_and_fine() -> (Vec<LitVertex>, Vec<u32>) {
    let (mut vertices, mut indices) = floor_quad(16);
    let light = VertexLight::new(12, 6, 2, 0).expect("luz válida");
    let base = vertices.len() as u32;
    let fine_corners = [
        [32u16 | POSITION_FLAG, 8, 32],
        [96u16 | POSITION_FLAG, 8, 32],
        [96u16 | POSITION_FLAG, 8, 96],
        [32u16 | POSITION_FLAG, 8, 96],
    ];
    for pos in fine_corners {
        vertices.push(LitVertex::new(MeshVertex::new(pos, FACE_POS_Y, 1), light));
    }
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    (vertices, indices)
}

fn max_delta(a: &[u8], b: &[u8]) -> u8 {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .map(|(left, right)| {
            (0..3)
                .map(|index| left[index].abs_diff(right[index]))
                .max()
                .unwrap_or(0)
        })
        .max()
        .unwrap_or(0)
}

fn count_diff_pixels(a: &[u8], b: &[u8]) -> usize {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(left, right)| left[0..3] != right[0..3])
        .count()
}

fn top_camera(center: [f32; 2], y: f32, half_extent: f32) -> Camera {
    test_gpu::camera_ortografica(
        [center[0], y, center[1]],
        [center[0], 0.0, center[1]],
        [0.0, 0.0, 1.0],
        half_extent,
    )
}

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored"]
fn lod_scale_uno_es_byte_a_byte_igual_a_la_ruta_actual() {
    let (vertices, indices) = mixed_coarse_and_fine();
    let key = SectionKey([0, 0, 0]);
    let camera = top_camera([8.0, 8.0], 20.0, 12.0);
    let source = TextureSource::Classic;

    // 1. Ruta lit sin atmósfera (`world_lit.wgsl`).
    let a =
        render_lit(WIDTH, HEIGHT, key, &vertices, &indices, camera, &source).expect("render_lit");
    let b = render_lit_scaled(
        WIDTH, HEIGHT, key, &vertices, &indices, 1.0, camera, &source,
    )
    .expect("render_lit_scaled");
    assert_eq!(a, b, "world_lit con w=1 debe ser byte a byte idéntico");

    // 2. Ruta lit + atmósfera sin luces (`world_lit_atmosphere_body.wgsl`) y calidad.
    let base_atmo = AtmosphereConfig::for_stream_radius(6)
        .expect("radio")
        .with_fog_margin(32.0)
        .expect("margen");
    let quality_atmo = base_atmo
        .with_quality(QUALITY_ALL)
        .expect("calidad")
        .with_quality_white_point(DEFAULT_QUALITY_WHITE_POINT)
        .expect("punto blanco");
    for (label, atmo) in [("base", base_atmo), ("quality", quality_atmo)] {
        let a = render_lit_atmosphere(
            WIDTH, HEIGHT, key, &vertices, &indices, camera, &source, atmo,
        )
        .expect("render_lit_atmosphere");
        let b = render_lit_atmosphere_scaled(
            WIDTH, HEIGHT, key, &vertices, &indices, 1.0, camera, &source, atmo,
        )
        .expect("render_lit_atmosphere_scaled");
        assert_eq!(a, b, "atmósfera ({label}) con w=1 debe ser idéntica");

        // 3. Ruta lit + luces + atmósfera (base y calidad).
        let plain = [LitSection {
            key,
            vertices: &vertices,
            indices: &indices,
        }];
        let scaled = [ScaledLitSection {
            key,
            vertices: &vertices,
            indices: &indices,
            scale: 1.0,
        }];
        let c = render_lit_scene_with_lights_atmosphere(
            WIDTH,
            HEIGHT,
            &plain,
            camera,
            &source,
            &[],
            LightsConfig::default(),
            atmo,
        )
        .expect("lights+atmo");
        let d = render_lit_scene_with_lights_atmosphere_scaled(
            WIDTH,
            HEIGHT,
            &scaled,
            camera,
            &source,
            &[],
            LightsConfig::default(),
            atmo,
        )
        .expect("lights+atmo scaled");
        assert_eq!(c, d, "luces+atmósfera ({label}) con w=1 debe ser idéntica");
    }
}

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored"]
fn lod_scale_dos_cubre_el_doble_en_pantalla_y_coincide_con_malla_equivalente() {
    let (verts_16, idx_16) = floor_quad(16);
    let (verts_32, idx_32) = floor_quad(32);
    let key = SectionKey([0, 0, 0]);
    let camera = top_camera([16.0, 16.0], 40.0, 24.0);
    let source = TextureSource::Classic;

    let empty = render_lit_scaled(WIDTH, HEIGHT, key, &[], &[], 1.0, camera, &source)
        .expect("escena vacía");
    let x1_16 = render_lit_scaled(WIDTH, HEIGHT, key, &verts_16, &idx_16, 1.0, camera, &source)
        .expect("16x16 escala 1");
    let x2_16 = render_lit_scaled(WIDTH, HEIGHT, key, &verts_16, &idx_16, 2.0, camera, &source)
        .expect("16x16 escala 2");
    let x1_32 = render_lit_scaled(WIDTH, HEIGHT, key, &verts_32, &idx_32, 1.0, camera, &source)
        .expect("32x32 escala 1");

    let covered_x1 = count_diff_pixels(&x1_16, &empty);
    let covered_x2 = count_diff_pixels(&x2_16, &empty);
    println!("[lod-scale] píxeles cubiertos: 16x16@x1 = {covered_x1}, 16x16@x2 = {covered_x2}");
    assert!(
        covered_x1 >= 200,
        "la malla x1 debe ser visible: {covered_x1}"
    );
    assert!(
        covered_x2 >= covered_x1 * 3 && covered_x2 <= covered_x1 * 5,
        "escala 2 debe cubrir el doble por eje (~4x área): x1={covered_x1}, x2={covered_x2}"
    );
    assert_eq!(
        max_delta(&x2_16, &x1_32),
        0,
        "16x16 escalada x2 debe coincidir byte a byte con 32x32 a escala 1 (misma posición y UV)"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored"]
fn lod_scale_mayor_que_uno_omite_la_niebla_vertical_pero_conserva_la_horizontal() {
    let (verts_16, idx_16) = floor_quad(16);
    let (verts_32, idx_32) = floor_quad(32);
    let key = SectionKey([0, 0, 0]);
    let camera = top_camera([16.0, 16.0], VERTICAL_CUT, 40.0);
    let source = TextureSource::Classic;

    // Distancia visual holgada (1 024 b) para que ni la niebla base ni QUALITY_FOG_HEIGHT
    // oculten el suelo a 96 bloques; así solo la niebla vertical (corte en 96 b) lo tapa.
    let base = AtmosphereConfig::for_view_distance(1024.0).expect("distancia válida");
    let with_vertical = base
        .with_vertical_fog(VERTICAL_CUT, 32.0)
        .expect("niebla vertical");
    let quality_base = base
        .with_quality(QUALITY_FOG_HEIGHT)
        .expect("calidad fogheight");
    let quality_vertical = with_vertical
        .with_quality(QUALITY_FOG_HEIGHT)
        .expect("calidad fogheight + vertical");

    // 1. Ruta sin luces (base y calidad) — valida también `section_bind_group_layout` VERTEX_FRAGMENT.
    for (label, cfg_no_v, cfg_v) in [
        ("atmo", base, with_vertical),
        ("atmo-quality", quality_base, quality_vertical),
    ] {
        let sky =
            render_lit_atmosphere_scaled(WIDTH, HEIGHT, key, &[], &[], 1.0, camera, &source, cfg_v)
                .expect("cielo");
        let x1_v = render_lit_atmosphere_scaled(
            WIDTH, HEIGHT, key, &verts_32, &idx_32, 1.0, camera, &source, cfg_v,
        )
        .expect("x1 con vertical");
        let x2_no_v = render_lit_atmosphere_scaled(
            WIDTH, HEIGHT, key, &verts_16, &idx_16, 2.0, camera, &source, cfg_no_v,
        )
        .expect("x2 sin vertical");
        let x2_v = render_lit_atmosphere_scaled(
            WIDTH, HEIGHT, key, &verts_16, &idx_16, 2.0, camera, &source, cfg_v,
        )
        .expect("x2 con vertical");

        assert!(
            max_delta(&x1_v, &sky) <= 2,
            "{label}: con w=1 la niebla vertical debe fundir el suelo con el cielo"
        );
        assert_eq!(
            max_delta(&x2_v, &x2_no_v),
            0,
            "{label}: con w=2 la niebla vertical no debe alterar ni un píxel"
        );
        assert!(
            max_delta(&x2_v, &sky) >= 8,
            "{label}: con w=2 el suelo debe seguir visible frente al cielo"
        );
    }

    // 2. Ruta con luces + atmósfera.
    let sky = render_lit_scene_with_lights_atmosphere_scaled(
        WIDTH,
        HEIGHT,
        &[],
        camera,
        &source,
        &[],
        LightsConfig::default(),
        with_vertical,
    )
    .expect("cielo luces");
    let sec_x2 = [ScaledLitSection {
        key,
        vertices: &verts_16,
        indices: &idx_16,
        scale: 2.0,
    }];
    let lights_x2_no_v = render_lit_scene_with_lights_atmosphere_scaled(
        WIDTH,
        HEIGHT,
        &sec_x2,
        camera,
        &source,
        &[],
        LightsConfig::default(),
        base,
    )
    .expect("luces x2 sin vertical");
    let lights_x2_v = render_lit_scene_with_lights_atmosphere_scaled(
        WIDTH,
        HEIGHT,
        &sec_x2,
        camera,
        &source,
        &[],
        LightsConfig::default(),
        with_vertical,
    )
    .expect("luces x2 con vertical");
    assert_eq!(
        max_delta(&lights_x2_v, &lights_x2_no_v),
        0,
        "luces+atmo: con w=2 la niebla vertical no debe actuar"
    );
    assert!(
        max_delta(&lights_x2_v, &sky) >= 8,
        "luces+atmo: con w=2 el suelo sigue visible"
    );

    // 3. La niebla HORIZONTAL sí sigue actuando sobre `w > 1`: con margen horizontal cerrando
    //    en 96 bloques (la distancia del suelo al ojo), el suelo x2 sí se funde con el cielo.
    let horizontal_close = AtmosphereConfig::for_view_distance(VERTICAL_CUT)
        .expect("distancia 96")
        .with_fog_margin(32.0)
        .expect("margen 32");
    let sky_h = render_lit_atmosphere_scaled(
        WIDTH,
        HEIGHT,
        key,
        &[],
        &[],
        1.0,
        camera,
        &source,
        horizontal_close,
    )
    .expect("cielo horizontal");
    let x2_h = render_lit_atmosphere_scaled(
        WIDTH,
        HEIGHT,
        key,
        &verts_16,
        &idx_16,
        2.0,
        camera,
        &source,
        horizontal_close,
    )
    .expect("x2 con niebla horizontal");
    assert!(
        max_delta(&x2_h, &sky_h) <= 2,
        "con w=2 la niebla horizontal debe seguir fundiendo el horizonte con el cielo"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored"]
fn lod_scale_origenes_conservan_la_escala_al_crecer_por_encima_de_512_slots() {
    let (device, queue) = test_gpu::device();
    let atlas = BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas");
    let world = world_pipeline::create_lit(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
    let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);
    assert_eq!(origins.capacity(), 512);

    let entries: Vec<(SectionKey, f32)> = (0..600i32)
        .map(|i| {
            let scale = match i.rem_euclid(3) {
                0 => 1.0,
                1 => 2.0,
                _ => 4.0,
            };
            (SectionKey([i - 300, (i % 7) - 3, i % 11]), scale)
        })
        .collect();
    for &(key, scale) in &entries {
        let slot = origins.alloc_scaled(&device, &queue, &world.section_layout, key, scale);
        let origin = key.origin();
        origins.write(&queue, slot, [origin[0], origin[1], origin[2], scale]);
    }
    assert_eq!(origins.capacity(), 1024, "600 slots duplican 512 -> 1024");

    let bytes = test_gpu::read_buffer(
        &device,
        &queue,
        origins.buffer(),
        ORIGIN_STRIDE * u64::from(origins.capacity()),
    );
    for (index, &(key, scale)) in entries.iter().enumerate() {
        let offset = index * ORIGIN_STRIDE as usize;
        let stored: [f32; 4] = bytemuck::pod_read_unaligned(&bytes[offset..offset + 16]);
        let origin = key.origin();
        assert_eq!(
            stored,
            [origin[0], origin[1], origin[2], scale],
            "la escala w={scale} de {key:?} (slot {index}) debe sobrevivir al crecimiento"
        );
    }
}

#[test]
fn lod_scale_espacios_de_clave_no_colisionan_en_cpu() {
    use crate::frustum::TerrainSections;
    use crate::origins::{lod_tag, SlotTable};

    let key = SectionKey([0, 0, 0]);
    let mut slots = SlotTable::default();
    let s1 = slots.alloc_lod(key, lod_tag(1.0), 1.0);
    let s2 = slots.alloc_lod(key, lod_tag(2.0), 2.0);
    let s4 = slots.alloc_lod(key, lod_tag(4.0), 4.0);
    assert_ne!(s1, s2);
    assert_ne!(s1, s4);
    assert_ne!(s2, s4);
    assert_eq!(slots.slot_lod(key, lod_tag(1.0)), Some(s1));
    assert_eq!(slots.slot_lod(key, lod_tag(2.0)), Some(s2));
    assert_eq!(slots.slot_lod(key, lod_tag(4.0)), Some(s4));

    let mut sections: TerrainSections<u32> = TerrainSections::default();
    sections.insert_lod(key, key.aabb(), 1.0, 10);
    sections.insert_lod(key, key.aabb_scaled(2.0), 2.0, 20);
    sections.insert_lod(key, key.aabb_scaled(4.0), 4.0, 40);
    assert_eq!(sections.len(), 3);
    assert_eq!(sections.get_lod(key, 1.0), Some(&10));
    assert_eq!(sections.get_lod(key, 2.0), Some(&20));
    assert_eq!(sections.get_lod(key, 4.0), Some(&40));

    // Retirar ×2 deja intactos ×1 y ×4.
    assert_eq!(sections.remove_lod(key, 2.0), Some(20));
    assert_eq!(slots.free_lod(key, lod_tag(2.0)), Some(s2));
    assert_eq!(sections.len(), 2);
    assert_eq!(sections.get_lod(key, 1.0), Some(&10));
    assert_eq!(sections.get_lod(key, 2.0), None);
    assert_eq!(sections.get_lod(key, 4.0), Some(&40));
    assert_eq!(slots.slot_lod(key, lod_tag(1.0)), Some(s1));
    assert_eq!(slots.slot_lod(key, lod_tag(2.0)), None);
    assert_eq!(slots.slot_lod(key, lod_tag(4.0)), Some(s4));

    // Retirar ×1 y ×4 deja el contenedor vacío.
    assert_eq!(sections.remove_lod(key, 1.0), Some(10));
    assert_eq!(sections.remove_lod(key, 4.0), Some(40));
    assert!(sections.is_empty());
}

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored"]
fn lod_scale_claves_macro_no_chocan_con_detalle_en_la_misma_esquina() {
    use crate::frustum::TerrainSections;
    use crate::lights::LightsRuntime;
    use crate::resident::ResidentGeometry;
    use crate::{remove_section_scaled_tracked, upload_section_lit_scaled_tracked, GpuSection};
    use vx_render::frustum_planes;
    use vx_render::lights::SECTION_UNIFORM_BYTES;

    let (device, queue) = test_gpu::device();
    let atlas = BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas");
    let world = world_pipeline::create_lit_lights(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
    let lights_layout = world.lights_layout.as_ref().expect("grupo de luces");
    let mut lights =
        LightsRuntime::new(&device, lights_layout, LightsConfig::default()).expect("lights");
    let mut origins = Origins::new_with_binding(
        &device,
        &world.section_layout,
        ORIGIN_USAGE_TEST,
        SECTION_UNIFORM_BYTES as u64,
    );
    let mut sections: TerrainSections<GpuSection> = TerrainSections::default();
    let mut resident = ResidentGeometry::default();
    let (verts_x1, idx_x1) = floor_quad(32);
    let (verts_x2, idx_x2) = floor_quad(16);
    let (verts_x4, idx_x4) = floor_quad(8);
    let key = SectionKey([0, 0, 0]);

    // Subimos ×1, ×2 y ×4 sobre la MISMA esquina [0, 0, 0].
    upload_section_lit_scaled_tracked(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &mut resident,
        &world.section_layout,
        key,
        &verts_x1,
        &idx_x1,
        1.0,
        None,
        false,
    );
    upload_section_lit_scaled_tracked(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &mut resident,
        &world.section_layout,
        key,
        &verts_x2,
        &idx_x2,
        2.0,
        None,
        false,
    );
    upload_section_lit_scaled_tracked(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &mut resident,
        &world.section_layout,
        key,
        &verts_x4,
        &idx_x4,
        4.0,
        None,
        false,
    );

    assert_eq!(sections.len(), 3, "los tres niveles deben coexistir");
    let s1 = origins.slot_of_lod(key, 1.0).expect("slot x1");
    let s2 = origins.slot_of_lod(key, 2.0).expect("slot x2");
    let s4 = origins.slot_of_lod(key, 4.0).expect("slot x4");
    assert_ne!(s1, s2);
    assert_ne!(s1, s4);
    assert_ne!(s2, s4);

    // Preparamos luces y frustum: deben aparecer las 3 entradas sin colisión de caché.
    let camera = top_camera([64.0, 64.0], 200.0, 128.0);
    lights
        .prepare(&queue, &origins, &sections, &camera)
        .expect("prepare lights");
    let planes = frustum_planes(&camera.view_proj);
    let (visible, _) = sections.collect(&planes, camera.eye);
    assert_eq!(
        visible.len(),
        3,
        "las tres escalas deben recolectarse juntas"
    );

    // Leemos los slots en GPU para comprobar que cada nivel conserva su `origin.w`.
    let bytes = test_gpu::read_buffer(
        &device,
        &queue,
        origins.buffer(),
        ORIGIN_STRIDE * u64::from(origins.capacity()),
    );
    for (slot, scale) in [(s1, 1.0f32), (s2, 2.0), (s4, 4.0)] {
        let offset = slot as usize * ORIGIN_STRIDE as usize;
        let stored: [f32; 4] = bytemuck::pod_read_unaligned(&bytes[offset..offset + 16]);
        assert_eq!(stored, [0.0, 0.0, 0.0, scale]);
    }

    // Bajas independientes: quitar ×2 no toca ×1 ni ×4; al quitar todas, contadores a 0.
    remove_section_scaled_tracked(&mut origins, &mut sections, &mut resident, key, 2.0);
    assert_eq!(sections.len(), 2);
    assert!(sections.get_lod(key, 1.0).is_some());
    assert!(sections.get_lod(key, 2.0).is_none());
    assert!(sections.get_lod(key, 4.0).is_some());
    assert!(resident.total() > 0);

    remove_section_scaled_tracked(&mut origins, &mut sections, &mut resident, key, 1.0);
    remove_section_scaled_tracked(&mut origins, &mut sections, &mut resident, key, 4.0);
    assert!(sections.is_empty());
    assert_eq!(resident.vb(), 0);
    assert_eq!(resident.ib(), 0);
}
