//! Mundo de simulación del agua (F8-P2): el hilo dedicado posee el [`WaterSim`].
//!
//! Antes de F8-P2 el agua se avanzaba en el hilo principal con un acumulador `f32` del
//! tiempo de pared de cada frame (`stream/water.rs`). Eso hacía que dos corridas no
//! avanzaran igual. Ahora el mundo vive en el hilo `vx-sim` y avanza exactamente un tick de
//! 20 Hz por tick del reloj; el hilo principal solo manda comandos y lee lo publicado.
//!
//! Contrato del mundo:
//!
//! * **Entradas** ([`SimCommand`]): secciones cargadas (con su `Arc<Section>`, barato),
//!   descargadas y fuentes vertidas. Se aplican en la fase de entradas del tick, en orden
//!   de llegada.
//! * **Avisos de cambio de bloques (F8-P5.5)**: un cambio de bloque llega como
//!   `TerrainSection` (terreno nuevo, sin despertar bordes de carga) seguido de un
//!   `TerrainChanged` por celda. La capa de la sección se republica igual (el contrato D-1
//!   de `blocks/tests.rs` lo fija); el hilo principal no re-malla si llega idéntica (H2/B5). Si el cambio nace en `Phase::Inputs` (edición del jugador), el agua lo ve
//!   antes de `Phase::Scheduled` del **mismo** tick. Si nace en `Phase::Blocks` (cascada,
//!   reglas como `Gravity`), el aviso se aplica al final de `Phase::Blocks` y el agua
//!   reacciona en el `Phase::Scheduled` del **tick siguiente** (≤ 50 ms a 20 Hz), porque en
//!   `Phase::ALL` los fluidos van antes que los bloques. Cambiar ese orden sería un cambio
//!   de especificación (ADR); se acepta el tick de retraso (≤ 50 ms a 20 Hz).
//! * **Fase programados**: si hay frente activo, un `advance(1)` (la misma semántica que el
//!   camino de F9: con el agua dormida no se avanza). `WaterSim` lleva su propio resto de
//!   reloj según su `FluidProps`, así que `advance(1)` por tick de reloj es idéntico a
//!   `advance(n)` sobre `n` ticks mientras el frente esté activo.
//! * **Fase publicación**: número de tick, hash del agua, si está activa, pasos
//!   acumulados y una copia de la capa de cada sección sucia (`None` si desapareció). Si
//!   el hilo principal no drena, las publicaciones se fusionan (impl de `Coalesce`) para
//!   que la salida esté acotada.
//!
//! Determinismo: el terreno se consulta con un `HashMap` **solo por búsqueda** (nunca se
//! itera), el frente activo de `WaterSim` ya se ordena por `(y, z, x)` y la publicación
//! sale de un `BTreeSet`. Mismo guion de comandos ⇒ mismo hash (ver los tests).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use vx_core::fasthash::FastMap as HashMap;
use vx_core::save::WaterSection;

use vx_core::sim::{Coalesce, Phase, TickWorld};
use vx_core::water::{WaterSim, WaterTerrain, FRAME_STEP_CAP};
use vx_core::{BlockId, Section, STONE};
use vx_jobs::Coord3;

/// Terreno visto por la simulación: secciones cargadas; lo no cargado es sólido.
///
/// Es una vista de solo lectura y **solo se consulta por clave**: su orden de iteración no
/// influye en nada (AGENTS §9).
#[derive(Clone, Copy)]
pub(super) struct SectionTerrain<'a> {
    pub(super) sections: &'a HashMap<Coord3, Arc<Section>>,
}

impl WaterTerrain for SectionTerrain<'_> {
    fn block(&self, x: i32, y: i32, z: i32) -> BlockId {
        let key = [x.div_euclid(32), y.div_euclid(32), z.div_euclid(32)];
        match self.sections.get(&key) {
            Some(section) => section.get(
                x.rem_euclid(32) as usize,
                y.rem_euclid(32) as usize,
                z.rem_euclid(32) as usize,
            ),
            // Lo no cargado cuenta como STONE: el agua no se escapa del mundo.
            None => STONE,
        }
    }
}

