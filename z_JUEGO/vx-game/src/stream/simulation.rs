//! Hilo de simulación del streamer (F8-P3, cierre): un solo mundo `vx-sim` para el agua y las
//! entidades, con las anclas dentro.
//!
//! Hasta F8-P3 el `SimRunner` vivía dentro del estado del agua, así que el hilo solo existía
//! con `--water`. Ahora lo posee el streamer ([`SimHost`]) y existe si hay **agua o
//! entidades** (`--sim-entities N`), reloj de guardado o ediciones (D-1). Sin ninguna
//! funcionalidad ni ediciones, no se lanza. El registro de bloques es autoritativo aquí;
//! el principal conserva un espejo predictivo.
//!
//! [`Simulation`] es el mundo compuesto que posee el hilo:
//!
//! * `water`: el [`SimWorld`] de F8-P2 **tal cual** (su código y sus tests no cambian); solo
//!   existe tras el comando [`SimulationCommand::EnableWater`]. Sus comandos viajan envueltos
//!   en [`SimulationCommand::Water`] y se aplican en el mismo orden de llegada.
//! * `bodies`: entidades físicas de F10, con las piezas y el agua confirmadas del tick.
//! * `entities`: el [`SyntheticWorld`] de `vx-core`, con su `Scheduler` por niveles. Recibe el
//!   conjunto de **anclas** por comando ([`SimulationCommand::UpsertAnchor`]): la del jugador
//!   (la cámara) se actualiza solo cuando cambia su columna; las de máquina, al registrarse.
//!
//! Orden de las fases en cada tick (spec §5.5, un único recorrido en `run_tick`):
//!
//! | Fase | Agua | Entidades |
//! |---|---|---|
//! | `Inputs` | comandos de terreno y vertidos | anclas y creación, en orden de llegada |
//! | `Scheduled` | paso de flujo si hay frente activo | |
//! | `Entities` | | `begin_tick` una vez, luego las que tocan, en orden de id |
//! | `Publish` | capas sucias y hash | recuento por nivel, trabajo y checksum |
//!
//! Determinismo (AGENTS §9): ningún `HashMap` iterado, ningún `Instant` dentro del tick y
//! RNG con semilla explícita. Mismo guion de comandos por tick ⇒ mismo checksum (ver tests).

use vx_core::sim::blocks::QueueStats;
use vx_core::sim::body::Body;
use vx_core::sim::cascade::{BlockView, Cascade, CascadeStats, CascadeWorld, RuleChange};
use vx_core::sim::schedule::{fixed_of_column, Anchor, AnchorKind};
use vx_core::sim::synthetic::{default_specs, dense_specs, EntityReport, SyntheticWorld};
use vx_core::sim::{
    clock_deviation, Coalesce, Phase, SimRunner, TickMetrics, TickSample, TickWorld, FIXED_ONE,
};
use vx_jobs::Coord2;

use super::sim::{PublishedWater, SimCommand, SimWorld, WaterSnapshot};
use super::Streamer;

/// Id del ancla del jugador (la cámara) en el hilo de simulación.
///
/// Es `u64::MAX` para no chocar con los ids de las anclas de máquina, que empiezan en 1.
pub const PLAYER_ANCHOR_ID: u64 = u64::MAX;

/// Reparto inicial de las entidades sintéticas (F8-P7).
///
/// Es un enum y no un `bool` porque el modo denso no es «el mismo reparto con un flag»: cambia
/// el centro del disco (el ancla del jugador, no el origen) y con él qué niveles se pueblan.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SpawnLayout {
    /// El reparto del juego: disco de `SPAWN_RADIUS_BLOCKS` alrededor del origen, que es el que
    /// puebla los cuatro niveles.
    Scattered,
    /// Arnés de «N activas» (`--sim-entities-dense`): todas dentro de L0, alrededor del ancla
    /// del jugador. Se crean **cuando llega** el ancla (el arranque todavía no conoce la columna
    /// de la cámara), no al recibir el comando.
    DenseAroundPlayer,
}

/// Comando del hilo principal al mundo de simulación.
pub(super) enum SimulationCommand {
    Wildlife(Box<super::wildlife::Wildlife>),
    CaptureWildlife {
        reply: std::sync::mpsc::Sender<super::wildlife::Wildlife>,
        freeze: bool,
    },
    Assign(u64, std::sync::Arc<super::profiles::Profile>),
    Observer([i32; 3]),
    Body(super::BodyCommand),
    /// Crea el mundo del agua (vacío). Antes de este comando los de agua se ignoran.
    EnableWater,
    /// F8-P5.2/D7: instala la regla de producción `Gravity` (`--sim-blocks`). Sin este comando
    /// la tabla de reglas está vacía y el motor es inerte (apagado por defecto).
    EnableSimBlocks,
    Blocks(super::blocks::BlockCommand),
    RefreshWater(vx_jobs::Coord3),
    #[cfg(test)]
    TickBlocks(Vec<super::blocks::CellEdit>),
    /// Captura atómica, respondida en el siguiente frame; al cerrar se congela el agua.
    // La captura completa se conserva como referencia y para los clientes de P4.5.
    #[allow(dead_code)]
    ExportWater {
        freeze: bool,
    },
    /// Delta de guardado; el simulador lo conserva hasta su acuse.
    CaptureWater {
        freeze: bool,
    },
    AcknowledgeWater(u64),
    /// F8-D1b (entrega 7): captura de las columnas de una región para el guardado.
    ///
    /// Se responde por el canal `reply`, no por el frame publicado: la captura no depende de
    /// cuándo drena el hilo principal y no viaja en la fusión de frames.
    CaptureSave(super::save::SaveRequest),
    /// F8-P6.2: planta en la celda si la autoridad la admite (aire, suelo debajo, cargada).
    #[allow(dead_code)]
    Plant {
        cell: [i32; 3],
        species: vx_core::sim::plants::Species,
    },
    /// Siembra en lote en el mismo tick y en el orden de las celdas recibidas.
    #[allow(dead_code)]
    PlantMany {
        cells: Vec<[i32; 3]>,
        species: vx_core::sim::plants::Species,
    },
    /// F8-P6.2: cosecha o arranca el cultivo de la celda.
    #[allow(dead_code)]
    Harvest([i32; 3]),
    Reap([i32; 3], std::sync::Arc<std::sync::atomic::AtomicU8>),
    /// F8-P6.2: cultivos guardados de una columna (eventos `kind = 1` del registro).
    ImportPlants {
        column: Coord2,
        events: Vec<vx_core::save::PendingEvent>,
    },
    /// F9 criterio 4: degradaciones pendientes guardadas de una columna (`kind = 2`).
    ImportDegradations {
        column: Coord2,
        events: Vec<vx_core::save::PendingEvent>,
    },
    /// F8-P6.2 / F9: tick absoluto del tick 0 de la sesión (el `epoch` del guardado).
    SetClockOrigin(u64),
    /// Comando del agua (terreno cargado/descargado, fuente vertida).
    Water(SimCommand),
    /// Crea `count` entidades sintéticas con la semilla dada (ids `0..count`).
    #[allow(dead_code)]
    SpawnEntities {
        seed: u64,
        count: u32,
        layout: SpawnLayout,
    },
    /// Inserta el ancla o, si ya existe, la mueve.
    UpsertAnchor(Anchor),
    /// Quita un ancla.
    #[allow(dead_code)]
    RemoveAnchor(u64),
}

/// Lo que el hilo publica al final de cada tick: la parte del agua y la de las entidades.
#[derive(Default)]
pub(super) struct SimulationFrame {
    pub(super) water: Option<PublishedWater>,
    pub(super) entities: Option<EntityReport>,
}

