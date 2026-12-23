//! F8-P3 (cierre): el hilo de simulación sin agua, las anclas y las entidades sintéticas.
//!
//! Cubre:
//!
//! * el mundo compuesto, con la función de tick pura (sin hilo ni reloj): dos corridas dan el
//!   mismo checksum en cada tick y el agua es idéntica con o sin entidades al lado;
//! * el hilo real, con los comandos enviados antes de arrancar, reproduce la corrida pura;
//! * la fusión de frames cuando el principal no drena;
//! * el streamer: el hilo existe solo con agua o entidades, y el ancla del jugador viaja
//!   solo cuando la cámara cambia de columna.

use std::sync::Arc;
use std::time::{Duration, Instant};

use vx_core::sim::schedule::{fixed_of_column, AnchorKind};
use vx_core::sim::{tick, SimRunner};
use vx_core::{Section, AIR, STONE};
use vx_render::{
    BackendInfo, Camera, FrameStats, MeshVertex, RenderBackend, RenderError, SectionKey,
};

use super::*;
use crate::stream::sim::DirtyLayer;
use vx_core::gen::WorldKind;

/// Semilla de entidades de las pruebas.
const SEED: u64 = 20_261_027;
/// Entidades de las pruebas.
const COUNT: u32 = 300;

fn fixed(blocks: i32) -> i32 {
    blocks * FIXED_ONE
}

fn machine(id: u64, x: i32, z: i32) -> Anchor {
    Anchor::new(id, AnchorKind::Machine, [fixed(x), 0, fixed(z)], 2)
}

fn player_at(column: i32) -> Anchor {
    Anchor::new(
        PLAYER_ANCHOR_ID,
        AnchorKind::Player,
        column_center_fixed([column, 0]),
        6,
    )
}

/// Comandos de un tick del guion de entidades: en el tick 0 se crean las entidades y se
/// registran el jugador y una máquina; después el jugador cambia de columna cada 100 ticks.
fn entity_commands(tick_index: u64) -> Vec<SimulationCommand> {
    let mut commands = Vec::new();
    if tick_index == 0 {
        commands.push(SimulationCommand::SpawnEntities {
            seed: SEED,
            count: COUNT,
            layout: SpawnLayout::Scattered,
        });
        commands.push(SimulationCommand::UpsertAnchor(machine(1, 200, -150)));
    }
    if tick_index.is_multiple_of(100) {
        commands.push(SimulationCommand::UpsertAnchor(player_at(
            (tick_index / 100) as i32,
        )));
    }
    commands
}

/// Corre el guion con la función de tick pura y devuelve el informe de cada tick.
fn run_pure(ticks: u64) -> Vec<EntityReport> {
    let mut world = Simulation::new();
    (0..ticks)
        .map(|tick_index| {
            let frame = tick(&mut world, tick_index, &entity_commands(tick_index));
            assert!(frame.water.is_none(), "sin EnableWater no hay agua");
            frame.entities.expect("hay entidades desde el tick 0")
        })
        .collect()
}

#[test]
fn el_mismo_guion_da_el_mismo_checksum_en_cada_tick() {
    let first = run_pure(600);
    let second = run_pure(600);
    assert_eq!(first, second, "dos corridas, mismo informe en cada tick");
    assert!(first.iter().all(|report| report.total == COUNT));
    assert_ne!(
        first[0].checksum, first[599].checksum,
        "el guion mueve las entidades"
    );
    // Hay entidades despiertas y el jugador y la máquina las reparten por niveles.
    let last = first[599];
    assert!(last.updates_total > 0);
    assert_eq!(last.levels.iter().sum::<u32>(), COUNT);
}

#[test]
fn sin_agua_ni_entidades_el_mundo_no_publica_nada() {
    let mut world = Simulation::new();
    let frame = tick(&mut world, 0, &[]);
    assert!(frame.water.is_none());
    assert!(frame.entities.is_none());
}

/// Terreno fijo de las pruebas del agua: piedra en y=0 y aire encima.
fn ground() -> Arc<Section> {
    Arc::new(Section::from_fn(
        |_x, y, _z| {
            if y == 0 {
                STONE
            } else {
                AIR
            }
        },
    ))
}

