//! F9 (criterio 4 de ADR-001): pruebas autoritativas de degradación local determinista de
//! arcilla (`CLAY -> SAND`) en contacto con agua, cubriendo el mundo compuesto (`Simulation`),
//! el streaming real (`Streamer`), cancelación compatible con JG-2, bordes con vecinas aún sin
//! cargar, cambios de agua en la misma fase `Phase::Scheduled` y persistencia en disco.

use super::*;
use crate::stream::blocks::{BlockCommand, CellEdit};
use crate::stream::save::{SaveCapture, SaveRequest};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use vx_core::boxels::{BoxelEdits, CellParts, Cuboid, Piece, Shape};
use vx_core::gen::WorldKind;
use vx_core::save::capture::ColumnSave;
use vx_core::save::store::RegionStore;
use vx_core::sim::degrade::{
    delay_ticks, DegradeRecord, DEGRADE_EVENT_KIND, DELAY_JITTER_TICKS, MIN_DELAY_TICKS,
};
use vx_core::sim::tick;
use vx_core::world::{WorldKey, WorldSpec};
use vx_core::{idx, Section, AIR, CLAY, DIRT, SAND, STONE, WATER, WOOD};
use vx_jobs::{Coord3, JobResult};
use vx_render::{
    BackendInfo, Camera, FrameStats, MeshVertex, RenderBackend, RenderError, SectionKey,
};

fn world_key(seed: u32) -> WorldKey {
    WorldSpec::new(WorldKind::Plain, seed).key()
}

fn load_section(coord: Coord3, base: Arc<Section>) -> SimulationCommand {
    SimulationCommand::Blocks(BlockCommand::Load {
        coord,
        base,
        generated: None,
        player: None,
    })
}

fn edit(
    sequence: u64,
    cell: [i32; 3],
    before: Option<CellParts>,
    after: Option<CellParts>,
) -> SimulationCommand {
    SimulationCommand::Blocks(BlockCommand::Edit {
        sequence,
        cells: vec![CellEdit {
            cell,
            before,
            after,
        }],
    })
}

/// Sección plana con suelo de piedra en `y = 0` y aire arriba.
fn flat_section() -> Arc<Section> {
    Arc::new(Section::from_fn(|_, y, _| if y == 0 { STONE } else { AIR }))
}

/// Construye un mundo `Simulation` con semilla, origen de reloj, agua habilitada y una sección.
fn make_sim(seed: u32, origin: u64, base: Arc<Section>) -> Simulation {
    let mut sim = Simulation::new();
    tick(
        &mut sim,
        0,
        &[
            SimulationCommand::SetClockOrigin(origin),
            SimulationCommand::Blocks(BlockCommand::Bootstrap {
                edits: BoxelEdits::default(),
                world: world_key(seed),
            }),
            SimulationCommand::EnableWater,
            load_section([0, 0, 0], base),
        ],
    );
    sim
}

/// Captura la columna `[0, 0]` (`sy = 0..=3`) desde la autoridad.
fn capture_col0(sim: &mut Simulation, at: u64) -> SaveCapture {
    let (reply, receiver) = mpsc::channel();
    let request = SaveRequest::for_tests([0, 0], vec![[0, 0]], 0..=3, reply);
    tick(sim, at, &[SimulationCommand::CaptureSave(request)]);
    receiver.try_recv().expect("captura de guardado")
}

