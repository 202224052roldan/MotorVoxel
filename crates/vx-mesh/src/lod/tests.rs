//! Pruebas del mallado de macro-secciones (PR 3):
//! 1. Compatibilidad con `LitMesh::build_buffers`, `LitVertex` (sin `POSITION_FLAG`) y luz de cielo.
//! 2. Prueba geométrica de **0 grietas** en 64 pares reales de fronteras (`32 ×1↔×2` y `32 ×2↔×4`)
//!    con `transition_faces`, demostrando además que sin la máscara sí aparecen grietas.

use std::collections::BTreeMap;

use vx_core::boxels::POSITION_FLAG;
use vx_core::gen::scenic::biomes;
use vx_core::gen::{surface_height, WorldKind};
use vx_core::lod::{MacroColumnPlan, MacroKey, MacroLevel};
use vx_core::mesh_input::{Neighbors, Padded};
use vx_core::tex::TileMap;
use vx_core::{is_opaque, Section, AIR, GRASS, SEC, SEC_VOLUME, STONE};

use crate::ao::{self, AO_OPEN};
use crate::lit::LitMesh;
use crate::{
    dir_offset, mesh_binary, plane_to_xyz, Quad, DIR_NEG_X, DIR_NEG_Y, DIR_NEG_Z, DIR_POS_X,
    DIR_POS_Y, DIR_POS_Z,
};

use super::{
    mesh_macro, transition_bit, TRANSITION_ALL, TRANSITION_NONE, TRANSITION_POS_X, TRANSITION_POS_Y,
};

const SEED: u32 = 20_261_027;

fn padded_with_single_neighbor(center: &Section, dir: u8, neighbor: &Section) -> Padded {
    let mut n = Neighbors::default();
    match dir {
        DIR_POS_X => n.pos_x = Some(neighbor),
        DIR_NEG_X => n.neg_x = Some(neighbor),
        DIR_POS_Y => n.pos_y = Some(neighbor),
        DIR_NEG_Y => n.neg_y = Some(neighbor),
        DIR_POS_Z => n.pos_z = Some(neighbor),
        _ => n.neg_z = Some(neighbor),
    }
    Padded::new(center, &n)
}

#[test]
fn cielo_lateral_coincide_dentro_y_en_el_halo_macro() {
    for dir in [DIR_POS_X, DIR_NEG_X, DIR_POS_Z, DIR_NEG_Z] {
        let (border, inside, opposite_border) = if dir.is_multiple_of(2) {
            (SEC - 1, SEC - 2, 0)
        } else {
            (0, 1, SEC - 1)
        };
        for (roof, expected_sky) in [(0, 15), (2, 8)] {
            let mut raw = vec![AIR; SEC_VOLUME];
            let mut neighbor = vec![AIR; SEC_VOLUME];
            for y in 4..=8 {
                for (u, n) in [(7, border), (12, inside)] {
                    let (x, y, z) = plane_to_xyz(dir, u, y, n);
                    raw[vx_core::idx(x, y, z)] = STONE;
                }
            }
            for y in 9..9 + roof {
                let (x, y, z) = plane_to_xyz(dir, 12, y, border);
                raw[vx_core::idx(x, y, z)] = STONE;
                let (x, y, z) = plane_to_xyz(dir, 7, y, opposite_border);
                neighbor[vx_core::idx(x, y, z)] = STONE;
            }
            let center = Section::from_raw(&raw);
            let neighbor = Section::from_raw(&neighbor);
            let padded = padded_with_single_neighbor(&center, dir, &neighbor);
            let mesh = mesh_macro(&padded, None, TRANSITION_NONE);
            let sky_at = |u, n| {
                let (x, y, z) = plane_to_xyz(dir, u, 4, n);
                mesh.coarse
                    .iter()
                    .find(|q| q.dir == dir && q.plane == [x as u16, y as u16, z as u16])
                    .expect("cara lateral del pilar")
                    .sky
            };
            assert_eq!(sky_at(12, inside), [expected_sky; 4]);
            assert_eq!(
                sky_at(7, border),
                [expected_sky; 4],
                "dir={dir}, techo={roof}"
            );
        }
    }
}

