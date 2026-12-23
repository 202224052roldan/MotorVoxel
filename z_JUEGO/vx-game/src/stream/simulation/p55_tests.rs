//! F8-P5.5 (D2): el agua reacciona a **todo** cambio de bloque por un único aviso.
//!
//! Criterios B1–B5 sobre el mundo compuesto puro (función `tick`, sin hilo ni reloj de
//! pared; los ticks son de **reloj de juego**): reposo en ≤ 40 ticks tras romper junto al
//! agua, hash determinista, aviso desde `Blocks`, corte de cauce y sin re-mallar sin cambio.
//! El espejo del agua se reconstruye con las capas publicadas, igual que el hilo principal.
use super::*;
use crate::stream::blocks::{BlockCommand, BlockMirror, CellEdit};
use std::collections::BTreeMap;
use std::sync::Arc;
use vx_core::boxels::{BoxelEdits, CellParts};
use vx_core::gen::WorldKind;
use vx_core::sim::tick;
use vx_core::water::FluidProps;
use vx_core::{Section, AIR, SAND, STONE};
use vx_jobs::Coord3;

/// Ticks máximos para que el agua de un escenario se asiente antes de editar.
const SETTLE_TICKS: u64 = 400;

/// Estanque: suelo de piedra en y = 0 y un muro de dos de grueso (x = 10..=11, y ≤ 3).
/// Con `sand`, la celda `[10, 1, 16]` del muro es arena sobre un hueco en `[10, 0, 16]`: al
/// caer deja un bolsillo de una celda cerrado por piedra junto al agua.
fn pool(sand: bool) -> Arc<Section> {
    Arc::new(Section::from_fn(|x, y, z| {
        if y == 0 {
            if sand && x == 10 && z == 16 {
                AIR
            } else {
                STONE
            }
        } else if (x == 10 || x == 11) && y <= 3 {
            if sand && x == 10 && y == 1 && z == 16 {
                SAND
            } else {
                STONE
            }
        } else {
            AIR
        }
    }))
}

/// Cauce de una celda de ancho en `y = 1, z = 16, x = 1..=9`, encerrado por piedra.
fn channel() -> Arc<Section> {
    Arc::new(Section::from_fn(|x, y, z| match y {
        0 => STONE,
        1 if z == 16 && (1..=9).contains(&x) => AIR,
        1 => STONE,
        _ => AIR,
    }))
}

/// Mundo compuesto + espejo predictivo de bloques + espejo de capas de agua.
struct Scene {
    world: Simulation,
    edits: BoxelEdits,
    model: BlockMirror,
    water: BTreeMap<Coord3, Arc<[u8]>>,
    tick: u64,
    active: bool,
    hash: u64,
    /// Capas publicadas en el último tick (coordenada, copia).
    last_dirty: Vec<(Coord3, Option<Arc<[u8]>>)>,
}

impl Scene {
    fn new(base: Arc<Section>, source: [i32; 3], sim_blocks: bool) -> Self {
        let world_key = vx_core::world::WorldSpec::new(WorldKind::Plain, 42).key();
        let mut scene = Self {
            world: Simulation::new(),
            edits: BoxelEdits::default(),
            model: BlockMirror::new(world_key),
            water: BTreeMap::new(),
            tick: 0,
            active: false,
            hash: 0,
            last_dirty: Vec::new(),
        };
        let mut commands = vec![
            SimulationCommand::Blocks(BlockCommand::Bootstrap {
                edits: BoxelEdits::default(),
                world: world_key,
            }),
            SimulationCommand::Blocks(BlockCommand::Load {
                coord: [0; 3],
                base,
                generated: None,
                player: None,
            }),
            SimulationCommand::EnableWater,
            SimulationCommand::RefreshWater([0; 3]),
            SimulationCommand::Water(SimCommand::PourSource(source)),
        ];
        if sim_blocks {
            commands.push(SimulationCommand::EnableSimBlocks);
        }
        scene.step(commands);
        scene
    }

    /// Un tick con los comandos dados; actualiza los dos espejos.
    fn step(&mut self, commands: Vec<SimulationCommand>) {
        let output = tick(&mut self.world, self.tick, &commands);
        self.tick += 1;
        self.model.reconcile(&mut self.edits, output.blocks);
        let water = output.water.expect("agua activa");
        self.active = water.active;
        self.hash = water.hash;
        self.last_dirty.clear();
        for layer in water.dirty {
            self.last_dirty.push((layer.coord, layer.cells.clone()));
            match layer.cells {
                Some(cells) => {
                    self.water.insert(layer.coord, cells);
                }
                None => {
                    self.water.remove(&layer.coord);
                }
            }
        }
    }

    /// Edición del jugador (entra en `Phase::Inputs`), predicha como lo hace el streamer.
    fn player(&mut self, cell: [i32; 3], value: Option<CellParts>) {
        let before = self.edits.player_cell(cell).cloned();
        self.edits.set_player_cell(cell, value.clone());
        let command = self.model.predict(vec![CellEdit {
            cell,
            before,
            after: value,
        }]);
        self.step(vec![SimulationCommand::Blocks(command)]);
    }

