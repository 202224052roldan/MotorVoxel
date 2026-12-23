//! F8-P6.2: cultivos en la autoridad de `vx-sim` (mundo compuesto puro y streamer real).
use super::*;
use crate::stream::blocks::{BlockCommand, CellEdit};
use crate::stream::save::{SaveCapture, SaveRequest};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use vx_core::boxels::{BoxelEdits, CellParts};
use vx_core::gen::WorldKind;
use vx_core::save::capture::ColumnSave;
use vx_core::sim::plants::{Species, MAX_STAGE, PLANT_EVENT_KIND};
use vx_core::sim::tick;
use vx_core::{Section, AIR, DIRT, SAND, STONE};

/// Diez minutos de juego a 20 Hz.
const TEN_MINUTES: u64 = 12_000;

/// Sección `[0, 2, 0]`: tierra en la capa local y = 0 (mundo y = 64) para x < 16 y piedra
/// para x >= 16; aire encima.
fn field_section() -> Arc<Section> {
    Arc::new(Section::from_fn(|x, y, _| match (y, x < 16) {
        (0, true) => DIRT,
        (0, false) => STONE,
        _ => AIR,
    }))
}

fn world_key() -> vx_core::world::WorldKey {
    vx_core::world::WorldSpec::new(WorldKind::Plain, 42).key()
}

fn load() -> SimulationCommand {
    SimulationCommand::Blocks(BlockCommand::Load {
        coord: [0, 2, 0],
        base: field_section(),
        generated: None,
        player: None,
    })
}

/// Mundo con la sección cargada; `origin` es el tick absoluto del tick 0.
fn world(origin: u64) -> Simulation {
    let mut sim = Simulation::new();
    tick(
        &mut sim,
        0,
        &[
            SimulationCommand::SetClockOrigin(origin),
            SimulationCommand::Blocks(BlockCommand::Bootstrap {
                edits: BoxelEdits::default(),
                world: world_key(),
            }),
            load(),
        ],
    );
    sim
}

fn plant(cell: [i32; 3]) -> SimulationCommand {
    SimulationCommand::Plant {
        cell,
        species: Species::Wheat,
    }
}

/// Granja de 10×10 sobre la tierra.
fn farm_cells() -> Vec<[i32; 3]> {
    (0..10)
        .flat_map(|z| (0..10).map(move |x| [x + 2, 65, z * 3]))
        .collect()
}

#[test]
fn p62_se_planta_sobre_tierra_con_aire_y_no_sobre_piedra() {
    let mut sim = world(0);
    let out = tick(&mut sim, 1, &[plant([5, 65, 5]), plant([20, 65, 5])]);
    assert_eq!(
        out.crops
            .get(&[5, 65, 5])
            .copied()
            .flatten()
            .map(|c| c.stage()),
        Some(0),
        "publicado en el mismo tick"
    );
    assert!(!out.crops.contains_key(&[20, 65, 5]), "piedra no es suelo");
    // En el aire de más arriba, sin suelo debajo, tampoco.
    let out = tick(&mut sim, 2, &[plant([5, 70, 5])]);
    assert!(out.crops.is_empty());
    assert_eq!(sim.farm.field().len(), 1);
}

#[test]
fn p62_el_cultivo_crece_hasta_madurar_en_diez_minutos() {
    let mut sim = world(0);
    tick(&mut sim, 1, &[plant([5, 65, 5])]);
    let mut stages = vec![0];
    for n in 2..=TEN_MINUTES {
        let out = tick(&mut sim, n, &[]);
        if let Some(Some(crop)) = out.crops.get(&[5, 65, 5]) {
            stages.push(crop.stage());
        }
    }
    assert_eq!(
        stages,
        (0..=MAX_STAGE).collect::<Vec<_>>(),
        "una etapa cada vez"
    );
    assert!(sim
        .farm
        .field()
        .get([5, 65, 5])
        .expect("cultivo")
        .is_mature());
}

fn edit(sequence: u64, cell: [i32; 3], after: Option<CellParts>) -> SimulationCommand {
    SimulationCommand::Blocks(BlockCommand::Edit {
        sequence,
        cells: vec![CellEdit {
            cell,
            before: None,
            after,
        }],
    })
}

#[test]
fn p62_romper_el_suelo_o_ocupar_la_celda_quita_el_cultivo() {
    let mut sim = world(0);
    tick(&mut sim, 1, &[plant([5, 65, 5]), plant([6, 65, 5])]);
    // El suelo de [5, 64, 5] pasa a piedra: deja de ser tierra.
    let out = tick(
        &mut sim,
        2,
        &[edit(1, [5, 64, 5], Some(CellParts::from_block(STONE)))],
    );
    assert_eq!(out.crops.get(&[5, 65, 5]), Some(&None));
    // Un bloque en la celda del otro cultivo.
    let out = tick(
        &mut sim,
        3,
        &[edit(2, [6, 65, 5], Some(CellParts::from_block(STONE)))],
    );
    assert_eq!(out.crops.get(&[6, 65, 5]), Some(&None));
    assert!(sim.farm.field().is_empty());
}