/// Comandos de agua del guion: carga un 3x3 en el tick 0 y vierte tres fuentes.
fn water_commands(tick_index: u64) -> Vec<SimCommand> {
    let mut commands = Vec::new();
    if tick_index == 0 {
        for dz in -1..=1 {
            for dx in -1..=1 {
                commands.push(SimCommand::SectionLoaded([dx, 0, dz], ground()));
            }
        }
    }
    match tick_index {
        2 => commands.push(SimCommand::PourSource([8, 1, 8])),
        3 => commands.push(SimCommand::PourSource([2, 1, 2])),
        6 => commands.push(SimCommand::PourSource([40, 1, 40])),
        _ => {}
    }
    commands
}

/// El agua no cambia por tener entidades al lado: mismo hash y mismos pasos en cada tick
/// que el `SimWorld` solo, que es el de F8-P2.
#[test]
fn el_agua_es_identica_con_o_sin_entidades() {
    const TICKS: u64 = 120;
    let mut alone = SimWorld::new();
    let mut alone_hashes = Vec::new();
    for tick_index in 0..TICKS {
        let published = tick(&mut alone, tick_index, &water_commands(tick_index));
        alone_hashes.push((published.hash, published.steps));
    }

    let mut composite = Simulation::new();
    let mut composite_hashes = Vec::new();
    for tick_index in 0..TICKS {
        let mut commands = Vec::new();
        if tick_index == 0 {
            commands.push(SimulationCommand::EnableWater);
        }
        commands.extend(
            water_commands(tick_index)
                .into_iter()
                .map(SimulationCommand::Water),
        );
        commands.extend(entity_commands(tick_index));
        let frame = tick(&mut composite, tick_index, &commands);
        let water = frame.water.expect("hay agua");
        assert!(frame.entities.is_some(), "y hay entidades");
        composite_hashes.push((water.hash, water.steps));
    }
    assert_eq!(alone_hashes, composite_hashes);
    assert_ne!(
        alone_hashes[0].0,
        alone_hashes[(TICKS - 1) as usize].0,
        "el agua se movió"
    );
}

/// El hilo real, con los comandos del guion enviados antes de arrancar (entran en el tick
/// 0), reproduce la corrida pura de ese mismo guion.
#[test]
fn el_hilo_real_reproduce_la_corrida_pura() {
    const LAST: u64 = 30;
    // Los comandos del hilo entran todos en el tick 0: el guion puro hace lo mismo.
    let mut commands_at_zero = entity_commands(0);
    commands_at_zero.push(SimulationCommand::UpsertAnchor(player_at(3)));
    let mut world = Simulation::new();
    let expected: Vec<EntityReport> = (0..=LAST)
        .map(|tick_index| {
            let commands: &[SimulationCommand] = if tick_index == 0 {
                &commands_at_zero
            } else {
                &[]
            };
            tick(&mut world, tick_index, commands)
                .entities
                .expect("entidades")
        })
        .collect();

    let mut runner = SimRunner::spawn_paused(Simulation::new()).expect("hilo de simulación");
    for command in entity_commands(0) {
        assert!(runner.send(command));
    }
    assert!(runner.send(SimulationCommand::UpsertAnchor(player_at(3))));
    assert!(runner.start());
    let mut last = None;
    while let Some(frame) = runner.next_timeout(Duration::from_secs(20)) {
        if frame.tick >= LAST {
            last = Some(frame);
            break;
        }
    }
    let frame = last.expect("el hilo no llegó al último tick");
    let report = frame.payload.entities.expect("informe de entidades");
    assert_eq!(report.tick, frame.tick);
    // Un tick fusionado puede haber saltado más allá de LAST: se compara con el mismo tick
    // de la corrida pura (la corrida pura llega hasta LAST, así que solo se acepta LAST).
    assert_eq!(frame.tick, LAST, "sin fusión el hilo llega justo al tick");
    assert_eq!(report.checksum, expected[LAST as usize].checksum);
    assert_eq!(report.levels, expected[LAST as usize].levels);
    assert_eq!(report.updates_total, expected[LAST as usize].updates_total);
    assert!(runner.shutdown(), "cierre limpio");
}

