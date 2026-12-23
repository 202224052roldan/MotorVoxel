//! Pruebas CPU de F7-P6: layouts, validación, selección, histéresis y bordes.
//!
//! No necesitan GPU. Los tests de GPU viven en `vx-render-wgpu` y en el juego.

use super::*;

fn id(value: u32) -> LightId {
    LightId::new(value).expect("id válido")
}

fn light(value: u32, position: [f32; 3], radius: f32, intensity: f32) -> DynamicLight {
    DynamicLight::new(
        id(value),
        LightKind::Stress,
        position,
        radius,
        [1.0, 0.7, 0.4],
        intensity,
    )
    .expect("luz válida")
}

fn identity() -> [[f32; 4]; 4] {
    let mut matrix = [[0.0f32; 4]; 4];
    for (index, row) in matrix.iter_mut().enumerate() {
        row[index] = 1.0;
    }
    matrix
}

fn section_aabb(key: [i32; 3]) -> ([f32; 3], [f32; 3]) {
    let origin = key.map(|value| value as f32 * 32.0);
    (
        origin,
        [origin[0] + 32.0, origin[1] + 32.0, origin[2] + 32.0],
    )
}

/// Vista-proyección ortográfica enorme para que las luces de las pruebas no se recorten
/// por frustum; el recorte se prueba por separado con `identity()` y planos explícitos.
fn large_view() -> [[f32; 4]; 4] {
    let mut matrix = [[0.0f32; 4]; 4];
    matrix[0][0] = 1.0 / 1000.0;
    matrix[1][1] = 1.0 / 1000.0;
    matrix[2][2] = 1.0 / 2000.0;
    matrix[3][2] = 0.5;
    matrix[3][3] = 1.0;
    matrix
}

fn prepared_from(lights: &[DynamicLight]) -> PreparedLights {
    PreparedLights::prepare(
        lights,
        [0.0, 0.0, 0.0],
        &large_view(),
        &LightLimits::default(),
    )
}

#[test]
fn layouts_tienen_los_offsets_y_tamanos_del_wgsl() {
    assert_eq!(core::mem::size_of::<GpuLight>(), 32);
    assert_eq!(core::mem::offset_of!(GpuLight, pos_radius), 0);
    assert_eq!(core::mem::offset_of!(GpuLight, color_intensity), 16);
    assert_eq!(GLOBAL_HEADER_BYTES, 16);
    assert_eq!(GLOBAL_LIGHTS_BYTES, 2064);
    // El array de índices NO es array<u32>: 32 índices ocupan 128 B (8 vec4).
    assert_eq!(SECTION_INDEX_VECTORS, 8);
    assert_eq!(core::mem::size_of::<SectionLightData>(), 144);
    assert_eq!(core::mem::offset_of!(SectionLightData, indices), 0);
    assert_eq!(core::mem::offset_of!(SectionLightData, count), 128);
    assert_eq!(core::mem::offset_of!(SectionLightData, pad), 132);
    assert_eq!(SECTION_LIGHT_PAYLOAD_BYTES, 144);
    assert_eq!(SECTION_UNIFORM_BYTES, 160);
    assert_eq!(SECTION_STRIDE, 256);
    // El count del payload está en bytes little-endian.
    let data = SectionLightData::new(&[3, 7, 63]).expect("payload válido");
    let bytes = data.bytes();
    assert_eq!(&bytes[0..4], &3u32.to_le_bytes());
    assert_eq!(&bytes[4..8], &7u32.to_le_bytes());
    assert_eq!(&bytes[8..12], &63u32.to_le_bytes());
    assert_eq!(&bytes[128..132], &3u32.to_le_bytes());
    assert_eq!(&bytes[132..144], &[0u8; 12]);
}

#[test]
fn gpu_light_empaqueta_radio_y_ventana_cuadratica() {
    let light = light(7, [1.5, -2.5, 3.5], 4.0, 2.0);
    let gpu = light.gpu().expect("gpu finita");
    assert_eq!(gpu.position(), [1.5, -2.5, 3.5]);
    assert_eq!(gpu.radius(), 4.0);
    assert_eq!(gpu.inv_radius_sq(), 1.0 / 16.0);
    assert!((gpu.color()[0] - 2.0).abs() < 1e-6);
    let bytes = bytemuck::bytes_of(&gpu);
    assert_eq!(bytes.len(), 32);
    assert_eq!(&bytes[0..4], &1.5f32.to_ne_bytes());
    assert_eq!(&bytes[12..16], &4.0f32.to_ne_bytes());
}

