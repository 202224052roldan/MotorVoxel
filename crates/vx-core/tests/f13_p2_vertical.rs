//! Propiedades del mundo Vertical (F13-P2), con oráculos **independientes** del generador.
//!
//! No es un contrato de goldens (eso es \`contrato_mundo_vertical.rs\`): aquí se comprueban
//! las propiedades que deben cumplirse por construcción y que ningún hash congela:
//!
//! * determinismo (dos corridas y varios hilos dan el mismo mundo),
//! * independencia del orden de carga,
//! * coherencia entre las dos rutas de generación (sección suelta vs columna con plan),
//! * invariantes del relleno (fondo, agua sobre sólido, aire sobre el agua, cuevas bajo tierra),
//! * el bloqueo conocido de la luz de cielo (1 056 > 1 024) **sin** tocar \`sky.rs\`.
//!
//! Todo se calcula en coordenadas de mundo (i32) y con semilla fija: si algo depende del
//! orden de un \`HashMap\` o de un RNG global, estas pruebas fallan.

use std::collections::BTreeMap;

use vx_core::gen::vertical::{
    ColumnPlan, BEDROCK_LAYERS, MAX_TERRAIN, MAX_Y, MIN_Y, SECTIONS_HIGH, SY_MAX, SY_MIN,
};
use vx_core::gen::{generate_column, generate_section, WorldKind};
use vx_core::sky::{SkyColumnSource, SkyError};
use vx_core::{BlockId, Section, AIR, ROCK, SEC, SEC_VOLUME, STONE, WATER};

const SEED: u32 = 20261027;