/// Criterio 4 observable y determinista:
/// * arcilla en contacto con agua fluyendo (`PourSource`) y con agua generada (`WATER`) se
///   convierte en arena en ticks variables (`>= MIN_DELAY_TICKS`, nunca en el mismo tick);
/// * distinta semilla produce tiempos distintos;
/// * dos corridas idénticas producen exactamente los mismos ticks por celda y las mismas huellas
///   de autoridad, agua y cola, con cero ediciones duplicadas en 200+ ticks posteriores;
/// * mojar una segunda cara no reinicia el plazo ni dispara doble escritura.
#[test]
fn f9_arcilla_junto_a_agua_fluyendo_y_generada_degrada_en_ticks_variables_y_deterministas() {
    let flow_clays = [[10, 2, 5], [10, 2, 6], [10, 2, 7], [10, 2, 8]];
    let gen_clays = [[20, 2, 5], [20, 2, 6], [20, 2, 7], [20, 2, 8]];
    let all_clays: Vec<[i32; 3]> = flow_clays.iter().chain(&gen_clays).copied().collect();

    let run = |seed: u32| -> (BTreeMap<[i32; 3], u64>, u64, u64, u64) {
        let base = Arc::new(Section::from_fn(|x, y, z| {
            if y == 0 || y == 1 {
                STONE
            } else if y == 2 && x == 21 && (5..=8).contains(&z) {
                WATER
            } else if y == 2 && (x == 9 || x == 10 || x == 20) && (5..=8).contains(&z) {
                if x == 9 {
                    AIR
                } else {
                    CLAY
                }
            } else {
                AIR
            }
        }));
        let mut sim = make_sim(seed, 0, base);
        // En el tick 0, las arcillas junto al agua generada ya se programan pero NO degradan.
        for &c in &gen_clays {
            assert_eq!(sim.blocks.block_at(c), Some(CLAY), "no degrada en tick 0");
            let at = sim
                .degrade
                .field()
                .get(c)
                .expect("arcilla junto a WATER debe quedar programada")
                .at_tick();
            assert!(
                (MIN_DELAY_TICKS..MIN_DELAY_TICKS + DELAY_JITTER_TICKS).contains(&at),
                "plazo fuera de rango: {at}"
            );
        }
        // Vertemos fuentes junto a `flow_clays` en tick 1 (no degradan en tick 1).
        let pours: Vec<SimulationCommand> = (5..=8)
            .map(|z| SimulationCommand::Water(SimCommand::PourSource([9, 2, z])))
            .collect();
        let out1 = tick(&mut sim, 1, &pours);
        for &c in &flow_clays {
            assert_eq!(sim.blocks.block_at(c), Some(CLAY), "no degrada en tick 1");
            assert!(!out1.blocks.sim_cells.contains(&c));
        }

        // Mojar una segunda cara de `[20, 2, 5]` en tick 5 NO reinicia su `at_tick`.
        let original_at = sim
            .degrade
            .field()
            .get([20, 2, 5])
            .expect("pendiente")
            .at_tick();

        let mut degraded_at: BTreeMap<[i32; 3], u64> = BTreeMap::new();
        let mut last_water_hash = 0u64;
        for t in 2..=360 {
            let cmds = if t == 5 {
                vec![SimulationCommand::Water(SimCommand::PourSource([19, 2, 5]))]
            } else {
                Vec::new()
            };
            let out = tick(&mut sim, t, &cmds);
            if t == 5 {
                assert_eq!(
                    sim.degrade.field().get([20, 2, 5]).map(|p| p.at_tick()),
                    Some(original_at),
                    "mojar segunda cara no debe reiniciar el plazo"
                );
            }
            for &cell in &out.blocks.sim_cells {
                let prev = degraded_at.insert(cell, t);
                assert!(
                    prev.is_none(),
                    "edición duplicada en {cell:?} en tick {t} (prev {prev:?})"
                );
                assert_eq!(sim.blocks.block_at(cell), Some(SAND));
            }
            if let Some(water) = out.water {
                last_water_hash = water.hash;
            }
        }
        for &c in &all_clays {
            assert_eq!(sim.blocks.block_at(c), Some(SAND), "{c:?} debe ser arena");
            assert!(degraded_at.contains_key(&c), "falta evento de {c:?}");
        }
        assert!(sim.degrade.field().is_empty(), "sin pendientes remanentes");
        let block_hash = sim.blocks.publish(361).stats.hash;
        (
            degraded_at,
            block_hash,
            last_water_hash,
            sim.degrade.field().hash(),
        )
    };

    let (ticks_a, bh_a, wh_a, dh_a) = run(42);
    let (ticks_b, bh_b, wh_b, dh_b) = run(42);
    assert_eq!(
        ticks_a, ticks_b,
        "ticks exactos idénticos con misma semilla"
    );
    assert_eq!(bh_a, bh_b, "hash de bloques idéntico");
    assert_eq!(wh_a, wh_b, "hash de agua idéntico");
    assert_eq!(dh_a, dh_b, "hash de cola idéntico");

    let distinct_ticks: BTreeSet<u64> = ticks_a.values().copied().collect();
    assert!(
        distinct_ticks.len() >= 4,
        "los tiempos deben variar entre celdas: {distinct_ticks:?}"
    );

    let (ticks_other_seed, _, _, _) = run(999);
    assert_ne!(
        ticks_a, ticks_other_seed,
        "distinta semilla debe variar los ticks"
    );
}

/// Semántica de desaparición del agua:
/// * si el agua fluyendo se drena antes del plazo, se cancela y la arcilla no degrada;
/// * si el agua generada se sustituye por piedra antes del plazo, se cancela;
/// * si solo desaparece una de dos caras mojadas, se conserva el `at_tick` original.
#[test]
fn f9_desaparecer_el_agua_antes_del_plazo_cancela_y_conservar_otra_cara_mantiene_plazo() {
    let clay_flow = [12, 2, 5];
    let clay_gen = [20, 2, 5];
    let clay_two_faces = [25, 2, 5];

    let base = Arc::new(Section::from_fn(|x, y, z| {
        if y <= 1 {
            STONE
        } else if y == 2 && z == 5 {
            match x {
                12 | 20 | 25 => CLAY,
                21 | 24 | 26 => WATER,
                // Paredes del canal alrededor de `clay_flow` para flujo controlado.
                _ => AIR,
            }
        } else {
            AIR
        }
    }));
    let mut sim = make_sim(42, 0, base);

    let gen_at = sim
        .degrade
        .field()
        .get(clay_gen)
        .expect("clay_gen pendiente")
        .at_tick();
    let two_at = sim
        .degrade
        .field()
        .get(clay_two_faces)
        .expect("clay_two_faces pendiente")
        .at_tick();

    // Vertemos fuente en `[10, 2, 5]`; en tick 2 el flujo alcanza `[11, 2, 5]` junto a `clay_flow`.
    tick(
        &mut sim,
        1,
        &[SimulationCommand::Water(SimCommand::PourSource([10, 2, 5]))],
    );
    tick(&mut sim, 2, &[]);
    let flow_at = sim
        .degrade
        .field()
        .get(clay_flow)
        .expect("clay_flow programada al llegar agua")
        .at_tick();

    // En tick 3 cortamos la fuente en `[10, 2, 5]`, tapamos `[21, 2, 5]` (única agua de `clay_gen`)
    // y tapamos SOLO una cara (`[24, 2, 5]`) de `clay_two_faces`.
    tick(
        &mut sim,
        3,
        &[
            edit(1, [10, 2, 5], None, Some(CellParts::from_block(STONE))),
            edit(2, [21, 2, 5], None, Some(CellParts::from_block(STONE))),
            edit(3, [24, 2, 5], None, Some(CellParts::from_block(STONE))),
        ],
    );
    assert_eq!(
        sim.degrade.field().get(clay_gen),
        None,
        "clay_gen cancelada inmediatamente al tapar WATER"
    );
    assert_eq!(
        sim.degrade.field().get(clay_two_faces).map(|p| p.at_tick()),
        Some(two_at),
        "clay_two_faces conserva su plazo al mantener agua en [26, 2, 5]"
    );

    let horizon = flow_at.max(gen_at).max(two_at) + 40;
    let mut two_degraded_at = None;
    for t in 4..=horizon {
        let out = tick(&mut sim, t, &[]);
        assert!(
            !out.blocks.sim_cells.contains(&clay_flow),
            "clay_flow no debe degradar tras secarse el flujo (tick {t})"
        );
        assert!(
            !out.blocks.sim_cells.contains(&clay_gen),
            "clay_gen no debe degradar tras tapar WATER (tick {t})"
        );
        if out.blocks.sim_cells.contains(&clay_two_faces) {
            assert_eq!(two_degraded_at.replace(t), None, "sin doble edición");
        }
    }
    assert_eq!(sim.blocks.block_at(clay_flow), Some(CLAY));
    assert_eq!(sim.blocks.block_at(clay_gen), Some(CLAY));
    assert_eq!(sim.blocks.block_at(clay_two_faces), Some(SAND));
    assert_eq!(
        two_degraded_at,
        Some(two_at),
        "degradó exactamente en el plazo original"
    );
    assert!(sim.degrade.field().is_empty());
}