/// Comando del hilo principal al de simulación.
pub(super) enum SimCommand {
    /// El modo persistente deja congelado el frente de las columnas descargadas al avanzar
    /// (lo manda el camino de guardado, `--save-dir`). No influye en el despertar del borde
    /// al cargar: eso depende solo del terreno (F8-P5.5, H3).
    Persistent,
    TerrainChanged([i32; 3]),
    Import(Coord3, WaterSection),
    RestoreClock(u32),
    /// La sección entró (o se actualizó): el terreno de la simulación la ve desde el
    /// siguiente tick.
    SectionLoaded(Coord3, Arc<Section>),
    /// F8-P5.5 (H2): sustituye el terreno de una sección **ya cargada** tras un cambio de
    /// bloques, sin despertar los bordes de carga ni reclamar la sección como propia.
    ///
    /// Es el comando ligero del aviso al agua. A diferencia de [`SimCommand::SectionLoaded`]
    /// no llama a `wake_boundary`: con `SectionLoaded` cada edición en una sección seca junto a
    /// agua asentada reactivaba su borde y tiraba la dormancia. La capa **sí** se republica
    /// (`pending_layers`): los tests D-1 (`blocks/tests.rs`, `save/d1_tests.rs`) fijan que el
    /// agua ve cada cambio de `Phase::Blocks` en la publicación del tick. El coste de re-malla
    /// lo evita el hilo principal: `water_apply_published` no re-malla una sección con malla
    /// si la capa publicada es idéntica a la de su espejo (criterio B5).
    TerrainSection(Coord3, Arc<Section>),
    /// La sección se descargó: deja de verse (pasa a contar como STONE).
    SectionUnloaded(Coord3),
    /// Vertir una fuente (cubo de agua) en la celda de mundo.
    PourSource([i32; 3]),
}

/// Captura atómica de vx-sim: capa, frente y reloj pertenecen al mismo tick.
#[derive(Clone, Debug)]
pub(super) struct WaterSnapshot {
    pub sections: BTreeMap<Coord3, WaterSection>,
    pub owned: BTreeSet<Coord3>,
    pub remainder: u32,
    pub tick: u64,
}

/// Capa publicada de una sección que cambió en el tick.
pub(super) struct DirtyLayer {
    pub(super) coord: Coord3,
    /// Copia de la capa publicada, o `None` si la sección se quedó sin capa.
    pub(super) cells: Option<Arc<[u8]>>,
}

/// Lo que el mundo publica al hilo principal al final de cada tick.
#[derive(Default)]
pub(super) struct PublishedWater {
    pub(super) tick: u64,
    /// Hash FNV-1a de las capas materializadas (el mismo de `WaterSim::hash`).
    pub(super) hash: u64,
    /// ¿Queda frente activo? Con false el paso de flujo cuesta 0 ms y el hash no se
    /// recalcula (solo cambia cuando cambia una capa) hasta que algo despierte el agua.
    pub(super) active: bool,
    /// Pasos de flujo ejecutados desde el arranque.
    pub(super) steps: u64,
    /// Secciones sucias de este tick (en orden estable) con su capa copiada.
    pub(super) dirty: Vec<DirtyLayer>,
}

/// Fusión de dos publicaciones cuando la cola de salida está llena (F8-P2).
///
/// Gana el **más nuevo** en tick, hash, activo y pasos (son el estado actual del agua). Las
/// capas sucias se unen por coordenada en un `BTreeMap` (orden estable) y se queda la
/// copia más nueva de cada sección; si una capa desapareció, el `None` nuevo pisa al
/// `Some` viejo. Así, drenar tras un atasco deja el mismo espejo que drenar cada tick.
impl Coalesce for PublishedWater {
    fn coalesce(older: &mut Self, newer: Self) {
        let mut layers: BTreeMap<Coord3, Option<Arc<[u8]>>> = older
            .dirty
            .drain(..)
            .map(|layer| (layer.coord, layer.cells))
            .collect();
        for layer in newer.dirty {
            layers.insert(layer.coord, layer.cells);
        }
        older.tick = newer.tick;
        older.hash = newer.hash;
        older.active = newer.active;
        older.steps = newer.steps;
        older.dirty = layers
            .into_iter()
            .map(|(coord, cells)| DirtyLayer { coord, cells })
            .collect();
    }
}

/// El mundo que posee el hilo de simulación.
pub(super) struct SimWorld {
    sim: WaterSim,
    /// Hash de las capas, cacheado: solo se recalcula en los ticks que cambió alguna capa.
    hash: u64,
    terrain: HashMap<Coord3, Arc<Section>>,
    /// Secciones cuyo terreno se acaba de cargar: su capa (si existe) tiene que llegar al
    /// hilo principal aunque no cambie, porque la malla de agua la necesita.
    pending_layers: BTreeSet<Coord3>,
    /// Pasos de flujo acumulados (para el log y las pruebas).
    steps: u64,
    frozen: bool,
    /// Modo persistente (`--save-dir`): al avanzar, el frente de las columnas descargadas
    /// queda congelado en vez de evaluarse. **No** decide si se despierta el borde al
    /// cargar: eso depende solo de que la sección ya esté en `terrain` (F8-P5.5, H3).
    persistent: bool,
    owned: BTreeSet<Coord3>,
    pending_save: BTreeMap<Coord3, WaterSection>,
    capture_tick: Option<u64>,
}

impl SimWorld {
    /// Mundo vacío: sin terreno, sin agua y sin frente activo.
    pub(super) fn new() -> Self {
        // Tope de 4 096 celdas por paso: un despertar masivo (cascada, derrumbe) se reparte en
        // varios pasos en vez de caer entero en un solo tick. Es determinista, pero en un
        // despertar masivo puede converger a otro reposo que con el tope de 32 768 (la regla
        // «dos fuentes laterales crean fuente» depende del orden en que avanza el frente).
        let sim = WaterSim::with_cap(FRAME_STEP_CAP);
        let hash = sim.hash();
        Self {
            sim,
            hash,
            terrain: HashMap::default(),
            pending_layers: BTreeSet::new(),
            steps: 0,
            frozen: false,
            persistent: false,
            owned: BTreeSet::new(),
            pending_save: BTreeMap::new(),
            capture_tick: None,
        }
    }

