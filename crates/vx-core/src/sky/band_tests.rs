//! F13-P4: la propagación por banda debe dar **los mismos niveles** que la de columna
//! completa en las celdas del núcleo (criterio de aceptación de la spec: 0 niveles).

use std::sync::Arc;

use super::*;
use crate::block_light::EmissionTable;
use crate::gen::{generate_column, WorldKind};

const SEED: u32 = 20_261_027;

fn columns(kind: WorldKind, cx: i32, cz: i32) -> Vec<Vec<Arc<Section>>> {
    let mut out = Vec::new();
    for dz in -1..=1 {
        for dx in -1..=1 {
            out.push(
                generate_column(kind, cx + dx, cz + dz, SEED)
                    .into_iter()
                    .map(Arc::new)
                    .collect(),
            );
        }
    }
    out
}

/// Cielo solo, o cielo + bloque con la tabla de emisión (la ruta de `--blocklight`).
fn run(source: &SkyColumnSource, table: Option<&EmissionTable>) -> SkyColumnLight {
    match table {
        Some(table) => crate::block_light::propagate(source, table).unwrap(),
        None => propagate(source).unwrap(),
    }
}

fn full_light(cols: &[Vec<Arc<Section>>], table: Option<&EmissionTable>) -> SkyColumnLight {
    let high = cols[0].len();
    let mut source = SkyColumnSource::new(high * SEC).unwrap();
    for (i, column) in cols.iter().enumerate() {
        let (dx, dz) = ((i % 3) as i8 - 1, (i / 3) as i8 - 1);
        source
            .set_column([dx, dz], column.clone(), vec![None; high])
            .unwrap();
    }
    run(&source, table)
}

/// Luz de las secciones `core_lo..=core_hi` con un halo de una sección por lado.
fn band_light(
    cols: &[Vec<Arc<Section>>],
    core_lo: usize,
    core_hi: usize,
    table: Option<&EmissionTable>,
) -> Vec<LightSection> {
    let high = cols[0].len();
    let lo = core_lo.saturating_sub(1);
    let hi = (core_hi + 1).min(high - 1);
    let mut source = SkyColumnSource::new((hi - lo + 1) * SEC).unwrap();
    let mut above: [[Option<AboveColumn>; 3]; 3] = Default::default();
    for (i, column) in cols.iter().enumerate() {
        let (dx, dz) = ((i % 3) as i8 - 1, (i / 3) as i8 - 1);
        source
            .set_column([dx, dz], column[lo..=hi].to_vec(), vec![None; hi - lo + 1])
            .unwrap();
        above[(dx + 1) as usize][(dz + 1) as usize] = Some(AboveColumn {
            sections: column[hi + 1..].to_vec(),
            shapes: vec![None; column.len() - hi - 1],
        });
    }
    if hi + 1 < high {
        source.set_entry(Arc::new(entry_plane(&above))).unwrap();
    }
    let light = run(&source, table);
    light.sections[core_lo - lo..=core_hi - lo].to_vec()
}

fn check(kind: WorldKind, cx: i32, cz: i32, band: usize) {
    check_with(kind, cx, cz, band, None);
}

/// Devuelve cuántas celdas tienen luz de bloque > 0 en la columna completa.
fn check_with(
    kind: WorldKind,
    cx: i32,
    cz: i32,
    band: usize,
    table: Option<&EmissionTable>,
) -> usize {
    let cols = columns(kind, cx, cz);
    let high = cols[0].len();
    let full = full_light(&cols, table);
    let mut differing = 0usize;
    let mut total = 0usize;
    let mut start = 0;
    while start < high {
        let end = (start + band - 1).min(high - 1);
        let banded = band_light(&cols, start, end, table);
        for (offset, section) in banded.iter().enumerate() {
            let reference = &full.sections[start + offset];
            total += section.as_bytes().len();
            differing += section
                .as_bytes()
                .iter()
                .zip(reference.as_bytes())
                .filter(|(a, b)| a != b)
                .count();
        }
        start = end + 1;
    }
    assert_eq!(
        differing, 0,
        "{kind:?} columna ({cx},{cz}) banda {band}: {differing}/{total} celdas distintas"
    );
    full.sections
        .iter()
        .map(|section| {
            section
                .as_bytes()
                .iter()
                .filter(|b| **b & 0xF0 != 0)
                .count()
        })
        .sum()
}

#[test]
fn la_banda_iguala_a_la_columna_completa_en_paisaje() {
    for (cx, cz) in [(0, 0), (3, -2), (-5, 4)] {
        for band in [1, 2, 3] {
            check(WorldKind::Scenic, cx, cz, band);
        }
    }
}

#[test]
fn la_banda_iguala_a_la_columna_completa_en_cuevas() {
    check(WorldKind::Caves, 1, 1, 1);
}

#[test]
fn un_plano_de_entrada_invalido_se_rechaza() {
    let mut source = SkyColumnSource::new(SEC).unwrap();
    assert!(source.set_entry(Arc::new(vec![15; 10])).is_err());
    assert!(source
        .set_entry(Arc::new(vec![16; SKY_SPAN * SKY_SPAN]))
        .is_err());
}

#[test]
fn la_banda_iguala_a_la_columna_completa_con_luz_de_bloque() {
    // Emisores frecuentes bajo tierra para que el canal de bloque cruce las fronteras de
    // banda: el halo de una sección (32) debe cubrir el alcance 15 también aquí.
    let table = EmissionTable::new([(crate::STONE, 6), (crate::DIRT, 9)]).unwrap();
    let mut lit = 0;
    for band in [1, 2] {
        lit += check_with(WorldKind::Caves, 1, 1, band, Some(&table));
        lit += check_with(WorldKind::Scenic, 3, -2, band, Some(&table));
    }
    assert!(lit > 0, "la escena debe tener luz de bloque");
}
