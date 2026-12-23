//! Motor de cascada de bloques (F8-P5.2): reglas puras dentro de `Phase::Blocks`.
//!
//! El motor **no añade una fase al tick**: `Phase::ALL` es especificación y hay un test que
//! fija `COUNT == 8`. La cascada vive dentro de `Phase::Blocks`, que es donde ya se drena la
//! cola de updates de P5.1.
//!
//! ## Contrato
//!
//! * **Sembrado.** Un cambio aceptado en `Inputs` (edición del jugador) encola **solo la
//!   celda cambiada** con `depth = 0`: una emisión por celda (contrato de P5.1; un lote
//!   rechazado deja la cola vacía). Los seis vecinos **no** se encolan: al
//!   procesar una raíz de `Inputs` en `Blocks` se evalúan la celda y sus seis vecinos, porque
//!   la celda ya cambió en `Inputs` y la regla tiene que ver lo que ese cambio habilita.
//! * **Propagación.** Un cambio aplicado en `Blocks` a profundidad `d` siembra sus seis
//!   vecinos con `depth = d + 1`. La cola difiere sola lo que pase de [`MAX_DEPTH`] al tick
//!   siguiente con `depth = 0` y lo cuenta en `deferred_depth`.
//! * **Motor inerte.** Sin reglas (el estado por defecto, sin `--sim-blocks`) el tick drena el
//!   presupuesto una vez y termina sin evaluar ni re-encolar nada.
//! * **Movimiento atómico.** [`RuleChange::Move`] mueve un bloque de una celda a otra en una
//!   sola evaluación: la guarda R5 se comprueba en **las dos** celdas antes de escribir, las
//!   dos cuentan en los topes y se siembran los vecinos de ambas.
//! * **Topes por tick**, los tres en unidades de lo que cuesta: [`MAX_CHANGES_PER_TICK`]
//!   (alineado con `RELIGHT_MAX_CELLS`), [`MAX_SECTIONS_PER_TICK`] (cada sección distinta
//!   cuesta un re-mallado) y [`MAX_DEPTH`] saltos.
//! * **Sin pérdidas.** Lo que no cabe en el tick no se descarta: se re-encola con `depth = 0`
//!   y se entrega en el siguiente, conservando el orden determinista de la cola.
//! * **R5.** Una entrega cuya sección no está cargada se descarta y se cuenta: el motor nunca
//!   escribe ni crea overrides en secciones que no están en la autoridad.
//!
//! Determinismo (AGENTS §9): la cola ordena y deduplica por clave; los vecinos van en
//! [`NEIGHBOR_OFFSETS`], que es un orden fijo; las reglas son puras y se evalúan en el orden
//! de la tabla. Nada de `HashMap` ni de reloj dentro del tick.

use std::collections::BTreeSet;

use crate::sim::blocks::{BlockUpdateQueue, QueueStats, Update, MAX_DEPTH, MAX_UPDATES_PER_TICK};
use crate::BlockId;

/// Los seis vecinos de una celda, en **orden canónico** (determinista).
///
/// El orden importa: fija en qué orden se siembran los vecinos y, con él, el orden en que la
/// cola los deduplica y los entrega. Es el único trozo que se conservó del WIP descartado de
/// `f8-p5-2-cascadas`.
pub const NEIGHBOR_OFFSETS: [[i32; 3]; 6] = [
    [0, -1, 0],
    [-1, 0, 0],
    [0, 0, -1],
    [0, 0, 1],
    [1, 0, 0],
    [0, 1, 0],
];

/// Cambios aplicados por tick como máximo.
///
/// Alineado con `RELIGHT_MAX_CELLS = 512`: por debajo de ese número la luz no cae al recálculo
/// de columnas enteras (43–156 ms por edición). 512 cambios son ~0,41 ms de autoridad.
pub const MAX_CHANGES_PER_TICK: usize = 512;

/// Secciones **distintas** que la cascada puede ensuciar por tick.
///
/// Cada sección distinta cuesta un re-mallado (~1,157 ms de CPU de workers en Plain): 8 ×
/// 1,157 ≈ 9,3 ms por tick ≈ 186 ms/s, el 22 % del cupo de malla (12 secciones/frame × 60).
/// El jugador conserva la prioridad.
pub const MAX_SECTIONS_PER_TICK: usize = 8;

/// Lo que una regla decide para una celda.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleChange {
    /// La celda pasa a ser este bloque.
    Set(BlockId),
    /// La celda queda vacía (aire).
    Clear,
    /// Movimiento **atómico**: la celda evaluada queda en aire y `to` pasa a `block`.
    ///
    /// Existe porque una regla pura sin estado no puede mover un bloque tocando una sola
    /// celda: con `Clear` la arena se evapora (el destino sigue en aire) y con `Set` en el
    /// destino se duplica (cuando se evalúa el origen ya ve el bloque debajo). El motor
    /// comprueba la guarda **R5** en **las dos** celdas antes de escribir nada, cuenta las
    /// dos en `MAX_CHANGES_PER_TICK` y sus secciones en `MAX_SECTIONS_PER_TICK`, y siembra
    /// los vecinos de ambas.
    Move { to: [i32; 3], block: BlockId },
}