/// Orden intra-fase en `Phase::Scheduled`: si el agua fluyendo se seca dentro de
/// `water.run_scheduled()` exactamente en el mismo tick `at_tick` en que iba a expirar la
/// arcilla, el cambio del agua ocurre **antes** de `degrade.tick()` y la arcilla NO se degrada.
#[test]
fn f9_agua_cambia_en_la_misma_fase_antes_de_expirar_cancela_sin_degradar() {
    let source = [10, 2, 5];
    let wet_neighbor = [11, 2, 5];
    let clay = [12, 2, 5];

    let make_channel = || {
        Arc::new(Section::from_fn(|x, y, z| {
            if y <= 1 {
                STONE
            } else if y == 2 && z == 5 && x == 12 {
                CLAY
            } else if y == 2 && (z == 4 || z == 6) && (9..=13).contains(&x) {
                // Canal recto de ancho 1 para medir drenado limpio.
                STONE
            } else {
                AIR
            }
        }))
    };

    // 1. Medir exactamente cuántos ticks tarda `wet_neighbor` en vaciarse al cortar `source`.
    let drain_ticks = {
        let mut probe = make_sim(42, 0, make_channel());
        tick(
            &mut probe,
            1,
            &[SimulationCommand::Water(SimCommand::PourSource(source))],
        );
        tick(&mut probe, 2, &[]);
        assert!(
            probe
                .water
                .as_ref()
                .is_some_and(|w| w.has_water_layer_at(wet_neighbor)),
            "el flujo debe mojar wet_neighbor en tick 2"
        );
        tick(
            &mut probe,
            3,
            &[edit(1, source, None, Some(CellParts::from_block(STONE)))],
        );
        let mut dried_at = None;
        for t in 3..30 {
            if t > 3 {
                tick(&mut probe, t, &[]);
            }
            if !probe
                .water
                .as_ref()
                .is_some_and(|w| w.has_water_layer_at(wet_neighbor))
            {
                dried_at = Some(t);
                break;
            }
        }
        let dried_at = dried_at.expect("el canal debe drenar");
        assert!(
            dried_at > 3,
            "el drenado ocurre en Phase::Scheduled tras el corte (dried_at={dried_at})"
        );
        dried_at - 3
    };

    // 2. Programar la arcilla y cortar la fuente exactamente `drain_ticks` antes de `at_tick`,
    // de modo que `wet_neighbor` siga mojado en `at_tick - 1` y se seque en `at_tick`.
    let mut sim = make_sim(42, 0, make_channel());
    tick(
        &mut sim,
        1,
        &[SimulationCommand::Water(SimCommand::PourSource(source))],
    );
    tick(&mut sim, 2, &[]);
    let at_tick = sim
        .degrade
        .field()
        .get(clay)
        .expect("arcilla programada")
        .at_tick();
    assert!(
        at_tick > drain_ticks + 4,
        "at_tick ({at_tick}) debe dar margen para cortar en {}",
        at_tick - drain_ticks
    );
    let cut_tick = at_tick - drain_ticks;

    for t in 3..at_tick {
        let cmds = if t == cut_tick {
            vec![edit(1, source, None, Some(CellParts::from_block(STONE)))]
        } else {
            Vec::new()
        };
        let out = tick(&mut sim, t, &cmds);
        assert!(
            !out.blocks.sim_cells.contains(&clay),
            "no debe degradar antes de at_tick"
        );
    }

    // Justo al terminar `at_tick - 1`: todavía hay agua junto a la arcilla y el evento sigue vivo.
    assert!(
        sim.water
            .as_ref()
            .is_some_and(|w| w.has_water_layer_at(wet_neighbor)),
        "en at_tick - 1 el vecino sigue mojado"
    );
    assert_eq!(sim.blocks.block_at(clay), Some(CLAY));
    assert_eq!(
        sim.degrade.field().get(clay).map(|p| p.at_tick()),
        Some(at_tick)
    );

    // En `at_tick`: `water.run_scheduled()` vacía `wet_neighbor` en `Phase::Scheduled` antes de
    // `degrade.tick()`, por lo que el evento se cancela y la arcilla NO se convierte en arena.
    let out_at = tick(&mut sim, at_tick, &[]);
    assert!(
        !sim.water
            .as_ref()
            .is_some_and(|w| w.has_water_layer_at(wet_neighbor)),
        "en at_tick el agua ya desapareció dentro de Phase::Scheduled"
    );
    assert!(
        !out_at.blocks.sim_cells.contains(&clay),
        "no debe degradar en el tick exacto en que el agua desaparece"
    );
    assert_eq!(sim.blocks.block_at(clay), Some(CLAY));
    assert!(sim.degrade.field().is_empty());

    for t in at_tick + 1..=at_tick + 40 {
        let out = tick(&mut sim, t, &[]);
        assert!(!out.blocks.sim_cells.contains(&clay));
    }
    assert_eq!(sim.blocks.block_at(clay), Some(CLAY));
}