#[test]
fn el_cielo_macro_bajo_una_cara_es_coherente_en_el_borde_inferior() {
    let mut raw = vec![AIR; SEC_VOLUME];
    raw[vx_core::idx(2, 0, 2)] = STONE;
    raw[vx_core::idx(4, 1, 2)] = STONE;
    let center = Section::from_raw(&raw);
    let padded = Padded::isolated(&center);
    let mesh = mesh_macro(&padded, None, TRANSITION_NONE);

    for plane in [[2, 0, 2], [4, 1, 2]] {
        let face = mesh
            .coarse
            .iter()
            .find(|q| q.dir == DIR_NEG_Y && q.plane == plane)
            .expect("cara inferior");
        assert_eq!(face.sky, [11; 4], "cara inferior en {plane:?}");
    }
}

#[test]
fn malla_macro_produce_litmesh_valido_sin_ao_y_con_luz_de_cielo_aproximada() {
    // Suelo en y = 4 y techo/voladizo en y = 12 solo en la mitad x >= 16:
    // en x < 16 la superficie recibe sky = 15; debajo del voladizo (x >= 16, y = 4) recibe sky < 15.
    let mut raw = vec![AIR; SEC_VOLUME];
    for z in 0..SEC {
        for x in 0..SEC {
            raw[vx_core::idx(x, 4, z)] = GRASS;
            if x >= 16 {
                raw[vx_core::idx(x, 12, z)] = STONE;
                raw[vx_core::idx(x, 13, z)] = STONE;
            }
        }
    }
    let center = Section::from_raw(&raw);
    let padded = Padded::isolated(&center);
    let mesh = mesh_macro(&padded, None, TRANSITION_NONE);
    assert!(mesh.fine.is_empty());
    assert!(mesh.plants.is_empty());
    assert!(!mesh.coarse.is_empty());

    let mut saw_sunlit = false;
    let mut saw_shaded = false;
    for q in &mesh.coarse {
        assert_eq!(q.ao, [AO_OPEN; 4], "las macro-secciones van sin AO");
        assert_eq!(q.block, [0; 4], "sin LightSection no hay luz de bloque");
        if q.dir == DIR_POS_Y && q.plane[1] == 4 {
            if q.plane[0] < 16 {
                assert_eq!(q.sky, [15; 4], "cielo abierto = 15");
                saw_sunlit = true;
            } else {
                assert!(
                    q.sky[0] < 15,
                    "bajo techo debe bajar la luz de cielo: {:?}",
                    q.sky
                );
                assert_eq!(q.sky, [8; 4], "2 celdas opacas encima -> sky 8");
                saw_shaded = true;
            }
        }
    }
    assert!(saw_sunlit && saw_shaded);

    // Una macro-sección superior (`above`) opaca proyecta sombra sobre toda la superficie.
    let solid_above = Section::uniform(STONE);
    let under_roof = mesh_macro(&padded, Some(&solid_above), TRANSITION_NONE);
    for q in &under_roof.coarse {
        if q.dir == DIR_POS_Y {
            assert_eq!(q.sky, [2; 4], "bajo techo macizo superior -> sky 2");
        }
    }

    // `build_buffers` valida cada quad y produce vértices gruesos (sin POSITION_FLAG, 0..=32).
    let map = TileMap::new();
    let buffers = mesh.build_buffers(&map).expect("buffers lit válidos");
    assert_eq!(buffers.quad_count(), mesh.coarse.len());
    for v in &buffers.verts {
        assert_eq!(
            v.pos[0] & POSITION_FLAG,
            0,
            "los vértices de macro-sección no llevan marca F6"
        );
        assert!(v.pos.iter().all(|&c| c <= SEC as u16));
        assert_eq!(v.ao, AO_OPEN);
        assert_eq!(v.block, 0);
        assert!(v.sky <= 15);
    }

    // Con vecino sólido en +X: sin máscara se ocultan las caras del borde x=31; con
    // TRANSITION_POS_X se emiten todas.
    let solid = Section::uniform(STONE);
    let wall_padded = padded_with_single_neighbor(&solid, DIR_POS_X, &solid);
    let without = mesh_macro(&wall_padded, None, TRANSITION_NONE);
    let with_pos_x = mesh_macro(&wall_padded, None, TRANSITION_POS_X);
    let has_pos_x = |m: &LitMesh| {
        m.coarse
            .iter()
            .any(|q| q.dir == DIR_POS_X && q.plane[0] == (SEC - 1) as u16)
    };
    assert!(!has_pos_x(&without));
    assert!(has_pos_x(&with_pos_x));
    // La cara +X entera queda cubierta (32×32 celdas). No sale como un solo quad: la luz de
    // cielo aproximada cambia con la profundidad bajo la cara superior (15/11/8/5/2) y el
    // greedy parte por luz.
    let covered: u32 = with_pos_x
        .coarse
        .iter()
        .filter(|q| q.dir == DIR_POS_X && q.plane[0] == (SEC - 1) as u16)
        .map(|q| u32::from(q.size[0]) * u32::from(q.size[1]))
        .sum();
    assert_eq!(covered, (SEC * SEC) as u32);
    assert_eq!(transition_bit(DIR_POS_Y), TRANSITION_POS_Y);
    assert_eq!(TRANSITION_ALL, 0x3F);
}