#[test]
fn validacion_rechaza_datos_invalidos_sin_panico() {
    let valid = light(1, [0.0; 3], 10.0, 1.0);
    assert!(valid.validate(&LightLimits::default()).is_ok());

    let mut invalid = valid;
    invalid.id = LightId::default();
    assert_eq!(
        invalid.validate(&LightLimits::default()),
        Err(LightError::InvalidId)
    );

    for position in [
        [f32::NAN, 0.0, 0.0],
        [0.0, f32::INFINITY, 0.0],
        [1.0e9, 0.0, 0.0],
    ] {
        let mut candidate = valid;
        candidate.position = position;
        assert_eq!(
            candidate.validate(&LightLimits::default()),
            Err(LightError::Position),
            "posición {position:?}"
        );
    }
    for radius in [f32::NAN, f32::INFINITY, -1.0, 0.0, 0.01, 1000.0] {
        let mut candidate = valid;
        candidate.radius = radius;
        assert_eq!(
            candidate.validate(&LightLimits::default()),
            Err(LightError::Radius),
            "radio {radius}"
        );
    }
    for color in [
        [f32::NAN, 0.0, 0.0],
        [0.0, f32::INFINITY, 0.0],
        [-1.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
    ] {
        let mut candidate = valid;
        candidate.color = color;
        assert_eq!(
            candidate.validate(&LightLimits::default()),
            Err(LightError::Color),
            "color {color:?}"
        );
    }
    for intensity in [f32::NAN, f32::INFINITY, -1.0, 0.0, 100.0] {
        let mut candidate = valid;
        candidate.intensity = intensity;
        assert_eq!(
            candidate.validate(&LightLimits::default()),
            Err(LightError::Intensity),
            "intensidad {intensity}"
        );
    }
}

#[test]
fn preparacion_descarta_invalidas_y_no_panica_con_entradas_raras() {
    let lights = [
        light(1, [0.0, 0.0, 0.0], 10.0, 1.0),
        DynamicLight {
            id: LightId::default(),
            ..light(2, [0.0; 3], 10.0, 1.0)
        },
        DynamicLight {
            position: [f32::NAN; 3],
            ..light(3, [0.0; 3], 10.0, 1.0)
        },
    ];
    let prepared = prepared_from(&lights);
    assert_eq!(prepared.len(), 1);
    assert_eq!(prepared.dropped(), 2);
    assert_eq!(prepared.entries()[0].id, id(1));
}

#[test]
fn el_tope_global_es_64_y_reserva_la_antorcha() {
    let mut lights = Vec::new();
    lights.push(
        DynamicLight::new(
            LightId::HAND,
            LightKind::Hand,
            [0.0, 0.0, 0.0],
            11.0,
            [1.0, 0.6, 0.3],
            1.0,
        )
        .expect("antorcha"),
    );
    for index in 0..120u32 {
        lights.push(light(100 + index, [index as f32, 0.0, 0.0], 10.0, 1.0));
    }
    let prepared = prepared_from(&lights);
    assert_eq!(prepared.len(), MAX_GLOBAL_LIGHTS);
    assert_eq!(prepared.hand_id(), Some(LightId::HAND));
    assert_eq!(prepared.entries()[0].id, LightId::HAND);
    assert!(prepared.dropped() > 0);
    assert_eq!(prepared.upload_bytes(), 16 + 64 * 32);
    assert_eq!(prepared.index_of(LightId::HAND), Some(0));

    let mut bytes = Vec::new();
    prepared.write_upload(&mut bytes);
    assert_eq!(bytes.len(), prepared.upload_bytes());
    assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 64);
}