/// Hallazgo de revisión: evento importado con vencimiento pasado o inminente para arcilla en un
/// borde (`[31, 2, 5]` en `[0, 0, 0]`) cuando la sección vecina `[1, 0, 0]` aún no cargó.
/// * Mientras `[1, 0, 0]` falta, `tick` NO consume ni reinicia el `at_tick` original.
/// * Si `[1, 0, 0]` llega con agua: con vencimiento pasado degrada al instante (sin reiniciar a
///   `now + delay`); con vencimiento inminente degrada exactamente en el `at_tick` original.
/// * Si `[1, 0, 0]` llega seca: cancela inmediatamente sin editar.
/// * Si se rompe o reemplaza la arcilla mientras el contacto es indeterminado: cancela al instante.
#[test]
fn f9_borde_importado_con_vecina_sin_cargar_conserva_plazo_y_resuelve_al_cargar() {
    let border_clay = [31, 2, 5];
    let local_idx = idx(31, 2, 5) as u16;
    let clay_section = || {
        Arc::new(Section::from_fn(|x, y, z| {
            if y <= 1 {
                STONE
            } else if [x, y, z] == [31, 2, 5] {
                CLAY
            } else {
                AIR
            }
        }))
    };
    let wet_neighbor_section = || {
        Arc::new(Section::from_fn(|x, y, z| {
            if y <= 1 {
                STONE
            } else if [x, y, z] == [0, 2, 5] {
                WATER
            } else {
                AIR
            }
        }))
    };
    let dry_neighbor_section = flat_section;

    let setup_imported_with = |origin: u64, at_tick: u64, first: SimulationCommand| -> Simulation {
        let ev = DegradeRecord {
            sy: 0,
            cell: local_idx,
            at_tick,
            target: SAND,
        }
        .to_event();
        let mut sim = Simulation::new();
        tick(
            &mut sim,
            0,
            &[
                SimulationCommand::SetClockOrigin(origin),
                SimulationCommand::Blocks(BlockCommand::Bootstrap {
                    edits: BoxelEdits::default(),
                    world: world_key(42),
                }),
                SimulationCommand::EnableWater,
                SimulationCommand::ImportDegradations {
                    column: [0, 0],
                    events: vec![ev],
                },
                first,
            ],
        );
        sim
    };
    let setup_imported = |origin, at_tick| {
        setup_imported_with(origin, at_tick, load_section([0, 0, 0], clay_section()))
    };

    // Si la sección mojada carga primero, la arcilla todavía no se puede consultar.
    let mut water_first =
        setup_imported_with(60, 50, load_section([1, 0, 0], wet_neighbor_section()));
    assert_eq!(
        water_first
            .degrade
            .field()
            .get(border_clay)
            .map(|event| event.at_tick()),
        Some(50)
    );
    tick(
        &mut water_first,
        1,
        &[load_section([0, 0, 0], clay_section())],
    );
    assert_eq!(water_first.blocks.block_at(border_clay), Some(SAND));

    // Caso A: vencimiento pasado (`at_tick = 50`, `origin = 60`). Sin `[1, 0, 0]`, queda aparcado
    // conservando `at_tick = 50`; al cargar `[1, 0, 0]` con agua en tick 10 (`now = 70`), degrada
    // en ese mismo tick 10 sin reiniciar el temporizador.
    let mut past_wet = setup_imported(60, 50);
    assert_eq!(past_wet.blocks.block_at(border_clay), Some(CLAY));
    assert_eq!(
        past_wet
            .degrade
            .field()
            .get(border_clay)
            .map(|p| p.at_tick()),
        Some(50),
        "debe conservar at_tick original (50)"
    );
    assert_eq!(
        past_wet.degrade.field().scheduled(),
        0,
        "aparcado fuera de la cola activa sin girar por tick"
    );
    for t in 1..10 {
        let out = tick(&mut past_wet, t, &[]);
        assert!(out.blocks.sim_cells.is_empty());
        assert_eq!(
            past_wet
                .degrade
                .field()
                .get(border_clay)
                .map(|p| p.at_tick()),
            Some(50)
        );
    }
    let out_load = tick(
        &mut past_wet,
        10,
        &[load_section([1, 0, 0], wet_neighbor_section())],
    );
    assert!(
        out_load.blocks.sim_cells.contains(&border_clay),
        "al confirmar agua en vecina debe degradar en el mismo tick 10 sin reiniciar plazo"
    );
    assert_eq!(past_wet.blocks.block_at(border_clay), Some(SAND));
    assert!(past_wet.degrade.field().is_empty());

    // Caso B: vencimiento inminente (`at_tick = 65`, `origin = 60`). La vecina con agua llega en
    // tick 2 (`now = 62`) y la arcilla degrada exactamente en tick 5 (`now = 65`).
    let mut imminent_wet = setup_imported(60, 65);
    assert_eq!(
        imminent_wet
            .degrade
            .field()
            .get(border_clay)
            .map(|p| p.at_tick()),
        Some(65)
    );
    tick(&mut imminent_wet, 1, &[]);
    tick(
        &mut imminent_wet,
        2,
        &[load_section([1, 0, 0], wet_neighbor_section())],
    );
    assert_eq!(
        imminent_wet
            .degrade
            .field()
            .get(border_clay)
            .map(|p| p.at_tick()),
        Some(65),
        "cargar la vecina no debe alterar el plazo inminente"
    );
    for t in 3..5 {
        let out = tick(&mut imminent_wet, t, &[]);
        assert!(out.blocks.sim_cells.is_empty());
        assert_eq!(imminent_wet.blocks.block_at(border_clay), Some(CLAY));
    }
    let out5 = tick(&mut imminent_wet, 5, &[]);
    assert!(out5.blocks.sim_cells.contains(&border_clay));
    assert_eq!(imminent_wet.blocks.block_at(border_clay), Some(SAND));
    assert!(imminent_wet.degrade.field().is_empty());

    // Caso C: vencimiento pasado (`at_tick = 50`, `origin = 60`), la vecina `[1, 0, 0]` llega SECA.
    let mut past_dry = setup_imported(60, 50);
    for t in 1..5 {
        tick(&mut past_dry, t, &[]);
        assert_eq!(past_dry.degrade.field().len(), 1);
    }
    let out_dry = tick(
        &mut past_dry,
        5,
        &[load_section([1, 0, 0], dry_neighbor_section())],
    );
    assert!(out_dry.blocks.sim_cells.is_empty());
    assert_eq!(past_dry.blocks.block_at(border_clay), Some(CLAY));
    assert!(
        past_dry.degrade.field().is_empty(),
        "al comprobarse seca la vecina debe cancelarse de inmediato"
    );

    // Caso D: mientras el contacto es indeterminado, el jugador rompe o sustituye la arcilla.
    let mut replaced_while_unknown = setup_imported(60, 50);
    tick(&mut replaced_while_unknown, 1, &[]);
    tick(
        &mut replaced_while_unknown,
        2,
        &[edit(
            1,
            border_clay,
            None,
            Some(CellParts::from_block(STONE)),
        )],
    );
    assert!(
        replaced_while_unknown.degrade.field().is_empty(),
        "sustituir el bloque cancela aunque la vecina siga sin cargar"
    );
    let out_after = tick(
        &mut replaced_while_unknown,
        3,
        &[load_section([1, 0, 0], wet_neighbor_section())],
    );
    assert!(out_after.blocks.sim_cells.is_empty());
    assert_eq!(
        replaced_while_unknown.blocks.block_at(border_clay),
        Some(STONE)
    );
}