impl RuleChange {
    /// Celdas que modifica el cambio: la evaluada y, en `Move`, el destino.
    #[inline]
    pub fn cells(self, cell: [i32; 3]) -> ([i32; 3], Option<[i32; 3]>) {
        match self {
            RuleChange::Move { to, .. } => (cell, Some(to)),
            RuleChange::Set(_) | RuleChange::Clear => (cell, None),
        }
    }

    /// Cuántas celdas modifica (una, o dos en `Move`). Es lo que se descuenta del tope de
    /// cambios: un movimiento no puede partirse entre dos ticks.
    #[inline]
    pub fn touched(self) -> usize {
        match self {
            RuleChange::Move { .. } => 2,
            RuleChange::Set(_) | RuleChange::Clear => 1,
        }
    }
}

/// Vista de **solo lectura** del mundo para las reglas.
///
/// `block` devuelve `None` si la sección no está cargada: una regla no puede razonar sobre
/// terreno que no existe (R5).
pub trait BlockView {
    /// Bloque de la celda, o `None` si su sección no está cargada.
    fn block(&self, cell: [i32; 3]) -> Option<BlockId>;
    /// ¿Está cargada la sección de esta celda?
    fn loaded(&self, cell: [i32; 3]) -> bool;
    /// ¿La celda contiene algo que no es aire?
    ///
    /// Por defecto es `block(cell) != Some(AIR)`. Una implementación con piezas parciales
    /// (losas, ramas) debe sobrescribirlo: una celda con una pieza fina puede devolver
    /// `block == AIR` y, aun así, estar ocupada.
    fn occupied(&self, cell: [i32; 3]) -> bool {
        self.block(cell) != Some(crate::AIR)
    }
}

/// Regla **pura**: mira la vista y decide si la celda cambia. No escribe nada.
///
/// Las reglas se evalúan en el orden de la tabla y **la primera que dispara manda**: así el
/// resultado no depende de un orden incidental. Cada regla debe ser idempotente y tener
/// potencial monótono (no deshacerse de lo que hace otra) para que una cascada no oscile.
pub trait NeighborRule: Send {
    /// Nombre corto para los contadores y los tests.
    fn name(&self) -> &'static str;
    /// Evalúa la celda. `None` = la regla no opina.
    fn evaluate(&self, view: &dyn BlockView, cell: [i32; 3]) -> Option<RuleChange>;
}

/// El mundo que la cascada modifica. Lo implementa la autoridad de bloques del hilo de sim.
pub trait CascadeWorld: BlockView {
    /// Aplica el cambio a la autoridad. Devuelve `false` si la sección no está cargada.
    fn apply(&mut self, cell: [i32; 3], change: RuleChange) -> bool;
}

/// ¿Es un bloque sujeto a gravedad en v1 (`SAND` o `GRAVEL`, conservando su estado de 5 bits)?
#[inline]
pub fn is_gravity_block(block: BlockId) -> bool {
    crate::same_material(block, crate::SAND) || crate::same_material(block, crate::GRAVEL)
}

/// Regla de gravedad (F8-P5.2, D7): la arena ([`crate::SAND`]) y la grava ([`crate::GRAVEL`])
/// caen una celda cuando la celda inmediatamente inferior está cargada y en aire ([`crate::AIR`]).
///
/// Emite [`RuleChange::Move`] para mover el bloque de forma atómica (conservando su estado de
/// 5 bits) sin evaporarlo ni duplicarlo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gravity;

impl NeighborRule for Gravity {
    fn name(&self) -> &'static str {
        "gravity"
    }

    fn evaluate(&self, view: &dyn BlockView, cell: [i32; 3]) -> Option<RuleChange> {
        let block = view.block(cell)?;
        if !is_gravity_block(block) {
            return None;
        }
        let below = [cell[0], cell[1].checked_sub(1)?, cell[2]];
        (view.block(below)? == crate::AIR).then_some(RuleChange::Move { to: below, block })
    }
}

/// Contadores de un tick de cascada (van al log `[sim]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CascadeStats {
    /// Entregas sembradas en este tick (incluye las diferidas del anterior).
    pub seeded: usize,
    /// Entregas drenadas de la cola en este tick.
    pub drained: usize,
    /// Entregas evaluadas (las de secciones cargadas).
    pub evaluated: usize,
    /// Cambios aplicados a la autoridad.
    pub changes: usize,
    /// Entregas recortadas por el tope de cambios (se re-encolan).
    pub cut_changes: usize,
    /// Entregas recortadas por el tope de secciones (se re-encolan).
    pub cut_sections: usize,
    /// Saltos de profundidad diferidos al tick siguiente en este tick.
    pub deferred_depth: usize,
    /// Entregas descartadas por tocar una sección no cargada (R5).
    pub skipped_unloaded: usize,
    /// Veces que una regla disparó.
    pub rules_fired: usize,
}

impl CascadeStats {
    /// Suma los contadores de otro tick (saturando).
    pub fn accumulate(&mut self, other: Self) {
        self.seeded = self.seeded.saturating_add(other.seeded);
        self.drained = self.drained.saturating_add(other.drained);
        self.evaluated = self.evaluated.saturating_add(other.evaluated);
        self.changes = self.changes.saturating_add(other.changes);
        self.cut_changes = self.cut_changes.saturating_add(other.cut_changes);
        self.cut_sections = self.cut_sections.saturating_add(other.cut_sections);
        self.deferred_depth = self.deferred_depth.saturating_add(other.deferred_depth);
        self.skipped_unloaded = self.skipped_unloaded.saturating_add(other.skipped_unloaded);
        self.rules_fired = self.rules_fired.saturating_add(other.rules_fired);
    }
}