#[test]
fn el_orden_global_es_por_id_y_no_depende_del_orden_de_entrada() {
    let lights = [
        light(20, [0.0, 0.0, 0.0], 10.0, 1.0),
        light(10, [1.0, 0.0, 0.0], 10.0, 1.0),
        light(30, [2.0, 0.0, 0.0], 10.0, 1.0),
    ];
    let forward = prepared_from(&lights);
    let mut reversed = lights;
    reversed.reverse();
    let backward = prepared_from(&reversed);
    let ids: Vec<u32> = forward
        .entries()
        .iter()
        .map(|entry| entry.id.get())
        .collect();
    let reversed_ids: Vec<u32> = backward
        .entries()
        .iter()
        .map(|entry| entry.id.get())
        .collect();
    assert_eq!(ids, vec![10, 20, 30]);
    assert_eq!(ids, reversed_ids);
    assert_eq!(forward.index_of(id(10)), Some(0));
    assert_eq!(forward.index_of(id(30)), Some(2));
}

#[test]
fn la_deduplicacion_por_id_conserva_la_antorcha() {
    let lights = [
        light(50, [0.0, 0.0, 0.0], 10.0, 1.0),
        DynamicLight::new(
            id(50),
            LightKind::Hand,
            [0.0, 0.0, 0.0],
            11.0,
            [1.0, 0.5, 0.2],
            1.2,
        )
        .expect("antorcha duplicada"),
    ];
    let prepared = prepared_from(&lights);
    assert_eq!(prepared.len(), 1);
    assert_eq!(prepared.entries()[0].kind, LightKind::Hand);
    assert_eq!(prepared.hand_id(), Some(id(50)));
    assert_eq!(prepared.dropped(), 1);
}

#[test]
fn el_frustum_recorta_luces_fuera_pero_no_la_antorcha() {
    let planes = crate::frustum_planes(&identity());
    // Dentro del cubo de clip [-1,1] en x/y.
    assert!(sphere_intersects_frustum(&planes, [0.0, 0.0, 0.5], 0.2));
    // Esfera lejos a la derecha: fuera.
    assert!(!sphere_intersects_frustum(&planes, [10.0, 0.0, 0.5], 1.0));
    // La misma esfera con radio que alcanza el plano: dentro (borde).
    assert!(sphere_intersects_frustum(&planes, [10.0, 0.0, 0.5], 9.0));

    let hand = DynamicLight::new(
        LightId::HAND,
        LightKind::Hand,
        [100.0, 0.0, 0.0],
        1.0,
        [1.0, 1.0, 1.0],
        1.0,
    )
    .expect("antorcha");
    let far = light(2, [100.0, 0.0, 0.0], 1.0, 1.0);
    let prepared = PreparedLights::prepare(
        &[far, hand],
        [0.0, 0.0, 0.0],
        &identity(),
        &LightLimits::default(),
    );
    assert_eq!(prepared.len(), 1, "la antorcha no se recorta por frustum");
    assert_eq!(prepared.hand_id(), Some(LightId::HAND));
}

#[test]
fn frustum_de_esferas_respeta_el_borde_y_los_negativos() {
    let mut planes = [Plane {
        n: [0.0, 0.0, 0.0],
        d: 1.0,
    }; 6];
    // x >= -10 (izquierda) y x <= 10 (derecha).
    planes[0] = Plane {
        n: [1.0, 0.0, 0.0],
        d: 10.0,
    };
    planes[1] = Plane {
        n: [-1.0, 0.0, 0.0],
        d: 10.0,
    };
    assert!(sphere_intersects_frustum(&planes, [0.0, 0.0, 0.0], 1.0));
    assert!(sphere_intersects_frustum(&planes, [11.0, 0.0, 0.0], 1.0));
    assert!(!sphere_intersects_frustum(&planes, [11.01, 0.0, 0.0], 1.0));
    // Coordenadas negativas: centro en -11 con radio 1 toca el plano -10.
    assert!(sphere_intersects_frustum(&planes, [-11.0, 0.0, 0.0], 1.0));
    assert!(!sphere_intersects_frustum(&planes, [-11.01, 0.0, 0.0], 1.0));
    // Plano/centro no finitos: conservador (no se pierde una luz por una matriz inválida).
    assert!(sphere_intersects_frustum(
        &planes,
        [f32::NAN, 0.0, 0.0],
        1.0
    ));
}

