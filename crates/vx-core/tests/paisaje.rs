//! Propiedades del mundo «Paisaje» (no es un contrato: aún se está afinando).
//!
//! Comprueba lo que no puede romperse al ajustar parámetros: determinismo, altura de la
//! columna, y que aparezcan los ingredientes del paisaje (agua, arena, hierba, estratos,
//! árboles).

use vx_core::gen::{generate_column, generate_section, WorldKind};
use vx_core::{BlockId, AIR, GRASS, LEAVES, ROCK, SAND, SANDSTONE, SEC, STONE, WATER, WOOD};

const SEED: u32 = 20261027;

#[test]
fn la_columna_mide_ocho_secciones_y_los_mundos_clasicos_tres() {
    assert_eq!(WorldKind::Scenic.sections_high(), 8);
    for kind in [WorldKind::Plain, WorldKind::Caves, WorldKind::City] {
        assert_eq!(kind.sections_high(), 3);
        assert_eq!(generate_column(kind, 1, -2, SEED).len(), 3);
    }
    assert_eq!(generate_column(WorldKind::Scenic, 1, -2, SEED).len(), 8);
}

#[test]
fn generate_column_clasico_es_identico_a_generate_section() {
    for kind in [WorldKind::Plain, WorldKind::Caves, WorldKind::City] {
        let col = generate_column(kind, 3, 4, SEED);
        for (sy, sec) in col.iter().enumerate() {
            let suelta = generate_section(kind, 3, sy as i32, 4, SEED);
            for y in 0..SEC {
                for z in 0..SEC {
                    for x in 0..SEC {
                        assert_eq!(sec.get(x, y, z), suelta.get(x, y, z));
                    }
                }
            }
        }
    }
}

#[test]
fn el_paisaje_es_determinista() {
    for &(sx, sz) in &[(0, 0), (5, -3), (-9, 14)] {
        let a = generate_column(WorldKind::Scenic, sx, sz, SEED);
        let b = generate_column(WorldKind::Scenic, sx, sz, SEED);
        for (sa, sb) in a.iter().zip(&b) {
            assert_eq!(sa.palette(), sb.palette());
            for y in 0..SEC {
                for z in 0..SEC {
                    for x in 0..SEC {
                        assert_eq!(sa.get(x, y, z), sb.get(x, y, z));
                    }
                }
            }
        }
    }
}

#[test]
fn el_paisaje_tiene_sus_ingredientes() {
    let visto = |b: BlockId, set: &mut Vec<BlockId>| {
        if !set.contains(&b) {
            set.push(b);
        }
    };
    let mut set = Vec::new();
    let tiles = vx_core::tex::TileMap::new();
    for sz in -8..8 {
        for sx in -8..8 {
            for sec in generate_column(WorldKind::Scenic, sx * 3, sz * 3, SEED) {
                for &b in sec.palette() {
                    if b != AIR {
                        for face in 0..6 {
                            assert!(
                                tiles.try_layer(b, face).is_some(),
                                "sin textura: {b}/{face}"
                            );
                        }
                    }
                    visto(b, &mut set);
                }
            }
        }
    }
    for b in [
        AIR, WATER, SAND, GRASS, STONE, SANDSTONE, ROCK, WOOD, LEAVES,
    ] {
        assert!(
            set.contains(&b),
            "falta el bloque {b} en una muestra de 256 columnas"
        );
    }
}

fn fingerprint(sections: &[vx_core::Section]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for section in sections {
        for y in 0..SEC {
            for z in 0..SEC {
                for x in 0..SEC {
                    hash ^= u64::from(section.get(x, y, z));
                    hash = hash.wrapping_mul(0x100_0000_01b3);
                }
            }
        }
    }
    hash
}

#[test]
fn la_semilla_y_el_orden_de_workers_producen_resultados_reproducibles() {
    let cases = [(0, -2, 0), (-3, 5, SEED), (2, -1, u32::MAX)];
    let sequential: Vec<_> = cases
        .iter()
        .map(|&(x, z, seed)| fingerprint(&generate_column(WorldKind::Scenic, x, z, seed)))
        .collect();
    std::thread::scope(|scope| {
        let handles: Vec<_> = cases
            .iter()
            .rev()
            .map(|&(x, z, seed)| {
                scope.spawn(move || fingerprint(&generate_column(WorldKind::Scenic, x, z, seed)))
            })
            .collect();
        let parallel: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert!(sequential.iter().rev().eq(parallel.iter()));
    });
    let different = fingerprint(&generate_column(WorldKind::Scenic, 0, -2, SEED));
    assert_ne!(
        sequential[0], different,
        "la semilla debe intervenir en el terreno"
    );
}

#[test]
fn secciones_fuera_del_rango_son_aire_sin_desbordamiento() {
    let plan = vx_core::gen::scenic::ColumnPlan::build(0, 0, SEED);
    for sy in [i32::MIN, -1, 8, i32::MAX] {
        assert_eq!(plan.section(sy).palette(), &[AIR]);
    }
}