#[test]
fn la_fusion_combina_agua_y_entidades_por_separado() {
    let water = |tick: u64, hash: u64| PublishedWater {
        tick,
        hash,
        active: true,
        steps: tick,
        dirty: vec![DirtyLayer {
            coord: [tick as i32, 0, 0],
            cells: None,
        }],
    };
    let report = |tick: u64, updates: u32| EntityReport {
        tick,
        total: 10,
        levels: [10, 0, 0, 0],
        updates,
        updates_total: tick * 10,
        transitions: 0,
        checksum: tick,
    };
    let mut older = SimulationFrame {
        water: Some(water(1, 11)),
        entities: Some(report(1, 10)),
    };
    SimulationFrame::coalesce(
        &mut older,
        SimulationFrame {
            water: Some(water(2, 22)),
            entities: Some(report(2, 10)),
        },
    );
    let merged_water = older.water.as_ref().expect("agua");
    assert_eq!(merged_water.hash, 22);
    assert_eq!(merged_water.dirty.len(), 2, "capas unidas por coordenada");
    let merged_entities = older.entities.expect("entidades");
    assert_eq!(merged_entities.tick, 2);
    assert_eq!(merged_entities.updates, 20, "las actualizaciones se suman");

    // Una parte que solo existe en el frame nuevo se conserva.
    let mut only_old_water = SimulationFrame {
        water: Some(water(1, 1)),
        entities: None,
    };
    SimulationFrame::coalesce(
        &mut only_old_water,
        SimulationFrame {
            water: None,
            entities: Some(report(5, 3)),
        },
    );
    assert_eq!(only_old_water.water.as_ref().map(|w| w.hash), Some(1));
    assert_eq!(only_old_water.entities.map(|r| r.tick), Some(5));
}

// ---------------------------------------------------------------------------------------
// El streamer
// ---------------------------------------------------------------------------------------

/// Backend mínimo para bombear `update` sin GPU.
struct Falso {
    info: BackendInfo,
}

impl Falso {
    fn nuevo() -> Self {
        Self {
            info: BackendInfo {
                name: String::from("falso"),
                backend: String::from("ninguno"),
                device_type: String::from("cpu"),
                max_texture_dim: 0,
                max_array_layers: 0,
            },
        }
    }
}