#[test]
fn esfera_aabb_incluye_el_borde_y_coordenadas_negativas() {
    assert!(sphere_intersects_aabb(
        [16.0, 16.0, 16.0],
        1.0,
        [0.0, 0.0, 0.0],
        [32.0, 32.0, 32.0]
    ));
    // Borde exacto: centro a una unidad del plano x=0, radio 1.
    assert!(sphere_intersects_aabb(
        [-1.0, 16.0, 16.0],
        1.0,
        [0.0, 0.0, 0.0],
        [32.0, 32.0, 32.0]
    ));
    // Un epsilon más lejos: fuera.
    assert!(!sphere_intersects_aabb(
        [-1.0001, 16.0, 16.0],
        1.0,
        [0.0, 0.0, 0.0],
        [32.0, 32.0, 32.0]
    ));
    // Sección negativa: [-32,0]^3 y luz en +1 sobre el plano x=0.
    assert!(sphere_intersects_aabb(
        [1.0, -16.0, -16.0],
        1.0,
        [-32.0, -32.0, -32.0],
        [0.0, 0.0, 0.0]
    ));
    assert!(sphere_intersects_aabb(
        [0.0, 0.0, 0.0],
        0.0,
        [-32.0, -32.0, -32.0],
        [0.0, 0.0, 0.0]
    ));
    // Datos inválidos: false, sin pánico.
    assert!(!sphere_intersects_aabb(
        [f32::NAN, 0.0, 0.0],
        1.0,
        [0.0; 3],
        [1.0; 3]
    ));
    assert!(!sphere_intersects_aabb([0.0; 3], -1.0, [0.0; 3], [1.0; 3]));
    assert!(!sphere_intersects_aabb([0.0; 3], 1.0, [2.0; 3], [1.0; 3]));
}

#[test]
fn distance_to_aabb_es_cero_dentro_y_correcta_en_negativos() {
    assert_eq!(
        distance_to_aabb([16.0, 16.0, 16.0], [0.0; 3], [32.0; 3]),
        0.0
    );
    assert_eq!(
        distance_to_aabb([-1.0, 16.0, 16.0], [0.0; 3], [32.0; 3]),
        1.0
    );
    assert_eq!(
        distance_to_aabb([-33.0, -33.0, -16.0], [-32.0; 3], [0.0; 3]),
        2.0f32.sqrt()
    );
    assert!(distance_to_aabb([f32::NAN, 0.0, 0.0], [0.0; 3], [1.0; 3]).is_infinite());
}

#[test]
fn la_seccion_de_mundo_respeta_negativos_y_el_borde() {
    assert_eq!(section_of_world([0.0, 0.0, 0.0]), Some([0, 0, 0]));
    assert_eq!(section_of_world([31.9, 0.0, 0.0]), Some([0, 0, 0]));
    assert_eq!(section_of_world([32.0, 0.0, 0.0]), Some([1, 0, 0]));
    assert_eq!(section_of_world([-0.1, 0.0, 0.0]), Some([-1, 0, 0]));
    assert_eq!(section_of_world([-32.0, 0.0, 0.0]), Some([-1, 0, 0]));
    assert_eq!(section_of_world([-32.1, 0.0, 0.0]), Some([-2, 0, 0]));
    assert_eq!(section_of_world([f32::NAN, 0.0, 0.0]), None);
    assert_eq!(section_of_world([f32::INFINITY, 0.0, 0.0]), None);
}

#[test]
fn la_vecindad_de_secciones_es_la_3x3x3_y_no_desborda() {
    assert!(sections_are_neighbors([0, 0, 0], [1, -1, 1]));
    assert!(sections_are_neighbors([-5, 7, -9], [-5, 7, -9]));
    assert!(!sections_are_neighbors([0, 0, 0], [2, 0, 0]));
    assert!(!sections_are_neighbors([-1, 0, 0], [1, 0, 0]));
    assert!(sections_are_neighbors(
        [i32::MIN, i32::MAX, 0],
        [i32::MIN, i32::MAX, 1]
    ));
    assert!(!sections_are_neighbors([i32::MIN, 0, 0], [i32::MAX, 0, 0]));
}

#[test]
fn el_selector_valida_el_tier_y_la_histeresis() {
    assert!(LightSelector::new(0).is_err());
    assert!(LightSelector::new(33).is_err());
    for value in [1u8, 4, 8, 16, 32] {
        assert!(LightSelector::new(value).is_ok(), "tier {value}");
    }
    assert!(LightSelector::with_hysteresis(8, f32::NAN).is_err());
    assert!(LightSelector::with_hysteresis(8, -0.1).is_err());
    assert!(LightSelector::with_hysteresis(8, 1.1).is_err());
}

