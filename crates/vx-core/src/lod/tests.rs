//! Pruebas de macro-secciones (PR 3): claves, determinismo, fidelidad frente a referencia
//! por mayoría (incluido el núcleo de pilares flotantes en `(640, -128)`) y ediciones por mayoría.

use super::*;
use crate::boxels::{CellParts, Cuboid, Piece};
use crate::gen::{surface_height, WorldKind};
use crate::save::{EditLog, SectionBody};
use crate::world::WorldSpec;
use crate::{GOLD_ORE, SANDSTONE, STONE};

const SEED: u32 = 20_261_027;

#[test]
fn claves_y_alineacion_de_macro_secciones() {
    let k2 = MacroKey::from_section(MacroLevel::Step2, [3, -1, -2]);
    assert_eq!(k2.coord, [1, -1, -1]);
    assert_eq!(k2.base_section(), [2, -2, -2]);
    assert_eq!(k2.world_origin(), [64, -64, -64]);
    assert_eq!(k2.level.scale(), 2.0);
    assert_eq!(k2.level.vertical_my_range(), -4..=12);

    let k4 = MacroKey::from_world_block(MacroLevel::Step4, [640, 500, -128]);
    assert_eq!(k4.coord, [5, 3, -1]);
    assert_eq!(k4.base_section(), [20, 12, -4]);
    assert_eq!(k4.world_origin(), [640, 384, -128]);
    assert_eq!(k4.cell_world_origin(2, 3, 1), [648, 396, -124]);
    assert_eq!(k4.level.scale(), 4.0);
    assert_eq!(k4.level.vertical_my_range(), -2..=6);
}

#[test]
fn generacion_directa_es_determinista_y_restringida_a_mundos_con_biomas() {
    for other in [
        WorldKind::Plain,
        WorldKind::Caves,
        WorldKind::City,
        WorldKind::Scenic,
        WorldKind::Vertical,
    ] {
        let key = MacroKey::new(MacroLevel::Step2, [0, 6, 0]);
        assert!(generate_macro_section(other, key, SEED).is_none());
    }

    let cases = [
        (
            WorldKind::VerticalBiomes,
            MacroKey::new(MacroLevel::Step2, [0, 6, 0]),
        ),
        (
            WorldKind::VerticalBiomes,
            MacroKey::new(MacroLevel::Step4, [-2, 3, 1]),
        ),
        (
            WorldKind::VerticalScenic,
            MacroKey::new(MacroLevel::Step2, [10, 7, -2]),
        ),
        (
            WorldKind::VerticalScenic,
            MacroKey::new(MacroLevel::Step4, [5, 3, -1]),
        ),
    ];
    for (kind, key) in cases {
        let a = generate_macro_section(kind, key, SEED).expect("mundo con biomas");
        let b = generate_macro_section(kind, key, SEED).expect("mundo con biomas");
        assert_eq!(
            a.content_hash(),
            b.content_hash(),
            "determinismo roto en {kind:?} {key:?}"
        );
        let plan =
            MacroColumnPlan::build(kind, key.coord[0], key.coord[2], key.level, SEED).expect("ok");
        let c = plan.macro_section(key.coord[1]);
        assert_eq!(a.content_hash(), c.content_hash());
    }
}

#[derive(Default)]
struct FidelityStats {
    total: usize,
    exact_match: usize,
    occupancy_match: usize,
}

fn occupancy_class(block: BlockId) -> u8 {
    let m = material_id(block);
    if m == AIR {
        0
    } else if m == WATER {
        1
    } else {
        2
    }
}

fn compare_macro(direct: &MacroSection, reference: &MacroSection) -> FidelityStats {
    let mut stats = FidelityStats::default();
    for i in 0..SEC_VOLUME {
        let d = direct.section().get_linear(i);
        let r = reference.section().get_linear(i);
        stats.total += 1;
        if d == r {
            stats.exact_match += 1;
        }
        if occupancy_class(d) == occupancy_class(r) {
            stats.occupancy_match += 1;
        }
    }
    stats
}

