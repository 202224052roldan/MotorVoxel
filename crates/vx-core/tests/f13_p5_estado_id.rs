//! F13-P5 — estado dentro del id: API, y el mundo con estado 0 es el de antes.
//!
//! Este archivo es un **oráculo independiente** del código que vigila:
//!
//! * los hashes del mundo están transcritos a mano desde 'contrato_paleta' **antes** de
//!   F13-P5 (cuando el id era el número de material) y se reproducen mapeando
//!   'material_of': si esto pasa, el mundo generado es idéntico en materiales y solo
//!   cambiaron los valores del id;
//! * la opacidad, la emisión, la capa de textura y el filtro de luz se comparan entre el
//!   estado 0 y estados != 0 con las tablas de F4 declaradas aquí, no con el código nuevo;
//! * la luz de cielo y de bloque se comparan byte a byte entre una columna con estados y la
//!   misma columna con estado 0.

use std::sync::Arc;

use vx_core::block_light::{propagate as propagate_block, EmissionTable};
use vx_core::boxels::{is_solid, BoxelEdits, Shape, ShapeError};
use vx_core::gen::{generate_section, WorldKind};
use vx_core::sky::{propagate as propagate_sky, transmission_cost, SkyColumnSource};
use vx_core::tex::TileMap;
use vx_core::{
    block_id, is_opaque, material_id, material_of, same_material, state_of, with_state, BlockId,
    BlockIdExt, Section, AIR, GOLD_ORE, LEAVES, MATERIAL_COUNT, MATERIAL_MASK, MAX_STATE, SEC,
    STONE, WATER,
};

/// Altura de columna usada en las pruebas de luz (3 secciones, la de los mundos clásicos).
const HEIGHT: usize = 3 * SEC;

#[test]
fn el_id_va_y_vuelve_para_todos_los_materiales_y_estados() {
    for material in 0..MATERIAL_COUNT as u8 {
        for state in 0..=MAX_STATE {
            let id = block_id(material, state);
            // Formato literal de la spec §7.1: material << 5 | estado.
            assert_eq!(id, ((material as BlockId) << 5) | state as BlockId);
            assert_eq!(id & 0x1F, state as BlockId, "estado en los 5 bits bajos");
            assert_eq!(
                id & MATERIAL_MASK,
                block_id(material, 0),
                "material en los altos"
            );
            // Accesores funcionales y de trait.
            assert_eq!(material_of(id), material);
            assert_eq!(state_of(id), state);
            assert_eq!(material_id(id), block_id(material, 0));
            assert_eq!(id.material(), material);
            assert_eq!(id.state(), state);
            assert_eq!(id.material_id(), block_id(material, 0));
            assert_eq!(id.with_state(0), block_id(material, 0));
            assert_eq!(with_state(id, MAX_STATE), block_id(material, MAX_STATE));
            // El id de estado 0 no toca el estado de otro id al compararlo.
            assert!(same_material(id, block_id(material, 0)));
            assert_eq!(state_of(block_id(material, 0)), 0);
        }
    }
}

#[test]
fn el_estado_no_se_puede_salir_de_cinco_bits() {
    // No se recorta en silencio: 32 no es un estado válido.
    let resultado = std::panic::catch_unwind(|| block_id(1, MAX_STATE + 1));
    assert!(resultado.is_err(), "un estado de 32 debe rechazarse");
}

#[test]
fn la_semantica_de_material_no_depende_del_estado() {
    let tiles = TileMap::new();
    let emisores = EmissionTable::new([(GOLD_ORE, 8)]).expect("tabla válida");
    for material in 0..MATERIAL_COUNT as u8 {
        let base = block_id(material, 0);
        for state in [0u8, 1, 7, 15, MAX_STATE] {
            let id = block_id(material, state);
            assert_eq!(
                is_opaque(id),
                is_opaque(base),
                "opacidad m={material} e={state}"
            );
            assert_eq!(
                is_solid(id),
                is_solid(base),
                "solidez m={material} e={state}"
            );
            assert_eq!(
                transmission_cost(id),
                transmission_cost(base),
                "filtro de luz m={material} e={state}"
            );
            for dir in 0..6 {
                assert_eq!(
                    tiles.layer(id, dir),
                    tiles.layer(base, dir),
                    "capa m={material} e={state} cara={dir}"
                );
                assert_eq!(tiles.try_layer(id, dir), tiles.try_layer(base, dir));
            }
            assert_eq!(
                emisores.emission(id),
                emisores.emission(base),
                "emisión m={material} e={state}"
            );
        }
    }
    // La emisión es del material: una fila con estado se normaliza a la fila del material.
    assert_eq!(emisores.emission(GOLD_ORE), 8);
    assert_eq!(emisores.emission(with_state(GOLD_ORE, 5)), 8);
    let con_estado = EmissionTable::new([(with_state(GOLD_ORE, 5), 8)]).expect("válida");
    assert_eq!(
        con_estado, emisores,
        "la tabla no distingue estados del material"
    );
    assert_eq!(con_estado.entries(), emisores.entries());
}