    /// Aplica un comando de entrada. Solo se llama desde la fase de entradas, en orden.
    ///
    /// F8-P3 (cierre): también lo llama el mundo compuesto de `stream/simulation.rs`, que
    /// reenvía aquí los comandos del agua.
    pub(super) fn apply(&mut self, command: &SimCommand) {
        match command {
            SimCommand::Persistent => {
                self.persistent = true;
            }
            SimCommand::TerrainChanged(cell) => {
                self.sim.terrain_changed(
                    &SectionTerrain {
                        sections: &self.terrain,
                    },
                    cell[0],
                    cell[1],
                    cell[2],
                );
            }
            SimCommand::RestoreClock(remainder) => {
                if let Err(error) = self.sim.set_tick_remainder(*remainder) {
                    eprintln!("[water] {error}");
                }
            }
            SimCommand::Import(coord, section) => {
                self.owned.insert(*coord);
                if let Err(error) = self.sim.import_section(*coord, section) {
                    eprintln!("[water] {error}");
                }
                self.pending_layers.insert(*coord);
            }
            SimCommand::SectionLoaded(coord, section) => {
                self.owned.insert(*coord);
                self.terrain.insert(*coord, Arc::clone(section));
                // La capa que ya existiera en esa sección tiene que republicarse: el
                // espejo del hilo principal no la tiene (se descargó).
                self.pending_layers.insert(*coord);
                // F8-P5.5 (H3): un vecino que llega **seco** (sin capa materializada) y tiene
                // una capa húmeda al lado reactiva su borde. La decisión se toma por el estado
                // del simulador y no por un aviso de la sesión de importación: así vale igual
                // en la primera visita que en cualquier recarga. El aviso antiguo se sembraba
                // solo en la primera importación y no se retiraba nunca, de modo que al volver
                // a una sección el borde ya no despertaba; además crecía con cada visita.
                //
                // Se consulta la capa propia, no la del vecino: si la sección ya tiene agua, su
                // borde ya está simulado y volver a despertarlo en cada carga tiraría la
                // dormancia (que es lo que mantiene el tick barato cuando no hay trabajo).
                if self.sim.layer(*coord).is_none() {
                    self.wake_boundary(*coord);
                }
            }
            SimCommand::TerrainSection(coord, section) => {
                // H2: terreno nuevo y capa republicada, pero sin `wake_boundary` (no es una
                // carga). El retraso del aviso depende de la fase en que nació el cambio; ver
                // `Simulation::notify_block_water`.
                //
                // Red de seguridad: si la sección todavía no estaba cargada en el agua, esto
                // no es una actualización sino una carga y se trata como tal (su capa tiene
                // que llegar al espejo y su borde puede tener que despertar).
                if self.terrain.contains_key(coord) {
                    self.terrain.insert(*coord, Arc::clone(section));
                    self.pending_layers.insert(*coord);
                } else {
                    self.apply(&SimCommand::SectionLoaded(*coord, Arc::clone(section)));
                }
            }
            SimCommand::SectionUnloaded(coord) => {
                self.terrain.remove(coord);
            }
            SimCommand::PourSource(cell) => {
                let terrain = SectionTerrain {
                    sections: &self.terrain,
                };
                self.sim.place_source(&terrain, cell[0], cell[1], cell[2]);
            }
        }
    }

    /// Un vecino que llega sin agua guardada reactiva el borde alterado que lo lee.
    /// No se despiertan océanos generados: solo se consultan capas materializadas.
    fn wake_boundary(&mut self, coord: Coord3) {
        let mut wake = Vec::new();
        let terrain = SectionTerrain {
            sections: &self.terrain,
        };
        for axis in 0..3 {
            for side in [-1, 1] {
                let mut neighbor = coord;
                neighbor[axis] += side;
                if !self.terrain.contains_key(&neighbor) {
                    continue;
                }
                let Some(layer) = self.sim.layer(neighbor) else {
                    continue;
                };
                for (index, &byte) in layer.iter().enumerate() {
                    let local = [
                        (index & 31) as i32,
                        (index >> 10) as i32,
                        ((index >> 5) & 31) as i32,
                    ];
                    if byte == 0 || local[axis] != if side < 0 { 31 } else { 0 } {
                        continue;
                    }
                    let mut cell: [i32; 3] = std::array::from_fn(|i| neighbor[i] * 32 + local[i]);
                    cell[axis] -= side;
                    if !vx_core::boxels::is_solid(terrain.block(cell[0], cell[1], cell[2])) {
                        wake.push(cell);
                    }
                }
            }
        }
        for cell in wake {
            self.sim.touch(cell[0], cell[1], cell[2]);
        }
    }