/// Fusión cuando el canal de salida está lleno: cada parte se fusiona con la suya.
///
/// El agua con su propia regla (capas por coordenada, gana la más nueva); las entidades,
/// con la suya (gana lo más nuevo y se suman las actualizaciones). Si una parte solo existe
/// en el frame nuevo, se queda tal cual.
impl Coalesce for SimulationFrame {
    fn coalesce(older: &mut Self, newer: Self) {
        match (older.water.as_mut(), newer.water) {
            (Some(old), Some(new)) => PublishedWater::coalesce(old, new),
            (None, Some(new)) => older.water = Some(new),
            (_, None) => {}
        }
        match (older.entities.as_mut(), newer.entities) {
            (Some(old), Some(new)) => EntityReport::coalesce(old, new),
            (None, Some(new)) => older.entities = Some(new),
            (_, None) => {}
        }
    }
}

/// Frame de transporte: conserva el acuse de agua al fusionar frames sin acuse.
#[derive(Default)]
pub(super) struct SimulationOutput {
    pub(super) wildlife_levels: super::wildlife::Counts,
    pub(super) behaviors: Vec<super::behavior::Status>,
    pub(super) bodies: Vec<(u64, Body)>,
    pub(super) rabbits: Vec<super::rabbits::Rabbit>,
    pub(super) blocks: super::blocks::PublishedBlocks,
    pub(super) block_updates: (usize, QueueStats),
    /// Contadores del último tick de cascada.
    pub(super) cascade: CascadeStats,
    pub(super) water: Option<PublishedWater>,
    pub(super) entities: Option<EntityReport>,
    pub(super) water_save: Option<WaterSnapshot>,
    /// F8-P6.2: cultivos que cambiaron (valor nuevo; `None` = ya no hay).
    pub(super) crops: super::farm::CropDelta,
    pub(super) plant_batch: Option<usize>,
    /// F9 criterio 4: columnas cuya cola de degradación de arcilla cambió (para guardado).
    pub(super) degrade_dirty_cols: std::collections::BTreeSet<Coord2>,
}

impl Coalesce for SimulationOutput {
    fn coalesce(older: &mut Self, newer: Self) {
        // El snapshot es completo. Un vector vacío también comunica bajas.
        older.bodies = newer.bodies;
        older.behaviors = newer.behaviors;
        older.wildlife_levels = newer.wildlife_levels;
        older.rabbits = newer.rabbits;
        super::blocks::PublishedBlocks::coalesce(&mut older.blocks, newer.blocks);
        older.block_updates = newer.block_updates;
        // Los contadores del tick se **acumulan**: si dos ticks se fusionan antes de que el
        // hilo principal drene, los cambios del tick anterior no se pierden.
        older.cascade.accumulate(newer.cascade);
        // Cultivos: por celda gana el valor más nuevo.
        older.crops.extend(newer.crops);
        older.plant_batch = newer.plant_batch.or(older.plant_batch);
        older.degrade_dirty_cols.extend(newer.degrade_dirty_cols);
        let mut frame = SimulationFrame {
            water: older.water.take(),
            entities: older.entities.take(),
        };
        SimulationFrame::coalesce(
            &mut frame,
            SimulationFrame {
                water: newer.water,
                entities: newer.entities,
            },
        );
        older.water = frame.water;
        older.entities = frame.entities;
        match (older.water_save.as_mut(), newer.water_save) {
            (Some(old), Some(new)) => {
                old.sections.extend(new.sections);
                old.owned.extend(new.owned);
                old.tick = new.tick;
                old.remainder = new.remainder;
            }
            (None, Some(new)) => older.water_save = Some(new),
            (_, None) => {}
        }
    }
}

/// El mundo compuesto que posee el hilo `vx-sim`.
#[derive(Default)]
pub(super) struct Simulation {
    pub(super) blocks: super::blocks::BlockAuthority,
    /// F8-P5.2: motor de cascada (cola de updates + reglas puras). Sin reglas es inerte.
    cascade: Cascade,
    /// Contadores del último tick de cascada (van a `[sim]`).
    cascade_stats: CascadeStats,
    block_tiles: vx_core::tex::TileMap,
    #[cfg(test)]
    tick_blocks: Vec<super::blocks::CellEdit>,
    water: Option<SimWorld>,
    classic_rivers: bool,
    bodies: super::bodies::Bodies,
    wildlife: super::wildlife::Wildlife,
    entities: Option<SyntheticWorld>,
    /// Arnés denso a la espera del ancla del jugador: (semilla, número de entidades).
    dense_spawn: Option<(u64, u32)>,
    water_export: bool,
    water_capture: bool,
    /// F8-P6.2: cultivos de la autoridad.
    farm: super::farm::Farm,
    /// F9 criterio 4: degradación local determinista de arcilla en contacto con agua.
    pub(super) degrade: super::degrade::ClayDegradation,
    plant_batch: Option<usize>,
    /// Tick en curso (lo fija `Phase::Inputs`): las órdenes de cultivo lo necesitan.
    tick: u64,
}