/// La arena que cae (regla real `Gravity`, `--sim-blocks`) en la celda del cultivo lo quita:
/// la regla de soporte también corre sobre los cambios nacidos en `Phase::Blocks`.
#[test]
fn p62_la_arena_que_cae_sobre_el_cultivo_lo_quita() {
    let mut sim = world(0);
    tick(
        &mut sim,
        1,
        &[SimulationCommand::EnableSimBlocks, plant([5, 65, 5])],
    );
    tick(
        &mut sim,
        2,
        &[edit(1, [5, 70, 5], Some(CellParts::from_block(SAND)))],
    );
    for n in 3..30 {
        tick(&mut sim, n, &[]);
        if sim.blocks.block_at([5, 65, 5]) == Some(SAND) {
            break;
        }
    }
    assert_eq!(sim.blocks.block_at([5, 65, 5]), Some(SAND), "la arena cayó");
    assert_eq!(sim.farm.field().get([5, 65, 5]), None);
}

/// ADR-003 §7 #2 en el mundo compuesto: quedarse 10 min o descargar la sección y volver a
/// los 10 min dan el mismo hash.
#[test]
fn p62_quedarse_o_descargar_y_volver_da_el_mismo_hash() {
    let plants: Vec<_> = farm_cells().into_iter().map(plant).collect();
    let mut stayed = world(0);
    tick(&mut stayed, 1, &plants);
    for n in 2..=TEN_MINUTES {
        tick(&mut stayed, n, &[]);
    }
    let mut left = world(0);
    tick(&mut left, 1, &plants);
    tick(
        &mut left,
        2,
        &[SimulationCommand::Blocks(BlockCommand::Unload([0, 2, 0]))],
    );
    for n in 3..TEN_MINUTES {
        tick(&mut left, n, &[]);
    }
    tick(&mut left, TEN_MINUTES, &[load()]);
    assert_eq!(stayed.farm.field().hash(), left.farm.field().hash());
    assert!(farm_cells().into_iter().all(|cell| left
        .farm
        .field()
        .get(cell)
        .is_some_and(|c| c.is_mature())));
}

fn capture(sim: &mut Simulation, at: u64) -> SaveCapture {
    let (reply, receiver) = mpsc::channel();
    let request = SaveRequest::for_tests([0, 0], vec![[0, 0]], 0..=4, reply);
    tick(sim, at, &[SimulationCommand::CaptureSave(request)]);
    receiver.try_recv().expect("captura")
}

/// Guardar a mitad de crecimiento (captura → codificación del registro) y cargar en otra
/// sesión con otro origen de reloj da lo mismo que no haberse ido.
#[test]
fn p62_guardar_y_cargar_en_otra_sesion_da_el_mismo_hash() {
    let plants: Vec<_> = farm_cells().into_iter().map(plant).collect();
    // Sesión 1: arranca en el tick absoluto 5 000, guarda a los 3 000 ticks y se cierra.
    let mut first = world(5_000);
    tick(&mut first, 1, &plants);
    for n in 2..3_000 {
        tick(&mut first, n, &[]);
    }
    let captured = capture(&mut first, 3_000);
    let column = captured.into_columns().pop().expect("columna");
    assert_eq!(column.plants().len(), farm_cells().len());
    let update = ColumnSave {
        capture: column,
        // Con la sesión ya más avanzada que algún cultivo pendiente: `encode` baja el
        // `last_tick` para que ningún evento quede antes.
        column_tick: 5_000 + 3_000,
        session_tick: 5_000 + 3_000,
        events: Vec::new(),
        water: Default::default(),
    }
    .encode(world_key())
    .expect("codificar");
    let events = update.edits.expect("columna guardada").events().to_vec();
    assert!(events.iter().all(|event| event.kind == PLANT_EVENT_KIND));

    // Sesión 2: el reloj absoluto sigue en 5 000 + 3 000 + 9 000.
    let resume = 5_000 + 3_000 + 9_000;
    let mut second = Simulation::new();
    tick(
        &mut second,
        0,
        &[
            SimulationCommand::SetClockOrigin(resume),
            SimulationCommand::Blocks(BlockCommand::Bootstrap {
                edits: BoxelEdits::default(),
                world: world_key(),
            }),
            SimulationCommand::ImportPlants {
                column: [0, 0],
                events,
            },
            load(),
        ],
    );
    // Referencia: no irse nunca (sesión 1 sigue hasta el mismo tick absoluto).
    for n in 3_000..=(resume - 5_000) {
        tick(&mut first, n, &[]);
    }
    assert_eq!(first.farm.field().hash(), second.farm.field().hash());
}