#[test]
fn la_antorcha_se_reserva_en_las_27_secciones_aunque_el_cupo_este_lleno() {
    let hand = DynamicLight::new(
        LightId::HAND,
        LightKind::Hand,
        [0.0, 0.0, -5.0],
        11.0,
        [1.0, 0.5, 0.2],
        1.0,
    )
    .expect("antorcha");
    let strong = light(20, [16.0, 16.0, 16.0], 20.0, 5.0);
    let prepared = prepared_from(&[strong, hand]);
    let mut selector = LightSelector::new(1).expect("tier 1");
    let player = [0, 0, 0];
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let key = [dx, dy, dz];
                let selection = selector.select(key, section_aabb(key), &prepared, player);
                assert_eq!(
                    selection.count(),
                    1,
                    "sección vecina {key:?} debe reservar la antorcha"
                );
                assert_eq!(selection.id(0), Some(LightId::HAND));
                assert!(selector.last_hand_forced());
            }
        }
    }
    // Una sección lejana no fuerza la antorcha; solo entra si su esfera toca el AABB.
    let far = [5, 5, 5];
    let selection = selector.select(far, section_aabb(far), &prepared, player);
    assert!(!selector.last_hand_forced());
    assert!(selection.count() <= 1);
    if selection.count() == 1 {
        assert_eq!(
            selection.id(0),
            Some(id(20)),
            "la luz fuerte es la candidata"
        );
    }

    // En una sección vecina, el AABB no importa: la antorcha está aunque no lo toque.
    let hand_far = DynamicLight::new(
        LightId::HAND,
        LightKind::Hand,
        [500.0, 500.0, 500.0],
        11.0,
        [1.0, 0.5, 0.2],
        1.0,
    )
    .expect("antorcha");
    let prepared = prepared_from(&[hand_far]);
    let selection = selector.select([-1, 1, -1], section_aabb([-1, 1, -1]), &prepared, player);
    assert_eq!(selection.id(0), Some(LightId::HAND));
}

#[test]
fn la_histeresis_retiene_en_perturbaciones_pequenas_y_cede_ante_una_mejor() {
    let a_light = light(10, [16.0, 16.0, -5.0], 10.0, 1.0);
    let b_light = light(20, [16.0, 16.0, -6.0], 10.0, 1.0);
    let key = [0, 0, 0];
    let aabb = section_aabb(key);
    let mut selector = LightSelector::new(1).expect("tier 1");
    let prepared = prepared_from(&[a_light, b_light]);
    let first = selector.select(key, aabb, &prepared, [0, 0, 0]);
    assert_eq!(
        first.id(0),
        Some(id(10)),
        "A más cerca empieza seleccionada"
    );

    // B se acerca pero sigue por detrás de A con el bonus del 20 %: A se retiene.
    let b_better = light(20, [16.0, 16.0, -4.5], 10.0, 1.0);
    let prepared = prepared_from(&[a_light, b_better]);
    let second = selector.select(key, aabb, &prepared, [0, 0, 0]);
    assert_eq!(
        second.id(0),
        Some(id(10)),
        "una perturbación pequeña no debe hacer popping"
    );

    // B claramente mejor (2x de puntuación): sustituye a A.
    let b_clear = light(20, [16.0, 16.0, -1.0], 10.0, 1.0);
    let prepared = prepared_from(&[a_light, b_clear]);
    let third = selector.select(key, aabb, &prepared, [0, 0, 0]);
    assert_eq!(
        third.id(0),
        Some(id(20)),
        "una luz claramente mejor no queda bloqueada"
    );
}