/// Sección de una celda.
#[inline]
fn section_of(cell: [i32; 3]) -> [i32; 3] {
    cell.map(|v| v.div_euclid(32))
}

/// El motor: cola de updates + tabla de reglas + contadores.
pub struct Cascade {
    queue: BlockUpdateQueue,
    rules: Vec<Box<dyn NeighborRule>>,
    /// Buffer reutilizado del drenado (no asigna por tick una vez caliente).
    pending: Vec<Update>,
    /// Celdas a evaluar para la entrega actual: la propia y, si es una raíz de `Inputs`
    /// (profundidad cero), sus seis vecinos. Buffer reutilizado.
    work: Vec<[i32; 3]>,
    /// Secciones distintas tocadas por cambios aplicados en este tick.
    sections: BTreeSet<[i32; 3]>,
    /// Entregas recortadas por los topes, a re-encolar al final del tick (buffer reutilizado).
    deferred: Vec<[i32; 3]>,
    stats: CascadeStats,
}

impl Default for Cascade {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl Cascade {
    /// Motor con la tabla de reglas dada. Sin reglas el motor es inerte: drena y no cambia nada.
    pub fn new(rules: Vec<Box<dyn NeighborRule>>) -> Self {
        Self {
            queue: BlockUpdateQueue::default(),
            rules,
            pending: Vec::new(),
            work: Vec::new(),
            sections: BTreeSet::new(),
            deferred: Vec::new(),
            stats: CascadeStats::default(),
        }
    }

    /// Nombres de las reglas, en orden de evaluación (para el log y los tests).
    pub fn rule_names(&self) -> Vec<&'static str> {
        self.rules.iter().map(|rule| rule.name()).collect()
    }

    /// Sustituye la tabla de reglas conservando la cola y los buffers.
    pub fn set_rules(&mut self, rules: Vec<Box<dyn NeighborRule>>) {
        self.rules = rules;
    }

    /// Fija la generación de los próximos sembrados (se llama en `Phase::Inputs`).
    pub fn begin_tick(&mut self, tick: u64) {
        self.queue.begin_tick(tick);
    }

    /// Encola una celda con la profundidad dada. Devuelve `false` si la coordenada no cabe.
    pub fn seed(&mut self, cell: [i32; 3], depth: u8) -> bool {
        self.queue.push(cell, depth)
    }