/// (mundo, sy) -> hash de bloques **antes** de F13-P5 (el id era el número de material).
///
/// Transcrito a mano desde 'crates/vx-core/tests/contrato_paleta.rs' en la base 9119431.
const GOLDEN_MUNDO_ANTES: &[((&str, i32), u64)] = &[
    (("Plain", 1), 0xcfa622a4001a0f37),
    (("Plain", 2), 0x8f6955bf94ec2325),
    (("Caves", 1), 0x7c2c886156967c99),
    (("Caves", 2), 0x99745acc0f626cb2),
    (("City", 1), 0x8cf65349c9af5121),
    (("City", 2), 0xb4ab3b24fe714779),
];

fn kind(name: &str) -> WorldKind {
    match name {
        "Plain" => WorldKind::Plain,
        "Caves" => WorldKind::Caves,
        "City" => WorldKind::City,
        _ => unreachable!(),
    }
}

/// Hash del mundo mapeando cada id a su **material**: la identidad que congelaba el
/// contrato anterior, que no sabía de estados.
fn hash_materiales(s: &Section) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                h ^= material_of(s.get(x, y, z)) as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    h
}

#[test]
fn el_mundo_con_estado_cero_es_el_mismo_de_antes() {
    for &((name, sy), esperado) in GOLDEN_MUNDO_ANTES {
        let s = generate_section(kind(name), 0, sy, 0, 20261027);
        assert_eq!(
            hash_materiales(&s),
            esperado,
            "{name}/sy={sy}: el mundo cambió de material (no es un cambio de id)"
        );
        // Y en F13-P5 el mundo generado lleva estado 0 en todas las celdas.
        for y in 0..32 {
            for z in 0..32 {
                for x in 0..32 {
                    assert_eq!(
                        state_of(s.get(x, y, z)),
                        0,
                        "{name}/sy={sy}: celda ({x},{y},{z}) con estado != 0"
                    );
                }
            }
        }
    }
}

#[test]
fn el_id_nuevo_no_cambia_la_generacion_entre_corridas() {
    for kind in [WorldKind::Plain, WorldKind::Caves, WorldKind::City] {
        let a = generate_section(kind, 3, 1, -2, 20261027);
        let b = generate_section(kind, 3, 1, -2, 20261027);
        assert_eq!(a.palette(), b.palette(), "{kind:?}: paleta distinta");
        // Mismo contenido reconstruido por la otra vía de construcción.
        let c = Section::from_fn(|x, y, z| b.get(x, y, z));
        assert_eq!(a.palette(), c.palette(), "{kind:?}: from_fn != from_raw");
        for y in 0..32 {
            for z in 0..32 {
                for x in 0..32 {
                    assert_eq!(a.get(x, y, z), c.get(x, y, z), "{kind:?}");
                }
            }
        }
    }
}

#[test]
fn f6_las_ediciones_guardan_el_estado_y_no_confunden_materiales() {
    let piedra_gastada = block_id(1, 3);
    let mut ediciones = BoxelEdits::default();
    let forma = Shape::rectangular([16, 16, 16]).expect("forma válida");
    ediciones
        .place([0, 0, 0], &forma, piedra_gastada, |_| Some(AIR))
        .expect("colocación válida");
    // El estado se guarda tal cual en la capa de edición.
    for x in 0..8 {
        for y in 0..8 {
            for z in 0..8 {
                assert_eq!(
                    ediciones.sample([0, 0, 0], [x, y, z], AIR),
                    piedra_gastada,
                    "la edición perdió el estado"
                );
            }
        }
    }
    // Colocar el mismo material con otro estado tampoco se confunde: la capa guarda el id
    // completo, y el muestreo de la pieza devuelve el estado concreto.
    let mut otras = BoxelEdits::default();
    otras
        .place([0, 0, 0], &forma, block_id(1, 9), |_| Some(AIR))
        .expect("colocación válida");
    assert_eq!(otras.sample([0, 0, 0], [2, 2, 2], AIR), block_id(1, 9));
    assert_ne!(otras.sample([0, 0, 0], [2, 2, 2], AIR), piedra_gastada);
    // El estado no convierte en sólido lo que no lo es (agua, hierba alta).
    assert_eq!(
        otras.place([0, 0, 0], &forma, block_id(5, 1), |_| Some(AIR)),
        Err(ShapeError::Material)
    );
    assert_eq!(
        otras.place([0, 0, 0], &forma, block_id(16, 2), |_| Some(AIR)),
        Err(ShapeError::Material)
    );
    assert!(is_solid(piedra_gastada));
    assert!(
        !is_solid(block_id(5, 9)),
        "el agua con estado sigue sin ser sólida"
    );
    assert!(
        !is_solid(block_id(16, 2)),
        "la planta con estado sigue sin ser sólida"
    );
}