/// Rotura, pérdida de la cara mojada y sustitución por la misma autoridad que usa JG-2.
#[test]
fn f9_romper_sustituir_o_perder_la_cara_mojada_cancela_la_degradacion() {
    let c_break = [8, 2, 5];
    let c_chisel = [10, 2, 5];
    let c_replace = [12, 2, 5];
    let c_stone = [14, 2, 5];
    let base = Arc::new(Section::from_fn(|x, y, z| {
        if y <= 1 {
            STONE
        } else if y == 2 && z == 6 && (8..=14).contains(&x) {
            WATER
        } else if y == 2 && z == 5 {
            match x {
                8 | 10 | 12 => CLAY,
                14 => STONE,
                _ => AIR,
            }
        } else {
            AIR
        }
    }));
    let mut sim = make_sim(42, 0, base);
    assert_eq!(
        sim.degrade.field().len(),
        3,
        "solo las 3 arcillas; piedra no"
    );
    assert_eq!(sim.degrade.field().get(c_stone), None);

    let max_orig_at = [c_break, c_chisel, c_replace]
        .into_iter()
        .map(|c| sim.degrade.field().get(c).expect("pendiente").at_tick())
        .max()
        .unwrap();

    // La pieza restante solo toca el suelo de piedra. El agua puede rodear la celda.
    let chiseled = CellParts::from_pieces(vec![Piece {
        bounds: Cuboid::new([2, 0, 2], [12, 14, 12]).expect("pieza rodeada de huecos"),
        block: CLAY,
    }])
    .expect("celda parcial");

    tick(
        &mut sim,
        2,
        &[
            // Rotura de bloque entero a aire (misma forma que JG-2 `erase_shape` 16³).
            edit(1, c_break, None, Some(CellParts::default())),
            // Eliminar la cara que tocaba el agua con el cincel.
            edit(2, c_chisel, None, Some(chiseled.clone())),
            // Sustitución por bloque sólido distinto (`WOOD`).
            edit(3, c_replace, None, Some(CellParts::from_block(WOOD))),
            // Romper y recolocar piedra junto a agua no activa degradación.
            edit(4, c_stone, None, Some(CellParts::from_block(DIRT))),
        ],
    );
    assert!(
        sim.degrade.field().is_empty(),
        "las tres arcillas editadas cancelan al instante y la tierra no se programa"
    );

    for t in 3..=max_orig_at + 20 {
        let out = tick(&mut sim, t, &[]);
        assert!(
            out.blocks.sim_cells.is_empty(),
            "sin arena fantasma en tick {t}"
        );
    }
    assert_eq!(sim.blocks.block_at(c_break), Some(AIR));
    assert!(sim.blocks.is_partial(c_chisel));
    assert_eq!(sim.blocks.block_at(c_replace), Some(WOOD));
    assert_eq!(sim.blocks.block_at(c_stone), Some(DIRT));

    // Recolocar arcilla completa en `c_break` arranca un plazo limpio desde el tick nuevo.
    let replace_tick = max_orig_at + 25;
    tick(
        &mut sim,
        replace_tick,
        &[edit(
            5,
            c_break,
            Some(CellParts::default()),
            Some(CellParts::from_block(CLAY)),
        )],
    );
    let new_at = sim
        .degrade
        .field()
        .get(c_break)
        .expect("reprogramada")
        .at_tick();
    assert_eq!(new_at, replace_tick + delay_ticks(42, c_break));
    for t in replace_tick + 1..new_at {
        tick(&mut sim, t, &[]);
        assert_eq!(sim.blocks.block_at(c_break), Some(CLAY));
    }
    tick(&mut sim, new_at, &[]);
    assert_eq!(sim.blocks.block_at(c_break), Some(SAND));
}

