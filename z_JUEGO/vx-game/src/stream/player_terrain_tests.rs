//! El adaptador del `Streamer` para la física del jugador (z_JUEGO).

use super::*;
use crate::player::{Cell, Terrain};

#[test]
fn el_streamer_da_celdas_para_la_fisica() {
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    let sy = s.sy_min;
    // Una columna cargada con roca abajo, agua en una celda y aire encima.
    let section = Arc::new(Section::from_fn(|x, y, _| match (x, y) {
        (_, 0) => vx_core::STONE,
        (3, 1) => vx_core::WATER,
        _ => vx_core::AIR,
    }));
    s.loaded.insert([0, sy, 0], section);
    s.loaded_cols.insert([0, 0]);
    let y0 = sy * 32;

    assert_eq!(s.cell([5, y0, 5]), Cell::Solid);
    assert_eq!(s.cell([5, y0 + 1, 5]), Cell::Air);
    assert_eq!(s.cell([3, y0 + 1, 7]), Cell::Water);
    // Fuera del rango vertical de una columna cargada: debajo sólido, encima aire.
    assert_eq!(s.cell([5, y0 - 1, 5]), Cell::Solid);
    assert_eq!(s.cell([5, y0 + 32 * 40, 5]), Cell::Air);
    // Una columna sin cargar hace esperar al jugador.
    assert_eq!(s.cell([40, y0, 5]), Cell::Unloaded);
    assert_eq!(s.cell([-1, y0, 5]), Cell::Unloaded);
}