/// Proyecta los quads emitidos en el plano de frontera `boundary_n` en dirección `dir` sobre una
/// cuadrícula `32×32` `(v, u)` del mismo nivel.
fn mark_lit_boundary(mesh: &LitMesh, dir: u8, boundary_n: u16) -> [[bool; SEC]; SEC] {
    let normal = (dir / 2) as usize;
    let (u_axis, v_axis) = ao::tangent_axes(dir);
    let mut covered = [[false; SEC]; SEC];
    for q in &mesh.coarse {
        if q.dir != dir || q.plane[normal] != boundary_n {
            continue;
        }
        let u0 = usize::from(q.plane[u_axis]);
        let v0 = usize::from(q.plane[v_axis]);
        for dv in 0..usize::from(q.size[1]) {
            for du in 0..usize::from(q.size[0]) {
                covered[v0 + dv][u0 + du] = true;
            }
        }
    }
    covered
}

fn mark_quad_boundary(quads: &[Quad], dir: u8, boundary_n: u8) -> [[bool; SEC]; SEC] {
    let normal = (dir / 2) as usize;
    let (u_axis, v_axis) = ao::tangent_axes(dir);
    let mut covered = [[false; SEC]; SEC];
    for q in quads {
        let p = [q.x, q.y, q.z];
        if q.dir != dir || p[normal] != boundary_n {
            continue;
        }
        let u0 = usize::from(p[u_axis]);
        let v0 = usize::from(p[v_axis]);
        for dv in 0..usize::from(q.h) {
            for du in 0..usize::from(q.w) {
                covered[v0 + dv][u0 + du] = true;
            }
        }
    }
    covered
}

/// Cuenta celdas finas `(fu, fv)` en el plano compartido entre una sección fina `F` y el cuadrante
/// `(qu, qv)` de una sección gruesa `C` donde existe una grieta abierta hacia el interior sólido.
fn count_boundary_cracks(
    fine: &Section,
    coarse: &Section,
    dir_c_to_f: u8,
    qu: usize,
    qv: usize,
    covered_f: &[[bool; SEC]; SEC],
    covered_c: &[[bool; SEC]; SEC],
) -> usize {
    let dir_f_to_c = dir_c_to_f ^ 1;
    let fine_n = if dir_f_to_c.is_multiple_of(2) {
        SEC - 1
    } else {
        0
    };
    let coarse_n = if dir_c_to_f.is_multiple_of(2) {
        SEC - 1
    } else {
        0
    };
    let mut cracks = 0usize;
    for (fv, covered_row) in covered_f.iter().enumerate() {
        let cv = qv * 16 + fv / 2;
        for (fu, &covered) in covered_row.iter().enumerate() {
            let cu = qu * 16 + fu / 2;
            let (fx, fy, fz) = plane_to_xyz(dir_f_to_c, fu, fv, fine_n);
            let (cx, cy, cz) = plane_to_xyz(dir_c_to_f, cu, cv, coarse_n);
            let solid_f = is_opaque(fine.get(fx, fy, fz));
            let solid_c = is_opaque(coarse.get(cx, cy, cz));
            // Grieta mirando F -> C: aire en F frente a sólido en C sin cara emitida en C.
            if !solid_f && solid_c && !covered_c[cv][cu] {
                cracks += 1;
            }
            // Grieta mirando C -> F: sólido en F frente a aire en C sin cara emitida en F.
            if solid_f && !solid_c && !covered {
                cracks += 1;
            }
        }
    }
    cracks
}

