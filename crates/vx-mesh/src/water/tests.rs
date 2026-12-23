use super::*;
use std::collections::HashMap;
use vx_core::water::{FALLING, MAX_LEVEL};

/// Campo de prueba disperso: celdas de agua y sólidos explícitos; el resto es aire.
#[derive(Default)]
struct Field {
    water: HashMap<(i32, i32, i32), u8>,
    solid: HashMap<(i32, i32, i32), ()>,
}

impl Field {
    fn floor(&mut self) {
        for z in -1..=32 {
            for x in -1..=32 {
                self.solid.insert((x, -1, z), ());
            }
        }
    }
}

impl WaterField for Field {
    fn water(&self, x: i32, y: i32, z: i32) -> u8 {
        self.water.get(&(x, y, z)).copied().unwrap_or(0)
    }
    fn solid(&self, x: i32, y: i32, z: i32) -> bool {
        self.solid.contains_key(&(x, y, z))
    }
    fn light(&self, _x: i32, _y: i32, _z: i32) -> (u8, u8) {
        (15, 0)
    }
}

#[test]
fn sin_agua_no_hay_malla() {
    assert!(mesh_water(&Field::default()).is_empty());
}

#[test]
fn una_celda_aislada_da_superficie_y_cuatro_lados() {
    let mut f = Field::default();
    f.floor();
    f.water.insert((10, 0, 10), SOURCE | MAX_LEVEL);
    let m = mesh_water(&f);
    assert_eq!(m.quad_count(), 5, "superficie + 4 lados");
    // Altura de una fuente quieta: 7/8 de bloque, y la superficie es de 1×1 bloque.
    let top: Vec<_> = m.verts.iter().filter(|v| v.normal == 2).collect();
    assert_eq!(top.len(), 4);
    assert!(top.iter().all(|v| v.pos[1] == 7), "{top:?}");
}

#[test]
fn dos_celdas_vecinas_no_dibujan_la_cara_comun() {
    let mut f = Field::default();
    f.floor();
    f.water.insert((10, 0, 10), SOURCE | MAX_LEVEL);
    f.water.insert((11, 0, 10), SOURCE | MAX_LEVEL);
    let m = mesh_water(&f);
    // 2 superficies + 3 lados por celda (la cara común se omite si las alturas coinciden).
    assert_eq!(m.quad_count(), 2 + 3 + 3);
}

#[test]
fn el_agua_apilada_no_dibuja_caras_internas() {
    let mut f = Field::default();
    f.floor();
    f.water.insert((4, 0, 4), SOURCE | MAX_LEVEL);
    f.water.insert((4, 1, 4), SOURCE | MAX_LEVEL);
    let m = mesh_water(&f);
    let tops = m.verts.iter().filter(|v| v.normal == 2).count() / 4;
    assert_eq!(tops, 1, "solo la superficie de la celda de arriba");
    assert_eq!(
        m.quad_count(),
        1 + 4 + 4,
        "una superficie y los lados de las dos celdas"
    );
}

#[test]
fn la_profundidad_de_columna_crece_con_el_agua_apilada_y_es_monotona() {
    let mut depths = Vec::new();
    for layers in 1..=6 {
        let mut f = Field::default();
        f.floor();
        for y in 0..layers {
            f.water.insert((4, y, 4), SOURCE | MAX_LEVEL);
        }
        let m = mesh_water(&f);
        let top = m
            .verts
            .iter()
            .filter(|v| v.normal == 2)
            .map(|v| v.depth)
            .max()
            .unwrap();
        depths.push(top);
    }
    assert!(depths.windows(2).all(|w| w[0] < w[1]), "{depths:?}");
    // 6 capas: 5 llenas (8 octavos) + la superior a 7/8 = 47 octavos.
    assert_eq!(*depths.last().unwrap(), 47);
}

#[test]
fn la_superficie_es_continua_entre_celdas_de_distinto_nivel() {
    let mut f = Field::default();
    f.floor();
    f.water.insert((10, 0, 10), SOURCE | MAX_LEVEL);
    f.water.insert((11, 0, 10), 4);
    let m = mesh_water(&f);
    let at = |x: u16, z: u16| -> Vec<u16> {
        m.verts
            .iter()
            .filter(|v| v.normal == 2 && v.pos[0] == x * 8 && v.pos[2] == z * 8)
            .map(|v| v.pos[1])
            .collect()
    };
    // La esquina compartida (11, 10) tiene la misma altura en las dos celdas.
    let shared = at(11, 10);
    assert!(
        shared.len() >= 2 && shared.windows(2).all(|w| w[0] == w[1]),
        "{shared:?}"
    );
}