impl Simulation {
    /// Mundo vacío: ni agua ni entidades ni anclas.
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Aplica un comando de entrada. Solo se llama desde la fase de entradas, en orden.
    fn apply(&mut self, command: &SimulationCommand) {
        match command {
            SimulationCommand::Wildlife(start) => self.wildlife = (**start).clone(),
            SimulationCommand::CaptureWildlife { reply, freeze } => {
                self.wildlife.capture(&self.bodies, reply, *freeze);
            }
            SimulationCommand::Body(cmd) => self.bodies.apply(*cmd),
            SimulationCommand::Assign(id, profile) => self.bodies.assign(*id, profile.clone()),
            SimulationCommand::Observer(p) => self.bodies.player = Some(*p),
            SimulationCommand::Blocks(command) => {
                let changed = self.blocks.apply(command, &self.block_tiles);
                self.bodies.blocks_changed(command, &changed);
                let now = self.farm.now(self.tick);
                let degrade_now = self.degrade.now(self.tick);
                match command {
                    super::blocks::BlockCommand::Bootstrap { world, .. } => {
                        let kind = vx_core::gen::WorldKind::VerticalBiomes;
                        let hydro = vx_core::gen::hydro::network::terrain_id(kind);
                        self.classic_rivers = world.kind() == kind
                            && world.gen_version()
                                == vx_core::world::gen_version_with_hydro(kind, Some(hydro));
                        self.farm.reseed(u64::from(world.seed()));
                        self.degrade.reseed(u64::from(world.seed()));
                    }
                    super::blocks::BlockCommand::Load { coord, .. } => {
                        self.farm.section_loaded(*coord, now);
                        self.degrade.section_loaded(*coord);
                    }
                    super::blocks::BlockCommand::Unload(coord) => {
                        self.farm.section_unloaded(*coord);
                        self.degrade.section_unloaded(*coord);
                    }
                    _ => {}
                }
                self.farm.blocks_changed(&self.blocks, &changed);
                // F8-P5.2: un cambio aceptado en Inputs encola **solo la celda cambiada** con
                // profundidad cero (una emisión por celda, contrato de P5.1). Los seis vecinos
                // los evalúa `Phase::Blocks` al procesar la raíz: la celda ya cambió aquí.
                for &cell in &changed {
                    self.cascade.seed(cell, 0);
                }
                if let super::blocks::BlockCommand::Unload(coord) = command {
                    if let Some(water) = &mut self.water {
                        water.apply(&SimCommand::SectionUnloaded(*coord));
                    }
                }
                if let super::blocks::BlockCommand::Load { coord, .. } = command {
                    self.refresh_block_water(*coord);
                }
                self.notify_block_water(&changed);
                self.degrade.blocks_changed(
                    &self.blocks,
                    self.water.as_ref(),
                    &changed,
                    degrade_now,
                );
            }
            SimulationCommand::RefreshWater(coord) => {
                self.bodies.navigation.section_changed(*coord);
                self.refresh_block_water(*coord);
                self.degrade.note_section_refresh(*coord);
            }
            SimulationCommand::CaptureSave(request) => {
                request.answer(&self.blocks, &self.farm, &self.degrade);
            }
            SimulationCommand::Plant { cell, species } => {
                let now = self.farm.now(self.tick);
                self.farm.plant(&self.blocks, *cell, *species, now);
            }
            SimulationCommand::PlantMany { cells, species } => {
                let now = self.farm.now(self.tick);
                let planted = cells
                    .iter()
                    .filter(|&&cell| self.farm.plant(&self.blocks, cell, *species, now))
                    .count();
                self.plant_batch = Some(planted);
            }
            SimulationCommand::Harvest(cell) => {
                self.farm.harvest(*cell);
            }
            SimulationCommand::Reap(cell, reply) => {
                let harvested = self.farm.reap(*cell);
                if harvested {
                    let now = self.farm.now(self.tick);
                    self.farm.plant(
                        &self.blocks,
                        *cell,
                        vx_core::sim::plants::Species::Wheat,
                        now,
                    );
                }
                reply.store(
                    if harvested { 1 } else { 2 },
                    std::sync::atomic::Ordering::Release,
                );
            }
            SimulationCommand::ImportPlants { column, events } => {
                let now = self.farm.now(self.tick);
                self.farm.import(*column, events, now);
            }
            SimulationCommand::ImportDegradations { column, events } => {
                self.degrade.import(*column, events);
            }
            SimulationCommand::SetClockOrigin(origin) => {
                self.farm.set_origin(*origin);
                self.degrade.set_origin(*origin);
            }
            #[cfg(test)]
            SimulationCommand::TickBlocks(changes) => {
                self.tick_blocks.extend(changes.iter().cloned())
            }
            SimulationCommand::AcknowledgeWater(tick) => {
                if let Some(water) = self.water.as_mut() {
                    water.acknowledge_capture(*tick);
                }
            }
            SimulationCommand::CaptureWater { freeze } => {
                self.water_capture = true;
                if *freeze {
                    if let Some(water) = self.water.as_mut() {
                        water.freeze();
                    }
                }
            }
            SimulationCommand::ExportWater { freeze } => {
                self.water_export = true;
                if *freeze {
                    if let Some(water) = self.water.as_mut() {
                        water.freeze();
                    }
                }
            }
            SimulationCommand::EnableWater => {
                let water = self.water.get_or_insert_with(SimWorld::new);
                water.enable_presence_tracking();
            }
            SimulationCommand::EnableSimBlocks => {
                // La tabla se cambia sin recrear el motor: la cola y los buffers de P5.2 se
                // conservan. Solo si estaba vacía (activación una sola vez).
                if self.cascade.rule_names().is_empty() {
                    self.cascade
                        .set_rules(vec![Box::new(vx_core::sim::Gravity)]);
                }
            }
            SimulationCommand::Water(inner) => {
                if let Some(water) = self.water.as_mut() {
                    if let SimCommand::Import(coord, _)
                    | SimCommand::SectionUnloaded(coord)
                    | SimCommand::SectionLoaded(coord, _) = inner
                    {
                        self.bodies.navigation.section_changed(*coord);
                    }
                    water.apply(inner);
                }
            }
            SimulationCommand::SpawnEntities {
                seed,
                count,
                layout,
            } => {
                match *layout {
                    SpawnLayout::Scattered => {
                        let entities = self.entities.get_or_insert_with(SyntheticWorld::new);
                        // Un segundo comando de creación no hace nada (el mundo ya tiene
                        // entidades).
                        entities.spawn(*seed, &default_specs(*seed, *count));
                    }
                    // Sin el ancla del jugador no se sabe dónde va el disco denso: se difiere
                    // hasta que llegue (ver UpsertAnchor).
                    SpawnLayout::DenseAroundPlayer => self.dense_spawn = Some((*seed, *count)),
                }
            }
            SimulationCommand::UpsertAnchor(anchor) => {
                // F8-P7: el arnés denso espera al ancla del jugador para saber dónde poner el
                // disco de entidades. Llega en el Inputs de un tick posterior al comando.
                if anchor.kind == AnchorKind::Player {
                    if let Some((seed, count)) = self.dense_spawn.take() {
                        let entities = self.entities.get_or_insert_with(SyntheticWorld::new);
                        entities.spawn(seed, &dense_specs(seed, count, anchor.pos));
                    }
                }
                self.entities
                    .get_or_insert_with(SyntheticWorld::new)
                    .upsert_anchor(*anchor);
            }
            SimulationCommand::RemoveAnchor(id) => {
                if let Some(entities) = self.entities.as_mut() {
                    entities.remove_anchor(*id);
                }
            }
        }
    }
}

impl Simulation {
    fn refresh_block_water(&mut self, coord: vx_jobs::Coord3) {
        if self.water.is_none() {
            return;
        }
        if let Some(section) = self.blocks.terrain(coord) {
            if let Some(water) = &mut self.water {
                water.apply(&SimCommand::SectionLoaded(coord, section));
            }
        }
    }
    /// Avisa al agua de un vector canónico de celdas cambiadas (F8-P5.5, D2).
    ///
    /// Es el **único** aviso: lo usan tanto `Phase::Inputs` (ediciones del jugador) como el
    /// final de `Phase::Blocks` (cascada y reglas como `Gravity`). Por cada sección tocada
    /// manda [`SimCommand::TerrainSection`], que sustituye el terreno sin despertar bordes de
    /// carga (H2; el hilo principal no re-malla si la capa republicada no cambió), y después un
    /// [`SimCommand::TerrainChanged`] por celda, que ahoga el agua de una celda que pasa a
    /// sólida y reactiva la celda y sus seis vecinas.
    ///
    /// Retraso declarado:
    ///
    /// * cambio nacido en `Phase::Inputs`: el agua lo ve en el `Phase::Scheduled` del **mismo**
    ///   tick;
    /// * cambio nacido en `Phase::Blocks`: el aviso llega al final de `Phase::Blocks` y el agua
    ///   reacciona en el `Phase::Scheduled` del **tick siguiente** (≤ 50 ms a 20 Hz), porque en
    ///   `Phase::ALL` los fluidos (`Scheduled`) van antes que los bloques. Mover los fluidos
    ///   detrás sería un cambio de especificación (ADR); se acepta el tick de retraso.
    ///
    /// `refresh_block_water` (que republica la capa) queda reservado a las cargas reales:
    /// `BlockCommand::Load` y `SimulationCommand::RefreshWater`.
    fn notify_block_water(&mut self, cells: &[[i32; 3]]) {
        if self.water.is_none() || cells.is_empty() {
            return;
        }
        let sections: std::collections::BTreeSet<_> = cells
            .iter()
            .map(|cell| cell.map(|v| v.div_euclid(32)))
            .collect();
        for coord in sections {
            if let Some(section) = self.blocks.terrain(coord) {
                if let Some(water) = &mut self.water {
                    water.apply(&SimCommand::TerrainSection(coord, section));
                }
            }
        }
        if let Some(water) = &mut self.water {
            for &cell in cells {
                water.apply(&SimCommand::TerrainChanged(cell));
            }
        }
    }