/// Coordenada fina del cuadrante `(qu, qv)` pegado a la cara `dir_c_to_f` de `coarse_coord`.
fn adjacent_fine_coord(coarse_coord: [i32; 3], dir_c_to_f: u8, qu: usize, qv: usize) -> [i32; 3] {
    let na = (dir_c_to_f / 2) as usize;
    let (ua, va) = ao::tangent_axes(dir_c_to_f);
    let mut fine = [0i32; 3];
    fine[na] = if dir_c_to_f.is_multiple_of(2) {
        coarse_coord[na] * 2 + 2
    } else {
        coarse_coord[na] * 2 - 1
    };
    fine[ua] = coarse_coord[ua] * 2 + qu as i32;
    fine[va] = coarse_coord[va] * 2 + qv as i32;
    fine
}

#[test]
fn cero_grietas_en_64_pares_de_fronteras_x1_x2_y_x2_x4() {
    let mut plans_x1: BTreeMap<(u8, i32, i32), biomes::ColumnPlan> = BTreeMap::new();
    let mut cache_x1: BTreeMap<(u8, [i32; 3]), Section> = BTreeMap::new();
    let mut plans_macro: BTreeMap<(u8, MacroLevel, i32, i32), MacroColumnPlan> = BTreeMap::new();
    let mut cache_macro: BTreeMap<(u8, MacroKey), Section> = BTreeMap::new();

    let kind_id = |k: WorldKind| {
        if k == WorldKind::VerticalScenic {
            1u8
        } else {
            0u8
        }
    };
    let mut get_x1 = |kind: WorldKind, coord: [i32; 3]| -> Section {
        let kid = kind_id(kind);
        if let Some(sec) = cache_x1.get(&(kid, coord)) {
            return sec.clone();
        }
        let plan = plans_x1
            .entry((kid, coord[0], coord[2]))
            .or_insert_with(|| {
                if kind == WorldKind::VerticalScenic {
                    biomes::ColumnPlan::build_scenic(coord[0], coord[2], SEED, None)
                } else {
                    biomes::ColumnPlan::build(coord[0], coord[2], SEED)
                }
            });
        let sec = plan.section(coord[1]);
        cache_x1.insert((kid, coord), sec.clone());
        sec
    };
    let mut get_macro = |kind: WorldKind, key: MacroKey| -> Section {
        let kid = kind_id(kind);
        if let Some(sec) = cache_macro.get(&(kid, key)) {
            return sec.clone();
        }
        let plan = plans_macro
            .entry((kid, key.level, key.coord[0], key.coord[2]))
            .or_insert_with(|| {
                MacroColumnPlan::build(kind, key.coord[0], key.coord[2], key.level, SEED)
                    .expect("mundo vertical con biomas")
            });
        let sec = plan.macro_section(key.coord[1]).section().clone();
        cache_macro.insert((kid, key), sec.clone());
        sec
    };

    // 1) 32 pares reales de fronteras ×1 ↔ ×2 en VerticalBiomes (superficie) y VerticalScenic
    //    (pilares flotantes en (640, -128)), cubriendo las 6 direcciones cardinales (±X, ±Y, ±Z).
    let my_b2 = surface_height(WorldKind::VerticalBiomes, 32, 32, SEED)
        .div_euclid(MacroLevel::Step2.world_span());
    let x2_anchors: [(WorldKind, [i32; 3], &[u8]); 2] = [
        (
            WorldKind::VerticalBiomes,
            [0, my_b2, 0],
            &[DIR_POS_X, DIR_NEG_X, DIR_POS_Z, DIR_NEG_Z],
        ),
        (
            WorldKind::VerticalScenic,
            [10, 7, -2],
            &[DIR_POS_X, DIR_NEG_X, DIR_POS_Y, DIR_NEG_Y],
        ),
    ];
    let mut pairs_x1_x2 = 0usize;
    let mut cracks_without_x1_x2 = 0usize;
    let mut cracks_with_x1_x2 = 0usize;

    for (kind, c_coord, dirs) in x2_anchors {
        let c_key = MacroKey::new(MacroLevel::Step2, c_coord);
        let coarse = get_macro(kind, c_key);
        for &dir_c_to_f in dirs {
            let dir_f_to_c = dir_c_to_f ^ 1;
            let (dx, dy, dz) = dir_offset(dir_c_to_f);
            let (fdx, fdy, fdz) = dir_offset(dir_f_to_c);
            let coarse_nb = get_macro(kind, c_key.neighbor([dx, dy, dz]));
            let padded_c = padded_with_single_neighbor(&coarse, dir_c_to_f, &coarse_nb);
            let coarse_n = if dir_c_to_f.is_multiple_of(2) {
                (SEC - 1) as u16
            } else {
                0
            };
            let fine_n = if dir_f_to_c.is_multiple_of(2) {
                (SEC - 1) as u8
            } else {
                0
            };

            let mesh_c_no_mask = mesh_macro(&padded_c, None, TRANSITION_NONE);
            let mesh_c_with_mask = mesh_macro(&padded_c, None, transition_bit(dir_c_to_f));
            let cov_c_no = mark_lit_boundary(&mesh_c_no_mask, dir_c_to_f, coarse_n);
            let cov_c_yes = mark_lit_boundary(&mesh_c_with_mask, dir_c_to_f, coarse_n);

            for qv in 0..2 {
                for qu in 0..2 {
                    let f_coord = adjacent_fine_coord(c_coord, dir_c_to_f, qu, qv);
                    let fine = get_x1(kind, f_coord);
                    let fine_nb =
                        get_x1(kind, [f_coord[0] + fdx, f_coord[1] + fdy, f_coord[2] + fdz]);
                    // Sin máscara: ×1 oculta contra su vecino ×1 contiguo y ×2 contra su vecino ×2.
                    let padded_f_culled = padded_with_single_neighbor(&fine, dir_f_to_c, &fine_nb);
                    let q_f_no = mesh_binary(&padded_f_culled);
                    let cov_f_no = mark_quad_boundary(&q_f_no, dir_f_to_c, fine_n);
                    cracks_without_x1_x2 += count_boundary_cracks(
                        &fine, &coarse, dir_c_to_f, qu, qv, &cov_f_no, &cov_c_no,
                    );

                    // Con transición: el borde exterior de ×1 no oculta contra el anillo ×2 y ×2
                    // lleva `transition_bit(dir_c_to_f)`.
                    let q_f_yes = mesh_binary(&Padded::isolated(&fine));
                    let cov_f_yes = mark_quad_boundary(&q_f_yes, dir_f_to_c, fine_n);
                    cracks_with_x1_x2 += count_boundary_cracks(
                        &fine, &coarse, dir_c_to_f, qu, qv, &cov_f_yes, &cov_c_yes,
                    );
                    pairs_x1_x2 += 1;
                }
            }
        }
    }

    // 2) 32 pares reales de fronteras ×2 ↔ ×4 en VerticalBiomes y VerticalScenic, cubriendo
    //    las 6 direcciones cardinales.
    let my_b4 = surface_height(WorldKind::VerticalBiomes, 64, 64, SEED)
        .div_euclid(MacroLevel::Step4.world_span());
    let x4_anchors: [(WorldKind, [i32; 3], &[u8]); 2] = [
        (
            WorldKind::VerticalBiomes,
            [0, my_b4, 0],
            &[DIR_POS_X, DIR_NEG_X, DIR_POS_Z, DIR_NEG_Z],
        ),
        (
            WorldKind::VerticalScenic,
            [5, 3, -1],
            &[DIR_POS_X, DIR_NEG_X, DIR_POS_Y, DIR_NEG_Y],
        ),
    ];
    let mut pairs_x2_x4 = 0usize;
    let mut cracks_without_x2_x4 = 0usize;
    let mut cracks_with_x2_x4 = 0usize;

    for (kind, c_coord, dirs) in x4_anchors {
        let c_key = MacroKey::new(MacroLevel::Step4, c_coord);
        let coarse = get_macro(kind, c_key);
        for &dir_c_to_f in dirs {
            let dir_f_to_c = dir_c_to_f ^ 1;
            let (dx, dy, dz) = dir_offset(dir_c_to_f);
            let (fdx, fdy, fdz) = dir_offset(dir_f_to_c);
            let coarse_nb = get_macro(kind, c_key.neighbor([dx, dy, dz]));
            let padded_c = padded_with_single_neighbor(&coarse, dir_c_to_f, &coarse_nb);
            let coarse_n = if dir_c_to_f.is_multiple_of(2) {
                (SEC - 1) as u16
            } else {
                0
            };
            let fine_n = if dir_f_to_c.is_multiple_of(2) {
                (SEC - 1) as u16
            } else {
                0
            };

            let mesh_c_no = mesh_macro(&padded_c, None, TRANSITION_NONE);
            let mesh_c_yes = mesh_macro(&padded_c, None, transition_bit(dir_c_to_f));
            let cov_c_no = mark_lit_boundary(&mesh_c_no, dir_c_to_f, coarse_n);
            let cov_c_yes = mark_lit_boundary(&mesh_c_yes, dir_c_to_f, coarse_n);

            for qv in 0..2 {
                for qu in 0..2 {
                    let f_coord = adjacent_fine_coord(c_coord, dir_c_to_f, qu, qv);
                    let f_key = MacroKey::new(MacroLevel::Step2, f_coord);
                    let fine = get_macro(kind, f_key);
                    let fine_nb = get_macro(kind, f_key.neighbor([fdx, fdy, fdz]));
                    let padded_f = padded_with_single_neighbor(&fine, dir_f_to_c, &fine_nb);

                    let mesh_f_no = mesh_macro(&padded_f, None, TRANSITION_NONE);
                    let mesh_f_yes = mesh_macro(&padded_f, None, transition_bit(dir_f_to_c));
                    let cov_f_no = mark_lit_boundary(&mesh_f_no, dir_f_to_c, fine_n);
                    let cov_f_yes = mark_lit_boundary(&mesh_f_yes, dir_f_to_c, fine_n);

                    cracks_without_x2_x4 += count_boundary_cracks(
                        &fine, &coarse, dir_c_to_f, qu, qv, &cov_f_no, &cov_c_no,
                    );
                    cracks_with_x2_x4 += count_boundary_cracks(
                        &fine, &coarse, dir_c_to_f, qu, qv, &cov_f_yes, &cov_c_yes,
                    );
                    pairs_x2_x4 += 1;
                }
            }
        }
    }

    assert_eq!(pairs_x1_x2, 32);
    assert_eq!(pairs_x2_x4, 32);
    println!(
        "[grietas] 64 pares (32 x1<->x2 + 32 x2<->x4) | sin mascara: x1<->x2={cracks_without_x1_x2}, \
         x2<->x4={cracks_without_x2_x4} | con mascara: x1<->x2={cracks_with_x1_x2}, x2<->x4={cracks_with_x2_x4}"
    );
    assert!(
        cracks_without_x1_x2 > 0,
        "sin máscara debe haber grietas reales en x1<->x2 para validar la prueba"
    );
    assert!(
        cracks_without_x2_x4 > 0,
        "sin máscara debe haber grietas reales en x2<->x4 para validar la prueba"
    );
    assert_eq!(
        cracks_with_x1_x2, 0,
        "con transition_faces: 0 grietas x1<->x2"
    );
    assert_eq!(
        cracks_with_x2_x4, 0,
        "con transition_faces: 0 grietas x2<->x4"
    );
}