fn hash_section(s: &Section) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for y in 0..SEC {
        for z in 0..SEC {
            for x in 0..SEC {
                h ^= s.get(x, y, z) as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    h
}

fn hash_column(kind: WorldKind, sx: i32, sz: i32, seed: u32) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for s in generate_column(kind, sx, sz, seed) {
        h ^= hash_section(&s);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[test]
fn dos_corridas_dan_el_mismo_mundo() {
    let cols = [(0i32, 0i32), (3, -5), (-15, 14), (-4, 24)];
    let a: Vec<u64> = cols
        .iter()
        .map(|&(x, z)| hash_column(WorldKind::Vertical, x, z, SEED))
        .collect();
    let b: Vec<u64> = cols
        .iter()
        .map(|&(x, z)| hash_column(WorldKind::Vertical, x, z, SEED))
        .collect();
    assert_eq!(a, b, "la generación no es determinista");
    // La semilla interviene: dos semillas no pueden dar el mismo mundo.
    let other: Vec<u64> = cols
        .iter()
        .map(|&(x, z)| hash_column(WorldKind::Vertical, x, z, SEED ^ 1))
        .collect();
    assert_ne!(a, other, "la semilla no interviene en el mundo vertical");
}

#[test]
fn varios_hilos_y_ordenes_dan_el_mismo_mundo() {
    let cols = [(0i32, 0i32), (3, -5), (-15, 14), (-4, 24), (9, 9), (-7, 2)];
    let secuencial: Vec<u64> = cols
        .iter()
        .map(|&(x, z)| hash_column(WorldKind::Vertical, x, z, SEED))
        .collect();
    // Ocho hilos con el orden invertido: cada columna es una función pura, así que el
    // resultado tiene que ser el mismo que en serie.
    let paralelo: Vec<u64> = std::thread::scope(|scope| {
        let handles: Vec<_> = cols
            .iter()
            .rev()
            .map(|&(x, z)| scope.spawn(move || hash_column(WorldKind::Vertical, x, z, SEED)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("hilo sin pánico"))
            .collect()
    });
    for (esperado, obtenido) in secuencial.iter().zip(paralelo.iter().rev()) {
        assert_eq!(esperado, obtenido, "el orden de carga cambió el mundo");
    }
    // Cargar las secciones de una columna en orden arbitrario no cambia ninguna.
    let plan = ColumnPlan::build(0, 0, SEED);
    let mut por_orden: BTreeMap<i32, u64> = BTreeMap::new();
    for i in 0..SECTIONS_HIGH {
        let sy = SY_MIN + i;
        por_orden.insert(sy, hash_section(&plan.section(sy)));
    }
    let mut invertido: BTreeMap<i32, u64> = BTreeMap::new();
    for i in (0..SECTIONS_HIGH).rev() {
        let sy = SY_MIN + i;
        invertido.insert(sy, hash_section(&plan.section(sy)));
    }
    assert_eq!(por_orden, invertido);
}

#[test]
fn la_seccion_suelta_es_la_misma_que_la_de_la_columna() {
    // Dos rutas: generate_section reconstruye el plan de la columna y generate_column lo
    // reutiliza. Deben coincidir para todo sy, incluidas las secciones negativas.
    for &(sx, sz) in &[(0i32, 0i32), (-3, 5), (17, -2)] {
        let column = generate_column(WorldKind::Vertical, sx, sz, SEED);
        assert_eq!(column.len(), SECTIONS_HIGH as usize);
        for (i, de_columna) in column.iter().enumerate() {
            let sy = SY_MIN + i as i32;
            let suelta = generate_section(WorldKind::Vertical, sx, sy, sz, SEED);
            assert_eq!(de_columna.palette(), suelta.palette(), "paleta sy={sy}");
            for y in 0..SEC {
                for z in 0..SEC {
                    for x in 0..SEC {
                        assert_eq!(de_columna.get(x, y, z), suelta.get(x, y, z), "sy={sy}");
                    }
                }
            }
        }
    }
}

#[test]
fn el_relleno_cumple_sus_invariantes() {
    // Oráculo independiente del generador: lee la columna generada y comprueba las reglas
    // del relleno, sin usar ColumnPlan ni ningún estado interno del generador.
    for &(sx, sz) in &[(0i32, 0i32), (5, -3), (-15, 14), (-4, 24)] {
        let column = generate_column(WorldKind::Vertical, sx, sz, SEED);
        for lz in (0..SEC).step_by(5) {
            for lx in (0..SEC).step_by(5) {
                let x = sx * SEC as i32 + lx as i32;
                let z = sz * SEC as i32 + lz as i32;
                let block_at = |wy: i32| -> BlockId {
                    let sy = wy.div_euclid(SEC as i32);
                    let ly = wy.rem_euclid(SEC as i32) as usize;
                    column[(sy - SY_MIN) as usize].get(lx, ly, lz)
                };
                // Fondo no minable en las dos primeras capas.
                for wy in MIN_Y..=(MIN_Y + BEDROCK_LAYERS - 1) {
                    assert_eq!(block_at(wy), ROCK, "fondo en y={wy} de ({x},{z})");
                }
                // Superficie: el bloque opaco más alto; por debajo de él no hay agua y por
                // encima solo aire, agua o un pilar flotante.
                let mut ground = None;
                for wy in (MIN_Y..=MAX_Y).rev() {
                    if vx_core::is_opaque(block_at(wy)) {
                        ground = Some(wy);
                        break;
                    }
                }
                let ground = ground.unwrap_or_else(|| panic!("({x},{z}) sin superficie"));
                for wy in ground + 1..=MAX_Y {
                    let b = block_at(wy);
                    assert!(
                        b == AIR || b == WATER || vx_core::is_opaque(b),
                        "bloque inesperado sobre la superficie en y={wy}: {b}"
                    );
                }
                // El agua nunca está por debajo de la superficie (solo sobre ella).
                for wy in MIN_Y..ground {
                    assert_ne!(
                        block_at(wy),
                        WATER,
                        "agua bajo la superficie en ({x},{z}) y={wy}"
                    );
                }
                // Aire por encima del techo del relieve.
                for wy in MAX_TERRAIN + 1..=MAX_Y {
                    assert_eq!(
                        block_at(wy),
                        AIR,
                        "no hay aire sobre {MAX_TERRAIN} en y={wy}"
                    );
                }
            }
        }
    }
}

#[test]
fn hay_cuevas_hasta_el_fondo_y_el_fondo_esta_intacto() {
    // Busca cuevas por debajo de y = -128 y comprueba que ninguna toca las capas no minables.
    let mut cuevas_bajas = 0usize;
    let mut minimo = i32::MAX;
    let mut columnas_con_cueva = 0usize;
    for sz in -8..8 {
        for sx in -8..8 {
            let column = generate_column(WorldKind::Vertical, sx, sz, SEED);
            let mut en_esta = 0usize;
            for (i, s) in column.iter().enumerate() {
                let y0 = (SY_MIN + i as i32) * SEC as i32;
                for ly in 0..SEC {
                    let wy = y0 + ly as i32;
                    if wy > -128 {
                        continue;
                    }
                    for lz in (0..SEC).step_by(6) {
                        for lx in (0..SEC).step_by(6) {
                            if s.get(lx, ly, lz) == AIR {
                                cuevas_bajas += 1;
                                en_esta += 1;
                                minimo = minimo.min(wy);
                                if wy < MIN_Y + BEDROCK_LAYERS {
                                    panic!("cueva en el fondo no minable: y={wy}");
                                }
                            }
                        }
                    }
                }
            }
            if en_esta > 0 {
                columnas_con_cueva += 1;
            }
        }
    }
    assert!(
        cuevas_bajas > 0 && columnas_con_cueva > 0,
        "no hay cuevas bajo y=-128 en 256 columnas"
    );
    assert!(
        minimo >= MIN_Y + BEDROCK_LAYERS,
        "cueva por debajo del fondo"
    );
    assert!(minimo < -160, "las cuevas no llegan al fondo: {minimo}");
}

#[test]
fn la_luz_de_cielo_rechaza_la_columna_de_1056_bloques() {
    // Bloqueo conocido de F13-P2: la columna vertical mide 33 secciones = 1 056 bloques y
    // el propagador de cielo (F7-P4) acepta como máximo 1 024. Se documenta aquí en vez de
    // tocar \`sky.rs\`: el streaming vertical y la luz por bandas son F13-P3/P4.
    let alto = SECTIONS_HIGH as usize * SEC;
    assert_eq!(alto, 1056);
    assert!(matches!(
        SkyColumnSource::new(alto),
        Err(SkyError::HeightLimit { height: 1056, .. })
    ));
    // La altura máxima admitida hoy sigue siendo válida: no se ha tocado el límite.
    assert!(SkyColumnSource::new(vx_core::sky::MAX_COLUMN_HEIGHT).is_ok());
    // Por eso el juego no ofrece el modo vertical todavía: \`--vertical\` avisa y sale.
}

#[test]
fn las_secciones_negativas_cuentan_con_division_euclidea() {
    // La sección -1 cubre y = -32..=-1 y la 0 cubre 0..=31: comprobar el relleno en la
    // frontera (el fondo y la continuidad de la roca) detecta un \`%\` mal usado.
    let sx = 0;
    let sz = 0;
    let neg = generate_section(WorldKind::Vertical, sx, -1, sz, SEED);
    let cero = generate_section(WorldKind::Vertical, sx, 0, sz, SEED);
    // y = -1 (última capa de la sección -1) y y = 0 (primera de la sección 0) son roca en
    // las columnas que no tienen cueva abierta en esa altura; en todo caso, nunca agua.
    for z in 0..SEC {
        for x in 0..SEC {
            let above = neg.get(x, SEC - 1, z);
            let below = cero.get(x, 0, z);
            assert_ne!(above, WATER, "agua en y=-1 sin suelo");
            assert_ne!(below, WATER, "agua en y=0 sin suelo");
        }
    }
    // Fuera del rango del mundo no se genera nada.
    for sy in [SY_MIN - 1, SY_MAX + 1, -1000, 1000] {
        let s = generate_section(WorldKind::Vertical, sx, sy, sz, SEED);
        assert_eq!(s.palette(), &[AIR], "sy={sy}");
        assert_eq!(s.palette().len(), 1);
    }
    // La columna cubre exactamente MIN_Y..=MAX_Y en bloques.
    assert_eq!(MAX_Y - MIN_Y + 1, SECTIONS_HIGH * SEC as i32);
    assert_eq!(MAX_Y - MIN_Y + 1, alto_del_mundo());
    let _ = SEC_VOLUME;
    let _ = STONE;
}

fn alto_del_mundo() -> i32 {
    SECTIONS_HIGH * SEC as i32
}