#[test]
fn fidelidad_directa_frente_a_mayoria_y_pilares_flotantes() {
    // 1) Zonas representativas de VerticalBiomes y VerticalScenic a paso ×2 y ×4.
    let zones = [
        (WorldKind::VerticalBiomes, [0, 0], "biomas_origen"),
        (WorldKind::VerticalBiomes, [-256, 192], "biomas_oeste"),
        (WorldKind::VerticalScenic, [0, 0], "scenic_origen"),
        (WorldKind::VerticalScenic, [640, -128], "scenic_pilares"),
    ];
    for (kind, [wx, wz], label) in zones {
        let ground = surface_height(kind, wx + 32, wz + 32, SEED);
        for level in [MacroLevel::Step2, MacroLevel::Step4] {
            let key = MacroKey::from_world_block(level, [wx, ground, wz]);
            let direct = generate_macro_section(kind, key, SEED).expect("directa");
            let reference = downsample_macro_majority(kind, key, SEED);
            let s = compare_macro(&direct, &reference);
            let occ_pct = 100.0 * s.occupancy_match as f64 / s.total as f64;
            let exact_pct = 100.0 * s.exact_match as f64 / s.total as f64;
            println!(
                "[fidelidad] {label} {level:?} {key:?}: ocupacion={occ_pct:.2}% exacto={exact_pct:.2}%"
            );
            let min_occ = match level {
                MacroLevel::Step2 => 85.0,
                MacroLevel::Step4 => 75.0,
            };
            assert!(
                occ_pct >= min_occ,
                "{label} {level:?}: ocupación {occ_pct:.2}% < {min_occ}%"
            );
        }
    }

    // 2) Núcleo verificado de pilares flotantes en VerticalScenic alrededor de (640, -128):
    //    la región (2, -1) tiene pilares a y ≈ 493..534 sobre un suelo a y ≈ 415..450.
    //    Criterio del encargo: conservación del volumen flotante >= 90 % a ×2 y >= 75 % a ×4.
    let pillar_checks = [
        (
            MacroLevel::Step2,
            [
                MacroKey::new(MacroLevel::Step2, [10, 7, -2]),
                MacroKey::new(MacroLevel::Step2, [10, 8, -2]),
            ],
            0.90,
        ),
        (
            MacroLevel::Step4,
            [
                MacroKey::new(MacroLevel::Step4, [5, 3, -1]),
                MacroKey::new(MacroLevel::Step4, [5, 4, -1]),
            ],
            0.75,
        ),
    ];
    for (level, keys, min_conservation) in pillar_checks {
        let step = level.step_i32();
        let half = step / 2;
        let mut ref_float = 0usize;
        let mut dir_float = 0usize;
        let mut overlap_float = 0usize;
        let mut exact_cells = 0usize;
        let mut total_cells = 0usize;

        for key in keys {
            let direct = generate_macro_section(WorldKind::VerticalScenic, key, SEED)
                .expect("directa pilares");
            let reference = downsample_macro_majority(WorldKind::VerticalScenic, key, SEED);
            let origin = key.world_origin();
            for lz in 0..SEC {
                let cz = origin[2] + lz as i32 * step + half;
                for lx in 0..SEC {
                    let cx = origin[0] + lx as i32 * step + half;
                    let col_ground = surface_height(WorldKind::VerticalScenic, cx, cz, SEED);
                    for ly in 0..SEC {
                        let y0 = origin[1] + ly as i32 * step;
                        let d = direct.get(lx, ly, lz);
                        let r = reference.get(lx, ly, lz);
                        total_cells += 1;
                        if d == r {
                            exact_cells += 1;
                        }
                        if y0 > col_ground + 8 {
                            let d_solid = is_opaque(d);
                            let r_solid = is_opaque(r);
                            ref_float += usize::from(r_solid);
                            dir_float += usize::from(d_solid);
                            overlap_float += usize::from(d_solid && r_solid);
                        }
                    }
                }
            }
        }
        assert!(
            ref_float > 50,
            "la muestra {level:?} en (640, -128) debe contener pilares flotantes reales: {ref_float}"
        );
        let recall = overlap_float as f64 / ref_float as f64;
        let ratio = dir_float as f64 / ref_float as f64;
        let exact_pct = 100.0 * exact_cells as f64 / total_cells as f64;
        println!(
            "[pilares (640,-128)] {level:?}: ref={ref_float} dir={dir_float} solape={overlap_float} \
             conservacion={:.2}% ratio_vol={:.2}% celdas_exactas={exact_pct:.2}%",
            100.0 * recall,
            100.0 * ratio
        );
        assert!(
            recall >= min_conservation,
            "{level:?}: conservación flotante {:.2}% < {:.0}% (ref={ref_float}, dir={dir_float}, solape={overlap_float})",
            100.0 * recall,
            100.0 * min_conservation
        );
    }
}