#[test]
fn la_histeresis_es_por_id_cuando_cambian_los_indices_del_ubo() {
    let a_light = light(10, [16.0, 16.0, -5.0], 10.0, 1.0);
    let b_light = light(20, [16.0, 16.0, -5.1], 10.0, 1.0);
    let key = [0, 0, 0];
    let aabb = section_aabb(key);
    let mut selector = LightSelector::new(1).expect("tier 1");
    // A gana por poco y queda retenida.
    let prepared = prepared_from(&[a_light, b_light]);
    let first = selector.select(key, aabb, &prepared, [0, 0, 0]);
    assert_eq!(first.id(0), Some(id(10)));

    // Un id menor entra en la lista global y desplaza todos los índices: A pasa de 0 a 1.
    // La luz 5 queda fuera del AABB (no compite), pero su id menor desplaza el índice.
    let mut lights = vec![light(5, [16.0, 16.0, 100.0], 10.0, 0.5), a_light, b_light];
    let prepared = prepared_from(&lights);
    assert_eq!(prepared.index_of(id(10)), Some(1));
    let second = selector.select(key, aabb, &prepared, [0, 0, 0]);
    assert_eq!(
        second.id(0),
        Some(id(10)),
        "la histéresis debe seguir al ID, no al índice 0"
    );
    let payload = second.to_payload(&prepared).expect("payload");
    assert_eq!(payload.indices[0], 1, "el índice subido es el actual de A");
    assert_eq!(payload.count, 1);

    // El reordenamiento inverso (id mayor) también conserva el id seleccionado.
    lights.reverse();
    let prepared = prepared_from(&lights);
    let third = selector.select(key, aabb, &prepared, [0, 0, 0]);
    assert_eq!(third.id(0), Some(id(10)));
}

#[test]
fn una_luz_retirada_o_fuera_de_radio_deja_de_estar_activa() {
    let a_light = light(10, [16.0, 16.0, 0.0], 10.0, 1.0);
    let b_light = light(20, [16.0, 16.0, 0.0], 10.0, 1.0);
    let key = [0, 0, 0];
    let aabb = section_aabb(key);
    let mut selector = LightSelector::new(8).expect("tier");
    let prepared = prepared_from(&[a_light, b_light]);
    let both = selector.select(key, aabb, &prepared, [0, 0, 0]);
    assert_eq!(both.count(), 2);

    // Se retira A: no puede quedar seleccionada por historial.
    let prepared = prepared_from(&[b_light]);
    let only_b = selector.select(key, aabb, &prepared, [0, 0, 0]);
    assert_eq!(only_b.count(), 1);
    assert_eq!(only_b.id(0), Some(id(20)));
    assert!(only_b.to_payload(&prepared).is_ok());

    // B sale de radio: la sección queda sin luces y el payload se vacía.
    let far = light(20, [16.0, 16.0, 100.0], 10.0, 1.0);
    let prepared = prepared_from(&[far]);
    let none = selector.select(key, aabb, &prepared, [0, 0, 0]);
    assert_eq!(none.count(), 0);
    assert!(none.is_empty());
    assert_eq!(
        none.to_payload(&prepared).expect("payload vacío"),
        SectionLightData::empty()
    );
}

#[test]
fn una_seleccion_con_un_id_ausente_no_se_resuelve() {
    let a_light = light(10, [16.0, 16.0, 0.0], 10.0, 1.0);
    let key = [0, 0, 0];
    let mut selector = LightSelector::new(8).expect("tier");
    let prepared = prepared_from(&[a_light]);
    let selection = selector.select(key, section_aabb(key), &prepared, [0, 0, 0]);
    let empty = prepared_from(&[]);
    assert_eq!(
        selection.to_payload(&empty),
        Err(LightError::StaleSelection)
    );
}

#[test]
fn todos_los_tiers_recortan_al_numero_configurado_de_forma_determinista() {
    let mut lights = Vec::new();
    for index in 0..64u32 {
        lights.push(light(
            100 + index,
            [16.0, 16.0, -5.0 - index as f32 * 0.01],
            12.0,
            1.0,
        ));
    }
    let prepared = prepared_from(&lights);
    assert_eq!(prepared.len(), 64);
    let key = [0, 0, 0];
    for tier in [4u8, 8, 16, 32] {
        let mut selector = LightSelector::new(tier).expect("tier");
        let selection = selector.select(key, section_aabb(key), &prepared, [0, 0, 0]);
        assert_eq!(selection.count(), u32::from(tier), "tier {tier}");
        let payload = selection.to_payload(&prepared).expect("payload");
        assert_eq!(payload.count, u32::from(tier));
        // La selección es determinista y los índices están dentro del UBO global.
        let mut second = LightSelector::new(tier).expect("tier");
        let again = second.select(key, section_aabb(key), &prepared, [0, 0, 0]);
        assert_eq!(selection, again);
        assert!(payload
            .indices
            .iter()
            .take(tier as usize)
            .all(|index| *index < 64));
    }
}

