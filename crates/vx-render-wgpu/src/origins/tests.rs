//! Pruebas manuales de GPU del buffer de orígenes (grupo 1) y de la reconfiguración.
//!
//! Fuerzan el crecimiento por encima de 512 slots con orígenes positivos y negativos y
//! comprueban, por readback, que los orígenes anteriores y los nuevos siguen correctos;
//! además dibujan con un slot anterior y otro posterior al crecimiento y verifican el
//! culling de una sección que queda detrás de la cámara.

use std::collections::{HashMap, HashSet};

use super::{Origins, SlotTable, ORIGIN_STRIDE, ORIGIN_USAGE_TEST};
use crate::test_gpu;
use crate::texture::BlockAtlas;
use crate::world_pipeline;
use crate::Viewport;
use vx_core::tex::{FACE_POS_Z, TILE};
use vx_render::{aabb_culled, frustum_planes, Camera, MeshVertex, SectionKey};
use wgpu::*;

/// 600 claves de sección distintas con coordenadas positivas y negativas.
fn claves() -> Vec<SectionKey> {
    (0..600i32)
        .map(|i| SectionKey([i % 13 - 6, (i / 13) % 11 - 5, i - 300]))
        .collect()
}

#[test]
fn el_reparto_de_slots_no_colisiona_y_reutiliza_huecos() {
    // Sin GPU: el crecimiento del buffer no cambia el reparto, así que esta parte se
    // vigila en la suite normal (cargo test --workspace).
    let mut slots = SlotTable::default();
    let claves: Vec<SectionKey> = (0..600i32).map(|i| SectionKey([i, 0, -i])).collect();
    for key in &claves {
        slots.alloc(*key);
    }
    assert_eq!(
        slots.high_water(),
        600,
        "600 secciones distintas ocupan 600 slots"
    );

    let mut asignados: Vec<u32> = claves.iter().filter_map(|key| slots.slot(*key)).collect();
    asignados.sort_unstable();
    asignados.dedup();
    assert_eq!(
        asignados.len(),
        600,
        "no hay dos secciones con el mismo slot"
    );
    assert_eq!(asignados.last().copied(), Some(599));

    // Pedir otra vez una sección residente devuelve su slot y no consume uno nuevo.
    assert_eq!(slots.alloc(claves[0]), 0);
    assert_eq!(slots.high_water(), 600);

    // Los huecos se reutilizan en LIFO antes de subir el high-water.
    assert_eq!(slots.free(claves[7]), Some(7));
    assert_eq!(slots.free(claves[8]), Some(8));
    assert_eq!(slots.free_slots(), &[7, 8]);
    assert_eq!(slots.alloc(SectionKey([100, 0, 0])), 8);
    assert_eq!(slots.alloc(SectionKey([101, 0, 0])), 7);
    assert_eq!(
        slots.high_water(),
        600,
        "reutilizar huecos no crece el reparto"
    );

    // Liberar dos veces la misma sección no duplica huecos.
    assert_eq!(slots.free(claves[7]), None);
}

#[test]
fn el_reparto_de_slots_conserva_y_actualiza_la_escala() {
    let mut slots = SlotTable::default();
    let k1 = SectionKey([0, 0, 0]);
    let k2 = SectionKey([2, 0, 0]);
    let s1 = slots.alloc_scaled(k1, 1.0);
    let s2 = slots.alloc_scaled(k2, 2.0);
    assert_ne!(s1, s2);
    // Re-asignar la misma sección conserva el slot y actualiza su escala.
    assert_eq!(slots.alloc_scaled(k2, 4.0), s2);
    let mut live: Vec<_> = slots.live().collect();
    live.sort_unstable_by_key(|&(_, slot, _)| slot);
    assert_eq!(live, vec![(k1, s1, 1.0), (k2, s2, 4.0)]);
    assert_eq!(slots.free(k2), Some(s2));
    assert_eq!(slots.live().count(), 1);
}

/// Cámara ortográfica que mira de frente al quad +Z de una sección.
fn camara_de(key: SectionKey) -> Camera {
    let origin = key.origin();
    test_gpu::camera_at(
        [origin[0] + 0.51, origin[1] + 0.51, origin[2] + 20.0],
        [origin[0] + 0.51, origin[1] + 0.51, origin[2] + 1.0],
        [0.0, 1.0, 0.0],
    )
}