    pub(super) fn freeze(&mut self) {
        self.frozen = true;
    }

    /// Activa el registro de celdas cuya presencia de agua cambia (`0 <-> >0`) para F9.
    pub(super) fn enable_presence_tracking(&mut self) {
        self.sim.enable_presence_tracking();
    }

    /// Drena las celdas cuya presencia de agua cambió desde la última llamada.
    pub(super) fn take_presence_changes(&mut self) -> Vec<[i32; 3]> {
        self.sim.take_presence_changes()
    }

    /// Capa de agua materializada de `coord`, si existe.
    pub(super) fn layer(&self, coord: Coord3) -> Option<&[u8]> {
        self.sim.layer(coord)
    }

    /// ¿La capa materializada del agua contiene agua en `cell`?
    pub(super) fn has_water_layer_at(&self, cell: [i32; 3]) -> bool {
        let coord = cell.map(|v| v.div_euclid(32));
        let Some(layer) = self.sim.layer(coord) else {
            return false;
        };
        Self::layer_has_water(layer, cell)
    }

    pub(super) fn layer_has_water(layer: &[u8], cell: [i32; 3]) -> bool {
        let local = cell.map(|v| v.rem_euclid(32) as usize);
        let byte = layer[vx_core::idx(local[0], local[1], local[2])];
        (byte & vx_core::water::LEVEL_MASK) > 0 || (byte & vx_core::water::SOURCE) != 0
    }

    pub(super) fn snapshot(&self, tick: u64) -> WaterSnapshot {
        let mut sections = self.sim.export_sections();
        // Un halo en una columna aún no importada no puede sustituir su disco desconocido.
        sections.retain(|key, _| self.owned.contains(key));
        WaterSnapshot {
            owned: self.owned.clone(),
            sections,
            remainder: self.sim.tick_remainder(),
            tick,
        }
    }

    /// Conserva el delta sin acuse: una captura perdida o rechazada se repite con el
    /// estado más reciente. La propiedad se enumera solo para las secciones del lote.
    pub(super) fn capture(&mut self, tick: u64) -> WaterSnapshot {
        for (key, section) in self.sim.take_save_sections() {
            if self.owned.contains(&key) {
                self.pending_save.insert(key, section);
            }
        }
        self.capture_tick = Some(tick);
        WaterSnapshot {
            owned: self.pending_save.keys().copied().collect(),
            sections: self.pending_save.clone(),
            remainder: self.sim.tick_remainder(),
            tick,
        }
    }

    pub(super) fn acknowledge_capture(&mut self, tick: u64) {
        // Un acuse atrasado no confirma la captura siguiente ni sus secciones nuevas.
        if self.capture_tick == Some(tick) {
            self.pending_save.clear();
            self.capture_tick = None;
        }
    }

    /// Copia de la capa de una sección, si la tiene (0 = sin override).
    fn layer_cells(&self, coord: Coord3) -> Option<Arc<[u8]>> {
        self.sim.layer(coord).map(Arc::<[u8]>::from)
    }

    /// Fase de eventos con hora: los fluidos se avanzan **solo si hay frente activo**, igual
    /// que el camino de F9: con el agua dormida `tick_remainder` se queda congelado y no
    /// gira en balde. La decisión depende solo del estado de la simulación, así que es
    /// determinista. Un tick de reloj produce como mucho un `advance(1)`.
    pub(super) fn run_scheduled(&mut self, edits: Option<&vx_core::boxels::BoxelEdits>) {
        if self.frozen {
            return;
        }
        let terrain = SectionTerrain {
            sections: &self.terrain,
        };
        let resident = |key| !self.persistent || self.terrain.contains_key(&key);
        if !self.sim.is_active() || (self.persistent && !self.sim.is_active_in(resident)) {
            return;
        }
        let steps = if let Some(edits) = edits {
            let opened = |cell| {
                edits
                    .player_cell(cell)
                    .is_some_and(|parts| parts.pieces().is_empty())
            };
            self.sim
                .advance_with_banks_in(&terrain, 1, resident, Some(&opened))
        } else {
            self.sim.advance_in(&terrain, 1, resident)
        };
        self.steps += u64::from(steps);
    }

    /// Construye lo que el agua publica al final del tick (fase de publicación).
    pub(super) fn publish_water(&mut self, tick: u64) -> PublishedWater {
        // Las capas solo cambian a través de `WaterSim::write`, que marca su sección sucia:
        // si el tick no tocó ninguna capa, el hash es el mismo y no hay que recorrer 32 KiB
        // por capa en cada tick (con el agua dormida la publicación queda en 0 ms).
        let mut coords: BTreeSet<Coord3> = self.sim.take_dirty_sections().into_iter().collect();
        if !coords.is_empty() {
            self.hash = self.sim.hash();
        }
        coords.extend(std::mem::take(&mut self.pending_layers));
        let dirty = coords
            .into_iter()
            .map(|coord| DirtyLayer {
                coord,
                cells: self.layer_cells(coord),
            })
            .collect();
        PublishedWater {
            tick,
            hash: self.hash,
            active: self.sim.is_active(),
            steps: self.steps,
            dirty,
        }
    }
}