/// Streamer real: plantar y cosechar **no** tocan la luz ni re-mallan el terreno (R1 de la
/// propuesta, cerrado por construcción: para el terreno la celda sigue siendo aire).
#[test]
fn p62_plantar_y_cosechar_marcan_cero_luz_y_cero_remallas_de_terreno() {
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    s.loaded.insert([0, 2, 0], field_section());
    s.loaded_cols.insert([0, 0]);
    s.ensure_sim().expect("hilo de simulación");
    let light_before = s.relight_stats().cells;
    let mesh_before = s.mesh_revision([0, 2, 0]);
    let cell = [5, 65, 5];
    s.plant_crop(cell).expect("orden");
    let deadline = Instant::now() + Duration::from_secs(10);
    while s.crop_at(cell).is_none() {
        s.sim_update();
        assert!(Instant::now() < deadline, "el cultivo no se publicó");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(s.crop_count(), 1);
    s.harvest_crop(cell);
    while s.crop_at(cell).is_some() {
        s.sim_update();
        assert!(Instant::now() < deadline, "la cosecha no se publicó");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(s.relight_stats().cells, light_before, "0 celdas de luz");
    assert_eq!(
        s.mesh_revision([0, 2, 0]),
        mesh_before,
        "0 re-mallas de terreno"
    );
    assert!(!s.pending_mesh.contains(&[0, 2, 0]));
}

/// Punta a punta en disco: sembrar con el streamer, `vx-sim` y `vx-save` reales; el
/// checkpoint escribe el cultivo como evento `kind = 1` de su columna.
#[test]
fn p62_el_checkpoint_guarda_el_cultivo_como_evento_de_columna() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
    std::fs::create_dir_all(&root).expect("raíz temporal");
    let dir = root.join(format!("p62-farm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).expect("directorio temporal");
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    s.enable_saving(&dir, s.blocks.world).expect("guardado");
    s.loaded.insert([0, 2, 0], field_section());
    s.loaded_cols.insert([0, 0]);
    let cell = [5, 65, 5];
    s.plant_crop(cell).expect("orden");
    let deadline = Instant::now() + Duration::from_secs(10);
    while s.crop_at(cell).is_none() {
        s.sim_update();
        assert!(Instant::now() < deadline, "el cultivo no se publicó");
        std::thread::sleep(Duration::from_millis(1));
    }
    // Sembrar ensucia la columna (`crops_apply_published`): el checkpoint la escribe.
    assert!(!s.save_settled(), "la siembra ensucia la columna");
    let deadline = Instant::now() + Duration::from_secs(10);
    s.checkpoint_save(1);
    loop {
        s.save_poll(&mut crate::stream::p5_0_measure::BackendMedida::nuevo());
        if s.save_settled() {
            break;
        }
        assert!(Instant::now() < deadline, "el checkpoint no terminó");
        std::thread::sleep(Duration::from_millis(1));
    }
    s.finish_saving().expect("cierre");
    let world = s.blocks.world;
    drop(s);
    let store = vx_core::save::store::RegionStore::open(&dir, world).expect("partida");
    let (log, _) = store.read_region([0, 0]).expect("región");
    let events = log.events([0, 0]);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(events.len(), 1, "un cultivo, un evento");
    assert_eq!(events[0].kind, PLANT_EVENT_KIND);
    assert_eq!(events[0].sy, 2);
    assert_eq!(events[0].payload & 0xFF, 0, "etapa 0");
}

#[test]
fn plant_many_matches_individual_commands_in_the_same_tick() {
    let blocked = [6, 65, 5];
    let occupied = edit(1, blocked, Some(CellParts::from_block(STONE)));
    let cells = vec![
        [5, 65, 5],
        blocked,
        [20, 65, 5],
        [5, 70, 5],
        [7, 65, 5],
        [5, 65, 5],
    ];
    let mut batch = world(17);
    let mut singles = world(17);
    tick(&mut batch, 1, std::slice::from_ref(&occupied));
    tick(&mut singles, 1, &[occupied]);

    let individual: Vec<_> = cells.iter().copied().map(plant).collect();
    let expected = tick(&mut singles, 2, &individual);
    let actual = tick(
        &mut batch,
        2,
        &[SimulationCommand::PlantMany {
            cells,
            species: Species::Wheat,
        }],
    );
    assert_eq!(actual.plant_batch, Some(2));
    assert_eq!(actual.crops, expected.crops);
    assert_eq!(batch.farm.field().hash(), singles.farm.field().hash());
}
