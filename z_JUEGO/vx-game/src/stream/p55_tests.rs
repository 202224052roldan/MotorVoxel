//! F8-P5.5 (B5) en el streamer completo: un aviso de cambio de bloques que no cambia la capa
//! de agua no re-malla agua (`water_stats().meshes` no sube).
//!
//! Escenario de P5.4 (`p54_image::world`): mundo Plain iluminado, agua activa y publicación
//! guionada (sin hilo `vx-sim`), así que la única entrada de agua es la que se publica aquí.
use super::p54_image::{publish, settle, world, ImageBackend};
use super::p5_0_measure as measure;
use super::simulation::{Simulation, SimulationCommand};
use super::*;
use vx_core::boxels::CellParts;
use vx_core::water::WaterSim;

/// Sección del agua del escenario (la fuente cae en `[16, 75, 16]`).
const WET: Coord3 = [0, 2, 0];

/// Agua asentada y mallada en `WET`. Devuelve también la simulación guionada.
fn settled_water() -> (Streamer, ImageBackend, WaterSim) {
    let (mut s, mut backend) = world();
    let mut water = WaterSim::new();
    water.place_source(
        &sim::SectionTerrain {
            sections: &s.loaded,
        },
        16,
        75,
        16,
    );
    for _ in 0..400 {
        if !water.is_active() {
            break;
        }
        water.step(&sim::SectionTerrain {
            sections: &s.loaded,
        });
    }
    assert!(!water.is_active(), "el agua guionada se asentó");
    publish(&mut s, &mut water);
    settle(&mut s, &mut backend, measure::camara(1));
    assert!(s.water_stats().meshes > 0, "hay malla de agua subida");
    assert!(s.water_meshed(WET), "la sección del agua tiene malla");
    (s, backend, water)
}

/// Celda de aire de `WET` lejos del agua (sin agua en su vecindad 3×3×3), en mundo.
fn dry_cell(s: &Streamer, local: [i32; 3]) -> [i32; 3] {
    let local = measure::celda_aire(s, WET, local);
    let cell: [i32; 3] = std::array::from_fn(|i| WET[i] * 32 + local[i]);
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                assert_eq!(
                    s.water_at([cell[0] + dx, cell[1] + dy, cell[2] + dz]),
                    0,
                    "la celda elegida tiene que estar seca"
                );
            }
        }
    }
    cell
}

/// Lo que haría `vx-sim` tras el aviso: republicar la capa de `WET` **sin cambios**.
fn republish_unchanged(s: &mut Streamer, water: &WaterSim) {
    s.water_apply_published(sim::PublishedWater {
        dirty: vec![sim::DirtyLayer {
            coord: WET,
            cells: water.layer(WET).map(Arc::from),
        }],
        ..Default::default()
    });
}

fn water_pending(s: &Streamer, coord: Coord3) -> bool {
    s.water
        .as_ref()
        .is_some_and(|water| water.pending.contains(&coord))
}

/// B5 (jugador): una edición seca en la misma sección que el agua, con su capa republicada
/// idéntica y la luz recalculada, no sube `water_stats().meshes`.
#[test]
fn p55_b5_edicion_seca_no_remalla_agua_en_el_streamer() {
    let (mut s, mut backend, water) = settled_water();
    let before = s.water_stats().meshes;
    let cell = dry_cell(&s, [2, 12, 2]);
    s.place_shape(
        measure::origen_mundo(cell),
        &measure::bloque(),
        vx_core::ROCK,
    )
    .expect("edición");
    assert!(
        !water_pending(&s, WET),
        "la edición seca no encola la malla de agua"
    );
    republish_unchanged(&mut s, &water);
    assert!(
        !water_pending(&s, WET),
        "una capa idéntica no encola la malla de agua"
    );
    settle(&mut s, &mut backend, measure::camara(1));
    assert_eq!(
        s.water_stats().meshes,
        before,
        "el aviso sin cambio de capa no re-malla agua"
    );
}

/// B5 (Phase::Blocks): un cambio publicado por `vx-sim` (arena en seco) aplicado con
/// `apply_block_delta` tampoco re-malla agua.
#[test]
fn p55_b5_arena_en_seco_desde_blocks_no_remalla_agua() {
    let (mut s, mut backend, water) = settled_water();
    let before = s.water_stats().meshes;
    let cell = dry_cell(&s, [28, 12, 28]);
    // Autoridad aparte con el mismo terreno: solo se usa su delta de bloques (su agua no se
    // publica aquí, la del escenario es la guionada).
    let mut authority = Simulation::new();
    let mut commands = vec![SimulationCommand::Blocks(blocks::BlockCommand::Bootstrap {
        edits: s.edits.clone(),
        world: s.blocks.world,
    })];
    let mut coords: Vec<_> = s.loaded.keys().copied().collect();
    coords.sort_unstable();
    for coord in coords {
        commands.push(SimulationCommand::Blocks(blocks::BlockCommand::Load {
            coord,
            base: Arc::clone(&s.loaded[&coord]),
            generated: None,
            player: None,
        }));
    }
    vx_core::sim::tick(&mut authority, 0, &commands);
    let output = vx_core::sim::tick(
        &mut authority,
        1,
        &[SimulationCommand::TickBlocks(vec![blocks::CellEdit {
            cell,
            before: None,
            after: Some(CellParts::from_block(vx_core::SAND)),
        }])],
    );
    s.apply_block_delta(output.blocks);
    assert!(
        s.edits.player_cell(cell).is_some(),
        "el cambio llegó al espejo"
    );
    assert!(!water_pending(&s, WET));
    republish_unchanged(&mut s, &water);
    settle(&mut s, &mut backend, measure::camara(1));
    assert_eq!(s.water_stats().meshes, before);
}

/// Control de B5: una edición que sí toca la orilla (celda seca junto al agua que pasa a
/// sólida) **sí** encola la malla de agua. Sin esto, el filtro podría estar apagando todo.
#[test]
fn p55_b5_edicion_junto_al_agua_si_remalla() {
    let (mut s, mut backend, _water) = settled_water();
    let before = s.water_stats().meshes;
    // Una celda de aire justo encima de una celda mojada.
    let cell = (0..32)
        .flat_map(|z| (0..32).flat_map(move |y| (0..32).map(move |x| [x, y, z])))
        .map(|local: [i32; 3]| std::array::from_fn(|i| WET[i] * 32 + local[i]))
        .find(|cell: &[i32; 3]| {
            let above = [cell[0], cell[1] + 1, cell[2]];
            s.water_at(*cell) != 0
                && s.water_at(above) == 0
                && cell[1] + 1 < WET[1] * 32 + 32
                && measure::bloque_y_luz(&s, above).0 == Some(vx_core::AIR)
        })
        .map(|cell| [cell[0], cell[1] + 1, cell[2]])
        .expect("orilla seca encima del agua");
    s.place_shape(
        measure::origen_mundo(cell),
        &measure::bloque(),
        vx_core::ROCK,
    )
    .expect("edición");
    assert!(
        water_pending(&s, WET),
        "la orilla cambia: hay que re-mallar"
    );
    settle(&mut s, &mut backend, measure::camara(1));
    assert!(s.water_stats().meshes > before);
}