impl TickWorld for SimWorld {
    type Command = SimCommand;
    type Published = PublishedWater;

    fn run_phase(&mut self, phase: Phase, _tick: u64, commands: &[SimCommand]) {
        match phase {
            Phase::Inputs => {
                for command in commands {
                    self.apply(command);
                }
            }
            // Los fluidos van en la fase de eventos con hora (spec §5.5).
            Phase::Scheduled => self.run_scheduled(None),
            // Random ticks, bloques, entidades, interacción y luz/clima todavía no tienen
            // sistemas en P2: las fases se recorren igual para que el orden no cambie.
            _ => {}
        }
    }

    fn publish(&mut self, tick: u64) -> PublishedWater {
        self.publish_water(tick)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use vx_core::sim::{tick, FrameOutbox, SimFrame, SimRunner, FRAMES_BACKLOG};
    use vx_core::{Section, AIR};

    /// Ticks que corre el guion de determinismo.
    const TICKS: u64 = 120;

    /// Paso del guion, indexado por tick.
    enum ScriptStep {
        Load(Coord3),
        Unload(Coord3),
        Pour([i32; 3]),
    }

    /// Sección de terreno fijo: piedra en la capa local y=0 (mundo y=0) y aire encima.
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

    fn section_for(_coord: Coord3) -> Arc<Section> {
        ground()
    }

    /// Guion determinista: carga un 3x3 de secciones, vierte tres fuentes en ticks
    /// concretos, descarga dos secciones (el agua no escapa: cuentan como STONE), vuelve a
    /// cargar una y, **después de que el agua se duerma**, vierte otra fuente: así el resto
    /// del reloj según `FluidProps` importa y el test distingue de verdad el avance condicional
    /// del incondicional.
    fn script() -> Vec<(u64, ScriptStep)> {
        let mut steps = Vec::new();
        for dz in -1..=1 {
            for dx in -1..=1 {
                steps.push((0, ScriptStep::Load([dx, 0, dz])));
            }
        }
        steps.push((2, ScriptStep::Pour([8, 1, 8])));
        steps.push((3, ScriptStep::Pour([2, 1, 2])));
        steps.push((6, ScriptStep::Pour([40, 1, 40])));
        steps.push((30, ScriptStep::Unload([1, 0, 1])));
        steps.push((45, ScriptStep::Unload([-1, 0, 0])));
        steps.push((60, ScriptStep::Load([1, 0, 1])));
        // El agua de los vertidos anteriores ya está dormida: este vertido vuelve a
        // arrancar el frente y el primer paso depende del resto congelado.
        steps.push((90, ScriptStep::Pour([20, 1, 20])));
        steps
    }

    fn to_command(step: &ScriptStep) -> SimCommand {
        match step {
            ScriptStep::Load(coord) => SimCommand::SectionLoaded(*coord, section_for(*coord)),
            ScriptStep::Unload(coord) => SimCommand::SectionUnloaded(*coord),
            ScriptStep::Pour(cell) => SimCommand::PourSource(*cell),
        }
    }

    fn commands_at(steps: &[(u64, ScriptStep)], tick: u64) -> Vec<SimCommand> {
        steps
            .iter()
            .filter(|(when, _)| *when == tick)
            .map(|(_, step)| to_command(step))
            .collect()
    }

    /// Corre el guion con la función de tick pura (sin hilo, sin reloj) y devuelve lo
    /// publicado en cada tick.
    fn run_world(steps: &[(u64, ScriptStep)], ticks: u64) -> Vec<PublishedWater> {
        let mut world = SimWorld::new();
        let mut published = Vec::with_capacity(ticks as usize + 1);
        for tick_index in 0..=ticks {
            let commands = commands_at(steps, tick_index);
            published.push(tick(&mut world, tick_index, &commands));
        }
        published
    }

    /// Referencia de comportamiento: **copia literal del camino viejo (F9)** de
    /// `water_update` antes de F8-P2, con un tick de reloj por llamada:
    ///
    /// ```text
    /// let ticks = 1;                                  // un tick de reloj
    /// if ticks > 0 && water.sim.is_active() {         // solo si hay frente activo
    ///     water.stats.steps += water.sim.advance(&terrain, ticks);
    /// }
    /// ```
    ///
    /// Con el agua dormida no se llama a `advance`, así que `tick_remainder` se queda
    /// congelado. De aquí salen el hash y los pasos con los que se compara el mundo nuevo:
    /// no se usa el mundo nuevo como referencia de sí mismo.
    ///
    /// Devuelve `(hash por tick, pasos acumulados por tick)`.
    fn run_direct(steps: &[(u64, ScriptStep)], ticks: u64) -> (Vec<u64>, Vec<u64>) {
        let mut sim = WaterSim::new();
        let mut terrain: HashMap<Coord3, Arc<Section>> = HashMap::default();
        let mut hashes = Vec::with_capacity(ticks as usize + 1);
        let mut step_counts = Vec::with_capacity(ticks as usize + 1);
        let mut steps_total = 0u64;
        for tick_index in 0..=ticks {
            for (_, step) in steps.iter().filter(|(when, _)| *when == tick_index) {
                match step {
                    ScriptStep::Load(coord) => {
                        terrain.insert(*coord, section_for(*coord));
                    }
                    ScriptStep::Unload(coord) => {
                        terrain.remove(coord);
                    }
                    ScriptStep::Pour(cell) => {
                        let view = SectionTerrain { sections: &terrain };
                        sim.place_source(&view, cell[0], cell[1], cell[2]);
                    }
                }
            }
            // Camino viejo de water_update: un tick de reloj, avance solo si hay frente.
            if sim.is_active() {
                let view = SectionTerrain { sections: &terrain };
                steps_total += u64::from(sim.advance(&view, 1));
            }
            hashes.push(sim.hash());
            step_counts.push(steps_total);
        }
        (hashes, step_counts)
    }

    fn hashes(published: &[PublishedWater]) -> Vec<u64> {
        published.iter().map(|water| water.hash).collect()
    }

    #[test]
    fn el_mismo_guion_da_el_mismo_hash_en_cada_tick() {
        let first = run_world(&script(), TICKS);
        let second = run_world(&script(), TICKS);
        assert_eq!(hashes(&first), hashes(&second), "dos corridas, mismo hash");
        // El guion tiene que mover el agua de verdad, o el test sería vacío.
        assert_ne!(first[0].hash, first[TICKS as usize].hash);
        assert!(first[TICKS as usize].steps > 0, "algún paso de flujo");
    }

    /// Equivalencia con el camino viejo de F9: mismo hash **y mismos pasos** en cada tick.
    ///
    /// Los pasos son lo que distingue el avance condicional del incondicional: con el agua
    /// dormida `advance(1)` no cambia capas, así que solo comparando hashes la guarda
    /// podría desaparecer sin que el test se enterara.
    #[test]
    fn el_mundo_nuevo_es_equivalente_al_camino_viejo_de_f9() {
        let published = run_world(&script(), TICKS);
        let (direct_hashes, direct_steps) = run_direct(&script(), TICKS);
        assert_eq!(
            hashes(&published),
            direct_hashes,
            "mismo hash que el camino viejo en cada tick"
        );
        let world_steps: Vec<u64> = published.iter().map(|water| water.steps).collect();
        assert_eq!(
            world_steps, direct_steps,
            "mismos pasos de flujo en cada tick (avance condicional)"
        );
        assert_eq!(
            published[TICKS as usize].hash,
            *direct_hashes.last().expect("último")
        );
    }

    #[test]
    fn al_recargar_una_seccion_se_republica() {
        let published = run_world(&script(), TICKS);
        // Las capas con agua de verdad llegan al hilo principal con contenido.
        assert!(
            published
                .iter()
                .any(|water| water.dirty.iter().any(|layer| layer.cells.is_some())),
            "alguna capa con agua publicada"
        );
        // La sección [1,0,1] se descargó en el tick 30 y se recarga en el 60: aunque su
        // capa no cambie en ese tick (o ya se haya secado), tiene que publicarse para que el
        // hilo principal sepa qué malla de agua le toca.
        let reload = &published[60];
        assert!(
            reload.dirty.iter().any(|layer| layer.coord == [1, 0, 1]),
            "la sección recargada tiene que publicarse"
        );
    }

    #[test]
    fn el_hilo_de_simulacion_reproduce_la_corrida_pura() {
        // El runner no puede indexar por tick: todo el guion se manda antes de arrancar y
        // por tanto entra en el tick 0. La corrida pura hace lo mismo.
        const LAST: u64 = 24;
        let steps: Vec<(u64, ScriptStep)> =
            script().into_iter().map(|(_, step)| (0, step)).collect();
        let mut world = SimWorld::new();
        let mut expected = 0;
        for tick_index in 0..=LAST {
            let commands = commands_at(&steps, tick_index);
            expected = tick(&mut world, tick_index, &commands).hash;
        }

        let mut runner = SimRunner::spawn_paused(SimWorld::new()).expect("hilo de simulación");
        for (_, step) in &steps {
            assert!(runner.send(to_command(step)), "comando aceptado");
        }
        assert!(runner.start());
        let mut last = None;
        while let Some(frame) = runner.next_timeout(Duration::from_secs(20)) {
            if frame.tick >= LAST {
                last = Some(frame);
                break;
            }
        }
        let frame = last.expect("el hilo no llegó al último tick");
        assert_eq!(frame.tick, LAST);
        assert_eq!(
            frame.payload.hash, expected,
            "mismo hash que la corrida pura"
        );
        assert_eq!(frame.payload.tick, LAST);
        // El deadline publicado permite calcular alpha en el hilo principal.
        let alpha = runner.alpha(frame.deadline_us).expect("hilo arrancado");
        assert!((0.0..=1.0).contains(&alpha));
        assert!(runner.shutdown(), "cierre limpio");
    }

    #[test]
    fn el_runner_se_cierra_solo_al_soltarlo() {
        let runner = SimRunner::spawn(SimWorld::new()).expect("hilo de simulación");
        let started = Instant::now();
        // Drop manda la parada y hace join: no puede quedarse colgado.
        drop(runner);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    fn frame_of(payload: PublishedWater, tick: u64) -> SimFrame<PublishedWater> {
        SimFrame {
            tick,
            tick_ns: 0,
            phase_ns: [0; Phase::COUNT],
            elapsed_us: tick * 50_000,
            deadline_us: (tick + 1) * 50_000,
            late_ticks: 0,
            reanchors: 0,
            ticks_merged: 0,
            payload,
        }
    }

    /// Espejo del hilo principal: capas por coordenada y último hash publicado.
    #[derive(Debug, Default, PartialEq, Eq)]
    struct Mirror {
        layers: BTreeMap<Coord3, Option<Arc<[u8]>>>,
        hash: u64,
    }

    fn mirror_of(frames: &[SimFrame<PublishedWater>]) -> Mirror {
        let mut mirror = Mirror::default();
        for frame in frames {
            mirror.hash = frame.payload.hash;
            for layer in &frame.payload.dirty {
                mirror.layers.insert(layer.coord, layer.cells.clone());
            }
        }
        mirror
    }

    #[test]
    fn la_fusion_gana_lo_mas_nuevo_y_une_las_capas_por_coordenada() {
        let mut older = PublishedWater {
            tick: 1,
            hash: 10,
            active: true,
            steps: 1,
            dirty: vec![
                DirtyLayer {
                    coord: [0, 0, 0],
                    cells: Some(Arc::from([1u8, 2, 3].as_slice())),
                },
                DirtyLayer {
                    coord: [1, 0, 0],
                    cells: Some(Arc::from([9u8].as_slice())),
                },
            ],
        };
        let newer = PublishedWater {
            tick: 2,
            hash: 20,
            active: false,
            steps: 2,
            dirty: vec![
                // La misma sección, más nueva: su copia manda.
                DirtyLayer {
                    coord: [0, 0, 0],
                    cells: Some(Arc::from([4u8, 5, 6].as_slice())),
                },
                // Capa que desaparece: el None nuevo pisa al Some viejo.
                DirtyLayer {
                    coord: [1, 0, 0],
                    cells: None,
                },
            ],
        };
        PublishedWater::coalesce(&mut older, newer);
        assert_eq!(older.tick, 2);
        assert_eq!(older.hash, 20);
        assert!(!older.active);
        assert_eq!(older.steps, 2);
        // Orden estable por coordenada y la copia más nueva gana.
        let coords: Vec<Coord3> = older.dirty.iter().map(|layer| layer.coord).collect();
        assert_eq!(coords, vec![[0, 0, 0], [1, 0, 0]]);
        let cells = older.dirty[0].cells.as_ref().expect("capa");
        assert_eq!(cells.as_ref(), &[4u8, 5, 6]);
        assert!(older.dirty[1].cells.is_none());
    }

    /// B2: sin drenar 250 ticks, la salida queda acotada y el espejo final (capas + hash)
    /// es idéntico al de haber drenado cada tick.
    #[test]
    fn sin_drenar_el_espejo_de_agua_queda_acotado_y_es_el_mismo() {
        const LAST: u64 = 250;
        let steps: Vec<(u64, ScriptStep)> =
            script().into_iter().map(|(_, step)| (0, step)).collect();
        // Referencia: un frame por tick, aplicados todos.
        let mut world = SimWorld::new();
        let mut produced = Vec::with_capacity(LAST as usize);
        for tick_index in 0..LAST {
            let commands = commands_at(&steps, tick_index);
            let payload = tick(&mut world, tick_index, &commands);
            produced.push(frame_of(payload, tick_index));
        }
        let reference = mirror_of(&produced);

        // El principal no drena: se encolan los 250 frames en una cola acotada.
        let (tx, rx) = mpsc::sync_channel(FRAMES_BACKLOG);
        let mut outbox = FrameOutbox::new();
        for frame in produced {
            assert!(outbox.offer(frame, &tx), "el receptor sigue vivo");
        }
        let mut delivered = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            delivered.push(frame);
        }
        // Cota de memoria: capacidad del canal + el frame en fusión.
        assert!(delivered.len() <= FRAMES_BACKLOG);
        assert!(outbox.pending_frames() <= 1);
        assert!(delivered.len() + outbox.pending_frames() <= FRAMES_BACKLOG + 1);
        // Al drenar el pendiente, el espejo es idéntico al de drenar cada tick.
        assert!(outbox.flush(&tx));
        while let Ok(frame) = rx.try_recv() {
            delivered.push(frame);
        }
        assert_eq!(mirror_of(&delivered), reference);
        // No se pierde ningún tick del guion: los fusionados se cuentan.
        let represented: u64 = delivered
            .iter()
            .map(|frame| u64::from(frame.ticks_merged) + 1)
            .sum();
        assert_eq!(represented, LAST);
    }

    /// ¿La capa de `coord` tiene agua en la celda local `(x, y, z)`?
    fn has_water(world: &SimWorld, coord: Coord3, [x, y, z]: [usize; 3]) -> bool {
        world
            .sim
            .layer(coord)
            .is_some_and(|layer| layer[vx_core::idx(x, y, z)] != 0)
    }

    /// H3 (F8-P5.5): cargar una vecina seca tiene que despertar el borde **también sin
    /// `--save-dir`**, que es el camino del juego normal (`SimCommand::Persistent` solo
    /// lo manda el camino de guardado).
    ///
    /// El orden es el real del streamer: primero entra el terreno y después la importación
    /// vacía del agua, así que en `Import` la vecina ya está en el mapa del terreno.
    #[test]
    fn sin_persistente_la_vecina_ya_cargada_despierta_el_borde() {
        let mut world = SimWorld::new();
        tick(
            &mut world,
            0,
            &[
                SimCommand::SectionLoaded([0; 3], ground()),
                SimCommand::PourSource([31, 1, 8]),
            ],
        );
        for n in 1..100 {
            tick(&mut world, n, &[]);
        }
        // Antes de cargar la vecina su terreno cuenta como STONE: el agua no puede pasar.
        assert!(!has_water(&world, [1, 0, 0], [0, 1, 8]));

        tick(
            &mut world,
            100,
            &[
                SimCommand::SectionLoaded([1, 0, 0], ground()),
                SimCommand::Import([1, 0, 0], WaterSection::default()),
            ],
        );
        for n in 101..130 {
            tick(&mut world, n, &[]);
        }
        assert!(
            has_water(&world, [1, 0, 0], [0, 1, 8]),
            "el agua no entró en la vecina recién cargada sin --save-dir"
        );
    }

    /// H3: el despertar no puede depender del orden de los dos comandos dentro de
    /// `Inputs` (D-1). Con la importación antes del terreno también tiene que despertar.
    #[test]
    fn sin_persistente_la_importacion_antes_del_terreno_despierta_el_borde() {
        let mut world = SimWorld::new();
        tick(
            &mut world,
            0,
            &[
                SimCommand::SectionLoaded([0; 3], ground()),
                SimCommand::PourSource([31, 1, 8]),
            ],
        );
        for n in 1..100 {
            tick(&mut world, n, &[]);
        }
        tick(
            &mut world,
            100,
            &[
                SimCommand::Import([1, 0, 0], WaterSection::default()),
                SimCommand::SectionLoaded([1, 0, 0], ground()),
            ],
        );
        for n in 101..130 {
            tick(&mut world, n, &[]);
        }
        assert!(
            has_water(&world, [1, 0, 0], [0, 1, 8]),
            "el agua no entró en la vecina recién cargada sin --save-dir"
        );
    }

    /// H3: el despertar no puede depender de la **importación**. El streamer no reenvía
    /// `Import` al volver a una sección ya vista (su conjunto `imported` es de sesión), así
    /// que una sección que se carga, se descarga y se vuelve a cargar **después** de que el
    /// agua llegue a su lado tiene que despertar igual. Con el aviso de antes no lo hacía: se
    /// sembraba en la primera importación y solo se consumía una vez.
    #[test]
    fn una_vecina_vista_antes_se_vuelve_a_despertar_al_recargarla() {
        let mut world = SimWorld::new();
        // 1) La vecina se ve cuando todavía no hay agua al lado: no hay nada que despertar.
        tick(
            &mut world,
            0,
            &[
                SimCommand::SectionLoaded([0; 3], ground()),
                SimCommand::SectionLoaded([1, 0, 0], ground()),
                SimCommand::Import([1, 0, 0], WaterSection::default()),
            ],
        );
        // 2) Se descarga y después el agua llega al borde de [0, 0, 0].
        tick(&mut world, 1, &[SimCommand::SectionUnloaded([1, 0, 0])]);
        tick(&mut world, 2, &[SimCommand::PourSource([31, 1, 8])]);
        for n in 3..60 {
            tick(&mut world, n, &[]);
        }
        assert!(
            has_water(&world, [0; 3], [31, 1, 8]),
            "el agua no llegó al borde de [0, 0, 0]"
        );
        // 3) Vuelve la misma sección **sin importación**, como hace el streamer.
        tick(
            &mut world,
            60,
            &[SimCommand::SectionLoaded([1, 0, 0], ground())],
        );
        for n in 61..100 {
            tick(&mut world, n, &[]);
        }
        assert!(
            has_water(&world, [1, 0, 0], [0, 1, 8]),
            "la sección recargada no despertó el borde: el aviso seguía dependiendo de la importación"
        );
    }
}