#[test]
fn secciones_negativas_y_vecinas_comparten_borde() {
    let key = [-1, -1, -1];
    let aabb = section_aabb(key);
    // Luz justo fuera de la esquina (0,0,0) a distancia 1 en diagonal.
    let corner = light(10, [1.0, 1.0, 1.0], (3.0f32).sqrt(), 1.0);
    let mut selector = LightSelector::new(4).expect("tier");
    let prepared = prepared_from(&[corner]);
    let selection = selector.select(key, aabb, &prepared, [0, 0, 0]);
    assert_eq!(selection.count(), 1);
    // La sección vecina [0,0,0] también la toca en su esquina.
    let neighbour = selector.select([0, 0, 0], section_aabb([0, 0, 0]), &prepared, [0, 0, 0]);
    assert_eq!(neighbour.count(), 1);
    // Una sección que no toca la esfera no la selecciona.
    let far = selector.select([2, 2, 2], section_aabb([2, 2, 2]), &prepared, [0, 0, 0]);
    assert_eq!(far.count(), 0);
}

#[test]
fn aabb_invalido_no_panica_y_olvida_el_historial() {
    let prepared = prepared_from(&[light(10, [0.0; 3], 10.0, 1.0)]);
    let mut selector = LightSelector::new(8).expect("tier");
    let key = [0, 0, 0];
    let _ = selector.select(key, section_aabb(key), &prepared, [0, 0, 0]);
    assert_eq!(selector.tracked_sections(), 1);
    let selection = selector.select(
        key,
        ([f32::NAN, 0.0, 0.0], [32.0, 32.0, 32.0]),
        &prepared,
        [0, 0, 0],
    );
    assert!(selection.is_empty());
    assert_eq!(selector.tracked_sections(), 0);
}

#[test]
fn forget_section_acota_el_historial() {
    let prepared = prepared_from(&[light(10, [0.0; 3], 10.0, 1.0)]);
    let mut selector = LightSelector::new(8).expect("tier");
    for index in 0..10 {
        let key = [index, 0, 0];
        let _ = selector.select(key, section_aabb(key), &prepared, [0, 0, 0]);
    }
    assert_eq!(selector.tracked_sections(), 10);
    selector.forget_section([0, 0, 0]);
    assert_eq!(selector.tracked_sections(), 9);
    selector.clear();
    assert_eq!(selector.tracked_sections(), 0);
}

#[test]
fn el_payload_rechaza_indices_fuera_del_ubo() {
    assert!(SectionLightData::new(&[0, 63]).is_ok());
    assert_eq!(
        SectionLightData::new(&[64]),
        Err(LightError::SectionPayload)
    );
    assert_eq!(
        SectionLightData::new(&[0; 33]),
        Err(LightError::SectionPayload)
    );
}

#[test]
fn limites_incoherentes_o_nan_no_anulan_la_validacion() {
    let valid = light(1, [0.0; 3], 8.0, 1.0);
    let cases = [
        LightLimits {
            max_color: f32::NAN,
            ..LightLimits::default()
        },
        LightLimits {
            max_intensity: f32::INFINITY,
            ..LightLimits::default()
        },
        LightLimits {
            max_abs_position: f32::NAN,
            ..LightLimits::default()
        },
        LightLimits {
            min_radius: 0.0,
            ..LightLimits::default()
        },
        LightLimits {
            min_radius: 8.0,
            max_radius: 4.0,
            ..LightLimits::default()
        },
        LightLimits {
            max_abs_position: MAX_SAFE_ABS_POSITION * 2.0,
            ..LightLimits::default()
        },
    ];
    for limits in cases {
        assert_eq!(
            valid.validate(&limits),
            Err(LightError::Limits),
            "un límite inválido no puede desactivar la validación: {limits:?}"
        );
    }
}