    /// Drena las celdas cuya presencia de agua cambió (`0 <-> >0`) y reconcilia sus seis caras
    /// vecinas en el calendario de degradación de arcilla.
    fn sync_degrade_from_water(&mut self, tick: u64) {
        let Some(changes) = self.water.as_mut().map(SimWorld::take_presence_changes) else {
            return;
        };
        if changes.is_empty() {
            return;
        }
        self.bodies.navigation.invalidate(&changes);
        let now = self.degrade.now(tick);
        self.degrade
            .water_changed(&self.blocks, self.water.as_ref(), &changes, now);
    }

    /// Actualiza las secciones de terreno del agua afectadas por degradación `CLAY -> SAND`
    /// sin despertar frentes dormidos (ambos son sólidos no agua).
    fn refresh_degraded_water_sections(&mut self, cells: &[[i32; 3]]) {
        if self.water.is_none() || cells.is_empty() {
            return;
        }
        let sections: std::collections::BTreeSet<_> = cells
            .iter()
            .map(|cell| cell.map(|v| v.div_euclid(32)))
            .collect();
        for coord in sections {
            if let Some(section) = self.blocks.terrain(coord) {
                if let Some(water) = &mut self.water {
                    water.apply(&SimCommand::TerrainSection(coord, section));
                }
            }
        }
    }
}

/// Vista + escritura de la autoridad para el motor de cascada.
///
/// El motor lee por [BlockView] y escribe por [CascadeWorld]; el préstamo mutable de la
/// autoridad vive solo dentro del tick de `Phase::Blocks`.
struct CascadeAuthority<'a> {
    authority: &'a mut super::blocks::BlockAuthority,
    /// Secciones ya resueltas en este tick: las lecturas de la cascada (miles de celdas en
    /// unas pocas secciones) no vuelven a buscar la sección en cada celda. Se vacía en cada
    /// escritura, que es lo único que puede cambiar lo que guarda.
    memo: super::blocks::SectionMemo,
    /// Celdas que la cascada cambió en este tick (para avisar al agua).
    changed: Vec<[i32; 3]>,
}

impl BlockView for CascadeAuthority<'_> {
    fn block(&self, cell: [i32; 3]) -> Option<vx_core::BlockId> {
        self.memo.block_at(self.authority, cell)
    }
    fn loaded(&self, cell: [i32; 3]) -> bool {
        self.memo.is_loaded(self.authority, cell)
    }
    /// Una celda con piezas parciales (losa, rama) está ocupada aunque `block` diga aire: su
    /// terreno base puede ser aire y la regla no debe verla libre.
    fn occupied(&self, cell: [i32; 3]) -> bool {
        self.memo.is_partial(self.authority, cell) || self.block(cell) != Some(vx_core::AIR)
    }
}

impl CascadeWorld for CascadeAuthority<'_> {
    fn apply(&mut self, cell: [i32; 3], change: RuleChange) -> bool {
        // R5: el motor nunca escribe en una sección que no está en la autoridad, ni rompe el
        // fondo del mundo, ni pisa una pieza parcial. Un `Move` exige que **las dos** celdas
        // pasen las guardas antes de tocar nada: no puede aplicarse a medias (el origen quedaría
        // vacío y el bloque se perdería).
        let (first, second) = change.cells(cell);
        let blocked = |authority: &super::blocks::BlockAuthority, target: [i32; 3]| {
            !authority.is_loaded(target)
                || authority.is_bedrock(target)
                || authority.is_partial(target)
        };
        if blocked(self.authority, first) || second.is_some_and(|to| blocked(self.authority, to)) {
            return false;
        }
        // A partir de aquí se escribe: una sección lisa puede dejar de serlo, así que lo
        // memorizado deja de valer (también si la escritura se queda a medias).
        self.memo.clear();
        // `set_block_from_simulation` decide el override que toca: aire explícito sobre
        // terreno sólido, retirada del override sobre aire, o el bloque. Con `None` a secas,
        // vaciar una celda de arena **generada** no hacía nada y el `Move` la duplicaba.
        match change {
            RuleChange::Set(block) => {
                if !self.authority.set_block_from_simulation(cell, block) {
                    return false;
                }
                self.changed.push(cell);
            }
            RuleChange::Clear => {
                if !self.authority.set_block_from_simulation(cell, vx_core::AIR) {
                    return false;
                }
                self.changed.push(cell);
            }
            RuleChange::Move { to, block } => {
                // Las dos celdas ya pasaron las guardas, así que las dos escrituras suceden:
                // el movimiento es atómico.
                if !self.authority.set_block_from_simulation(cell, vx_core::AIR) {
                    return false;
                }
                if !self.authority.set_block_from_simulation(to, block) {
                    return false;
                }
                self.changed.push(cell);
                self.changed.push(to);
            }
        }
        true
    }
}

/// Arnés de los bancos de medida: la tabla de reglas de producción llega en la entrega 3
/// (gravedad), así que hasta entonces el motor es inerte y solo los tests lo encienden.
#[cfg(test)]
impl Simulation {
    /// Instala reglas en la cascada. Sustituye la tabla (y la cola) por una nueva.
    pub(super) fn install_rules(&mut self, rules: Vec<Box<dyn vx_core::sim::NeighborRule>>) {
        self.cascade = Cascade::new(rules);
    }

    /// Siembra entregas directamente en la cola de la cascada, con la profundidad dada.
    ///
    /// Sirve para montar el escenario de un tick de `Phase::Blocks` con el presupuesto lleno
    /// sin depender de que una edición los genere.
    pub(super) fn seed_updates(&mut self, cells: &[[i32; 3]], depth: u8) {
        for &cell in cells {
            self.cascade.seed(cell, depth);
        }
    }
}

impl TickWorld for Simulation {
    type Command = SimulationCommand;
    type Published = SimulationOutput;

    fn run_phase(&mut self, phase: Phase, tick: u64, commands: &[SimulationCommand]) {
        match phase {
            Phase::Inputs => {
                self.tick = tick;
                self.cascade.begin_tick(tick);
                for command in commands {
                    self.apply(command);
                }
                self.sync_degrade_from_water(tick);
            }
            Phase::Scheduled => {
                let degrade_now = self.degrade.now(tick);
                self.degrade
                    .check_loaded(&self.blocks, self.water.as_ref(), degrade_now);
                if let Some(water) = self.water.as_mut() {
                    water.run_scheduled(self.classic_rivers.then_some(&self.blocks.edits));
                }
                self.sync_degrade_from_water(tick);
                // F9 criterio 4: degradación local determinista de arcilla en contacto con agua.
                let degraded =
                    self.degrade
                        .tick(&mut self.blocks, self.water.as_ref(), degrade_now);
                if !degraded.is_empty() {
                    self.bodies.invalidate(&degraded);
                    self.farm.blocks_changed(&self.blocks, &degraded);
                    for &cell in &degraded {
                        self.cascade.seed(cell, 0);
                    }
                    self.refresh_degraded_water_sections(&degraded);
                }
                // F8-P6.2: crecimiento de los cultivos (eventos con hora).
                let now = self.farm.now(tick);
                self.farm.tick(&self.blocks, now);
            }
            Phase::Blocks => {
                // F8-P5.2: la cascada vive aquí, no en una fase nueva (`Phase::ALL` es
                // especificación y hay un test que fija `COUNT == 8`).
                let mut world = CascadeAuthority {
                    authority: &mut self.blocks,
                    memo: super::blocks::SectionMemo::default(),
                    changed: Vec::new(),
                };
                self.cascade_stats = self.cascade.tick(&mut world, tick);
                let changed = world.changed;
                #[cfg(test)]
                let changed = {
                    let mut changed = changed;
                    let changes = std::mem::take(&mut self.tick_blocks);
                    for change in changes {
                        changed.push(change.cell);
                        self.blocks.set(change.cell, change.after);
                    }
                    changed
                };
                // F8-P5.5 (H1): mismo aviso que Inputs. El agua ya corrió su `Scheduled`
                // en este tick, así que reacciona en el del tick siguiente (≤ 50 ms).
                if !changed.is_empty() {
                    self.bodies.invalidate(&changed);
                    // F8-P6.2: la regla de soporte de los cultivos ve también la cascada.
                    self.farm.blocks_changed(&self.blocks, &changed);
                    self.notify_block_water(&changed);
                    let degrade_now = self.degrade.now(tick);
                    self.degrade.blocks_changed(
                        &self.blocks,
                        self.water.as_ref(),
                        &changed,
                        degrade_now,
                    );
                    self.sync_degrade_from_water(tick);
                }
            }
            Phase::Entities => {
                self.wildlife.step(
                    &mut self.bodies,
                    &self.blocks,
                    self.water.as_ref(),
                    &self.farm,
                    tick,
                );
                if let Some(entities) = self.entities.as_mut() {
                    entities.run_entities(tick);
                }
            }
            // Random ticks, interacción y luz/clima todavía no tienen sistemas.
            _ => {}
        }
    }