/// Relleno determinista de una columna de prueba: suelo de piedra, un charco de agua y una
/// hoja suelta. El estado del agua y de la hoja es el parámetro que se varía.
fn relleno(x: i32, y: i32, z: i32, estado_agua: u8, estado_hojas: u8) -> BlockId {
    if y < 8 {
        STONE
    } else if y < 12 && (0..8).contains(&x) && (0..8).contains(&z) {
        block_id(5, estado_agua)
    } else if (x, y, z) == (12, 20, 12) {
        block_id(7, estado_hojas)
    } else {
        AIR
    }
}

fn columna(estado_agua: u8, estado_hojas: u8) -> SkyColumnSource {
    let mut source = SkyColumnSource::new(HEIGHT).expect("altura válida");
    let high = HEIGHT / SEC;
    for dz in -1..=1i8 {
        for dx in -1..=1i8 {
            let sections = (0..high)
                .map(|sy| {
                    Arc::new(Section::from_fn(|lx, ly, lz| {
                        relleno(
                            i32::from(dx) * SEC as i32 + lx as i32,
                            sy as i32 * SEC as i32 + ly as i32,
                            i32::from(dz) * SEC as i32 + lz as i32,
                            estado_agua,
                            estado_hojas,
                        )
                    }))
                })
                .collect();
            source
                .set_column([dx, dz], sections, vec![None; high])
                .expect("columna válida");
        }
    }
    source
}

#[test]
fn la_luz_de_cielo_no_cambia_si_las_celdas_llevan_estado() {
    let plano = columna(0, 0);
    let con_estado = columna(9, 5);
    // La escena de verdad tiene agua y hojas; si no, la prueba no diría nada.
    let secciones = plano.column_sections([0, 0]).expect("columna central");
    assert_eq!(
        material_of(secciones[0].get(2, 10, 2)),
        5,
        "la columna de prueba debe tener agua"
    );
    assert_eq!(
        material_of(secciones[0].get(12, 20, 12)),
        7,
        "la columna de prueba debe tener hojas"
    );
    let a = propagate_sky(&plano).expect("cielo del plano");
    let b = propagate_sky(&con_estado).expect("cielo con estado");
    assert_eq!(a.sections.len(), b.sections.len());
    for (plana, con) in a.sections.iter().zip(&b.sections) {
        assert_eq!(
            plana.as_bytes(),
            con.as_bytes(),
            "la luz de cielo cambió solo por poner estado en agua/hojas"
        );
    }
    // Y hay luz que perder, no es una escena oscura.
    let celda = a.sections[0].get(2, 12, 2).expect("celda de aire").sky();
    assert!(celda > 0, "la celda sobre el agua debe tener cielo");
}

#[test]
fn la_luz_de_bloque_no_cambia_si_el_emisor_lleva_estado() {
    let emisores = EmissionTable::new([(GOLD_ORE, 15)]).expect("tabla válida");
    // Columna con una fuente de oro en el centro del aire.
    let con_fuente = |estado: u8| {
        let mut source = SkyColumnSource::new(HEIGHT).expect("altura válida");
        let high = HEIGHT / SEC;
        for dz in -1..=1i8 {
            for dx in -1..=1i8 {
                let sections = (0..high)
                    .map(|sy| {
                        Arc::new(Section::from_fn(|lx, ly, lz| {
                            let x = i32::from(dx) * SEC as i32 + lx as i32;
                            let y = sy as i32 * SEC as i32 + ly as i32;
                            let z = i32::from(dz) * SEC as i32 + lz as i32;
                            if y < 4 {
                                STONE
                            } else if (x, y, z) == (4, 8, 4) {
                                with_state(GOLD_ORE, estado)
                            } else {
                                AIR
                            }
                        }))
                    })
                    .collect();
                source
                    .set_column([dx, dz], sections, vec![None; high])
                    .expect("columna válida");
            }
        }
        source
    };
    let sin = propagate_block(&con_fuente(0), &emisores).expect("luz sin estado");
    let con = propagate_block(&con_fuente(6), &emisores).expect("luz con estado");
    for (plana, otra) in sin.sections.iter().zip(&con.sections) {
        assert_eq!(
            plana.as_bytes(),
            otra.as_bytes(),
            "la luz de bloque cambió solo por el estado del emisor"
        );
    }
    let nivel = sin.sections[0].get(5, 8, 4).expect("celda vecina").block();
    assert_eq!(nivel, 14, "la fuente debe iluminar a su vecina a 14");
}

#[test]
fn el_estado_no_altera_el_tamano_por_seccion() {
    // Mismo contenido material con y sin estado: mismos bytes (la paleta tiene los mismos
    // ids distintos en el caso sin estado y el índice sigue siendo de 8 bits).
    let sin: Section = Section::uniform(STONE);
    let con: Section = Section::uniform(with_state(STONE, 7));
    assert_eq!(sin.bits_per_index(), con.bits_per_index());
    assert_eq!(sin.byte_size(), con.byte_size());
    assert_eq!(Section::uniform(AIR).byte_size(), 2);
    assert_eq!(LEAVES, block_id(7, 0));
    assert_eq!(WATER, block_id(5, 0));
}
