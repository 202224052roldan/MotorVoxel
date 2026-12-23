//! P6b: ramas finas (formas F6) generadas en los árboles del mundo de biomas.
//!
//! Comprueba que las formas generadas son deterministas, que no cambian los bloques de la
//! columna, que cada pieza respeta la rejilla par de F6 y vive en una sola celda, que nunca
//! pisan terreno ni tronco, y que el constructor directo de capas rechaza solapes sin dejar un
//! aire explícito.

use std::sync::Arc;

use vx_core::boxels::{is_solid, ShapeError, ShapeSection, ShapeSectionBuilder};
use vx_core::gen::biome::{find_biome, BiomeId, WorldBiome};
use vx_core::gen::biomes::trees::{blueprint, PartKind, Species};
use vx_core::gen::{generate_column, generate_column_shaped, WorldKind};
use vx_core::{Section, AIR, SEC, STONE, WOOD};

const SEED: u32 = 20261027;

/// Primera columna (en espiral centrada en el bosque caducifolio más cercano al origen) con
/// alguna forma generada.
fn shaped_column() -> ([i32; 2], Vec<Section>, Vec<Option<Arc<ShapeSection>>>) {
    let [ox, oz] = find_biome(
        WorldKind::VerticalBiomes,
        SEED,
        WorldBiome::Classic(BiomeId::DeciduousForest),
        [0, 0],
        4096,
    )
    .map(|[x, z]| [x.div_euclid(SEC as i32), z.div_euclid(SEC as i32)])
    .unwrap_or([0, 0]);
    for r in 0..12i32 {
        for dz in -r..=r {
            for dx in -r..=r {
                if dx.abs().max(dz.abs()) != r {
                    continue;
                }
                let (sx, sz) = (ox + dx, oz + dz);
                let (sections, shapes) =
                    generate_column_shaped(WorldKind::VerticalBiomes, sx, sz, SEED);
                if shapes.iter().any(Option::is_some) {
                    return ([sx, sz], sections, shapes);
                }
            }
        }
    }
    panic!("ninguna columna con ramas finas cerca de ({ox}, {oz})");
}

#[test]
fn las_formas_generadas_son_deterministas_y_no_cambian_los_bloques() {
    let (col, sections, shapes) = shaped_column();
    let (again_sections, again_shapes) =
        generate_column_shaped(WorldKind::VerticalBiomes, col[0], col[1], SEED);
    assert_eq!(shapes.len(), sections.len());
    for (a, b) in shapes.iter().zip(&again_shapes) {
        assert_eq!(
            a.as_deref(),
            b.as_deref(),
            "las formas cambian entre corridas"
        );
    }
    let plain = generate_column(WorldKind::VerticalBiomes, col[0], col[1], SEED);
    for ((a, b), c) in sections.iter().zip(&again_sections).zip(&plain) {
        for y in 0..SEC {
            for z in 0..SEC {
                for x in 0..SEC {
                    assert_eq!(a.get(x, y, z), b.get(x, y, z));
                    assert_eq!(
                        a.get(x, y, z),
                        c.get(x, y, z),
                        "bloques distintos con formas"
                    );
                }
            }
        }
    }
}

#[test]
fn las_piezas_respetan_la_rejilla_y_no_pisan_terreno_ni_tronco() {
    let (_, sections, shapes) = shaped_column();
    let mut pieces = 0usize;
    for (section, shape) in sections.iter().zip(&shapes) {
        let Some(shape) = shape else {
            continue;
        };
        for (&[x, y, z], parts) in shape.cells() {
            let base = section.get(usize::from(x), usize::from(y), usize::from(z));
            assert!(
                base == AIR || is_leaf(base),
                "pieza sobre el bloque {base} (solo aire u hojas) en {:?}",
                [x, y, z]
            );
            assert!(
                !parts.pieces().is_empty(),
                "celda de formas vacía (aire explícito)"
            );
            for piece in parts.pieces() {
                pieces += 1;
                assert!(is_solid(piece.block));
                for a in 0..3 {
                    assert!(piece.bounds.min()[a].is_multiple_of(2));
                    assert!(piece.bounds.max()[a].is_multiple_of(2));
                    assert!(piece.bounds.max()[a] <= 16);
                }
            }
        }
    }
    assert!(pieces > 0);
}