    fn publish(&mut self, tick: u64) -> SimulationOutput {
        let capture = std::mem::take(&mut self.water_capture);
        let export = std::mem::take(&mut self.water_export);
        let water_save = if capture {
            self.water.as_mut().map(|water| water.capture(tick))
        } else if export {
            self.water.as_ref().map(|water| water.snapshot(tick))
        } else {
            None
        };
        SimulationOutput {
            wildlife_levels: self.wildlife.levels,
            bodies: self.bodies.snapshot(),
            behaviors: self.bodies.reports(),
            rabbits: self.bodies.rabbits(),
            blocks: self.blocks.publish(tick),
            block_updates: (self.cascade.queue_len(), {
                // `QueueStats.drained` es del **último** drenado; la cascada drena varias
                // veces por tick (una por salto de profundidad), así que se publica el
                // total del tick.
                let mut stats = self.cascade.queue_stats();
                stats.drained = self.cascade_stats.drained;
                stats
            }),
            cascade: self.cascade_stats,
            water_save,
            crops: self.farm.take_changes(),
            plant_batch: self.plant_batch.take(),
            degrade_dirty_cols: self.degrade.take_dirty_columns(),
            water: self.water.as_mut().map(|water| water.publish_water(tick)),
            entities: self.entities.as_ref().map(|entities| entities.report(tick)),
        }
    }
}

/// Coste de una fase del tick en el anillo de muestras: media y p95, en ms.
///
/// F8-P7: `TickMetrics` ya guardaba el desglose por fase; esto solo lo publica para que el log
/// `[sim]` lo imprima. Las fases que todavía no tienen sistemas salen a 0.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PhaseCost {
    /// Media de la fase en el anillo, en ms.
    pub mean_ms: f32,
    /// Percentil 95 de la fase en el anillo, en ms.
    pub p95_ms: f32,
}

/// A5 de F8-P7: coste del drenado sim→render medido en el hilo principal.
///
/// Cuenta solo las llamadas a `sim_update` que encontraron al menos un frame: el coste de
/// sincronización es el de esas llamadas, no el de los frames que no tenían nada. El reloj es de
/// pared y vive en el hilo principal (nunca dentro del tick).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrainStats {
    /// Llamadas que drenaron al menos un frame.
    pub calls: u64,
    /// Frames drenados en total.
    pub frames: u64,
    /// Nanosegundos acumulados de esas llamadas.
    pub ns: u64,
    /// Nanosegundos de la llamada más cara.
    pub max_ns: u64,
    /// Máximo de frames drenados en una sola llamada (más de uno = el principal se atrasó).
    pub max_frames: u32,
}

impl DrainStats {
    /// Media en microsegundos por llamada con trabajo (0 si no hubo ninguna).
    #[must_use]
    pub fn mean_us(&self) -> f32 {
        if self.calls == 0 {
            return 0.0;
        }
        self.ns as f32 / (self.calls as f32 * 1_000.0)
    }

    /// La llamada más cara, en milisegundos (0 si no hubo ninguna).
    #[must_use]
    pub fn max_ms(&self) -> f32 {
        self.max_ns as f32 / 1_000_000.0
    }
}

/// Resumen del reloj de simulación para el log `[sim]`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SimReport {
    /// Último tick publicado.
    pub tick: u64,
    /// Longitud pendiente y contadores del último tick publicado.
    pub block_updates: (usize, QueueStats),
    /// Percentiles del coste del tick completo, en ms.
    pub p50_ms: f32,
    pub p95_ms: f32,
    pub p99_ms: f32,
    pub max_ms: f32,
    /// Media y p95 de la fase programados (el paso de flujo), en ms.
    pub water_phase_ms: f32,
    pub water_phase_p95_ms: f32,
    /// Media y p95 de la fase publicación: es donde está el coste real del agua (copiar
    /// capas de 32 KiB y calcular el hash), no en el paso de flujo. Con entidades incluye
    /// también su informe y su checksum.
    pub publish_ms: f32,
    pub publish_p95_ms: f32,
    /// Media y p95 del coste **total** del agua: entradas + programados + publicación.
    pub water_total_ms: f32,
    pub water_total_p95_ms: f32,
    /// Retraso de arranque del tick en µs (p50, p95 y máximo): cuánto tarda el hilo en
    /// despertar después de su deadline. No afecta al desvío; afecta al `alpha`.
    pub delay_p50_us: u32,
    pub delay_p95_us: u32,
    pub delay_max_us: u32,
    /// Ticks que el marcapasos dio por perdidos (atrasados).
    pub late_ticks: u64,
    /// Re-anclajes del marcapasos.
    pub reanchors: u64,
    /// Ticks que se fusionaron en la salida: muestras que no se pudieron medir.
    pub merged_ticks: u64,
    /// Desvío del reloj en porcentaje (ticks · 50 ms frente al tiempo real).
    pub deviation_pct: f64,
    /// `alpha` de presentación derivado del último deadline publicado.
    pub alpha: f32,
    /// Muestras del anillo de métricas.
    pub samples: usize,
    /// Coste de cada una de las ocho fases (media y p95 del anillo), por [`Phase::index`].
    pub phases: [PhaseCost; Phase::COUNT],
    /// A5: coste del drenado sim→render en el hilo principal.
    pub drain: DrainStats,
    /// F8-P5.2: contadores del último tick de cascada.
    pub cascade: CascadeStats,
}

/// Resumen de las entidades sintéticas para el log `[entidades]`.
// P-74 (entidades sintéticas del arnés): queda viva para las pruebas de `stream/simulation`.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EntityStats {
    /// Último tick publicado.
    pub tick: u64,
    /// Entidades registradas.
    pub total: u32,
    /// Entidades en cada nivel (L0, L1, L2, L3).
    pub levels: [u32; 4],
    /// Actualizaciones medias por tick desde el arranque (`updates_total / (tick + 1)`).
    pub updates_per_tick: f32,
    /// Actualizaciones del último tick publicado.
    pub last_updates: u32,
    /// Cambios de nivel acumulados.
    pub transitions: u64,
    /// Media y p95 del coste de la fase `Entities`, en ms.
    pub phase_ms: f32,
    pub phase_p95_ms: f32,
    /// Checksum del estado de las entidades.
    pub checksum: u64,
    /// Veces que se mandó el ancla del jugador al hilo (una por cambio de columna).
    pub player_anchor_updates: u64,
    /// Nanosegundos por actualización: ns acumulados de la fase `Entities` divididos por las
    /// actualizaciones acumuladas. Es la cifra que compara con la tabla de «5 000 activas»
    /// (12,4 ns en el escritorio). Un frame fusionado aporta todas sus actualizaciones pero
    /// solo el coste de la última, así que la cifra queda algo pesimista; se declara.
    pub ns_per_update: f32,
}