#[test]
fn malla_macro_emite_superficie_opaca_de_agua_sin_paredes_interiores() {
    use vx_core::WATER;
    let mut raw = vec![AIR; SEC_VOLUME];
    for y in 0..4 {
        for z in 0..SEC {
            for x in 0..SEC {
                raw[vx_core::idx(x, y, z)] = WATER;
            }
        }
    }
    let center = Section::from_raw(&raw);
    let padded = Padded::isolated(&center);
    let mesh = mesh_macro(&padded, None, TRANSITION_ALL);
    // Solo la lámina superior (`DIR_POS_Y` en `y = 3`) se emite, fusionada en 1 quad `32×32`.
    assert_eq!(mesh.coarse.len(), 1);
    let q = mesh.coarse[0];
    assert_eq!(q.dir, DIR_POS_Y);
    assert_eq!(q.material, WATER);
    assert_eq!(q.plane, [0, 3, 0]);
    assert_eq!(q.size, [SEC as u16, SEC as u16]);
    assert_eq!(q.sky, [15; 4]);
    let map = TileMap::new();
    let bufs = mesh.build_buffers(&map).expect("capa TileId::Water válida");
    assert_eq!(bufs.quad_count(), 1);
}

#[test]
fn mesh_lit_con_transition_faces_sella_frontera_sin_cara_negra() {
    use crate::lit::{mesh_lit_with_ao_and_transition, AoMode, LightHalo};
    use vx_core::light::{LightSection, LIGHT_BYTES};
    let solid = Section::uniform(STONE);
    let padded = padded_with_single_neighbor(&solid, DIR_POS_X, &solid);
    let halo = ao::AoHalo::new();
    let mut lights = LightHalo::new();
    let bright = LightSection::from_bytes(&[0x0F; LIGHT_BYTES]).expect("luz válida");
    lights.set([0, 1, 0], &bright).expect("offset +Y válido");
    let sin_trans =
        mesh_lit_with_ao_and_transition(&padded, [0; 3], &halo, &lights, AoMode::Flat, 0);
    let con_trans = mesh_lit_with_ao_and_transition(
        &padded,
        [0; 3],
        &halo,
        &lights,
        AoMode::Flat,
        TRANSITION_POS_X,
    );
    let has_pos_x = |m: &LitMesh| {
        m.coarse
            .iter()
            .any(|q| q.dir == DIR_POS_X && q.plane[0] == (SEC - 1) as u16)
    };
    assert!(!has_pos_x(&sin_trans));
    assert!(has_pos_x(&con_trans));
    assert!(
        con_trans
            .coarse
            .iter()
            .any(|q| q.dir == DIR_POS_X && q.sky.iter().all(|&s| s == 15)),
        "la fila superior sellada toma luz de cielo del aire superior"
    );
}