impl RenderBackend for Falso {
    fn info(&self) -> &BackendInfo {
        &self.info
    }
    fn size(&self) -> (u32, u32) {
        (1, 1)
    }
    fn resize(&mut self, _width: u32, _height: u32) {}
    fn upload_section(
        &mut self,
        _key: SectionKey,
        _vertices: &[MeshVertex],
        _indices: &[u32],
    ) -> Result<(), RenderError> {
        Ok(())
    }
    fn remove_section(&mut self, _key: SectionKey) {}
    fn resident_sections(&self) -> usize {
        0
    }
    fn set_camera(&mut self, _camera: Camera) {}
    fn render(&mut self, _t: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}

fn camara_de(col: Coord2) -> [f32; 3] {
    [(col[0] * 32 + 16) as f32, 40.0, (col[1] * 32 + 16) as f32]
}

/// Bombea `update` hasta que la condición se cumple (o vence el tiempo).
fn esperar(
    streamer: &mut Streamer,
    backend: &mut Falso,
    camara: [f32; 3],
    mut hecho: impl FnMut(&Streamer) -> bool,
) {
    let limite = Instant::now() + Duration::from_secs(30);
    while Instant::now() < limite {
        streamer.update(backend, camara, 4, 16);
        if hecho(streamer) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("la condición no se cumplió en 30 s");
}

#[test]
fn sin_agua_ni_entidades_no_hay_hilo() {
    let mut streamer = Streamer::new(1, WorldKind::Plain, 1, 1);
    let mut backend = Falso::nuevo();
    assert!(
        streamer.enable_entities(0, SEED).is_ok(),
        "0 = sin entidades"
    );
    assert!(!streamer.sim_enabled());
    assert!(!streamer.entities_enabled());
    for _ in 0..5 {
        streamer.update(&mut backend, camara_de([0, 0]), 2, 8);
    }
    assert!(!streamer.sim_enabled(), "el streamer no lanza el hilo solo");
    assert!(streamer.sim_report().is_none());
    assert!(streamer.entity_stats().is_none());
    assert_eq!(streamer.player_anchor_updates(), 0);
}

#[test]
fn el_hilo_corre_con_entidades_y_sin_agua() {
    let mut streamer = Streamer::new(1, WorldKind::Plain, 1, 1);
    let mut backend = Falso::nuevo();
    streamer
        .enable_entities(COUNT, SEED)
        .expect("el hilo de simulación se lanza");
    assert!(streamer.sim_enabled());
    assert!(streamer.entities_enabled());
    assert!(!streamer.water_enabled(), "no hay agua");
    esperar(&mut streamer, &mut backend, camara_de([0, 0]), |s| {
        s.entity_stats().is_some_and(|stats| stats.tick >= 25)
    });
    let stats = streamer.entity_stats().expect("entidades");
    assert_eq!(stats.total, COUNT);
    assert_eq!(stats.levels.iter().sum::<u32>(), COUNT, "ninguna se pierde");
    let report = streamer.sim_report().expect("reloj");
    assert_eq!(report.late_ticks, 0);
    // Sin agua no hay espejo de agua.
    assert_eq!(streamer.water_hash(), None);
}

/// El ancla del jugador viaja solo al cambiar la columna de la cámara.
#[test]
fn el_ancla_del_jugador_solo_viaja_al_cambiar_de_columna() {
    let mut streamer = Streamer::new(1, WorldKind::Plain, 1, 1);
    let mut backend = Falso::nuevo();
    streamer.enable_entities(COUNT, SEED).expect("hilo");
    assert_eq!(
        streamer.player_anchor_updates(),
        0,
        "antes del primer frame no hay columna"
    );
    for _ in 0..10 {
        streamer.update(&mut backend, camara_de([0, 0]), 2, 8);
    }
    assert_eq!(streamer.player_anchor_updates(), 1, "la primera columna");
    // Moverse dentro de la misma columna no manda nada.
    for step in 0..20 {
        let mut camara = camara_de([0, 0]);
        camara[0] += step as f32 * 0.5;
        streamer.update(&mut backend, camara, 2, 8);
    }
    assert_eq!(
        streamer.player_anchor_updates(),
        1,
        "misma columna, sin envío"
    );
    // Cruzar a la columna vecina manda una.
    streamer.update(&mut backend, camara_de([1, 0]), 2, 8);
    assert_eq!(streamer.player_anchor_updates(), 2);
    // Y quedarse ahí no manda más.
    for _ in 0..10 {
        streamer.update(&mut backend, camara_de([1, 0]), 2, 8);
    }
    assert_eq!(streamer.player_anchor_updates(), 2);
}

/// Las anclas de máquina registradas antes y después de activar las entidades llegan al
/// hilo: con la cámara a 6 400 bloques del origen y una máquina en el origen, hay entidades
/// despiertas (L0–L2) solo gracias al ancla de máquina.
#[test]
fn las_anclas_de_maquina_llegan_al_hilo_de_simulacion() {
    let mut streamer = Streamer::new(1, WorldKind::Plain, 1, 1);
    let mut backend = Falso::nuevo();
    // Registrada ANTES de activar las entidades.
    assert!(streamer.add_anchor(Anchor::new(
        1,
        AnchorKind::Machine,
        [fixed_of_column(0), 0, fixed_of_column(0)],
        2,
    )));
    streamer.enable_entities(COUNT, SEED).expect("hilo");
    let far = camara_de([200, 0]);
    esperar(&mut streamer, &mut backend, far, |s| {
        s.entity_stats()
            .is_some_and(|stats| stats.tick >= 30 && stats.levels[..3].iter().sum::<u32>() > 0)
    });
    let awake = streamer
        .entity_stats()
        .expect("entidades")
        .levels
        .iter()
        .take(3)
        .sum::<u32>();
    assert!(
        awake > 0,
        "la máquina despierta entidades con la cámara lejos"
    );

    // Quitar el ancla de máquina las duerme: con la cámara a 6 400 bloques todo pasa a L3.
    assert!(streamer.remove_anchor(1));
    esperar(&mut streamer, &mut backend, far, |s| {
        s.entity_stats()
            .is_some_and(|stats| stats.levels[3] == COUNT)
    });
}

/// F8-P7, entrega 9: el modo denso espera al ancla del jugador (al arrancar no se conoce su
/// columna) y, cuando llega, crea todas las entidades dentro de L0. Es la premisa del arnés
/// de «N activas»: si alguna quedara en L1+, el tick medido no sería el del criterio.
#[test]
fn el_modo_denso_crea_al_llegar_el_ancla_y_deja_todas_en_l0() {
    let mut world = Simulation::new();
    let empty = tick(
        &mut world,
        0,
        &[SimulationCommand::SpawnEntities {
            seed: SEED,
            count: COUNT,
            layout: SpawnLayout::DenseAroundPlayer,
        }],
    );
    assert_eq!(
        empty.entities.map_or(0, |report| report.total),
        0,
        "sin ancla no se puede saber dónde va el disco"
    );

    let mut last = tick(
        &mut world,
        1,
        &[SimulationCommand::UpsertAnchor(player_at(0))],
    );
    assert_eq!(
        last.entities.map_or(0, |report| report.total),
        COUNT,
        "el ancla del jugador crea las entidades"
    );
    // El recálculo de niveles es escalonado: un ciclo completo son 20 ticks.
    for n in 2..=25 {
        last = tick(&mut world, n, &[]);
    }
    let report = last.entities.expect("informe de entidades");
    assert_eq!(report.levels[0], COUNT, "todas en L0: {:?}", report.levels);
    assert_eq!(report.levels[1..], [0, 0, 0]);
    assert_eq!(report.updates, COUNT, "en L0 se actualizan todas cada tick");
}

/// F8-P7: la decisión de corte por ticks, aislada. Sin frames drenados no hay tope que valga
/// (`last_tick` vale 0 antes del primero y cortar ahí se saltaría el tick 0).
#[test]
fn la_decision_de_corte_por_ticks_es_pura_y_no_corta_antes_del_primer_frame() {
    assert!(!tick_limit_reached(None, 0, 0));
    assert!(!tick_limit_reached(None, 10, 10));
    assert!(!tick_limit_reached(Some(1), 0, 0), "sin frames no se corta");
    assert!(
        tick_limit_reached(Some(1), 1, 0),
        "un tick pedido, uno drenado"
    );
    assert!(!tick_limit_reached(Some(3), 2, 1));
    assert!(tick_limit_reached(Some(3), 3, 2));
    assert!(
        tick_limit_reached(Some(3), 4, 3),
        "un frame fusionado se pasa de N y se corta"
    );
}

/// F8-P7: el tope se comprueba **antes** de drenar, así que con varios frames en cola la
/// corrida no se pasa de N. `sim_update` se llama dos veces por `update` y otra vez en los
/// frames siguientes: sin esa comprobación, la segunda llamada drenaba uno más.
#[test]
fn el_tope_de_ticks_corta_antes_de_drenar_y_no_avanza() {
    let mut streamer = Streamer::new(1, WorldKind::Plain, 1, 1);
    streamer.enable_entities(COUNT, SEED).expect("hilo");
    streamer.set_tick_limit(Some(3));
    // Se deja correr el hilo sin drenar: al drenar habrá varios frames en el canal.
    std::thread::sleep(Duration::from_millis(800));
    for _ in 0..5 {
        streamer.sim_update();
    }
    let report = streamer.sim_report().expect("reloj");
    assert_eq!(report.tick, 2, "3 ticks: 0, 1 y 2");
    // Y no avanza en llamadas posteriores.
    for _ in 0..3 {
        streamer.sim_update();
    }
    assert_eq!(streamer.sim_report().expect("reloj").tick, 2);
}

/// A5 de F8-P7: el resumen del drenado sim→render promedia solo las llamadas con trabajo.
#[test]
fn el_resumen_del_drenado_promedia_por_llamada_y_guarda_el_maximo() {
    let mut stats = DrainStats::default();
    assert_eq!(
        (stats.mean_us(), stats.max_ms()),
        (0.0, 0.0),
        "sin llamadas no hay media"
    );
    stats.calls = 2;
    stats.frames = 3;
    stats.ns = 4_000;
    stats.max_ns = 3_000;
    stats.max_frames = 2;
    assert!(
        (stats.mean_us() - 2.0).abs() < 1e-6,
        "4 000 ns / 2 llamadas"
    );
    assert!((stats.max_ms() - 0.003).abs() < 1e-6, "3 000 ns son 3 µs");
}