    /// Avanza hasta que el agua duerma; devuelve los ticks que tardó.
    fn settle(&mut self, limit: u64) -> u64 {
        for n in 1..=limit {
            self.step(Vec::new());
            if !self.active {
                return n;
            }
        }
        panic!("el agua no se durmió en {limit} ticks");
    }

    fn water_at(&self, cell: [i32; 3]) -> u8 {
        let key = cell.map(|v| v.div_euclid(32));
        let local = cell.map(|v| v.rem_euclid(32) as usize);
        self.water
            .get(&key)
            .map_or(0, |layer| layer[vx_core::idx(local[0], local[1], local[2])])
    }

    fn block(&self, cell: [i32; 3]) -> Option<vx_core::BlockId> {
        self.world.blocks.block_at(cell)
    }
}

/// B1: romper un bloque adyacente al agua activa el frente, el agua entra en el hueco y la
/// simulación vuelve a dormir en ≤ 40 ticks de juego (2 s).
#[test]
fn p55_b1_romper_bloque_adyacente_activa_y_duerme_en_40_ticks() {
    let mut scene = Scene::new(pool(false), [8, 1, 16], false);
    scene.settle(SETTLE_TICKS);
    assert!(scene.water_at([9, 1, 16]) > 0, "el agua llega al muro");
    assert_eq!(scene.water_at([10, 1, 16]), 0);

    // Aire explícito sobre la piedra del terreno generado.
    scene.player([10, 1, 16], Some(CellParts::default()));
    assert_eq!(scene.block([10, 1, 16]), Some(AIR), "el muro se rompió");
    assert!(scene.active, "la edición despierta el frente");

    let ticks = scene.settle(40);
    assert!(ticks <= 40, "dormida en {ticks} ticks");
    assert!(scene.water_at([10, 1, 16]) > 0, "el agua entró en el hueco");
    assert_eq!(
        scene.water_at([11, 1, 16]),
        0,
        "el bolsillo está cerrado por piedra"
    );
}

/// Guion de B2: estanque con arena (cascada real) + cauce del jugador, `--sim-blocks`.
fn b2_run() -> (Vec<u64>, u64) {
    let mut scene = Scene::new(pool(true), [8, 1, 16], true);
    let mut hashes = Vec::new();
    for n in 0..200u64 {
        match n {
            // El jugador rompe el muro: el agua avanza por Inputs.
            20 => scene.player([10, 2, 16], Some(CellParts::default())),
            // La arena del muro se despierta (cascada en Phase::Blocks): cae al hueco.
            60 => {
                scene.world.seed_updates(&[[10, 1, 16]], 0);
                scene.step(Vec::new());
            }
            // El jugador pone arena sobre el agua: cae dentro y la ahoga.
            120 => scene.player([5, 3, 16], Some(CellParts::from_block(SAND))),
            _ => scene.step(Vec::new()),
        }
        hashes.push(scene.hash);
    }
    (hashes, scene.model.divergences)
}

/// B2: dos corridas idénticas con agua, ediciones y gravedad dan el mismo hash del agua
/// tick a tick y ninguna divergencia de bloques.
#[test]
fn p55_b2_hash_agua_identico_entre_dos_corridas_y_cero_divergencias() {
    let (first, first_divergences) = b2_run();
    let (second, second_divergences) = b2_run();
    assert_eq!(first, second, "mismo hash del agua en cada tick");
    assert_eq!(first_divergences, 0, "[sim] sin divergencias");
    assert_eq!(second_divergences, 0, "[sim] sin divergencias");
    let distinct: std::collections::BTreeSet<_> = first.iter().collect();
    assert!(distinct.len() > 3, "el guion mueve el agua de verdad");
}

/// B3: un cambio nacido en `Phase::Blocks` (la regla real `Gravity`) despierta el agua. El
/// agua ya corrió su `Scheduled` en ese tick, así que reacciona en el siguiente (≤ 50 ms) y
/// avanza hacia la celda que dejó libre la arena.
#[test]
fn p55_b3_cambio_en_phase_blocks_despierta_el_agua() {
    let mut scene = Scene::new(pool(true), [8, 1, 16], true);
    scene.settle(SETTLE_TICKS);
    assert_eq!(
        scene.block([10, 1, 16]),
        Some(SAND),
        "la cargada no cae sola"
    );
    assert!(scene.water_at([9, 1, 16]) > 0);
    assert!(!scene.active);

    // Solo la cascada: ningún comando de entrada toca el agua.
    scene.world.seed_updates(&[[10, 1, 16]], 0);
    let mut moved = None;
    for n in 0..10u64 {
        scene.step(Vec::new());
        if scene.block([10, 0, 16]) == Some(SAND) {
            moved = Some(n);
            break;
        }
        assert!(
            !scene.active,
            "nada despierta el agua antes de que caiga la arena"
        );
    }
    moved.expect("la arena cayó");
    assert_eq!(
        scene.block([10, 1, 16]),
        Some(AIR),
        "la arena dejó la celda"
    );
    assert!(scene.active, "el aviso de Phase::Blocks despertó el agua");
    assert_eq!(
        scene.water_at([10, 1, 16]),
        0,
        "el agua reacciona en el Scheduled del tick siguiente, no en este"
    );

    let mut entered = None;
    for n in 1..=u64::from(FluidProps::WATER.flow_period_ticks()) + 1 {
        scene.step(Vec::new());
        if scene.water_at([10, 1, 16]) > 0 {
            entered = Some(n);
            break;
        }
    }
    assert!(
        entered.is_some(),
        "el agua no avanzó hacia la celda liberada en un periodo de flujo"
    );
    scene.settle(40);
}