/// Fases que cuestan trabajo del agua: entradas (comandos del streamer), programados (el
/// paso de flujo) y publicación (copias de capa + hash). Es el «coste real del agua» que
/// pide el ajuste E1: mirar solo `Scheduled` ocultaba lo que de verdad cuesta.
const WATER_PHASES: [Phase; 3] = [Phase::Inputs, Phase::Scheduled, Phase::Publish];

/// ¿Hay que dejar de drenar por el tope de ticks de `--sim-ticks`?
///
/// Decisión pura para poder probarla sin hilos. `frames` es cuántos frames se han drenado ya:
/// **sin ninguno no hay tope que aplicar**, porque `last_tick` vale 0 antes del primer frame y
/// cortar ahí se saltaría el tick 0.
fn tick_limit_reached(limit: Option<u64>, frames: u64, last_tick: u64) -> bool {
    match limit {
        Some(limit) => frames > 0 && last_tick + 1 >= limit,
        None => false,
    }
}

/// El lado del hilo principal: el runner, las métricas y lo último publicado.
pub(super) struct SimHost {
    pub(super) wildlife: super::wildlife::Host,
    pub(super) behavior: super::behavior::BehaviorHost,
    pub(super) bodies: Vec<(u64, Body)>,
    pub(super) rabbits: super::rabbits::RabbitView,
    runner: SimRunner<Simulation>,
    /// Métricas de los ticks publicados (anillo de capacidad fija).
    metrics: TickMetrics,
    /// `deadline_us` del último tick publicado: referencia de `alpha`.
    last_deadline_us: u64,
    /// Microsegundos de pared al empezar el último tick publicado (desvío del reloj).
    last_elapsed_us: u64,
    /// Último tick publicado.
    last_tick: u64,
    /// Frames drenados desde el arranque. Distingue «aún no hay ninguno» (`last_tick` vale 0)
    /// de «ya se drenó el tick 0», que es lo que necesita el tope de `--sim-ticks`.
    frames: u64,
    /// Contadores del último tick de cascada publicado.
    cascade: CascadeStats,
    block_updates: (usize, QueueStats),
    /// ¿Se creó el mundo de entidades? Solo entonces se mandan las anclas.
    entities_enabled: bool,
    /// F8-P5.2/D7: ¿está activa la regla de producción `Gravity` (`--sim-blocks`)?
    sim_blocks_enabled: bool,
    /// Último informe de entidades publicado.
    #[allow(dead_code)]
    entities: Option<EntityReport>,
    /// Comandos de ancla del jugador enviados (solo cuando cambia su columna).
    player_anchor_updates: u64,
    /// Suma de nanosegundos de la fase `Entities` y de actualizaciones acumuladas: el
    /// denominador correcto para el ns/actualización de `[entidades]` (F8-P7).
    entity_work: (u64, u64),
    /// A5: coste del drenado sim→render, medido en `sim_update` (hilo principal).
    drain: DrainStats,
}

impl SimHost {
    /// Lanza el hilo de simulación con un mundo vacío.
    fn spawn() -> Result<Self, String> {
        let runner = SimRunner::spawn(Simulation::new())
            .map_err(|error| format!("no se pudo lanzar el hilo de simulación: {error}"))?;
        Ok(Self {
            runner,
            wildlife: Default::default(),
            bodies: Vec::new(),
            behavior: Default::default(),
            rabbits: Default::default(),
            metrics: TickMetrics::new(),
            last_deadline_us: 0,
            last_elapsed_us: 0,
            last_tick: 0,
            frames: 0,
            cascade: CascadeStats::default(),
            block_updates: (0, QueueStats::default()),
            entities_enabled: false,
            sim_blocks_enabled: false,
            entities: None,
            player_anchor_updates: 0,
            entity_work: (0, 0),
            drain: DrainStats::default(),
        })
    }

    /// Manda un comando al hilo (se aplica en el `Inputs` del siguiente tick).
    pub(super) fn send(&mut self, command: SimulationCommand) -> bool {
        self.runner.send(command)
    }

    /// F8-P4.4: último tick publicado por el hilo `vx-sim` (0 antes del primero).
    ///
    /// Es el reloj de juego que usa el guardado para el `last_tick` de las columnas (D-8).
    pub(super) fn last_tick(&self) -> u64 {
        self.last_tick
    }

    pub(super) fn alpha(&self) -> f32 {
        self.runner.alpha(self.last_deadline_us).unwrap_or(0.0)
    }

    /// Anota las métricas de un frame y devuelve su payload para repartirlo.
    fn record(&mut self, frame: vx_core::sim::SimFrame<SimulationOutput>) -> SimulationOutput {
        self.metrics.record(TickSample {
            total_ns: frame.tick_ns,
            phase_ns: frame.phase_ns,
            // Retraso del despertar del hilo: lo que tardó el tick en empezar respecto a su
            // deadline. No afecta al desvío, pero sí a un alpha calculado desde el deadline
            // (F8-P3, ajuste E2).
            delay_us: frame.elapsed_us.saturating_sub(frame.deadline_us),
        });
        self.metrics.record_lost(u64::from(frame.ticks_merged));
        self.metrics
            .set_counters(frame.tick + 1, frame.late_ticks, frame.reanchors);
        self.last_deadline_us = frame.deadline_us;
        self.last_elapsed_us = frame.elapsed_us;
        self.last_tick = frame.tick;
        self.frames = self.frames.saturating_add(1);
        let mut payload = frame.payload;
        if let Some(sample) = &mut self.wildlife.sample {
            sample.record(&payload, frame.tick_ns, frame.ticks_merged);
        }
        self.bodies = payload.bodies;
        self.behavior.reports = payload.behaviors;
        self.wildlife.levels = payload.wildlife_levels;
        self.rabbits.receive(payload.rabbits);
        self.block_updates = payload.block_updates;
        // El informe publica el **total acumulado de la sesión** (el payload trae el tick), así
        // que la línea `[sim] cascada:` no vuelve a 0 en cuanto la cascada se asienta.
        self.cascade.accumulate(payload.cascade);
        if let Some(entities) = payload.entities {
            // F8-P7: ns por actualización con el mismo denominador que el numerador. Un frame
            // fusionado aporta todas sus actualizaciones y el coste de la última: pesimista.
            self.entity_work.0 = self
                .entity_work
                .0
                .saturating_add(frame.phase_ns[Phase::Entities.index()]);
            self.entity_work.1 = self
                .entity_work
                .1
                .saturating_add(u64::from(entities.updates));
            self.entities = Some(entities);
        }
        SimulationOutput {
            wildlife_levels: payload.wildlife_levels,
            bodies: Vec::new(),
            rabbits: Vec::new(),
            behaviors: Vec::new(),
            blocks: payload.blocks,
            block_updates: payload.block_updates,
            cascade: payload.cascade,
            water: payload.water.take(),
            entities: None,
            water_save: payload.water_save.take(),
            crops: std::mem::take(&mut payload.crops),
            plant_batch: payload.plant_batch,
            degrade_dirty_cols: std::mem::take(&mut payload.degrade_dirty_cols),
        }
    }