#[test]
fn valores_derivados_no_representables_se_rechazan_sin_clamp() {
    let mut extreme = light(500, [0.0; 3], 8.0, 1.0);
    extreme.color = [1.0e30; 3];
    extreme.intensity = 1.0e30;
    let limits = LightLimits {
        max_color: 1.0e30,
        max_intensity: 1.0e30,
        ..LightLimits::default()
    };
    assert_eq!(
        extreme.validate(&limits),
        Err(LightError::Representation),
        "color*intensidad infinito debe rechazarse, no recortarse"
    );
    assert_eq!(extreme.gpu(), Err(LightError::Representation));
    let prepared = PreparedLights::prepare(&[extreme], [0.0; 3], &large_view(), &limits);
    assert!(prepared.is_empty());
    assert_eq!(prepared.dropped(), 1);

    let mut huge_radius = light(501, [0.0; 3], 8.0, 1.0);
    huge_radius.radius = 1.0e30;
    let radius_limits = LightLimits {
        max_radius: 1.0e30,
        ..LightLimits::default()
    };
    assert_eq!(
        huge_radius.validate(&radius_limits),
        Err(LightError::Radius),
        "r^2 infinito no cabe en el uniform"
    );

    // Los límites personalizados grandes no cambian la aceptación de valores ordinarios.
    let ordinary = light(502, [1.0, 2.0, 3.0], 8.0, 1.0);
    assert!(ordinary.validate(&limits).is_ok());
    let gpu = ordinary.gpu().expect("gpu finita");
    assert!(gpu.pos_radius.iter().all(|value| value.is_finite()));
    assert!(gpu.color_intensity.iter().all(|value| value.is_finite()));
}

#[test]
fn el_selector_no_panica_con_una_lista_global_vacia() {
    let prepared = prepared_from(&[]);
    let mut selector = LightSelector::new(32).expect("tier");
    for key in [[0, 0, 0], [-100, 5, 7], [i32::MAX, i32::MIN, 0]] {
        let selection = selector.select(key, section_aabb(key), &prepared, [0, 0, 0]);
        assert!(selection.is_empty());
    }
}

#[test]
fn el_tier_se_cambia_en_caliente_y_conserva_la_histeresis_y_la_validez() {
    // F7-P8: la degradación cambia solo este número. La prueba fija que el cambio es
    // inmediato, que conserva el historial por id y que un valor inválido no deja el
    // selector en un estado roto (se conserva el tier anterior).
    let mut lights = Vec::new();
    for index in 0..64u32 {
        lights.push(light(
            100 + index,
            [16.0, 16.0, -5.0 - index as f32 * 0.01],
            12.0,
            1.0,
        ));
    }
    let prepared = prepared_from(&lights);
    let key = [0, 0, 0];
    let mut selector = LightSelector::new(32).expect("tier 32");
    let before = selector.select(key, section_aabb(key), &prepared, [0, 0, 0]);
    assert_eq!(before.count(), 32);
    let previous_ids: Vec<u32> = before.ids().to_vec();

    // Bajar el tier recorta de inmediato y los ids retenidos son el prefijo del mismo
    // conjunto (la histéresis previa sigue puntuando, no se reinicia).
    selector.set_per_section(4).expect("tier 4");
    assert_eq!(selector.per_section(), 4);
    let after = selector.select(key, section_aabb(key), &prepared, [0, 0, 0]);
    assert_eq!(after.count(), 4);
    assert_eq!(after.ids(), &previous_ids[..4]);

    // Un valor inválido se rechaza y conserva el tier vigente.
    for invalid in [0u8, 33, 255] {
        assert!(
            selector.set_per_section(invalid).is_err(),
            "tier inválido {invalid}"
        );
        assert_eq!(selector.per_section(), 4);
    }

    // Subir el tier vuelve a llenar hasta el nuevo límite con la misma lista global.
    selector.set_per_section(16).expect("tier 16");
    let back = selector.select(key, section_aabb(key), &prepared, [0, 0, 0]);
    assert_eq!(back.count(), 16);
    assert_eq!(back.ids(), &previous_ids[..16]);
    // Determinismo: el mismo cambio aplicado en otro selector da la misma selección.
    let mut replay = LightSelector::new(32).expect("tier 32");
    let _ = replay.select(key, section_aabb(key), &prepared, [0, 0, 0]);
    replay.set_per_section(4).expect("tier 4");
    assert_eq!(
        replay.select(key, section_aabb(key), &prepared, [0, 0, 0]),
        after
    );
}