/// Dibuja una sola sección con un quad +Z desde la cámara dada.
#[allow(clippy::too_many_arguments)]
fn dibujar(
    device: &Device,
    queue: &Queue,
    pipeline: &RenderPipeline,
    camera_buf: &Buffer,
    camera_bg: &BindGroup,
    blocks_bg: &BindGroup,
    origins: &mut Origins,
    key: SectionKey,
    camera: &Camera,
    width: u32,
    height: u32,
) -> Vec<u8> {
    // Alta por el mismo camino que upload_section de produccion.
    let (vertices, indices) = test_gpu::face_quad(FACE_POS_Z);
    let section_layout = pipeline.get_bind_group_layout(1);
    let mut sections = HashMap::new();
    crate::upload_section_gpu(
        device,
        queue,
        origins,
        &mut sections,
        &section_layout,
        key,
        &vertices,
        &indices,
    );
    test_gpu::render_pixels(
        device,
        queue,
        &test_gpu::Scene {
            pipeline,
            camera_buf,
            camera_bg,
            blocks_bg,
            origins_bg: origins.bind_group(),
            sections: &sections,
        },
        camera,
        width,
        height,
    )
}

#[test]
#[ignore = "requiere GPU; cargo test -p vx-render-wgpu -- --ignored --nocapture"]
fn los_origenes_crecen_por_encima_de_512_slots_conservando_los_anteriores() {
    let (device, queue) = test_gpu::device();
    let atlas = BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas de bloques");
    let world = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group(&device, &world.camera_layout);
    let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);
    assert_eq!(origins.capacity(), 512, "capacidad inicial");

    let keys = claves();
    for key in &keys {
        let slot = origins.alloc(&device, &queue, &world.section_layout, *key);
        let origin = key.origin();
        origins.write(&queue, slot, [origin[0], origin[1], origin[2], 1.0]);
    }
    assert_eq!(
        origins.capacity(),
        1024,
        "600 slots obligan a duplicar 512 -> 1024"
    );

    // Huecos: liberar tres slots y reutilizarlos sin volver a crecer.
    let liberadas = [keys[5], keys[300], keys[10]];
    for key in liberadas {
        assert!(origins.free(key).is_some(), "la sección estaba residente");
    }
    let nuevas = [
        SectionKey([100, 100, 100]),
        SectionKey([-100, -100, -100]),
        SectionKey([0, 0, -500]),
    ];
    let reutilizados: Vec<u32> = nuevas
        .iter()
        .map(|key| origins.alloc(&device, &queue, &world.section_layout, *key))
        .collect();
    for (key, slot) in nuevas.iter().zip(reutilizados.iter()) {
        let origin = key.origin();
        origins.write(&queue, *slot, [origin[0], origin[1], origin[2], 1.0]);
    }
    assert_eq!(
        origins.capacity(),
        1024,
        "reutilizar huecos no crece el buffer"
    );
    assert_eq!(
        reutilizados.iter().copied().collect::<HashSet<_>>().len(),
        3,
        "cada hueco se reutiliza una sola vez"
    );

    // Readback completo: los orígenes anteriores y los nuevos son los que toca.
    let bytes = test_gpu::read_buffer(
        &device,
        &queue,
        origins.buffer(),
        ORIGIN_STRIDE * u64::from(origins.capacity()),
    );
    let mut comprobados = 0usize;
    for (index, key) in keys.iter().enumerate() {
        if liberadas.contains(key) {
            continue;
        }
        let offset = index * ORIGIN_STRIDE as usize;
        let stored: [f32; 4] = bytemuck::pod_read_unaligned(&bytes[offset..offset + 16]);
        let origin = key.origin();
        assert_eq!(
            stored,
            [origin[0], origin[1], origin[2], 1.0],
            "el origen de la clave {key:?} (slot {index}) se conserva tras crecer"
        );
        comprobados += 1;
    }
    assert_eq!(comprobados, keys.len() - liberadas.len());
    for (key, slot) in nuevas.iter().zip(reutilizados.iter()) {
        let offset = *slot as usize * ORIGIN_STRIDE as usize;
        let stored: [f32; 4] = bytemuck::pod_read_unaligned(&bytes[offset..offset + 16]);
        let origin = key.origin();
        assert_eq!(
            stored,
            [origin[0], origin[1], origin[2], 1.0],
            "origen nuevo"
        );
    }

    // Dibujo con un slot anterior al crecimiento y con uno posterior (offset dinámico de
    // un slot que solo existe en el buffer nuevo).
    let anterior = keys[3];
    let posterior = keys[599];
    let slot_anterior = origins.slot_of(anterior).expect("slot anterior");
    let slot_posterior = origins.slot_of(posterior).expect("slot posterior");
    assert!(slot_anterior < 512, "slot anterior al crecimiento");
    assert!(slot_posterior >= 512, "slot posterior al crecimiento");

    for (nombre, key, slot) in [
        ("anterior", anterior, slot_anterior),
        ("posterior", posterior, slot_posterior),
    ] {
        let camera = camara_de(key);
        let pixels = test_gpu::sin_errores_de_validacion(&device, || {
            dibujar(
                &device,
                &queue,
                &world.pipeline,
                &camera_buf,
                &camera_bg,
                &atlas.bind_group,
                &mut origins,
                key,
                &camera,
                test_gpu::SMALL,
                test_gpu::SMALL,
            )
        });
        let center = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, 32, 32));
        let sky = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, 0, 0));
        assert_ne!(
            center, sky,
            "la sección {nombre} (slot {slot}) debe dibujarse en su origen"
        );
    }

    // Culling: una sección muy por detrás de la cámara se descarta y no pinta nada.
    let camera = camara_de(anterior);
    let planos = frustum_planes(&camera.view_proj);
    let (min, max) = anterior.aabb();
    assert!(
        !aabb_culled(&planos, min, max),
        "la sección frente a la cámara es visible"
    );
    let detras = SectionKey([anterior.0[0], anterior.0[1], anterior.0[2] - 40]);
    let (min, max) = detras.aabb();
    assert!(
        aabb_culled(&planos, min, max),
        "la sección de detrás se descarta"
    );

    let pixels = test_gpu::sin_errores_de_validacion(&device, || {
        dibujar(
            &device,
            &queue,
            &world.pipeline,
            &camera_buf,
            &camera_bg,
            &atlas.bind_group,
            &mut origins,
            detras,
            &camera,
            test_gpu::SMALL,
            test_gpu::SMALL,
        )
    });
    let primero = pixels[0..4].to_vec();
    for p in pixels.chunks_exact(4) {
        assert_eq!(
            p,
            primero.as_slice(),
            "sin secciones visibles el frame es cielo uniforme"
        );
    }
}