#[test]
fn la_malla_es_determinista_y_sus_vertices_son_finitos() {
    let mut f = Field::default();
    f.floor();
    for x in 5..15 {
        for z in 5..15 {
            f.water.insert((x, 0, z), 1 + ((x * 7 + z * 3) % 7) as u8);
        }
    }
    let a = mesh_water(&f);
    let b = mesh_water(&f);
    assert_eq!(a, b);
    assert!(a.verts.iter().all(|v| v.pos.iter().all(|&c| c <= 256)));
    assert!(a.indices.iter().all(|&i| (i as usize) < a.verts.len()));
}

#[test]
fn las_esquinas_junto_a_un_solido_marcan_orilla() {
    let mut f = Field::default();
    f.floor();
    f.solid.insert((9, 0, 10), ());
    f.water.insert((10, 0, 10), SOURCE | MAX_LEVEL);
    let m = mesh_water(&f);
    assert!(m.verts.iter().any(|v| v.shore));
}

#[test]
fn un_mar_plano_se_funde_en_un_solo_rectangulo_de_superficie() {
    let mut f = Field::default();
    f.floor();
    // Con el mar continuando en las secciones vecinas (halo con agua del mismo nivel).
    for x in -1..=32 {
        for z in -1..=32 {
            f.water.insert((x, 0, z), SOURCE | MAX_LEVEL);
        }
    }
    let m = mesh_water(&f);
    let tops = m.verts.iter().filter(|v| v.normal == 2).count() / 4;
    assert_eq!(tops, 1, "toda la superficie plana es un único quad");
    assert_eq!(
        m.quad_count(),
        1,
        "sin lados: el vecino tiene el mismo nivel"
    );
}

#[test]
fn la_fusion_no_cambia_la_superficie_cubierta_ni_las_alturas() {
    let mut f = Field::default();
    f.floor();
    for x in 4..12 {
        for z in 4..9 {
            f.water.insert((x, 0, z), SOURCE | MAX_LEVEL);
        }
    }
    let m = mesh_water(&f);
    let area: i64 = m
        .verts
        .chunks(4)
        .zip(m.indices.chunks(6))
        .filter(|(q, _)| q[0].normal == 2)
        .map(|(q, _)| {
            let w = i64::from(q[1].pos[0]) - i64::from(q[0].pos[0]);
            let d = i64::from(q[2].pos[2]) - i64::from(q[1].pos[2]);
            w * d
        })
        .sum();
    // 8×5 bloques = 40 bloques² = 40 · 64 octavos².
    assert_eq!(area, 40 * 64);
    assert!(m
        .verts
        .iter()
        .filter(|v| v.normal == 2)
        .all(|v| v.pos[1] == 7));
}
// --- Equivalencia del precalculo de profundidad y del salto de capas internas ---

fn campo_aleatorio(seed: u64, halo_inferior: bool) -> Field {
    let mut f = Field::default();
    let mut estado = seed;
    let mut next = || {
        estado = estado
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (estado >> 33) as u32
    };
    for z in -1..=32 {
        for x in -1..=32 {
            let nivel = (next() % 33) as i32;
            for y in 0..=nivel {
                if next() % 9 != 0 {
                    let cell = if next() % 19 == 0 {
                        SOURCE | MAX_LEVEL
                    } else {
                        ((next() % 7) + 1) as u8
                    };
                    f.water.insert((x, y, z), cell);
                }
            }
            if halo_inferior && next() % 2 == 0 {
                for y in -32..=-1 {
                    f.water.insert((x, y, z), SOURCE | MAX_LEVEL);
                }
            }
            f.solid.insert((x, -1, z), ());
        }
    }
    f
}

