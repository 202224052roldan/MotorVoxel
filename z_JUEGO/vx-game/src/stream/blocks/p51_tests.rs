//! Repetición de ediciones sucesivas sobre una misma celda y sección.

use super::*;
use crate::stream::simulation::{Simulation, SimulationCommand};
use vx_core::sim::tick;
use vx_core::{AIR, STONE, WOOD};

fn fixture() -> (Simulation, WorldKey) {
    let mut world = Simulation::new();
    let key = vx_core::world::WorldSpec::new(vx_core::gen::WorldKind::Plain, 42).key();
    let initial = [
        SimulationCommand::Blocks(BlockCommand::Bootstrap {
            edits: BoxelEdits::default(),
            world: key,
        }),
        SimulationCommand::Blocks(BlockCommand::Load {
            coord: [0; 3],
            base: Arc::new(Section::uniform(AIR)),
            generated: None,
            player: None,
        }),
    ];
    tick(&mut world, 0, &initial);
    (world, key)
}

#[test]
fn cuatro_ediciones_de_la_misma_celda_con_acuses_en_orden() {
    let run = || {
        let (mut world, key) = fixture();
        let mut mirror = BoxelEdits::default();
        let mut model = BlockMirror::new(key);
        let cell = [3, 4, 5];
        let mut confirmations = Vec::new();
        let mut hashes = Vec::new();
        for (index, value) in [Some(STONE), None, Some(STONE), Some(WOOD)]
            .into_iter()
            .enumerate()
        {
            let sequence = index as u64 + 1;
            let before = mirror.player_cell(cell).cloned();
            let after = value.map(CellParts::from_block);
            mirror.set_player_cell(cell, after.clone());
            let command = model.predict(vec![CellEdit {
                cell,
                before,
                after,
            }]);
            let frame = tick(
                &mut world,
                sequence,
                &[
                    SimulationCommand::Blocks(BlockCommand::Acknowledge(sequence - 1)),
                    SimulationCommand::Blocks(command),
                ],
            );
            assert_eq!(frame.blocks.confirmations.len(), 1);
            let confirmation = &frame.blocks.confirmations[0];
            assert!(confirmation.accepted);
            confirmations.push(confirmation.sequence);
            hashes.push(frame.blocks.stats.hash);
            assert_eq!(frame.block_updates.0, 0);
            assert_eq!(frame.block_updates.1.pushed, index + 1);
            assert_eq!(frame.block_updates.1.drained, 1);
            assert!(model.reconcile(&mut mirror, frame.blocks).is_empty());
            assert_eq!(model.divergences, 0);
            assert!(model.pending.is_empty());
        }
        assert_eq!(confirmations, [1, 2, 3, 4]);
        assert_eq!(mirror.player_cell(cell), Some(&CellParts::from_block(WOOD)));
        assert_eq!(
            mirror.player_cell(cell),
            world.blocks.edits.player_cell(cell)
        );
        hashes
    };
    assert_eq!(run(), run());
}

#[test]
fn una_edicion_rechazada_no_llega_a_la_cola() {
    let (mut world, _) = fixture();
    let command = SimulationCommand::Blocks(BlockCommand::Edit {
        sequence: 1,
        cells: vec![CellEdit {
            cell: [4; 3],
            before: Some(CellParts::from_block(WOOD)),
            after: Some(CellParts::from_block(STONE)),
        }],
    });
    let frame = tick(&mut world, 1, &[command]);
    assert!(!frame.blocks.confirmations[0].accepted);
    assert_eq!(frame.block_updates, (0, Default::default()));
}

#[test]
#[ignore = "medición release del tick completo, incluida la fase Blocks"]
fn p51_tick_3000_ediciones() {
    const CELLS: i32 = 3_000;
    let mut cells: Vec<_> = (0..CELLS)
        .map(|i| CellEdit {
            cell: [i % 32, i / 1024 + 1, (i / 32) % 32],
            before: None,
            after: Some(CellParts::from_block(STONE)),
        })
        .collect();
    cells.sort_unstable_by_key(|edit| edit.cell);
    let commands = [SimulationCommand::Blocks(BlockCommand::Edit {
        sequence: 1,
        cells,
    })];
    let mut samples = [0.0; 9];
    for sample in &mut samples {
        let (mut world, _) = fixture();
        let start = Instant::now();
        let frame = tick(&mut world, 1, &commands);
        *sample = start.elapsed().as_secs_f64() * 1e3;
        assert_eq!(frame.block_updates.1.drained, CELLS as usize);
        assert_eq!(frame.block_updates.0, 0);
    }
    samples.sort_unstable_by(f64::total_cmp);
    println!(
        "P5.1 tick completo {CELLS} celdas: p50/p95 {:.3}/{:.3} ms",
        samples[4], samples[8]
    );
}
