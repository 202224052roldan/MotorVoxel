//! Pruebas de CPU de la recarga de capa (F4 · P9).
//!
//! No necesitan GPU: comprueban el contrato de la generación (determinismo, variante de
//! sesión, aislamiento de capas y validación de rangos). La comprobación en GPU de que el
//! array cambia byte a byte está en `crate::p9_tests` (`#[ignore]`).

use super::*;
use vx_core::tex::mips::{self, TILE_MIP_BYTES};
use vx_core::tex::{CAP, LAYERS, MIPS};

/// Capa real usada como caso concreto en varias pruebas: grava.
const LAYER_GRAVEL: u16 = 11;

#[test]
fn la_variante_cero_reproduce_byte_a_byte_lo_que_se_sube_al_arrancar() {
    let map = TileMap::new();
    let startup = mips::render_all_mips(&map);
    assert_eq!(startup.len(), usize::from(LAYERS));
    for layer in 0..LAYERS {
        let reloaded = render_layer_mips(&map, layer, 0)
            .unwrap_or_else(|error| panic!("la capa {layer} debe regenerarse: {error}"));
        assert_eq!(
            reloaded.bytes(),
            startup.layer(layer).bytes(),
            "la capa {layer} con variante 0 debe ser idéntica al arranque"
        );
        assert_eq!(reloaded.byte_len(), TILE_MIP_BYTES);
    }
}

#[test]
fn la_variante_de_sesion_es_determinista_y_cambia_los_bytes() {
    let map = TileMap::new();
    for layer in 0..LAYERS {
        let base = render_layer_mips(&map, layer, 0).expect("variante 0");
        let variant = render_layer_mips(&map, layer, 7).expect("variante 7");
        let repeat = render_layer_mips(&map, layer, 7).expect("variante 7 repetida");
        assert_eq!(
            variant.bytes(),
            repeat.bytes(),
            "la misma variante debe dar los mismos bytes (capa {layer})"
        );
        assert_ne!(
            variant.bytes(),
            base.bytes(),
            "la variante 7 debe cambiar la imagen de la capa {layer}"
        );
        assert_eq!(variant.byte_len(), base.byte_len());
    }
}

#[test]
fn cada_variante_mezcla_la_semilla_de_forma_distinta() {
    let map = TileMap::new();
    let base = layer_seed(&map, LAYER_GRAVEL, 0).expect("semilla base");
    let mut seeds = std::collections::HashSet::new();
    for variant in 1..=8 {
        let seed = layer_seed(&map, LAYER_GRAVEL, variant).expect("semilla de variante");
        assert_ne!(
            seed, base,
            "la variante {variant} no debe repetir la semilla base"
        );
        assert!(
            seeds.insert(seed),
            "semilla repetida para la variante {variant}"
        );
    }
    assert_eq!(variant_seed(0), variant_seed(0));
    assert_ne!(variant_seed(1), variant_seed(2));
}

#[test]
fn la_capa_fuera_de_rango_o_desconocida_se_rechaza_con_contexto() {
    let map = TileMap::new();
    for layer in [LAYERS, LAYERS + 1, CAP - 1, u16::MAX] {
        match render_layer_mips(&map, layer, 1) {
            Err(ReloadError::LayerOutOfRange { layer: l, layers }) => {
                assert_eq!(l, layer);
                assert_eq!(layers, LAYERS);
            }
            other => panic!("la capa {layer} debía rechazarse y devolvió {other:?}"),
        }
    }
    assert!(render_layer_mips(&map, 0, 1).is_ok());
    assert_eq!(layer_tile(&map, LAYERS), None);
    assert_eq!(
        layer_tile(&map, LAYER_GRAVEL),
        Some(TileId::Gravel),
        "la identidad de la capa no se asume por índice"
    );
}

#[test]
fn la_recarga_aislada_conserva_las_otras_capas_y_el_tamano_de_la_cadena() {
    let map = TileMap::new();
    let startup = mips::render_all_mips(&map);
    let reloaded = render_layer_mips(&map, LAYER_GRAVEL, 3).expect("capa de grava variante 3");

    // La capa recargada cambia y ninguna de las otras 18.
    assert_ne!(
        reloaded.bytes(),
        startup.layer(LAYER_GRAVEL).bytes(),
        "la capa recargada debe cambiar"
    );
    for layer in 0..LAYERS {
        if layer == LAYER_GRAVEL {
            continue;
        }
        assert_eq!(
            startup.layer(layer).bytes(),
            mips::render_all_mips(&map).layer(layer).bytes(),
            "ninguna otra capa debe cambiar (capa {layer})"
        );
    }
    assert_eq!(reloaded.byte_len(), TILE_MIP_BYTES);
    assert_eq!(usize::from(LAYERS) * TILE_MIP_BYTES, mips::LAYERS_MIP_BYTES);
}

#[test]
fn la_validacion_del_contrato_rechaza_cadenas_y_capas_incorrectas() {
    let map = TileMap::new();
    let chain = render_layer_mips(&map, LAYER_GRAVEL, 0).expect("cadena");
    let levels: Vec<&[u8]> = (0..MIPS).map(|mip| chain.level(mip)).collect();
    assert!(validate_layer(LAYER_GRAVEL, u32::from(CAP), &levels).is_ok());

    // Capa fuera del array.
    let error = validate_layer(CAP, u32::from(CAP), &levels).expect_err("capa fuera del array");
    assert!(format!("{error}").contains("fuera del array"), "{error}");

    // Número de niveles incorrecto.
    let error =
        validate_layer(LAYER_GRAVEL, u32::from(CAP), &levels[..5]).expect_err("faltan niveles");
    assert!(format!("{error}").contains("5 niveles"), "{error}");

    // Nivel con tamaño incorrecto.
    let mut wrong = levels.clone();
    wrong[2] = &levels[2][..levels[2].len() - 4];
    let error = validate_layer(LAYER_GRAVEL, u32::from(CAP), &wrong).expect_err("nivel corto");
    assert!(format!("{error}").contains("nivel 2"), "{error}");
}