/// Quad +Z de lado unidades con la esquina inferior izquierda en (x0, y0) locales.
fn quad_z(x0: u16, y0: u16, lado: u16) -> (Vec<MeshVertex>, Vec<u32>) {
    let corners = [
        [x0, y0, 1],
        [x0 + lado, y0, 1],
        [x0 + lado, y0 + lado, 1],
        [x0, y0 + lado, 1],
    ];
    let vertices = corners
        .iter()
        .map(|corner| MeshVertex::new(*corner, FACE_POS_Z, 0))
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// Dos secciones en el MISMO pase, una de ellas en un slot posterior al crecimiento.
///
/// Es la prueba que distingue un bind group 1 por sección de un offset fijado una sola vez:
/// si el set_bind_group(1) se sacara del bucle, una de las dos secciones se dibujaría en el
/// origen de la otra (o fuera de vista) y su píxel quedaría en cielo.
#[test]
#[ignore = "requiere GPU; WGPU_BACKEND=vulkan cargo test -p vx-render-wgpu -- --ignored --nocapture"]
fn dos_secciones_en_el_mismo_pase_usan_cada_una_su_origen_tras_crecer() {
    let (device, queue) = test_gpu::device();
    let atlas = BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas de bloques");
    let world = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group(&device, &world.camera_layout);
    let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);

    // 520 claves fuerzan el crecimiento 512 -> 1024.
    let mut claves = Vec::new();
    for i in 0..520i32 {
        let key = SectionKey([i % 7 - 3, i / 7, -i]);
        let slot = origins.alloc(&device, &queue, &world.section_layout, key);
        let origin = key.origin();
        origins.write(&queue, slot, [origin[0], origin[1], origin[2], 1.0]);
        claves.push(key);
    }
    assert_eq!(origins.capacity(), 1024, "crecimiento 512 -> 1024");

    // Un slot anterior al crecimiento y otro posterior quedan libres y se reutilizan.
    let anterior = claves[3];
    let posterior = claves[519];
    assert!(origins.free(anterior).is_some());
    assert!(origins.free(posterior).is_some());
    let derecha = SectionKey([1, 0, 0]);
    let izquierda = SectionKey([-2, 0, 0]);
    // Quad de 8 unidades: mundo x 56..64 (derecha) y -64..-56 (izquierda).
    let (v_der, i_der) = quad_z(24, 0, 8);
    let (v_izq, i_izq) = quad_z(0, 0, 8);
    // Alta por el mismo camino que upload_section de produccion: la primera seccion toma el
    // hueco posterior al crecimiento y la segunda el anterior (LIFO).
    let section_layout = world.pipeline.get_bind_group_layout(1);
    let mut sections = HashMap::new();
    crate::upload_section_gpu(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &section_layout,
        derecha,
        &v_der,
        &i_der,
    );
    crate::upload_section_gpu(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &section_layout,
        izquierda,
        &v_izq,
        &i_izq,
    );
    assert_eq!(
        origins.slot_of(derecha),
        Some(519),
        "LIFO: se reutiliza primero el slot posterior"
    );
    assert_eq!(
        origins.slot_of(izquierda),
        Some(3),
        "LIFO: después el anterior"
    );

    // Vista de 140 unidades: las dos secciones entran con margen y el centro queda en cielo.
    let camera =
        test_gpu::camera_ortografica([0.0, 4.0, 40.0], [0.0, 4.0, 1.0], [0.0, 1.0, 0.0], 70.0);
    let planos = frustum_planes(&camera.view_proj);
    let (min, max) = derecha.aabb();
    assert!(
        !aabb_culled(&planos, min, max),
        "la sección derecha entra en el frustum"
    );
    let (min, max) = izquierda.aabb();
    assert!(
        !aabb_culled(&planos, min, max),
        "la sección izquierda entra en el frustum"
    );

    let pixels = test_gpu::sin_errores_de_validacion(&device, || {
        test_gpu::render_pixels(
            &device,
            &queue,
            &test_gpu::Scene {
                pipeline: &world.pipeline,
                camera_buf: &camera_buf,
                camera_bg: &camera_bg,
                blocks_bg: &atlas.bind_group,
                origins_bg: origins.bind_group(),
                sections: &sections,
            },
            &camera,
            test_gpu::SMALL,
            test_gpu::SMALL,
        )
    });
    let derecha_px = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, 59, 32));
    let izquierda_px = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, 5, 32));
    let centro_px = test_gpu::rgb(test_gpu::pixel(&pixels, test_gpu::SMALL, 32, 32));
    assert_ne!(
        derecha_px, centro_px,
        "la sección de origen +32 debe dibujarse en su sitio (slot 519, tras crecer)"
    );
    assert_ne!(
        izquierda_px, centro_px,
        "la sección de origen -64 debe dibujarse en su sitio (slot 3, anterior a crecer)"
    );
    // Piedra: los tres canales grises van juntos (el cielo es azul).
    for (nombre, px) in [("derecha", derecha_px), ("izquierda", izquierda_px)] {
        assert!(
            test_gpu::diff(px, [px[1], px[1], px[1]]) <= 24,
            "la sección {nombre} debe ser piedra (gris), no cielo: {px:?}"
        );
    }
}
#[test]
#[ignore = "requiere GPU; WGPU_BACKEND=vulkan cargo test -p vx-render-wgpu -- --ignored --nocapture"]
fn reconfigurar_el_tamano_conserva_la_textura_de_bloques() {
    let (device, queue) = test_gpu::device();
    let atlas = BlockAtlas::new(&device, &queue, &device.limits()).expect("atlas de bloques");
    let world = world_pipeline::create(&device, test_gpu::TARGET_FORMAT, &atlas.layout);
    let (camera_buf, camera_bg) = world_pipeline::camera_bind_group(&device, &world.camera_layout);
    let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE_TEST);
    let key = SectionKey([0, 0, 0]);
    let camera = camara_de(key);

    let tamano_antes = atlas.size();
    let stats_antes = (atlas.stats.upload_calls, atlas.stats.uploaded_bytes);
    assert_eq!(tamano_antes, (TILE, TILE, 256));

    // Viewport es el tipo que usa WgpuBackend::resize: cambiar el tamaño solo rehace la
    // profundidad. La superficie la reconfigura el backend (eso se verificó a mano
    // redimensionando la ventana real, ver entrega). El atlas no se recrea ni se resube.
    // La seccion se da de alta una sola vez por el camino de produccion y se dibuja con la
    // profundidad del viewport en cada tamano.
    let (vertices, indices) = test_gpu::face_quad(FACE_POS_Z);
    let section_layout = world.pipeline.get_bind_group_layout(1);
    let mut sections = HashMap::new();
    crate::upload_section_gpu(
        &device,
        &queue,
        &mut origins,
        &mut sections,
        &section_layout,
        key,
        &vertices,
        &indices,
    );

    let mut viewport = Viewport::new(&device, 320, 180);
    for (width, height) in [(320u32, 180u32), (640, 360)] {
        viewport.set_size(&device, width, height);
        assert_eq!(viewport.size(), (width, height));

        let pixels = test_gpu::sin_errores_de_validacion(&device, || {
            test_gpu::render_pixels_con_profundidad(
                &device,
                &queue,
                &test_gpu::Scene {
                    pipeline: &world.pipeline,
                    camera_buf: &camera_buf,
                    camera_bg: &camera_bg,
                    blocks_bg: &atlas.bind_group,
                    origins_bg: origins.bind_group(),
                    sections: &sections,
                },
                &camera,
                width,
                height,
                viewport.depth(),
            )
        });
        let center = test_gpu::rgb(test_gpu::pixel(&pixels, width, width / 2, height / 2));
        let sky = test_gpu::rgb(test_gpu::pixel(&pixels, width, 0, 0));
        assert_ne!(center, sky, "se sigue dibujando a {width}x{height}");
        assert_eq!(atlas.size(), tamano_antes, "la textura no se recrea");
        assert_eq!(
            (atlas.stats.upload_calls, atlas.stats.uploaded_bytes),
            stats_antes,
            "no se vuelve a subir ninguna capa"
        );
    }
}
