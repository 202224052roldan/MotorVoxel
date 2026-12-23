//! F8-D1b (entrega 7): el guardado se produce desde la autoridad de `vx-sim`.
//!
//! La autoridad solo captura `Arc` dentro del tick; el hilo de E/S codifica. Estos tests
//! fijan las tres propiedades que importan: la captura comparte (no copia) las secciones de
//! la autoridad, una predicción sin confirmar nunca llega al disco, y el camino real
//! (streamer + `vx-sim` + `vx-save`) escribe exactamente el registro confirmado.
use super::*;
use crate::stream::blocks::{BlockCommand, CellEdit};
use crate::stream::p5_0_measure as measure;
use crate::stream::simulation::{Simulation, SimulationCommand};
use std::path::PathBuf;
use vx_core::boxels::{BoxelEdits, CellParts};
use vx_core::gen::WorldKind;
use vx_core::save::store::RegionStore;
use vx_core::sim::tick;
use vx_core::{Section, STONE, WOOD};

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
        std::fs::create_dir_all(&root).expect("raíz temporal");
        let path = root.join(format!(
            "e7-save-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("directorio temporal");
        Self(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ground() -> Arc<Section> {
    Arc::new(Section::from_fn(|_, y, _| if y == 0 { STONE } else { AIR }))
}

/// Autoridad pura con la columna `[0, 0]` cargada (secciones 0 y 1) y dos ediciones.
fn authority() -> Simulation {
    let world = vx_core::world::WorldSpec::new(WorldKind::Plain, 42).key();
    let mut sim = Simulation::new();
    let mut commands = vec![SimulationCommand::Blocks(BlockCommand::Bootstrap {
        edits: BoxelEdits::default(),
        world,
    })];
    for sy in 0..=1 {
        commands.push(SimulationCommand::Blocks(BlockCommand::Load {
            coord: [0, sy, 0],
            base: ground(),
            generated: None,
            player: None,
        }));
    }
    commands.push(SimulationCommand::Blocks(BlockCommand::Edit {
        sequence: 1,
        cells: vec![
            CellEdit {
                cell: [3, 4, 3],
                before: None,
                after: Some(CellParts::from_block(WOOD)),
            },
            CellEdit {
                cell: [5, 40, 5],
                before: None,
                after: Some(CellParts::from_block(STONE)),
            },
        ],
    }));
    tick(&mut sim, 0, &commands);
    sim
}

fn request(columns: Vec<Coord2>) -> (SaveRequest, mpsc::Receiver<SaveCapture>) {
    let (reply, receiver) = mpsc::channel();
    (
        SaveRequest {
            region: [0, 0],
            columns,
            sy: -1..=2,
            reply,
        },
        receiver,
    )
}

#[test]
fn e7_la_autoridad_responde_la_captura_compartiendo_sus_secciones() {
    let mut sim = authority();
    let (request, receiver) = request(vec![[0, 0], [1, 0]]);
    tick(&mut sim, 1, &[SimulationCommand::CaptureSave(request)]);
    let capture = receiver.try_recv().expect("respuesta en el mismo tick");
    assert_eq!(capture.region, [0, 0]);
    assert_eq!(capture.columns.len(), 2);
    let column = &capture.columns[0];
    assert_eq!(column.column(), [0, 0]);
    assert_eq!(column.len(), 2, "las dos secciones editadas");
    for sy in 0..=1 {
        let live = sim.blocks.edits.snapshot([0, sy, 0]).expect("sección viva");
        assert!(
            Arc::ptr_eq(column.effective(sy).expect("capturada"), &live),
            "la sección {sy} se copió dentro del tick"
        );
    }
    assert!(capture.columns[1].is_empty(), "columna sin formas");
}

/// La captura es de la autoridad: una celda predicha en el espejo que la autoridad todavía
/// no ha recibido no puede aparecer en lo guardado.
#[test]
fn e7_una_prediccion_que_no_llego_a_la_autoridad_no_se_captura() {
    let mut sim = authority();
    let mut mirror = sim.blocks.edits.clone();
    mirror.set_player_cell([7, 7, 7], Some(CellParts::from_block(STONE)));
    let (request, receiver) = request(vec![[0, 0]]);
    tick(&mut sim, 1, &[SimulationCommand::CaptureSave(request)]);
    let capture = receiver.try_recv().expect("respuesta");
    let save = ColumnSave {
        capture: capture.columns.into_iter().next().expect("columna"),
        column_tick: 1,
        session_tick: 1,
        events: Vec::new(),
        water: Default::default(),
    };
    let world = vx_core::world::WorldSpec::new(WorldKind::Plain, 42).key();
    let written = save.encode(world).expect("codificar").edits;
    let authority_log = EditLog::from_edits(&sim.blocks.edits, world, 1);
    let mirror_log = EditLog::from_edits(&mirror, world, 1);
    assert_eq!(written.as_ref(), authority_log.column([0, 0]));
    assert_ne!(written.as_ref(), mirror_log.column([0, 0]));
}

/// Camino real: edición del jugador → `vx-sim` confirma → checkpoint → captura en el tick →
/// codificación y escritura en `vx-save`. El disco recibe el registro confirmado.
#[test]
fn e7_con_vx_sim_el_checkpoint_escribe_lo_confirmado_por_la_captura() {
    let dir = Temp::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    s.enable_saving(&dir.0, s.blocks.world).expect("guardado");
    s.loaded.insert([0, 1, 0], Arc::new(Section::uniform(AIR)));
    s.loaded_cols.insert([0, 0]);
    let cell = [16, 48, 16];
    s.place_shape(measure::origen_mundo(cell), &measure::bloque(), STONE)
        .expect("edición");
    assert!(s.sim.is_some(), "la edición arranca la autoridad");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !s.blocks.pending.is_empty() {
        s.sim_update();
        assert!(Instant::now() < deadline, "vx-sim no confirmó");
        std::thread::sleep(Duration::from_millis(1));
    }
    s.checkpoint_save(3);
    let mut saw_capture = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        s.save_poll(&mut measure::BackendMedida::nuevo());
        let save = s.save.as_ref().expect("guardado");
        saw_capture |= !save.capturing.is_empty();
        if save.dirty.is_empty() && save.writing.is_empty() && save.captured.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "el checkpoint no terminó");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(saw_capture, "la región pasó por la captura de vx-sim");
    let expected = EditLog::from_edits(&s.edits, s.blocks.world, 0);
    s.finish_saving().expect("cierre");
    let store = RegionStore::open(&dir.0, s.blocks.world).expect("partida");
    let (log, _) = store.read_region([0, 0]).expect("región");
    let saved = log.column([0, 0]).expect("columna guardada");
    let wanted = expected.column([0, 0]).expect("columna esperada");
    assert_eq!(
        saved.sections().collect::<Vec<_>>(),
        wanted.sections().collect::<Vec<_>>(),
        "el disco tiene exactamente las secciones confirmadas"
    );
}

/// Banco de la entrega 7: coste del tick con un checkpoint en marcha (la captura corre en
/// `Phase::Inputs`) y coste de la codificación que salió del hilo principal.
///
/// `cargo test --release -p vx-game --bin vx-game e7_tick_con_checkpoint -- --ignored --nocapture`
#[test]
#[ignore = "banco release de la entrega 7"]
fn e7_tick_con_checkpoint() {
    const SIDE: i32 = 16;
    const SECTIONS: i32 = 4;
    const SAMPLES: usize = 400;
    let world = vx_core::world::WorldSpec::new(WorldKind::Plain, 42).key();
    let mut sim = Simulation::new();
    let mut commands = vec![SimulationCommand::Blocks(BlockCommand::Bootstrap {
        edits: BoxelEdits::default(),
        world,
    })];
    let mut cells = Vec::new();
    for cz in 0..SIDE {
        for cx in 0..SIDE {
            for sy in 0..SECTIONS {
                commands.push(SimulationCommand::Blocks(BlockCommand::Load {
                    coord: [cx, sy, cz],
                    base: ground(),
                    generated: None,
                    player: None,
                }));
                // 64 celdas por sección: un delta realista de una zona construida.
                for i in 0..64 {
                    cells.push(CellEdit {
                        cell: [cx * 32 + i % 8, sy * 32 + 1 + i / 8, cz * 32 + 3],
                        before: None,
                        after: Some(CellParts::from_block(STONE)),
                    });
                }
            }
        }
    }
    cells.sort_by_key(|edit| edit.cell);
    commands.push(SimulationCommand::Blocks(BlockCommand::Edit {
        sequence: 1,
        cells,
    }));
    tick(&mut sim, 0, &commands);
    // Como el hilo principal, se acusa la edición (sin acuse la autoridad la republica en
    // cada tick, D-1) y se asienta la cola de la cascada: así el tick «sin checkpoint» es el
    // de reposo y la diferencia entre las dos columnas es solo la captura.
    tick(
        &mut sim,
        1,
        &[SimulationCommand::Blocks(BlockCommand::Acknowledge(1))],
    );
    let mut settle = 2u64;
    while tick(&mut sim, settle, &[]).block_updates.0 > 0 {
        settle += 1;
        assert!(settle < 10_000, "la cola de la cascada no se vació");
    }
    let base_tick = settle + 1;
    let columns: Vec<Coord2> = (0..SIDE)
        .flat_map(|cz| (0..SIDE).map(move |cx| [cx, cz]))
        .collect();

    let mut idle = Vec::with_capacity(SAMPLES);
    let mut busy = Vec::with_capacity(SAMPLES);
    let mut captures = Vec::new();
    for n in 0..SAMPLES as u64 {
        let started = Instant::now();
        tick(&mut sim, base_tick + 2 * n, &[]);
        idle.push(started.elapsed().as_secs_f64() * 1e3);
        let (request, receiver) = request(columns.clone());
        let started = Instant::now();
        tick(
            &mut sim,
            2 + 2 * n,
            &[SimulationCommand::CaptureSave(request)],
        );
        busy.push(started.elapsed().as_secs_f64() * 1e3);
        captures.push(receiver.try_recv().expect("captura"));
    }
    // Lo que antes pagaba el hilo principal por checkpoint: codificar la región entera.
    let mut encode = Vec::with_capacity(16);
    for capture in captures.iter().take(16) {
        let started = Instant::now();
        for column in &capture.columns {
            let save = ColumnSave {
                capture: column.clone(),
                column_tick: 1,
                session_tick: 1,
                events: Vec::new(),
                water: Default::default(),
            };
            std::hint::black_box(save.encode(world).expect("codificar"));
        }
        encode.push(started.elapsed().as_secs_f64() * 1e3);
    }
    idle.sort_by(f64::total_cmp);
    busy.sort_by(f64::total_cmp);
    encode.sort_by(f64::total_cmp);
    println!(
        "E7 tick sin checkpoint p50/p95 {:.4}/{:.4} ms | con captura de {} columnas x {} secciones p50/p95 {:.4}/{:.4} ms | codificar la región (fuera del tick y del frame) p50/p95 {:.3}/{:.3} ms",
        measure::percentil(&idle, 50.0),
        measure::percentil(&idle, 95.0),
        columns.len(),
        SECTIONS,
        measure::percentil(&busy, 50.0),
        measure::percentil(&busy, 95.0),
        measure::percentil(&encode, 50.0),
        measure::percentil(&encode, 95.0),
    );
}