/// Hojas de cualquier especie (el estampado deja que una rama atraviese la copa).
fn is_leaf(block: vx_core::BlockId) -> bool {
    use vx_core::*;
    let m = material_id(block);
    [
        LEAVES,
        LEAVES_ACACIA,
        LEAVES_BIRCH,
        LEAVES_JUNGLE,
        LEAVES_PALM,
        LEAVES_PINE,
        LEAVES_SWAMP,
    ]
    .iter()
    .any(|&l| material_id(l) == m)
}

#[test]
fn los_arboles_con_ramas_emiten_piezas_finas_pares_y_dentro_de_su_alcance() {
    for species in [Species::Oak, Species::Birch, Species::Dead, Species::Acacia] {
        let mut with_fine = 0;
        for k in 0..64u32 {
            let seed = k.wrapping_mul(0x9E37_79B9) ^ 0x5151;
            let tree = blueprint(seed, species, 100, -40, 300);
            assert_eq!(
                tree,
                blueprint(seed, species, 100, -40, 300),
                "no determinista"
            );
            if !tree.fine.is_empty() {
                with_fine += 1;
            }
            for fine in &tree.fine {
                let cell = fine.cell();
                for (a, &c) in cell.iter().enumerate() {
                    let offset = fine.origin[a] - c * 16;
                    assert!(
                        offset.rem_euclid(2) == 0 && fine.size[a].is_multiple_of(2),
                        "{fine:?}"
                    );
                    assert!(
                        offset + i32::from(fine.size[a]) <= 16,
                        "{fine:?} cruza su celda"
                    );
                    assert!(tree.reach[a] <= c && c <= tree.reach[a + 3], "{fine:?}");
                }
                assert!(
                    (cell[0] - 100).abs() <= 6 && (cell[2] + 40).abs() <= 6,
                    "{fine:?}"
                );
            }
            // Las ramas lógicas siguen en la lista de partes.
            if !tree.fine.is_empty() {
                assert!(tree.parts.iter().any(|p| p.kind == PartKind::Branch));
            }
        }
        assert!(
            with_fine >= 48,
            "{species:?}: solo {with_fine}/64 con ramas finas"
        );
    }
}

#[test]
fn el_constructor_rechaza_solapes_sin_dejar_aire_explicito() {
    let mut builder = ShapeSectionBuilder::default();
    builder
        .place([1, 2, 3], [0, 6, 6], [16, 4, 4], WOOD)
        .unwrap();
    assert_eq!(
        builder.place([1, 2, 3], [6, 0, 6], [4, 16, 4], WOOD),
        Err(ShapeError::Overlap)
    );
    assert_eq!(
        builder.place([1, 2, 3], [0, 0, 0], [16, 2, 16], AIR),
        Err(ShapeError::Material)
    );
    assert_eq!(
        builder.place([40, 0, 0], [0, 0, 0], [2, 2, 2], STONE),
        Err(ShapeError::Bounds)
    );
    let shape = builder.build().expect("una celda");
    assert_eq!(shape.cells().count(), 1);
    assert_eq!(shape.get([1, 2, 3]).unwrap().pieces().len(), 1);
    assert!(ShapeSectionBuilder::default().build().is_none());
    // Un rechazo en una celda nueva no la crea.
    let mut fresh = ShapeSectionBuilder::default();
    assert!(fresh.place([0, 0, 0], [1, 0, 0], [2, 2, 2], WOOD).is_err());
    assert!(fresh.build().is_none());
}

#[test]
fn los_mundos_sin_biomas_no_generan_formas() {
    for kind in [WorldKind::Plain, WorldKind::Vertical] {
        let (sections, shapes) = generate_column_shaped(kind, 0, 0, SEED);
        assert_eq!(sections.len(), shapes.len());
        assert!(shapes.iter().all(Option::is_none), "{kind:?} generó formas");
    }
}