    /// Anota una llamada a `sim_update` que drenó trabajo (A5 de F8-P7).
    fn record_drain(&mut self, elapsed: std::time::Duration, frames: u32) {
        let ns = elapsed.as_nanos().min(u128::from(u64::MAX)) as u64;
        self.drain.calls += 1;
        self.drain.frames = self.drain.frames.saturating_add(u64::from(frames));
        self.drain.ns = self.drain.ns.saturating_add(ns);
        self.drain.max_ns = self.drain.max_ns.max(ns);
        self.drain.max_frames = self.drain.max_frames.max(frames);
    }
}

/// Posición del ancla de la cámara en punto fijo: el **centro** de su columna.
///
/// El ancla del jugador solo se mueve cuando la cámara cambia de columna, así que su
/// posición es una función de la columna (determinista y reproducible), no de la cámara.
/// El error de nivel que eso introduce es de hasta 16·√2 ≈ 23 bloques; está declarado.
fn column_center_fixed(col: Coord2) -> [i32; 3] {
    let half = (vx_core::SEC as i32 / 2) * FIXED_ONE;
    [
        fixed_of_column(col[0]).saturating_add(half),
        0,
        fixed_of_column(col[1]).saturating_add(half),
    ]
}

impl Streamer {
    /// F8-P4.4: lanza el hilo `vx-sim` para que exista el reloj de juego aunque no haya
    /// agua ni entidades.
    ///
    /// Con `--save-dir` el `last_tick` de las columnas tiene que salir del reloj de
    /// simulación (D-8), no de un contador de pared en el hilo principal. El hilo vacío
    /// cuesta lo mismo que el de F8-P2 sin agua (≈0,001 ms por tick, dormido el resto).
    pub fn enable_game_clock(&mut self) -> Result<(), String> {
        self.ensure_sim().map(|_| ())
    }

    /// Asegura que el hilo de simulación existe y devuelve su lado del hilo principal.
    pub(super) fn ensure_sim(&mut self) -> Result<&mut SimHost, String> {
        if self.sim.is_none() {
            self.sim = Some(SimHost::spawn()?);
            // F8-P6.2: el reloj absoluto de los cultivos parte del de la partida guardada.
            if let Some(epoch) = self.save_epoch() {
                self.crops_set_origin(epoch);
            }
            self.blocks.sent.clear();
            self.send_block_command(super::blocks::BlockCommand::Bootstrap {
                edits: self.edits.clone(),
                world: self.blocks.world,
            });
            let mut coords: Vec<_> = self.loaded.keys().copied().collect();
            coords.sort_unstable();
            for coord in coords {
                self.send_block_load(coord);
            }
        }
        match self.sim.as_mut() {
            Some(host) => Ok(host),
            None => Err(String::from("hilo de simulación no disponible")),
        }
    }

    /// Activa las entidades sintéticas: `count` entidades en el hilo de simulación.
    ///
    /// Sin dibujo ni terreno: es simulación pura (ver `vx_core::sim::synthetic`). Con
    /// `count == 0` no se hace nada y no se lanza el hilo. Las anclas que ya existan se
    /// mandan ahora; las siguientes viajan al registrarse y, la del jugador, cuando la
    /// cámara cambia de columna.
    #[cfg(test)]
    pub fn enable_entities(&mut self, count: u32, seed: u64) -> Result<(), String> {
        if count == 0 {
            return Ok(());
        }
        if self.sim.as_ref().is_some_and(|host| host.entities_enabled) {
            return Ok(());
        }
        let anchors: Vec<Anchor> = self.anchors.values().map(|anchor| anchor.anchor).collect();
        let player =
            (self.center_col != [i32::MIN, i32::MIN]).then(|| self.player_anchor(self.center_col));
        let host = self.ensure_sim()?;
        host.entities_enabled = true;
        host.send(SimulationCommand::SpawnEntities {
            seed,
            count,
            layout: SpawnLayout::Scattered,
        });
        for anchor in anchors {
            host.send(SimulationCommand::UpsertAnchor(anchor));
        }
        if let Some(player) = player {
            host.player_anchor_updates += 1;
            host.send(SimulationCommand::UpsertAnchor(player));
        }
        Ok(())
    }

    /// ¿Hay entidades sintéticas en la simulación?
    pub fn entities_enabled(&self) -> bool {
        self.sim.as_ref().is_some_and(|host| host.entities_enabled)
    }

    /// F8-P5.2/D7: activa los **bloques reactivos** (`--sim-blocks`): arena y grava caen dentro
    /// de `Phase::Blocks` con el motor de cascada de P5.2.
    ///
    /// Apagado por defecto: sin esta llamada la tabla de reglas está vacía, el motor es inerte
    /// y las mallas subidas son byte a byte las de siempre. Lanza el hilo `vx-sim` si no existía.
    pub fn enable_sim_blocks(&mut self) -> Result<(), String> {
        if self.sim_blocks_enabled() {
            return Ok(());
        }
        let host = self.ensure_sim()?;
        host.sim_blocks_enabled = true;
        host.send(SimulationCommand::EnableSimBlocks);
        Ok(())
    }

    /// ¿Están activos los bloques reactivos (`--sim-blocks`)?
    pub fn sim_blocks_enabled(&self) -> bool {
        self.sim
            .as_ref()
            .is_some_and(|host| host.sim_blocks_enabled)
    }

    /// ¿Existe el hilo de simulación? (agua, entidades, guardado o ediciones)
    #[cfg(test)]
    pub fn sim_enabled(&self) -> bool {
        self.sim.is_some()
    }

    /// Cuántas veces se ha mandado el ancla del jugador al hilo: una por cambio de columna
    /// de la cámara, nunca una por frame.
    #[cfg(test)]
    pub fn player_anchor_updates(&self) -> u64 {
        self.sim
            .as_ref()
            .map_or(0, |host| host.player_anchor_updates)
    }

    /// El ancla del jugador para la columna dada: centro de la columna, radio de la cámara.
    fn player_anchor(&self, col: Coord2) -> Anchor {
        Anchor::new(
            PLAYER_ANCHOR_ID,
            AnchorKind::Player,
            column_center_fixed(col),
            u32::try_from(self.radius).unwrap_or(0),
        )
    }

    /// La cámara cambió de columna: se manda la nueva posición del ancla del jugador (solo
    /// si hay entidades que la usen).
    pub(super) fn sim_player_moved(&mut self, col: Coord2) {
        if !self.entities_enabled() {
            return;
        }
        let player = self.player_anchor(col);
        if let Some(host) = self.sim.as_mut() {
            host.player_anchor_updates += 1;
            host.send(SimulationCommand::UpsertAnchor(player));
        }
    }

    /// Manda un ancla de máquina al hilo (alta o movimiento) si hay entidades.
    #[allow(dead_code)]
    pub(super) fn sim_anchor_upsert(&mut self, anchor: Anchor) {
        if let Some(host) = self.sim.as_mut().filter(|host| host.entities_enabled) {
            host.send(SimulationCommand::UpsertAnchor(anchor));
        }
    }

    /// Manda al hilo que quite un ancla de máquina si hay entidades.
    #[allow(dead_code)]
    pub(super) fn sim_anchor_removed(&mut self, id: u64) {
        if let Some(host) = self.sim.as_mut().filter(|host| host.entities_enabled) {
            host.send(SimulationCommand::RemoveAnchor(id));
        }
    }

    /// Manda un comando del agua al hilo de simulación. Devuelve false si no hay hilo.
    pub(super) fn sim_send_water(&mut self, command: SimCommand) -> bool {
        match self.sim.as_mut() {
            Some(host) => host.send(SimulationCommand::Water(command)),
            None => false,
        }
    }

