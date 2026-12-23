//! Persistencia D-1: el disco solo recibe la proyección confirmada del espejo.
use super::*;
use crate::stream::blocks::{BlockCommand, CellEdit, Confirmation, PublishedBlocks};
use crate::stream::p5_0_measure::BackendMedida;
use crate::stream::simulation::{Simulation, SimulationCommand};
use std::path::PathBuf;
use vx_core::boxels::{BoxelEdits, CellParts};
use vx_core::gen::WorldKind;
use vx_core::save::store::RegionStore;
use vx_core::sim::tick;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "d1-save-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn fixture() -> (Streamer, BackendMedida, Temp) {
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    let dir = Temp::new();
    s.enable_saving(&dir.0, s.blocks.world).unwrap();
    s.loaded
        .insert([0, 1, 0], Arc::new(vx_core::Section::uniform(AIR)));
    s.loaded_cols.insert([0, 0]);
    (s, BackendMedida::nuevo(), dir)
}
#[test]
fn d1_checkpoint_pendiente_no_escribe_prediccion_y_rechazo_no_se_guarda() {
    let (mut s, mut backend, dir) = fixture();
    let cell = [16, 48, 16];
    let changes = s
        .edits
        .set_player_cell(cell, Some(CellParts::from_block(vx_core::STONE)))
        .into_iter()
        .collect();
    s.blocks.predict(vec![CellEdit {
        cell,
        before: None,
        after: Some(CellParts::from_block(vx_core::STONE)),
    }]);
    s.blocks.applying = true;
    s.mark_shape_changes(changes, 1, super::super::blocks::ChangeOrigin::Player);
    s.blocks.applying = false;
    s.checkpoint_save(1);
    for _ in 0..1000 {
        s.save_poll(&mut backend);
        let save = s.save.as_ref().unwrap();
        if save.dirty.is_empty()
            && save.writing.is_empty()
            && !save.clock_wanted
            && !save.clock_writing
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        s.save.as_ref().unwrap().dirty.is_empty(),
        "el checkpoint terminó antes del acuse"
    );
    assert!(
        s.edits.player_cell(cell).is_some(),
        "la predicción sigue visible"
    );
    let store = RegionStore::open(&dir.0, s.blocks.world).unwrap();
    assert!(
        store.read_region([0, 0]).unwrap().0.is_empty(),
        "el disco no vio la predicción"
    );
    s.apply_block_delta(PublishedBlocks {
        confirmations: vec![Confirmation {
            sequence: 1,
            accepted: false,
            cells: vec![(cell, None)].into(),
        }],
        cells: BTreeMap::from([(cell, None)]),
        ..Default::default()
    });
    assert!(s.pending_mesh.contains(&[0, 1, 0]));
    assert_eq!(s.blocks.divergences, 1);
    s.finish_saving().unwrap();
    assert!(RegionStore::open(&dir.0, s.blocks.world)
        .unwrap()
        .read_region([0, 0])
        .unwrap()
        .0
        .is_empty());
}
#[test]
fn d1_blocks_sintetico_marca_guardado_y_se_persiste_igual_a_la_autoridad() {
    let (mut s, _, dir) = fixture();
    let cell = [16, 48, 16];
    let mut world = Simulation::new();
    tick(
        &mut world,
        0,
        &[
            SimulationCommand::Blocks(BlockCommand::Bootstrap {
                edits: BoxelEdits::default(),
                world: s.blocks.world,
            }),
            SimulationCommand::Blocks(BlockCommand::Load {
                coord: [0, 1, 0],
                base: Arc::clone(&s.loaded[&[0, 1, 0]]),
                generated: None,
                player: None,
            }),
            SimulationCommand::EnableWater,
            SimulationCommand::RefreshWater([0, 1, 0]),
        ],
    );
    let output = tick(
        &mut world,
        1,
        &[SimulationCommand::TickBlocks(vec![CellEdit {
            cell,
            before: None,
            after: Some(CellParts::from_block(vx_core::STONE)),
        }])],
    );
    assert!(output
        .water
        .unwrap()
        .dirty
        .iter()
        .any(|d| d.coord == [0, 1, 0]));
    s.apply_block_delta(output.blocks);
    assert!(s.save.as_ref().unwrap().dirty.contains_key(&[0, 0]));
    assert!(s.pending_mesh.contains(&[0, 1, 0]));
    assert!(s.relight_stats().cells > 0);
    s.checkpoint_save(1);
    s.finish_saving().unwrap();
    let (log, _) = RegionStore::open(&dir.0, s.blocks.world)
        .unwrap()
        .read_region([0, 0])
        .unwrap();
    assert_eq!(
        log.encode(),
        EditLog::from_edits(&world.blocks.edits, s.blocks.world, 1).encode()
    );
}