#[test]
fn el_precalculo_de_profundidad_coincide_con_el_recorrido_celda_a_celda() {
    for seed in [1u64, 7, 42, 20261027] {
        let f = campo_aleatorio(seed, true);
        let cache = DepthCache::build(&f);
        for z in -1..=32 {
            for x in -1..=32 {
                for y in -32..=31 {
                    if !has(f.water(x, y, z)) {
                        continue;
                    }
                    assert_eq!(
                        cache.get(x, y, z),
                        column_depth(&f, x, y, z),
                        "seed {seed}, celda ({x},{y},{z})"
                    );
                }
            }
        }
    }
}

#[test]
fn la_profundidad_saturada_del_precalculo_coincide_con_el_tope() {
    let mut f = Field::default();
    for x in -1..=32 {
        for z in -1..=32 {
            for y in -32..=32 {
                f.water.insert((x, y, z), SOURCE | MAX_LEVEL);
            }
        }
    }
    let cache = DepthCache::build(&f);
    for x in -1..=32 {
        for z in -1..=32 {
            assert_eq!(cache.get(x, 31, z), MAX_DEPTH);
            assert_eq!(column_depth(&f, x, 31, z), MAX_DEPTH);
        }
    }
}

#[test]
fn el_salto_de_capas_internas_no_cambia_la_malla() {
    let mut f = Field::default();
    for x in -1..=32 {
        for z in -1..=32 {
            for y in -32..=32 {
                f.water.insert((x, y, z), SOURCE | MAX_LEVEL);
            }
        }
    }
    assert_eq!(mesh_water(&f), mesh_water_sin_cache(&f));
}

#[test]
fn el_precalculo_y_el_salto_no_cambian_la_malla_en_campos_dificiles() {
    for seed in [3u64, 11, 99, 20261027] {
        for halo in [false, true] {
            let f = campo_aleatorio(seed, halo);
            assert_eq!(
                mesh_water(&f),
                mesh_water_sin_cache(&f),
                "seed {seed}, halo_inferior {halo}"
            );
        }
    }
}

#[test]
fn una_cascada_con_huecos_y_niveles_conserva_la_malla() {
    let mut f = Field::default();
    f.floor();
    for z in -1..=32 {
        for x in -1..=32 {
            let nivel = if x < 8 {
                8
            } else if x < 16 {
                4
            } else if x < 24 {
                1
            } else {
                0
            };
            for y in 0..=nivel {
                if !((4..=6).contains(&x) && (2..=4).contains(&y)) {
                    f.water.insert((x, y, z), SOURCE | MAX_LEVEL);
                }
            }
        }
    }
    assert_eq!(mesh_water(&f), mesh_water_sin_cache(&f));
}
/// Campo con luz variable: el mallador debe conservar el cielo/bloque por vértice aunque
/// las esquinas y el flujo se calculen una sola vez por capa.
struct CampoConLuz {
    base: Field,
    luz: HashMap<(i32, i32, i32), (u8, u8)>,
}

impl WaterField for CampoConLuz {
    fn water(&self, x: i32, y: i32, z: i32) -> u8 {
        self.base.water(x, y, z)
    }
    fn solid(&self, x: i32, y: i32, z: i32) -> bool {
        self.base.solid(x, y, z)
    }
    fn light(&self, x: i32, y: i32, z: i32) -> (u8, u8) {
        self.luz.get(&(x, y, z)).copied().unwrap_or((15, 0))
    }
}

#[test]
fn la_luz_variable_no_cambia_con_el_precalculo_de_capas() {
    let base = campo_aleatorio(20261027, true);
    let mut luz = HashMap::new();
    for x in -1i32..=32 {
        for z in -1i32..=32 {
            for y in -32i32..=32 {
                let sky = ((x + y + z).rem_euclid(16)) as u8;
                let block = ((x * 3 + z * 5 + y).rem_euclid(4)) as u8;
                luz.insert((x, y, z), (sky, block));
            }
        }
    }
    let f = CampoConLuz { base, luz };
    assert_eq!(mesh_water(&f), mesh_water_sin_cache(&f));
}
// --- Referencia original aislada: FALLING, halo, dispersión, seco y umbral ---

#[derive(Default)]
struct HaloBajo {
    top: i32,
    lower_west: bool,
}