#[test]
fn malla_macro_codifica_cubos_de_profundidad_de_agua_y_fusiona_mar_abierto() {
    use super::{mesh_macro_scaled, water_depth_bucket, WATER_DEPTH_MAX_BUCKET};
    use crate::lit::{mesh_lit_with_ao_and_transition, AoMode, LightHalo};
    use vx_core::WATER;

    // 1) Costa escalonada en la misma macro-sección:
    //    - x < 16: 1 celda de agua en y = 10 sobre piedra (2 b en ×2, 4 b en ×4);
    //    - 16 <= x < 24: 5 celdas de agua en y = 6..=10 sobre piedra (10 b en ×2, 20 b en ×4);
    //    - x >= 24: agua desde y = 10 hasta y = 0 sin suelo -> cubo máximo (7).
    let mut raw = vec![AIR; SEC_VOLUME];
    for z in 0..SEC {
        for x in 0..SEC {
            if x < 16 {
                raw[vx_core::idx(x, 9, z)] = STONE;
                raw[vx_core::idx(x, 10, z)] = WATER;
            } else if x < 24 {
                raw[vx_core::idx(x, 5, z)] = STONE;
                for y in 6..=10 {
                    raw[vx_core::idx(x, y, z)] = WATER;
                }
            } else {
                for y in 0..=10 {
                    raw[vx_core::idx(x, y, z)] = WATER;
                }
            }
        }
    }
    let center = Section::from_raw(&raw);
    let padded = Padded::isolated(&center);

    let mesh_x2 = mesh_macro_scaled(&padded, None, TRANSITION_NONE, 2);
    let mesh_x4 = mesh_macro_scaled(&padded, None, TRANSITION_NONE, 4);

    let find_water_flags = |mesh: &LitMesh, x0: u16| -> u8 {
        let (idx_q, _) = mesh
            .coarse
            .iter()
            .enumerate()
            .find(|(_, q)| q.material == WATER && q.dir == DIR_POS_Y && q.plane[0] == x0)
            .expect("debe existir quad de agua en la franja pedida");
        mesh.coarse_flags(idx_q)
    };

    let shallow_x2 = find_water_flags(&mesh_x2, 0);
    let mid_x2 = find_water_flags(&mesh_x2, 16);
    let bottom_x2 = find_water_flags(&mesh_x2, 24);
    assert_eq!(shallow_x2, water_depth_bucket(2));
    assert_eq!(mid_x2, water_depth_bucket(10));
    assert_eq!(bottom_x2, WATER_DEPTH_MAX_BUCKET);
    assert!(shallow_x2 < mid_x2 && mid_x2 < bottom_x2);

    // En ×4 la misma columna de celdas representa el doble de bloques.
    let shallow_x4 = find_water_flags(&mesh_x4, 0);
    let mid_x4 = find_water_flags(&mesh_x4, 16);
    let bottom_x4 = find_water_flags(&mesh_x4, 24);
    assert_eq!(shallow_x4, water_depth_bucket(4));
    assert_eq!(mid_x4, water_depth_bucket(20));
    assert_eq!(bottom_x4, WATER_DEPTH_MAX_BUCKET);
    assert!(shallow_x4 > shallow_x2);
    assert!(mid_x4 > mid_x2);

    // Las caras sólidas conservan flags = 0 y `build_buffers` propaga los flags a los vértices.
    for (i, q) in mesh_x2.coarse.iter().enumerate() {
        if q.material != WATER {
            assert_eq!(mesh_x2.coarse_flags(i), 0);
        }
    }
    let map = TileMap::new();
    let water_layer = map.layer(WATER, DIR_POS_Y);
    let bufs = mesh_x2.build_buffers(&map).expect("buffers válidos");
    let mut saw_water_depth = false;
    for v in &bufs.verts {
        if v.layer == water_layer {
            assert!(v.flags > 0 && v.flags <= WATER_DEPTH_MAX_BUCKET);
            saw_water_depth = true;
        } else {
            assert_eq!(v.flags, 0);
        }
    }
    assert!(saw_water_depth);

    // 2) Mar abierto: agua uniforme hasta el fondo -> toda la lámina comparte cubo máximo
    //    y cielo 15, así que el greedy la fusiona en un solo quad 32×32.
    let ocean = Section::uniform(WATER);
    let ocean_padded = Padded::isolated(&ocean);
    let ocean_mesh = mesh_macro_scaled(&ocean_padded, None, TRANSITION_ALL, 4);
    assert_eq!(ocean_mesh.coarse.len(), 1);
    assert_eq!(ocean_mesh.coarse[0].size, [SEC as u16, SEC as u16]);
    assert_eq!(ocean_mesh.coarse_flags(0), WATER_DEPTH_MAX_BUCKET);

    // 3) El mallador ×1 nunca escribe flags (ni en AO completo ni en AO plano).
    let ao_halo = ao::AoHalo::new();
    let lights = LightHalo::new();
    for mode in [AoMode::Full, AoMode::Flat] {
        let x1_mesh = mesh_lit_with_ao_and_transition(&padded, [0; 3], &ao_halo, &lights, mode, 0);
        assert!(x1_mesh.coarse_flags.is_empty());
        let x1_bufs = x1_mesh.build_buffers(&map).expect("buffers ×1 válidos");
        assert!(x1_bufs.verts.iter().all(|v| v.flags == 0));
    }
}