#[test]
fn f9_cincel_junto_al_agua_convierte_la_arcilla_y_conserva_el_hueco_en_el_streamer() {
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    // Elegimos una celda con plazo cómodo (`>= 60` ticks ≈ 3 s) para asegurar cancelación previa.
    let cell_full = (4..24)
        .map(|x| [x, 2, 5])
        .find(|&c| delay_ticks(42, c) >= 60)
        .expect("celda para rotura entera");
    let cell_chisel = (4..24)
        .map(|x| [x, 2, 9])
        .find(|&c| delay_ticks(42, c) >= 60)
        .expect("celda para cincel");
    let section = Arc::new(Section::from_fn(|x, y, z| {
        let p = [x as i32, y as i32, z as i32];
        if y <= 1 {
            STONE
        } else if p == [cell_full[0], 2, 6] || p == [cell_chisel[0], 2, 10] {
            WATER
        } else if p == cell_full || p == cell_chisel {
            CLAY
        } else {
            AIR
        }
    }));
    s.loaded.insert([0, 0, 0], section);
    s.loaded_cols.insert([0, 0]);
    s.ensure_sim().expect("hilo vx-sim");

    // Exactamente la llamada que hace JG-2 al romper bloque entero con clic izquierdo:
    let full_cube = Shape::rectangular([16; 3]).expect("bloque entero 16³");
    s.erase_shape(cell_full.map(|c| i64::from(c) * 16), &full_cube)
        .expect("rotura entera JG-2");
    // Exactamente la llamada de cincelado `2³`:
    let micro = Shape::rectangular([2; 3]).expect("microcubo 2³");
    s.erase_shape(cell_chisel.map(|c| i64::from(c) * 16), &micro)
        .expect("cincel 2³");

    let deadline = Instant::now() + Duration::from_secs(10);
    while s.block_stats().2 > 0 {
        s.sim_update();
        assert!(Instant::now() < deadline, "las ediciones deben confirmarse");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(s.block_stats().1, 0, "cero divergencias con la autoridad");
    assert_eq!(
        s.edits.player_cell(cell_full),
        Some(&CellParts::default()),
        "bloque roto a aire"
    );
    assert!(
        s.edits
            .player_cell(cell_chisel)
            .is_some_and(|p| p.pieces().len() > 1 || p != &CellParts::from_block(CLAY)),
        "bloque cincelado parcial"
    );
    let chiseled = s.edits.player_cell(cell_chisel).expect("arcilla cincelada");
    assert_eq!(chiseled.at([0; 3]), AIR);
    let expected = chiseled
        .raster()
        .map(|block| if block == CLAY { SAND } else { block });
    while s.edits.player_cell(cell_chisel).map(CellParts::raster) != Some(expected) {
        s.sim_update();
        assert!(
            Instant::now() < deadline,
            "la arcilla tallada debe volverse arena conservando el hueco"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(s.edits.player_cell(cell_full), Some(&CellParts::default()));
}

/// Guardar a mitad de cuenta atrás (`CaptureSave` -> `ColumnSave::encode` -> `EditLog`) y
/// recargar en otra sesión (o descargar y recargar sección) conserva el tick exacto de
/// degradación y el mismo hash que no haberse ido nunca.
#[test]
fn f9_guardar_recargar_y_descargar_conserva_plazo_exacto_y_hash() {
    let clays = [[6, 2, 5], [7, 2, 5], [8, 2, 5], [9, 2, 5]];
    let make_base = || {
        Arc::new(Section::from_fn(|x, y, z| {
            if y <= 1 {
                STONE
            } else if y == 2 && z == 6 && (6..=9).contains(&x) {
                WATER
            } else if y == 2 && z == 5 && (7..=9).contains(&x) {
                CLAY
            } else {
                AIR
            }
        }))
    };

    // Referencia ininterrumpida arrancando en origen 5 000.
    let origin = 5_000u64;
    let mut reference = make_sim(42, origin, make_base());
    let mut first = make_sim(42, origin, make_base());
    let carved_cell = clays[0];
    let chiseled = CellParts::from_pieces(vec![
        Piece {
            bounds: Cuboid::new([0, 0, 0], [8, 8, 16]).expect("arcilla junto al agua"),
            block: CLAY,
        },
        Piece {
            bounds: Cuboid::new([8, 0, 0], [8, 8, 16]).expect("piedra vecina"),
            block: STONE,
        },
    ])
    .expect("arcilla cincelada con huecos y piedra");

    // Avanzamos 10 ticks (aún ninguna arcilla llegó a `MIN_DELAY_TICKS = 20`) y guardamos.
    for sim in [&mut reference, &mut first] {
        let full = CellParts::from_block(CLAY);
        tick(sim, 1, &[edit(1, carved_cell, None, Some(full.clone()))]);
        tick(
            sim,
            2,
            &[edit(2, carved_cell, Some(full), Some(chiseled.clone()))],
        );
    }
    for t in 3..10 {
        tick(&mut reference, t, &[]);
        tick(&mut first, t, &[]);
    }
    assert_eq!(first.degrade.field().len(), clays.len());
    let expected_deadlines: BTreeMap<[i32; 3], u64> = clays
        .iter()
        .map(|&c| {
            (
                c,
                first.degrade.field().get(c).expect("pendiente").at_tick(),
            )
        })
        .collect();
    assert_eq!(
        expected_deadlines[&carved_cell],
        origin + 1 + delay_ticks(42, carved_cell)
    );

    let captured = capture_col0(&mut first, 10);
    let column = captured.into_columns().pop().expect("columna");
    assert_eq!(column.degradations().len(), clays.len());
    let save_tick = origin + 10;
    let update = ColumnSave {
        capture: column,
        column_tick: save_tick,
        session_tick: save_tick,
        events: Vec::new(),
        water: Default::default(),
    }
    .encode(world_key(42))
    .expect("codificar columna");
    let dir = TempDir::new("f9-arcilla-cincelada");
    let world = world_key(42);
    RegionStore::open(&dir.0, world)
        .expect("abrir guardado")
        .update_region([0, 0], vec![update])
        .expect("escribir región");
    let (saved, _) = RegionStore::open(&dir.0, world)
        .expect("reabrir guardado")
        .read_region([0, 0])
        .expect("leer región");
    let saved_events = saved.events([0, 0]).to_vec();
    let mut edits = BoxelEdits::default();
    saved
        .apply_to(&mut edits)
        .expect("restaurar formas editadas");
    let load_saved = || {
        SimulationCommand::Blocks(BlockCommand::Load {
            coord: [0, 0, 0],
            base: make_base(),
            generated: None,
            player: edits.edited_section([0, 0, 0]),
        })
    };
    assert_eq!(saved_events.len(), clays.len());
    assert!(saved_events
        .iter()
        .all(|ev| ev.kind == DEGRADE_EVENT_KIND && ev.payload == u64::from(SAND)));

    let restore = |clock, events| {
        let mut sim = Simulation::new();
        let out = tick(
            &mut sim,
            0,
            &[
                SimulationCommand::SetClockOrigin(clock),
                SimulationCommand::Blocks(BlockCommand::Bootstrap {
                    edits: BoxelEdits::default(),
                    world: world_key(42),
                }),
                SimulationCommand::EnableWater,
                SimulationCommand::ImportDegradations {
                    column: [0, 0],
                    events,
                },
                load_saved(),
            ],
        );
        (sim, out)
    };
    // Una partida anterior pudo guardar la forma después de cancelar el evento al cincelar.
    let (without_event, _) = restore(save_tick, Vec::new());
    assert_eq!(
        without_event
            .degrade
            .field()
            .get(carved_cell)
            .expect("reprogramada al cargar")
            .at_tick(),
        save_tick + delay_ticks(42, carved_cell)
    );

    let (mut reloaded, _) = restore(save_tick, saved_events.clone());
    assert_eq!(
        reloaded.degrade.field().hash(),
        first.degrade.field().hash(),
        "cola restaurada idéntica"
    );

    // Avanza sesión 2 y referencia hasta después de todos los vencimientos y compara tick a tick.
    tick(&mut reference, 10, &[]);
    let max_at = *expected_deadlines.values().max().unwrap();
    let end_abs = max_at + 20;
    let mut ref_ticks = BTreeMap::new();
    let mut rel_ticks = BTreeMap::new();
    for abs in save_tick + 1..=end_abs {
        let out_ref = tick(&mut reference, abs - origin, &[]);
        let out_rel = tick(&mut reloaded, abs - save_tick, &[]);
        for &c in &out_ref.blocks.sim_cells {
            ref_ticks.insert(c, abs);
        }
        for &c in &out_rel.blocks.sim_cells {
            rel_ticks.insert(c, abs);
        }
    }
    assert_eq!(ref_ticks, expected_deadlines);
    assert_eq!(rel_ticks, expected_deadlines);
    let expected = chiseled
        .raster()
        .map(|block| if block == CLAY { SAND } else { block });
    assert_eq!(
        reloaded
            .blocks
            .edits
            .cell(carved_cell)
            .map(CellParts::raster),
        Some(expected)
    );
    assert_eq!(
        reference.blocks.publish(end_abs).stats.hash,
        reloaded.blocks.publish(end_abs).stats.hash
    );

    // Recarga durmiente (`resume > max_at`): al cargar la sección todas degradan sin duplicarse.
    let (mut dormant, out_dormant) = restore(max_at + 100, saved_events);
    assert_eq!(out_dormant.blocks.sim_cells.len(), clays.len());
    assert_eq!(
        dormant
            .blocks
            .edits
            .cell(carved_cell)
            .map(CellParts::raster),
        Some(expected)
    );
    for &c in &clays[1..] {
        assert_eq!(dormant.blocks.block_at(c), Some(SAND));
    }
    assert!(dormant.degrade.field().is_empty());
    // Un tick extra no produce ediciones duplicadas.
    let extra = tick(&mut dormant, 1, &[]);
    assert!(extra.blocks.sim_cells.is_empty());
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(prefix: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
        std::fs::create_dir_all(&root).expect("raíz temporal");
        let dir = root.join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).expect("directorio temporal");
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct NullBackend;
impl RenderBackend for NullBackend {
    fn info(&self) -> &BackendInfo {
        panic!("sin GPU")
    }
    fn size(&self) -> (u32, u32) {
        (1, 1)
    }
    fn resize(&mut self, _: u32, _: u32) {}
    fn upload_section(
        &mut self,
        _: SectionKey,
        _: &[MeshVertex],
        _: &[u32],
    ) -> Result<(), RenderError> {
        Ok(())
    }
    fn remove_section(&mut self, _: SectionKey) {}
    fn resident_sections(&self) -> usize {
        0
    }
    fn set_camera(&mut self, _: Camera) {}
    fn render(&mut self, _: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
    fn enable_water(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
}

/// Punta a punta real en disco (`Streamer` + hilo `vx-sim` + `RegionStore` en `.vxrg`):
/// * Sesión 1 coloca un bloque entero de `CLAY` junto a `WATER`, guarda un checkpoint antes de
///   que venza y verifica que `.vxrg` contiene el evento `DEGRADE_EVENT_KIND = 2`.
/// * Sesión 2 reabre la misma carpeta por el flujo real de `save_prepare`/`degrade_import` y
///   observa la conversión `CLAY -> SAND` en el estado autoritativo y espejo de `Streamer`.
#[test]
fn f9_streamer_real_en_disco_persiste_evento_y_degrada_al_recargar() {
    let dir = TempDir::new("f9-degrade");
    let seed = 42u32;
    let world = world_key(seed);
    // Demora de 50..=80 ticks (~2,5..4 s): margen amplio para guardar en sesión 1 y rápido en sesión 2.
    let cell = (4..28)
        .map(|x| [x, 2, 5])
        .find(|&c| (50..=80).contains(&delay_ticks(u64::from(seed), c)))
        .expect("celda con demora adecuada");
    let water_cell = [cell[0] + 1, 2, 5];

    let make_column = || {
        vec![
            Arc::new(Section::from_fn(|x, y, z| {
                let p = [x as i32, y as i32, z as i32];
                if y <= 1 {
                    STONE
                } else if p == water_cell {
                    WATER
                } else {
                    AIR
                }
            })),
            Arc::new(Section::uniform(AIR)),
            Arc::new(Section::uniform(AIR)),
        ]
    };

    let open_session = |path: &Path| -> Streamer {
        let mut s = Streamer::new(1, WorldKind::Plain, seed, 1);
        s.enable_saving(path, world).expect("guardado");
        s.enable_water(&mut NullBackend).expect("agua");
        s.versions.insert([0, 0], 1);
        s.apply_result(
            &mut NullBackend,
            JobResult::ColumnGenerated {
                col: [0, 0],
                version: 1,
                sections: make_column(),
                elapsed_us: 0,
            },
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while !s.loaded_cols.contains(&[0, 0]) {
            s.save_poll(&mut NullBackend);
            s.sim_update();
            assert!(Instant::now() < deadline, "la columna no terminó de cargar");
            std::thread::sleep(Duration::from_millis(1));
        }
        s
    };

    // Sesión 1: colocar `CLAY` completo junto a `WATER`, confirmar y guardar checkpoint.
    {
        let mut s1 = open_session(&dir.0);
        let cube = Shape::rectangular([16; 3]).expect("bloque entero");
        s1.place_shape(cell.map(|c| i64::from(c) * 16), &cube, CLAY)
            .expect("colocar arcilla");
        let deadline = Instant::now() + Duration::from_secs(10);
        while s1.block_stats().2 > 0 {
            s1.sim_update();
            assert!(Instant::now() < deadline, "colocación no confirmada");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            s1.edits.player_cell(cell),
            Some(&CellParts::from_block(CLAY))
        );
        // El cierre congela el reloj y captura el evento con el plazo aún pendiente.
        s1.finish_saving().expect("cierre de guardado");
    }

    // Verificar en disco que la región tiene el evento `kind = DEGRADE_EVENT_KIND`.
    {
        let store = RegionStore::open(&dir.0, world).expect("abrir región");
        let (log, _) = store.read_region([0, 0]).expect("leer región");
        let events = log.events([0, 0]);
        assert!(
            events.iter().any(|ev| ev.kind == DEGRADE_EVENT_KIND
                && ev.sy == 0
                && ev.cell == idx(cell[0] as usize, cell[1] as usize, cell[2] as usize) as u16
                && ev.payload == u64::from(SAND)),
            "el evento de degradación debe persistirse en .vxrg: {events:?}"
        );
    }

    // Sesión 2: reabrir desde disco y esperar la degradación real a `SAND` en el espejo.
    {
        let mut s2 = open_session(&dir.0);
        let deadline = Instant::now() + Duration::from_secs(15);
        while s2.edits.player_cell(cell) != Some(&CellParts::from_block(SAND)) {
            s2.sim_update();
            assert!(
                Instant::now() < deadline,
                "la arcilla recargada debe degradarse a arena (actual: {:?})",
                s2.edits.player_cell(cell)
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(s2.block_stats().1, 0, "cero divergencias en sesión 2");
        s2.finish_saving().expect("cierre sesión 2");
    }
}

/// Integración con `Gravity` (`--sim-blocks`): una arcilla suspendida sobre aire junto a agua
/// no cae mientras es arcilla; al degradarse a arena en `Phase::Scheduled`, cae en `Phase::Blocks`.
#[test]
fn f9_cascada_gravedad_reacciona_cuando_arcilla_suspendida_degrada_a_arena() {
    let clay = [8, 5, 5];
    let base = Arc::new(Section::from_fn(|x, y, z| {
        if y == 0 {
            STONE
        } else if [x, y, z] == [8, 5, 5] {
            CLAY
        } else if [x, y, z] == [9, 5, 5] {
            WATER
        } else {
            AIR
        }
    }));
    let mut sim = make_sim(42, 0, base);
    tick(&mut sim, 1, &[SimulationCommand::EnableSimBlocks]);
    let at_tick = sim
        .degrade
        .field()
        .get(clay)
        .expect("arcilla suspendida pendiente")
        .at_tick();
    for t in 2..at_tick {
        tick(&mut sim, t, &[]);
        assert_eq!(
            sim.blocks.block_at(clay),
            Some(CLAY),
            "mientras sea arcilla no cae"
        );
    }
    // Al vencer `at_tick` pasa a `SAND` y en los ticks siguientes `Gravity` la deja en `y = 1`.
    for t in at_tick..=at_tick + 20 {
        tick(&mut sim, t, &[]);
    }
    assert_eq!(sim.blocks.block_at(clay), Some(AIR));
    assert_eq!(
        sim.blocks.block_at([8, 1, 5]),
        Some(SAND),
        "la arena degradada cayó hasta el suelo"
    );
}