/// B4 (jugador): poner piedra en el cauce ahoga la celda en el mismo tick y el agua de aguas
/// abajo se retira hasta dormir.
#[test]
fn p55_b4_poner_bloque_en_cauce_corta_y_retira_el_agua() {
    let mut scene = Scene::new(channel(), [1, 1, 16], false);
    scene.settle(SETTLE_TICKS);
    for x in 1..=6 {
        assert!(scene.water_at([x, 1, 16]) > 0, "agua en el cauce x={x}");
    }
    scene.player([3, 1, 16], Some(CellParts::from_block(STONE)));
    assert_eq!(scene.water_at([3, 1, 16]), 0, "la celda queda ahogada ya");
    scene.settle(SETTLE_TICKS);
    assert_eq!(scene.water_at([3, 1, 16]), 0, "no queda agua en la celda");
    for x in 4..=9 {
        assert_eq!(scene.water_at([x, 1, 16]), 0, "aguas abajo se retira x={x}");
    }
    assert!(scene.water_at([1, 1, 16]) > 0, "la fuente sigue");
}

/// B4 (cascada): arena puesta encima del cauce cae **dentro del agua** en `Phase::Blocks`,
/// ahoga la celda y corta el agua de aguas abajo.
#[test]
fn p55_b4_la_arena_que_cae_en_el_cauce_corta_el_agua() {
    let mut scene = Scene::new(channel(), [1, 1, 16], true);
    scene.settle(SETTLE_TICKS);
    assert!(scene.water_at([5, 1, 16]) > 0);
    scene.player([5, 2, 16], Some(CellParts::from_block(SAND)));
    for _ in 0..10 {
        if scene.block([5, 1, 16]) == Some(SAND) {
            break;
        }
        scene.step(Vec::new());
    }
    assert_eq!(
        scene.block([5, 1, 16]),
        Some(SAND),
        "la arena cayó al cauce"
    );
    assert_eq!(scene.block([5, 2, 16]), Some(AIR));
    assert_eq!(scene.water_at([5, 1, 16]), 0, "la arena ahoga su celda");
    scene.settle(SETTLE_TICKS);
    for x in 5..=9 {
        assert_eq!(scene.water_at([x, 1, 16]), 0, "aguas abajo se retira x={x}");
    }
    assert!(scene.water_at([4, 1, 16]) > 0, "aguas arriba sigue el agua");
}

/// B5 (vx-sim): el aviso de una edición seca no cambia la capa. `TerrainSection` no despierta
/// bordes de carga ni cambia el hash, y la capa republicada llega **idéntica** a la del
/// espejo, que es lo que el hilo principal usa para no re-mallar.
#[test]
fn p55_b5_aviso_sin_cambio_de_capa_no_remalla_agua() {
    let mut scene = Scene::new(pool(false), [8, 1, 16], false);
    scene.settle(SETTLE_TICKS);
    let hash = scene.hash;
    let layer = scene.water.get(&[0; 3]).cloned().expect("capa con agua");

    // Solo el terreno: sin `TerrainChanged`, nada tiene que despertarse.
    let terrain = scene.world.blocks.terrain([0; 3]).expect("terreno");
    scene.step(vec![SimulationCommand::Water(SimCommand::TerrainSection(
        [0; 3], terrain,
    ))]);
    assert!(!scene.active, "TerrainSection no despierta bordes");
    assert_eq!(scene.hash, hash);

    // Edición seca lejos del agua, por Inputs.
    scene.player([25, 6, 25], Some(CellParts::from_block(STONE)));
    // Lo republicado en el tick de la edición es idéntico: el hilo principal no re-malla.
    for (coord, cells) in &scene.last_dirty {
        if *coord == [0; 3] {
            assert_eq!(cells.as_deref(), Some(&layer[..]));
        }
    }
    scene.settle(40);
    assert_eq!(scene.hash, hash, "la capa no cambió");
    assert_eq!(
        scene.water.get(&[0; 3]).map(|cells| &cells[..]),
        Some(&layer[..]),
        "el espejo sigue igual"
    );
}