/// Un río somero fuerza su celda de agua aunque la lámina solo toque el primer bloque de la
/// celda: el desplazamiento de la lámina (`1 - scale`) se conserva en vez de descartarse a 0.
#[test]
fn el_desplazamiento_de_lamina_de_un_rio_somero_no_se_descarta() {
    use super::mesh_macro_with_water_level;
    use vx_core::{idx, WATER};

    let decode = |flags: u8| i32::from((flags << 2) as i8 >> 5);
    for scale in [2u8, 4] {
        let step = i32::from(scale);
        let mut raw = vec![AIR; SEC_VOLUME];
        for z in 0..SEC {
            for x in 0..SEC {
                raw[idx(x, 4, z)] = STONE;
                raw[idx(x, 5, z)] = WATER;
            }
        }
        let center = Section::from_raw(&raw);
        let padded = Padded::isolated(&center);
        let roof = 6 * step;
        let offset_for = |level: i32| {
            let mesh = mesh_macro_with_water_level(&padded, None, TRANSITION_ALL, scale, |_, _| {
                Some(level)
            });
            let (i, _) = mesh
                .coarse
                .iter()
                .enumerate()
                .find(|(_, q)| q.dir == DIR_POS_Y && q.plane[1] == 5)
                .expect("lámina de agua");
            decode(mesh.coarse_flags(i))
        };
        // Lámina en el primer bloque de la celda: `level + 1 - roof = 1 - scale`.
        assert_eq!(offset_for(roof - step), 1 - step);
        // Lámina a media celda y en el último bloque: casos de siempre.
        assert_eq!(offset_for(roof - 1), 0);
        assert_eq!(offset_for(roof - step / 2), 1 - step / 2);
        // Una lámina fuera de la celda (edición lejana) se sigue descartando.
        assert_eq!(offset_for(roof - step - 1), 0);
        assert_eq!(offset_for(roof + step), 0);
    }
}