    /// Un tick de cascada: drena, evalúa reglas, aplica con topes y propaga.
    ///
    /// La propagación ocurre **dentro del mismo tick**: lo que un cambio siembra se vuelve a
    /// drenar en la misma llamada, hasta [`MAX_DEPTH`] saltos o hasta que un tope corte. Si no,
    /// una cadena avanzaría una celda por tick y el suelo teórico de ⌈200/16⌉ = 13 ticks no se
    /// cumpliría nunca.
    ///
    /// Lo recortado por los topes **no** se re-encola en el acto (volvería a drenarse en esta
    /// misma llamada): se acumula y se encola al final, con `depth = 0`, para el tick
    /// siguiente. Así no se pierde nada y el tick termina siempre.
    ///
    /// **Motor inerte.** Sin reglas (el estado por defecto, sin `--sim-blocks`) el tick drena
    /// el presupuesto **una vez** y termina: no evalúa, no re-encola y no siembra nada. Es el
    /// contrato de P5.1 y lo que mantiene intactos los bancos de la cola.
    ///
    /// **Raíces de `Inputs`.** Una entrega con `depth == 0` viene de un cambio aceptado en
    /// `Inputs`: la celda **ya cambió** allí, así que la regla tiene que ver también lo que ese
    /// cambio habilita (la arena que cae porque el jugador rompió el bloque de debajo). Esas
    /// seis vecinas se evalúan aquí, en `Blocks`, **sin volver a encolarlas**: el contrato de
    /// P5.1 deja una emisión por celda cambiada en `Inputs`.
    pub fn tick<W: CascadeWorld>(&mut self, world: &mut W, tick: u64) -> CascadeStats {
        let deferred_before = self.queue.stats().deferred_depth;
        self.stats = CascadeStats::default();
        self.sections.clear();
        self.deferred.clear();
        if self.rules.is_empty() {
            self.queue
                .drain_into(tick, MAX_UPDATES_PER_TICK, &mut self.pending);
            self.stats.drained = self.pending.len();
            self.stats.deferred_depth = self
                .queue
                .stats()
                .deferred_depth
                .saturating_sub(deferred_before);
            return self.stats;
        }
        'tick: loop {
            // El presupuesto de entregas es del **tick**, no de cada vuelta: la propagación de
            // los cambios ya aplicados se vuelve a drenar en la misma llamada, y sin este tope
            // un bombardeo de 4.096 entregas con 512 cambios acababa drenando 6.276 y
            // evaluando de más (lo destapó la medida de A6).
            let remaining = MAX_UPDATES_PER_TICK.saturating_sub(self.stats.drained);
            if remaining == 0 {
                break;
            }
            self.queue.drain_into(tick, remaining, &mut self.pending);
            if self.pending.is_empty() {
                break;
            }
            self.stats.drained += self.pending.len();
            let mut index = 0;
            while index < self.pending.len() {
                let update = self.pending[index];
                index += 1;
                let cell = update.cell();
                // R5: sin sección cargada no se evalúa ni se escribe nada.
                if !world.loaded(cell) {
                    self.stats.skipped_unloaded += 1;
                    continue;
                }
                // Celdas a evaluar: la entrega y, si es una raíz de `Inputs`, sus seis
                // vecinos. Se evalúan aquí y no se encolan.
                self.work.clear();
                self.work.push(cell);
                if update.depth == 0 {
                    for offset in NEIGHBOR_OFFSETS {
                        self.work.push([
                            cell[0].saturating_add(offset[0]),
                            cell[1].saturating_add(offset[1]),
                            cell[2].saturating_add(offset[2]),
                        ]);
                    }
                }
                let depth = update.depth.saturating_add(1);
                let mut work = 0;
                while work < self.work.len() {
                    let target = self.work[work];
                    work += 1;
                    // La primera celda del trabajo es la propia entrega: su sección ya se
                    // comprobó arriba y volver a preguntarla son 4.096 búsquedas por tick.
                    if work > 1 && !world.loaded(target) {
                        self.stats.skipped_unloaded += 1;
                        continue;
                    }
                    self.stats.evaluated += 1;
                    let mut change = None;
                    for rule in &self.rules {
                        if let Some(found) = rule.evaluate(&*world, target) {
                            change = Some(found);
                            break;
                        }
                    }
                    let Some(change) = change else {
                        continue;
                    };
                    self.stats.rules_fired += 1;
                    let (first, second) = change.cells(target);
                    // R5 con movimiento: el destino también tiene que estar cargado antes de
                    // tocar nada (un `Move` no puede aplicarse a medias).
                    if second.is_some_and(|to| !world.loaded(to)) {
                        self.stats.skipped_unloaded += 1;
                        continue;
                    }
                    // Tope de cambios: lo que queda de esta tanda (la entrega actual incluida)
                    // se entrega en el tick siguiente. Se corta el tick **entero** —no solo el
                    // lote— para que cada entrega recortada se cuente una sola vez y no se
                    // siga drenando lo que acaban de sembrar los cambios ya aplicados.
                    if self.stats.changes + change.touched() > MAX_CHANGES_PER_TICK {
                        for rest in &self.pending[index - 1..] {
                            self.deferred.push(rest.cell());
                            self.stats.cut_changes += 1;
                        }
                        break 'tick;
                    }
                    // Tope de secciones: cada sección distinta cuesta un re-mallado.
                    let section = section_of(first);
                    let extra = second.map(section_of).filter(|other| *other != section);
                    let new_sections = usize::from(!self.sections.contains(&section))
                        + extra.map_or(0, |other| usize::from(!self.sections.contains(&other)));
                    if self.sections.len() + new_sections > MAX_SECTIONS_PER_TICK {
                        self.stats.cut_sections += 1;
                        self.deferred.push(target);
                        continue;
                    }
                    if !world.apply(target, change) {
                        self.stats.skipped_unloaded += 1;
                        continue;
                    }
                    self.stats.changes += change.touched();
                    self.sections.insert(section);
                    if let Some(other) = extra {
                        self.sections.insert(other);
                    }
                    // Propagación: los vecinos de **todas** las celdas modificadas, un salto
                    // más de profundidad. La cola difiere sola lo que pase de MAX_DEPTH.
                    for modified in [Some(first), second].into_iter().flatten() {
                        for offset in NEIGHBOR_OFFSETS {
                            let neighbor = [
                                modified[0].saturating_add(offset[0]),
                                modified[1].saturating_add(offset[1]),
                                modified[2].saturating_add(offset[2]),
                            ];
                            if self.queue.push(neighbor, depth) {
                                self.stats.seeded += 1;
                            }
                        }
                    }
                }
            }
        }
        // Una celda puede recortarse en dos pasadas del mismo tick (como semilla y como
        // vecina): se re-encola una sola vez.
        self.deferred.sort_unstable();
        self.deferred.dedup();
        for cell in std::mem::take(&mut self.deferred) {
            self.queue.push(cell, 0);
        }
        self.stats.deferred_depth = self
            .queue
            .stats()
            .deferred_depth
            .saturating_sub(deferred_before);
        self.stats
    }

    /// Entregas pendientes en la cola.
    pub fn queue_len(&self) -> usize {
        self.queue.len()
    }

    /// Contadores acumulados de la cola (los publica `[sim]`).
    pub fn queue_stats(&self) -> QueueStats {
        self.queue.stats()
    }

    /// Huella del multiconjunto pendiente (determinismo de A5).
    pub fn hash(&self) -> u64 {
        self.queue.hash()
    }

    /// Profundidad máxima que admite la cola (reexportada para los tests y el log).
    pub const MAX_DEPTH: u8 = MAX_DEPTH;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AIR, SAND, STONE};

    /// Mundo de prueba: mapa disperso + conjunto de secciones cargadas.
    #[derive(Default)]
    struct TestWorld {
        blocks: std::collections::BTreeMap<[i32; 3], BlockId>,
        loaded: BTreeSet<[i32; 3]>,
        applied: Vec<([i32; 3], RuleChange)>,
        /// Secciones en las que se intentó escribir sin estar cargadas (debe quedarse vacío).
        illegal: Vec<[i32; 3]>,
    }

    impl TestWorld {
        fn with_loaded(sections: impl IntoIterator<Item = [i32; 3]>) -> Self {
            Self {
                loaded: sections.into_iter().collect(),
                ..Self::default()
            }
        }
        fn put(&mut self, cell: [i32; 3], block: BlockId) {
            self.blocks.insert(cell, block);
        }
    }

    impl BlockView for TestWorld {
        fn block(&self, cell: [i32; 3]) -> Option<BlockId> {
            if !self.loaded.contains(&section_of(cell)) {
                return None;
            }
            Some(self.blocks.get(&cell).copied().unwrap_or(AIR))
        }
        fn loaded(&self, cell: [i32; 3]) -> bool {
            self.loaded.contains(&section_of(cell))
        }
    }

    impl CascadeWorld for TestWorld {
        fn apply(&mut self, cell: [i32; 3], change: RuleChange) -> bool {
            // R5: se comprueban **todas** las celdas que toca el cambio antes de escribir
            // nada. Un `Move` no puede aplicarse a medias.
            let (first, second) = change.cells(cell);
            for target in [Some(first), second].into_iter().flatten() {
                if !self.loaded.contains(&section_of(target)) {
                    self.illegal.push(target);
                    return false;
                }
            }
            match change {
                RuleChange::Set(block) => {
                    self.blocks.insert(cell, block);
                }
                RuleChange::Clear => {
                    self.blocks.remove(&cell);
                }
                RuleChange::Move { to, block } => {
                    self.blocks.remove(&cell);
                    self.blocks.insert(to, block);
                }
            }
            self.applied.push((cell, change));
            true
        }
    }

    /// Regla de prueba: una celda de aire se vuelve piedra si la de debajo ya es piedra.
    /// Es una cadena monótona: el frente sube una celda por salto de profundidad.
    struct Crystallize;

    impl NeighborRule for Crystallize {
        fn name(&self) -> &'static str {
            "crystallize"
        }
        fn evaluate(&self, view: &dyn BlockView, cell: [i32; 3]) -> Option<RuleChange> {
            if view.block(cell)? != AIR {
                return None;
            }
            let below = [cell[0], cell[1] - 1, cell[2]];
            (view.block(below)? == STONE).then_some(RuleChange::Set(STONE))
        }
    }

    /// Regla de prueba **sin propagación**: una celda de arena con aire debajo se vacía. Los
    /// vecinos son aire (no arena), así que no dispara en ellos y los topes se miden con
    /// exactamente los cambios sembrados.
    ///
    /// Vacía en vez de mover a propósito: sirve para medir los topes con un cambio por
    /// entrega. La caída de verdad (sin evaporar ni duplicar) la prueba [`Gravity`].
    struct SandFall;

    impl NeighborRule for SandFall {
        fn name(&self) -> &'static str {
            "sand-fall"
        }
        fn evaluate(&self, view: &dyn BlockView, cell: [i32; 3]) -> Option<RuleChange> {
            if view.block(cell)? != SAND {
                return None;
            }
            let below = [cell[0], cell[1] - 1, cell[2]];
            (view.block(below)? == AIR).then_some(RuleChange::Clear)
        }
    }

    /// Regla de prueba que mueve la arena a una celda fija, sin mirar el destino: sirve para
    /// comprobar la guarda R5 del destino de un `Move`.
    struct MoveTo([i32; 3]);

    impl NeighborRule for MoveTo {
        fn name(&self) -> &'static str {
            "move-to"
        }
        fn evaluate(&self, view: &dyn BlockView, cell: [i32; 3]) -> Option<RuleChange> {
            (view.block(cell)? == SAND).then_some(RuleChange::Move {
                to: self.0,
                block: SAND,
            })
        }
    }

    /// A1: cadena de 200 celdas, exactamente 200 cambios, asentada en ≤ 25 ticks.
    ///
    /// El suelo teórico sin recortes es ⌈200/16⌉ = 13 ticks (16 saltos de profundidad por
    /// tick); 25 deja margen para la burbuja de recorte.
    #[test]
    fn a1_cadena_de_200_se_asienta_en_25_ticks_o_menos() {
        // La cadena sube 200 celdas: hacen falta las 7 secciones verticales que cruza.
        let mut world = TestWorld::with_loaded((0..7).map(|sy| [0, sy, 0]));
        // Columna de 200 celdas de aire sobre una base de piedra en y = 0 y con techo en
        // y = 201: la cadena es exactamente de 200 celdas y termina sola.
        world.put([0, 0, 0], STONE);
        world.put([0, 201, 0], STONE);
        let mut cascade = Cascade::new(vec![Box::new(Crystallize)]);
        // Se siembra la celda justo encima de la base: al ser una raíz de `Inputs`
        // (`depth == 0`), `Blocks` evalúa también sus seis vecinos.
        cascade.seed([0, 1, 0], 0);
        let mut ticks = 0;
        let mut total = 0;
        while total < 200 && ticks < 25 {
            ticks += 1;
            let stats = cascade.tick(&mut world, ticks);
            total += stats.changes;
        }
        assert_eq!(total, 200, "exactamente 200 cambios en {ticks} ticks");
        assert!(ticks <= 25, "se asentó en {ticks} ticks");
        assert_eq!(world.applied.len(), 200);
        assert!(world.illegal.is_empty(), "R5: nunca se escribió fuera");
        assert_eq!(cascade.queue_len(), 0, "la cola queda vacía");
    }

    /// A2: ningún tick aplica una entrega con profundidad > 16; los 17 se difieren y se
    /// cuentan en `deferred_depth`.
    #[test]
    fn a2_la_profundidad_17_se_difiere_y_se_cuenta() {
        let mut world = TestWorld::with_loaded((0..7).map(|sy| [0, sy, 0]));
        world.put([0, 0, 0], STONE);
        world.put([0, 201, 0], STONE);
        let mut cascade = Cascade::new(vec![Box::new(Crystallize)]);
        cascade.seed([0, 1, 0], 0);
        let mut deferred = 0;
        for tick in 1..=25 {
            deferred += cascade.tick(&mut world, tick).deferred_depth;
        }
        assert!(deferred > 0, "la cadena de 200 pasa de 16 saltos");
        // La cola nunca entrega profundidades fuera de rango: lo que pasa de 16 se re-encola
        // con 0, así que el frente sigue avanzando y la cadena se completa.
        assert_eq!(world.applied.len(), 200);
    }

    /// A3: ningún tick cambia más de 512 celdas; lo recortado se entrega después sin pérdida.
    #[test]
    fn a3_el_tope_de_cambios_no_pierde_entregas() {
        let mut world = TestWorld::with_loaded([[0, 0, 0], [1, 0, 0]]);
        let mut cascade = Cascade::new(vec![Box::new(SandFall)]);
        // 600 celdas de arena con aire debajo, sembradas de golpe.
        for x in 0..600 {
            let cell = [x % 32, 1, x / 32];
            world.put(cell, SAND);
            cascade.seed(cell, 0);
        }
        let first = cascade.tick(&mut world, 1);
        assert_eq!(first.changes, MAX_CHANGES_PER_TICK, "tope de cambios");
        assert!(first.cut_changes > 0, "hubo que recortar");
        let second = cascade.tick(&mut world, 2);
        assert_eq!(
            first.changes + second.changes,
            600,
            "nada se pierde: lo recortado llega en el tick siguiente"
        );
        assert_eq!(world.applied.len(), 600);
    }

    /// A3 (secciones): con más de 8 secciones distintas, el tick solo ensucia 8 y el resto
    /// se entrega en los siguientes.
    #[test]
    fn a3_el_tope_de_secciones_reparte_los_cambios() {
        // Coordenadas de **sección** (la celda [s*32, 1, 0] cae en la sección [s, 0, 0]).
        let sections: Vec<[i32; 3]> = (0..20).map(|s| [s, 0, 0]).collect();
        let mut world = TestWorld::with_loaded(sections.iter().copied());
        let mut cascade = Cascade::new(vec![Box::new(SandFall)]);
        for section in &sections {
            // Una celda por sección: la primera de su columna.
            let cell = [section[0] * 32, 1, 0];
            world.put(cell, SAND);
            cascade.seed(cell, 0);
        }
        let first = cascade.tick(&mut world, 1);
        assert_eq!(first.changes, MAX_SECTIONS_PER_TICK, "8 secciones por tick");
        assert!(first.cut_sections > 0, "hubo que recortar secciones");
        let mut total = first.changes;
        for tick in 2..=4 {
            total += cascade.tick(&mut world, tick).changes;
        }
        assert_eq!(total, 20, "las 20 secciones se atienden en 3 ticks");
    }

    /// A5: mismo hash por tick en dos corridas y con las raíces barajadas.
    #[test]
    fn a5_el_hash_por_tick_no_depende_del_orden_de_las_raices() {
        fn run(shuffled: bool) -> Vec<u64> {
            let mut world = TestWorld::with_loaded([[0, 0, 0], [1, 0, 0]]);
            let mut cascade = Cascade::new(vec![Box::new(SandFall)]);
            let mut roots: Vec<[i32; 3]> = (0..40).map(|x| [x % 32, 1, x / 32]).collect();
            for root in &roots {
                world.put(*root, SAND);
            }
            if shuffled {
                roots.reverse();
            }
            for root in roots {
                cascade.seed(root, 0);
            }
            let mut hashes = Vec::new();
            for tick in 1..=6 {
                cascade.tick(&mut world, tick);
                hashes.push(cascade.hash());
            }
            hashes
        }
        assert_eq!(run(false), run(false), "dos corridas iguales");
        assert_eq!(run(false), run(true), "el orden de siembra no cambia nada");
    }

    /// R5: una regla nunca escribe en una sección no cargada; la entrega se descarta y se
    /// cuenta, y no se crea ningún override.
    #[test]
    fn r5_nunca_se_escribe_en_una_seccion_no_cargada() {
        // Solo la sección [0,0,0] está cargada; la semilla cae en [1,0,0], que no lo está.
        let mut world = TestWorld::with_loaded([[0, 0, 0]]);
        let mut cascade = Cascade::new(vec![Box::new(SandFall)]);
        cascade.seed([32, 1, 0], 0);
        let stats = cascade.tick(&mut world, 1);
        assert_eq!(stats.skipped_unloaded, 1);
        assert_eq!(stats.changes, 0);
        assert!(world.illegal.is_empty(), "no se intentó escribir");
        assert!(world.blocks.is_empty(), "no se creó ningún override");
    }

    /// Sin reglas el motor es inerte: drena el presupuesto **una vez** y no evalúa, no
    /// re-encola y no siembra nada. Es el estado por defecto (sin `--sim-blocks`) y el
    /// contrato de P5.1 que mantienen los bancos de la cola.
    #[test]
    fn sin_reglas_el_motor_no_cambia_nada() {
        let mut world = TestWorld::with_loaded([[0, 0, 0], [-1, 0, 0], [0, 0, -1]]);
        let mut cascade = Cascade::new(Vec::new());
        cascade.seed([0, 1, 0], 0);
        let stats = cascade.tick(&mut world, 1);
        assert_eq!(stats.changes, 0);
        assert_eq!(stats.drained, 1, "drena la entrega");
        assert_eq!(stats.evaluated, 0, "sin reglas no hay nada que evaluar");
        assert_eq!(stats.seeded, 0, "el motor inerte no re-encola nada");
        assert!(world.applied.is_empty());
        assert_eq!(cascade.queue_len(), 0, "la cola queda vacía");
    }

    /// A3 (off-by-one): con 600 celdas **no adyacentes** el tick 1 aplica 512 cambios y el
    /// tick 2 exactamente los 88 restantes.
    ///
    /// Antes la celda nº 513 se perdía: `index` ya se había incrementado, así que el recorte
    /// `&self.pending[index..]` dejaba fuera la entrega que acababa de disparar la regla, y
    /// esa celda ni se aplicaba ni se re-encolaba. Con las 600 celdas contiguas del banco
    /// anterior no se veía porque el cambio de la 511 sembraba como vecina a la 512.
    #[test]
    fn a3_el_recorte_no_pierde_la_entrega_que_dispara_el_tope() {
        let mut world = TestWorld::with_loaded([[0, 0, 0]]);
        let mut cascade = Cascade::new(vec![Box::new(SandFall)]);
        // Rejilla de paso 2 en los tres ejes (x y z pares, y impar): 16 × 16 × 3 = 768
        // posiciones distintas dentro de la sección [0, 0, 0], de las que se usan 600. Dos
        // celdas nunca difieren en 1 en un solo eje, así que ninguna es vecina de otra.
        let cells: Vec<[i32; 3]> = (0..600)
            .map(|x| [2 * (x % 16), 1 + 2 * (x / 256), 2 * ((x / 16) % 16)])
            .collect();
        // Ninguna celda es vecina de otra: el recorte no puede "salvarse" porque un cambio
        // siembre a la siguiente.
        for (index, first) in cells.iter().enumerate() {
            for second in &cells[index + 1..] {
                let distance: i32 = (0..3).map(|axis| (first[axis] - second[axis]).abs()).sum();
                assert_ne!(distance, 1, "las celdas {first:?} y {second:?} son vecinas");
            }
        }
        for &cell in &cells {
            world.put(cell, SAND);
            cascade.seed(cell, 0);
        }
        let first = cascade.tick(&mut world, 1);
        assert_eq!(first.changes, MAX_CHANGES_PER_TICK, "tope de cambios");
        assert_eq!(
            first.cut_changes, 88,
            "se recortan exactamente las 88 restantes"
        );
        let second = cascade.tick(&mut world, 2);
        assert_eq!(second.changes, 88, "el tick 2 aplica las 88 restantes");
        assert_eq!(first.changes + second.changes, 600, "512 + 88 = 600");
        assert_eq!(world.applied.len(), 600, "ninguna entrega se pierde");
        assert_eq!(cascade.queue_len(), 0, "la cola queda vacía");
    }

    /// P3: la gravedad **mueve** la arena a la celda inferior. Con `Clear` se evaporaría (el
    /// destino sigue en aire) y con `Set` en el destino se duplicaría (al evaluar el origen ya
    /// vería el bloque debajo); `Move` la conserva.
    #[test]
    fn la_gravedad_mueve_la_arena_sin_evaporarla_ni_duplicarla() {
        let mut world = TestWorld::with_loaded([[0, 0, 0]]);
        world.put([0, 0, 0], STONE);
        world.put([0, 5, 0], SAND);
        let mut cascade = Cascade::new(vec![Box::new(Gravity)]);
        cascade.seed([0, 5, 0], 0);
        let mut ticks = 0;
        while world.blocks.get(&[0, 1, 0]) != Some(&SAND) && ticks < 20 {
            ticks += 1;
            cascade.tick(&mut world, ticks);
        }
        assert_eq!(
            world.blocks.get(&[0, 1, 0]),
            Some(&SAND),
            "la arena cae hasta el suelo"
        );
        assert_eq!(
            world.blocks.get(&[0, 5, 0]),
            None,
            "la celda de origen queda vacía"
        );
        assert_eq!(
            world
                .blocks
                .values()
                .filter(|&&block| block == SAND)
                .count(),
            1,
            "ni se evapora ni se duplica: sigue habiendo una sola celda de arena"
        );
        assert!(world.illegal.is_empty(), "R5: nunca se escribió fuera");
    }

    /// D7: la grava se comporta igual que la arena y el movimiento conserva los 5 bits de estado
    /// (no lo normaliza a estado 0).
    #[test]
    fn la_gravedad_mueve_la_grava_igual_que_la_arena_y_conserva_su_estado() {
        let mut world = TestWorld::with_loaded([[0, 0, 0]]);
        // Suelo de piedra bajo cada columna: los dos bloques caen dos celdas y se paran encima.
        world.put([1, 0, 0], STONE);
        world.put([2, 0, 0], STONE);
        // El estado es parte del id: la regla tiene que moverlo tal cual, no como material puro.
        let sand = crate::with_state(SAND, 5);
        let gravel = crate::with_state(crate::GRAVEL, 13);
        world.put([1, 3, 0], sand);
        world.put([2, 3, 0], gravel);
        let mut cascade = Cascade::new(vec![Box::new(Gravity)]);
        cascade.seed([1, 3, 0], 0);
        cascade.seed([2, 3, 0], 0);
        for tick in 1..=10 {
            cascade.tick(&mut world, tick);
        }
        assert_eq!(
            world.blocks.get(&[1, 1, 0]),
            Some(&sand),
            "la arena cae y conserva su estado de 5 bits"
        );
        assert_eq!(
            world.blocks.get(&[2, 1, 0]),
            Some(&gravel),
            "la grava cae igual que la arena y conserva su estado"
        );
        assert_eq!(
            world.blocks.get(&[1, 3, 0]),
            None,
            "la celda de origen queda vacía"
        );
        assert_eq!(
            world.blocks.get(&[2, 3, 0]),
            None,
            "la celda de origen queda vacía"
        );
        assert_eq!(crate::state_of(gravel), 13, "el estado viaja en el id");
        assert!(world.illegal.is_empty(), "R5: nunca se escribió fuera");
    }

    /// D7: una columna apilada de arena y grava cae entera hasta el suelo conservando el orden
    /// vertical y el número exacto de bloques (ni se evapora ni se duplica ninguno).
    #[test]
    fn una_columna_apilada_de_arena_y_grava_cae_entera_y_conserva_el_orden() {
        // 40 bloques sobre un hueco de 6: la columna cruza de la sección 0 a la 1.
        const HUECO: i32 = 6;
        const BLOQUES: i32 = 40;
        let mut world = TestWorld::with_loaded([[0, 0, 0], [0, 1, 0]]);
        world.put([0, 0, 0], STONE);
        let mut columna = Vec::with_capacity(BLOQUES as usize);
        for index in 0..BLOQUES {
            let block = if index % 2 == 0 { SAND } else { crate::GRAVEL };
            world.put([0, HUECO + 1 + index, 0], block);
            columna.push(block);
        }
        let mut cascade = Cascade::new(vec![Box::new(Gravity)]);
        cascade.seed([0, HUECO + 1, 0], 0);
        for tick in 1..=60 {
            cascade.tick(&mut world, tick);
        }
        // El orden vertical se conserva: el bloque de abajo (índice 0) acaba en y = 1 y cada
        // uno de los de arriba, justo encima.
        for (index, block) in columna.iter().enumerate() {
            assert_eq!(
                world.blocks.get(&[0, 1 + index as i32, 0]),
                Some(block),
                "el bloque {index} conserva su altura relativa"
            );
        }
        // Número exacto: 20 de arena y 20 de grava, ni uno más.
        let arena = world
            .blocks
            .values()
            .filter(|&&block| crate::same_material(block, SAND))
            .count();
        let grava = world
            .blocks
            .values()
            .filter(|&&block| crate::same_material(block, crate::GRAVEL))
            .count();
        assert_eq!(arena, (BLOQUES / 2) as usize, "ni se evapora ni se duplica");
        assert_eq!(grava, (BLOQUES / 2) as usize, "ni se evapora ni se duplica");
        // La columna cayó HUECO celdas: 40 movimientos por celda de caída.
        assert_eq!(
            world.applied.len(),
            (BLOQUES * HUECO) as usize,
            "un movimiento por bloque y celda de caída"
        );
        assert!(world.illegal.is_empty(), "R5: nunca se escribió fuera");
        assert_eq!(cascade.queue_len(), 0, "la cola queda vacía");
    }

    /// R5 con movimiento: si el destino no está cargado no se escribe **nada** (ni el origen).
    #[test]
    fn r5_un_movimiento_con_destino_no_cargado_no_escribe_nada() {
        // Solo la sección [0, 0, 0] está cargada; el destino cae en la sección [0, -1, 0].
        let mut world = TestWorld::with_loaded([[0, 0, 0]]);
        world.put([0, 1, 0], SAND);
        let mut cascade = Cascade::new(vec![Box::new(MoveTo([0, -1, 0]))]);
        cascade.seed([0, 1, 0], 0);
        let stats = cascade.tick(&mut world, 1);
        assert_eq!(stats.changes, 0);
        assert!(
            stats.skipped_unloaded > 0,
            "el destino no cargado se cuenta"
        );
        assert_eq!(
            world.blocks.get(&[0, 1, 0]),
            Some(&SAND),
            "el origen no se vació"
        );
        assert!(world.illegal.is_empty(), "no se intentó escribir");
    }
}