#[test]
fn ediciones_por_mayoria_no_hinchan_bloques_aislados_y_aplican_muros() {
    let spec = WorldSpec::new(WorldKind::VerticalBiomes, SEED);
    let key4 = MacroKey::new(MacroLevel::Step4, [0, 3, 0]); // secciones 0..4 en X/Z, 12..16 en Y
    let base = MacroSection::uniform(key4, STONE);

    // 1) Un bloque editado aislado NUNCA cambia la celda de 4×4×4 (= 64 bloques).
    let mut single = EditLog::new(spec.key());
    let body = SectionBody::delta([([1, 2, 3], CellParts::from_block(GOLD_ORE))]).expect("delta");
    single.push_section([0, 0], 12, 10, body);
    assert!(aggregate_macro_edits(&single, key4).is_empty());
    assert_eq!(
        apply_macro_edits(&base, &single).content_hash(),
        base.content_hash()
    );

    // También en ×2 (celda de 2×2×2 = 8 bloques): 1 bloque (< 4) no cambia la celda.
    let key2 = MacroKey::new(MacroLevel::Step2, [0, 6, 0]);
    assert!(aggregate_macro_edits(&single, key2).is_empty());

    // 2) 31 bloques editados de 64 (< 50 %) siguen sin cambiar la celda ×4.
    let mut below_half = EditLog::new(spec.key());
    let mut cells_31 = Vec::new();
    for i in 0..31u8 {
        cells_31.push((
            [i & 3, (i >> 4) & 3, (i >> 2) & 3],
            CellParts::from_block(GOLD_ORE),
        ));
    }
    below_half.push_section(
        [0, 0],
        12,
        10,
        SectionBody::delta(cells_31).expect("31 celdas"),
    );
    assert!(aggregate_macro_edits(&below_half, key4).is_empty());

    // 3) Un muro completo de 4×4×4 (64 bloques) sí cambia exactamente la macro-celda (1, 2, 1)
    //    correspondiente a locales [4..8, 8..12, 4..8] de la sección [0, 12, 0].
    let mut wall = EditLog::new(spec.key());
    let mut wall_cells = Vec::new();
    for ly in 8..12u8 {
        for lz in 4..8u8 {
            for lx in 4..8u8 {
                wall_cells.push(([lx, ly, lz], CellParts::from_block(GOLD_ORE)));
            }
        }
    }
    wall.push_section(
        [0, 0],
        12,
        20,
        SectionBody::delta(wall_cells).expect("muro 4x4x4"),
    );
    let overrides = aggregate_macro_edits(&wall, key4);
    assert_eq!(overrides.len(), 1);
    assert_eq!(overrides.get(&idx(1, 2, 1)), Some(&GOLD_ORE));
    let patched = apply_macro_edits(&base, &wall);
    assert_eq!(patched.get(1, 2, 1), GOLD_ORE);
    assert_eq!(patched.get(0, 2, 1), STONE);
    assert_eq!(patched.get(2, 2, 1), STONE);

    // 4) Empate sin mayoría estricta dentro de las celdas editadas (20 GOLD_ORE + 20 SANDSTONE
    //    = 40 >= 32, pero ninguno > 20): conserva el generado.
    let mut tied = EditLog::new(spec.key());
    let mut tied_cells = Vec::new();
    for i in 0..40u8 {
        let mat = if i < 20 { GOLD_ORE } else { SANDSTONE };
        tied_cells.push((
            [i & 3, (i >> 4) & 3, (i >> 2) & 3],
            CellParts::from_block(mat),
        ));
    }
    tied.push_section(
        [0, 0],
        12,
        30,
        SectionBody::delta(tied_cells).expect("empate"),
    );
    assert!(aggregate_macro_edits(&tied, key4).is_empty());

    // 5) Excavación a aire explícito (64 celdas vacías) talla la macro-celda a AIR.
    let mut carved = EditLog::new(spec.key());
    let mut air_cells = Vec::new();
    for ly in 0..4u8 {
        for lz in 0..4u8 {
            for lx in 0..4u8 {
                air_cells.push(([lx, ly, lz], CellParts::default()));
            }
        }
    }
    carved.push_section(
        [0, 0],
        12,
        40,
        SectionBody::delta(air_cells).expect("hueco 4x4x4"),
    );
    let carved_sec = apply_macro_edits(&base, &carved);
    assert_eq!(carved_sec.get(0, 0, 0), AIR);
    assert_eq!(carved_sec.get(1, 0, 0), STONE);

    // 6) Pieza fina parcial (< 50 % del volumen del bloque) vota AIR, no bloque sólido.
    let mut thin_log = EditLog::new(spec.key());
    let post = CellParts::from_pieces(vec![Piece {
        bounds: Cuboid::new([6, 0, 6], [4, 16, 4]).expect("poste"),
        block: GOLD_ORE,
    }])
    .expect("piezas");
    let mut thin_cells = Vec::new();
    for ly in 0..4u8 {
        for lz in 0..4u8 {
            for lx in 0..4u8 {
                thin_cells.push(([lx, ly, lz], post.clone()));
            }
        }
    }
    thin_log.push_section(
        [0, 0],
        12,
        50,
        SectionBody::delta(thin_cells).expect("postes"),
    );
    assert_eq!(
        aggregate_macro_edits(&thin_log, key4).get(&idx(0, 0, 0)),
        Some(&AIR)
    );

    // 7) Sección completa (`SectionBody::Full`): sobreescribe las macro-celdas que cubre.
    let mut full_log = EditLog::new(spec.key());
    let full_raw = vec![GOLD_ORE; SEC_VOLUME];
    let full_body = SectionBody::full(&full_raw).expect("full");
    full_log.push_section([0, 0], 12, 60, full_body);
    let full_patched = apply_macro_edits(&base, &full_log);
    assert_eq!(full_patched.get(0, 0, 0), GOLD_ORE);
    assert_eq!(full_patched.get(7, 7, 7), GOLD_ORE);
    assert_eq!(
        full_patched.get(8, 0, 0),
        STONE,
        "fuera de la sub-sección [0,12,0]"
    );
}