impl WaterField for HaloBajo {
    fn water(&self, x: i32, y: i32, _z: i32) -> u8 {
        let top = self.top - i32::from(self.lower_west && x == -1);
        if (-32..=top).contains(&y) {
            SOURCE | MAX_LEVEL
        } else {
            0
        }
    }
    fn solid(&self, _x: i32, _y: i32, _z: i32) -> bool {
        false
    }
    fn light(&self, _x: i32, _y: i32, _z: i32) -> (u8, u8) {
        (15, 0)
    }
}

#[test]
fn el_halo_mas_bajo_conserva_la_franja_lateral() {
    for top in [10i32, 31] {
        let campo = HaloBajo {
            top,
            lower_west: true,
        };
        let mesh = mesh_water(&campo);
        assert_eq!(mesh, mesh_water_sin_cache(&campo));
        let lower = ((top - 1) * 8 + 7) as u16;
        let upper = lower + 1;
        let strips = mesh
            .verts
            .chunks_exact(4)
            .filter(|quad| {
                quad.iter().all(|v| v.normal == 1 && v.pos[0] == 0)
                    && quad.iter().map(|v| v.pos[1]).min() == Some(lower)
                    && quad.iter().map(|v| v.pos[1]).max() == Some(upper)
            })
            .count();
        assert_eq!(strips, 32, "faltan caras laterales en la capa {}", top - 1);
    }
}

#[test]
fn el_precalculo_no_consulta_por_encima_del_halo() {
    struct Contrato;
    impl WaterField for Contrato {
        fn water(&self, x: i32, y: i32, z: i32) -> u8 {
            assert!(
                (-1..=32).contains(&x) && (-32..=32).contains(&y) && (-1..=32).contains(&z),
                "consulta fuera del halo: ({x}, {y}, {z})"
            );
            if y <= 31 {
                SOURCE | MAX_LEVEL
            } else {
                0
            }
        }
        fn solid(&self, _x: i32, _y: i32, _z: i32) -> bool {
            false
        }
        fn light(&self, _x: i32, _y: i32, _z: i32) -> (u8, u8) {
            (15, 0)
        }
    }
    mesh_water(&Contrato);
}

#[test]
fn falling_explicito_conserva_la_malla() {
    let mut f = Field::default();
    f.floor();
    for z in 10..=12 {
        for x in 10..=12 {
            for y in 0..=5 {
                let cell = if y == 0 {
                    FALLING | 7
                } else {
                    SOURCE | MAX_LEVEL
                };
                f.water.insert((x, y, z), cell);
            }
        }
    }
    assert_eq!(mesh_water(&f), mesh_water_sin_cache(&f));
}

#[test]
fn solido_lateral_y_esquina_conservan_la_malla() {
    let mut f = Field::default();
    f.floor();
    f.water.insert((10, 0, 10), SOURCE | MAX_LEVEL);
    f.solid.insert((11, 0, 10), ());
    f.solid.insert((9, 0, 9), ());
    assert_eq!(mesh_water(&f), mesh_water_sin_cache(&f));
}

#[test]
fn seco_y_agua_dispersa_conservan_la_malla() {
    let seco = Field::default();
    assert_eq!(mesh_water(&seco), mesh_water_sin_cache(&seco));
    assert!(mesh_water(&seco).is_empty());

    let mut dispersa = Field::default();
    dispersa.floor();
    for (x, z) in [(3, 3), (4, 3), (10, 20), (20, 10), (28, 28)] {
        dispersa.water.insert((x, 0, z), SOURCE | MAX_LEVEL);
    }
    assert_eq!(mesh_water(&dispersa), mesh_water_sin_cache(&dispersa));
}

#[test]
fn umbral_de_11_12_y_32_capas_conserva_la_malla() {
    for capas in [11i32, 12, 32] {
        let mut lleno = Field::default();
        lleno.floor();
        for y in 0..capas {
            for z in 0..32 {
                for x in 0..32 {
                    lleno.water.insert((x, y, z), SOURCE | MAX_LEVEL);
                }
            }
        }
        assert_eq!(
            mesh_water(&lleno),
            mesh_water_sin_cache(&lleno),
            "lleno {capas}"
        );

        let mut estrecho = Field::default();
        estrecho.floor();
        for y in 0..capas {
            estrecho.water.insert((16, y, 16), SOURCE | MAX_LEVEL);
        }
        assert_eq!(
            mesh_water(&estrecho),
            mesh_water_sin_cache(&estrecho),
            "estrecho {capas}"
        );
    }
}