    /// Recoge lo publicado por el hilo de simulación: métricas, informe de entidades y la
    /// parte del agua (que se aplica en el espejo del streamer).
    ///
    /// La salida es acotada: si este frame no drenó a tiempo, el hilo fusionó frames y lo que
    /// llega puede representar varios ticks (ver `Coalesce` de [`SimulationFrame`]).
    pub(super) fn sim_update(&mut self) {
        // A5 de F8-P7: el coste de sincronización sim→render se mide aquí, en el hilo principal
        // y con el reloj de pared; nunca dentro del tick.
        let started = std::time::Instant::now();
        let mut frames = 0u32;
        loop {
            // F8-P7: el tope se comprueba **antes** de drenar. `sim_update` se llama dos veces
            // por `Streamer::update` y otra vez en los frames siguientes; con frames en cola,
            // comprobarlo al final dejaba pasar uno más y la corrida se pasaba de N.
            let reached = self.sim.as_ref().is_some_and(|host| {
                tick_limit_reached(self.tick_limit, host.frames, host.last_tick)
            });
            if reached {
                break;
            }
            let payload = {
                let Some(host) = self.sim.as_mut() else {
                    break;
                };
                let Some(frame) = host.runner.try_next() else {
                    break;
                };
                host.record(frame)
            };
            frames = frames.saturating_add(1);
            self.apply_block_delta(payload.blocks);
            self.crops_apply_published(payload.crops);
            self.degrade_apply_dirty_columns(payload.degrade_dirty_cols);
            let captured = payload.water_save.as_ref().is_some_and(|snapshot| {
                payload
                    .water
                    .as_ref()
                    .is_none_or(|water| water.tick <= snapshot.tick)
            });
            if let Some(snapshot) = payload.water_save {
                self.save_accept_water(snapshot);
            }
            if let Some(water) = payload.water {
                if !captured {
                    self.save_mark_water_dirty(&water);
                }
                self.water_apply_published(water);
            }
        }
        if frames > 0 {
            if let Some(host) = self.sim.as_mut() {
                host.record_drain(started.elapsed(), frames);
            }
        }
    }

    /// Resumen del reloj de simulación para el log `[sim]` (None si no hay hilo o aún no
    /// hay ticks publicados).
    pub fn sim_report(&self) -> Option<SimReport> {
        let host = self.sim.as_ref()?;
        if host.metrics.is_empty() {
            return None;
        }
        let metrics = &host.metrics;
        // Desvío: compara los ticks ejecutados (tick + 1) con el tiempo de pared medido al
        // **empezar** el último tick (`elapsed_us` del frame), que llega algo después de su
        // deadline (el retraso de despertar, ~0,3 ms con `thread::sleep`; ver
        // `delay_*_us`). Si el marcapasos
        // re-ancló, el tiempo real va por delante y el desvío sale negativo: son ticks
        // perdidos por atrasos.
        let deviation = clock_deviation(host.last_tick + 1, host.last_elapsed_us) * 100.0;
        Some(SimReport {
            tick: host.last_tick,
            block_updates: host.block_updates,
            p50_ms: metrics.percentile_ms(0.50),
            p95_ms: metrics.percentile_ms(0.95),
            p99_ms: metrics.percentile_ms(0.99),
            max_ms: metrics.max_ms(),
            water_phase_ms: metrics.phase_mean_ms(Phase::Scheduled),
            water_phase_p95_ms: metrics.phase_percentile_ms(Phase::Scheduled, 0.95),
            publish_ms: metrics.phase_mean_ms(Phase::Publish),
            publish_p95_ms: metrics.phase_percentile_ms(Phase::Publish, 0.95),
            water_total_ms: metrics.phases_mean_ms(&WATER_PHASES),
            water_total_p95_ms: metrics.phases_percentile_ms(&WATER_PHASES, 0.95),
            delay_p50_us: metrics.delay_percentile_us(0.50),
            delay_p95_us: metrics.delay_percentile_us(0.95),
            delay_max_us: metrics.delay_max_us(),
            late_ticks: metrics.late_ticks(),
            reanchors: metrics.reanchors(),
            merged_ticks: metrics.lost_ticks(),
            deviation_pct: deviation,
            // `alpha` sale del deadline del último tick publicado y del mismo reloj que el
            // marcapasos: no hay un acumulador de presentación aparte que se desvíe.
            alpha: host.alpha(),
            samples: metrics.len(),
            // F8-P7: las ocho fases de Phase::ALL, en su orden, con la media y el p95 del anillo.
            phases: std::array::from_fn(|index| PhaseCost {
                mean_ms: metrics.phase_mean_ms(Phase::ALL[index]),
                p95_ms: metrics.phase_percentile_ms(Phase::ALL[index], 0.95),
            }),
            drain: host.drain,
            cascade: host.cascade,
        })
    }

    /// Resumen de las entidades sintéticas para el log `[entidades]` (None si no hay
    /// entidades o aún no se ha publicado nada).
    #[allow(dead_code)]
    pub fn entity_stats(&self) -> Option<EntityStats> {
        let host = self.sim.as_ref()?;
        let report = host.entities?;
        if host.metrics.is_empty() {
            return None;
        }
        Some(EntityStats {
            tick: report.tick,
            total: report.total,
            levels: report.levels,
            updates_per_tick: report.updates_total as f32 / (report.tick + 1) as f32,
            last_updates: report.updates,
            transitions: report.transitions,
            phase_ms: host.metrics.phase_mean_ms(Phase::Entities),
            phase_p95_ms: host.metrics.phase_percentile_ms(Phase::Entities, 0.95),
            checksum: report.checksum,
            player_anchor_updates: host.player_anchor_updates,
            ns_per_update: if host.entity_work.1 == 0 {
                0.0
            } else {
                host.entity_work.0 as f32 / host.entity_work.1 as f32
            },
        })
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod water_tests;

#[cfg(test)]
mod incremental_tests;

#[cfg(test)]
mod p55_tests;

#[cfg(test)]
mod farm_tests;

#[cfg(test)]
#[test]
fn harvester_replants_and_two_tools_cannot_claim_the_same_crop() {
    use super::blocks::BlockCommand;
    use std::sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    };
    use vx_core::sim::{plants::Species, tick};
    let mut sim = Simulation::new();
    let cell = [3, 65, 3];
    let field =
        vx_core::Section::from_fn(|_, y, _| if y == 0 { vx_core::DIRT } else { vx_core::AIR });
    tick(
        &mut sim,
        0,
        &[
            SimulationCommand::Blocks(BlockCommand::Load {
                coord: [0, 2, 0],
                base: Arc::new(field),
                generated: None,
                player: None,
            }),
            SimulationCommand::Plant {
                cell,
                species: Species::Wheat,
            },
        ],
    );
    let first = Arc::new(AtomicU8::new(0));
    let second = Arc::new(AtomicU8::new(0));
    tick(&mut sim, 1, &[SimulationCommand::Reap(cell, first.clone())]);
    assert_eq!(first.load(Ordering::Acquire), 2);
    for i in 2..=12000 {
        tick(&mut sim, i, &[]);
    }
    assert!(sim.farm.field().get(cell).is_some_and(|c| c.is_mature()));
    tick(
        &mut sim,
        12001,
        &[
            SimulationCommand::Reap(cell, first.clone()),
            SimulationCommand::Reap(cell, second.clone()),
        ],
    );
    assert_eq!(first.load(Ordering::Acquire), 1);
    assert_eq!(second.load(Ordering::Acquire), 2);
    assert_eq!(sim.farm.field().get(cell).unwrap().stage(), 0);
}

#[cfg(test)]
mod degrade_tests;

#[cfg(test)]
mod body_tests;
#[cfg(test)]
mod navigation_tests;
