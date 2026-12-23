//! Degradación local de bloques en contacto con agua (F9, criterio 4 de ADR-001).
//!
//! Una celda de arcilla ([`crate::CLAY`]) adyacente ortogonalmente a agua programa un evento
//! local en una [`EventQueue`] determinista con una demora entera variable derivada de
//! `(semilla, celda)`. Al vencer el plazo, si la arcilla sigue en contacto con agua, el material
//! restante se transforma en arena ([`crate::SAND`]) y conserva la forma de la celda.
//!
//! Invariantes (ADR-001 §2.2, §3.2, §4 y §4-bis; AGENTS §9):
//!
//! * **Evento local, nunca barrido por tick:** en reposo el coste es `O(1)` (un `peek`).
//! * **Nunca en el mismo tick en que se moja:** [`MIN_DELAY_TICKS`] `>= 1`.
//! * **Orden canónico `(at_tick, x, y, z)`:** los eventos del mismo tick se procesan siempre en
//!   orden de coordenada de mundo, sin `HashMap` ni RNG mutable.
//! * **Presupuesto por tick:** como mucho [`MAX_DEGRADES_PER_TICK`] bloques y
//!   [`MAX_DEGRADE_SECTIONS_PER_TICK`] secciones distintas por tick; lo excedente se difiere al
//!   siguiente tick conservando su `at_tick` original.
//! * **Persistencia sin formato nuevo:** se guarda como [`PendingEvent`] con
//!   `kind = DEGRADE_EVENT_KIND` (`2`) en el registro v2/v3 existente.

use std::collections::{BTreeMap, BTreeSet};

use crate::boxels::{CellParts, UNITS};
use crate::save::PendingEvent;
use crate::sim::schedule::{EventQueue, EVENTS_PER_TICK_CAP};
use crate::{BlockId, CLAY, SAND, SEC, SEC_VOLUME};

/// Tipo de evento del registro v2/v3 para la degradación de arcilla (0 = horno, 1 = cultivo).
pub const DEGRADE_EVENT_KIND: u16 = 2;

/// Demora mínima antes de degradarse (20 ticks = 1 s a 20 Hz).
///
/// Estrictamente positiva para cumplir ADR-001 §2.2: un bloque nunca se degrada en el mismo
/// tick en que entra en contacto con el agua.
pub const MIN_DELAY_TICKS: u64 = 20;

/// Variación determinista adicional por `(semilla, celda)` en `0..DELAY_JITTER_TICKS`.
///
/// Rango total: `20..=119` ticks (`1,0..=5,95` s a 20 Hz).
pub const DELAY_JITTER_TICKS: u64 = 100;

/// Tope de bloques degradados por tick.
pub const MAX_DEGRADES_PER_TICK: usize = 64;

/// Tope de secciones distintas modificadas por degradación en un mismo tick (ADR-001 §4-bis:
/// presupuesto duro de `<= 2` secciones re-malladas por tick).
pub const MAX_DEGRADE_SECTIONS_PER_TICK: usize = 2;

/// Destino de degradación de un bloque en contacto con agua (ADR-001 §2.2).
///
/// Se consulta por **material** (el estado de 5 bits no altera la regla). Alcance exclusivo de
/// F9 criterio 4: `CLAY -> SAND`.
#[must_use]
#[inline]
pub const fn water_degrade_target(block: BlockId) -> Option<BlockId> {
    if crate::same_material(block, CLAY) {
        Some(SAND)
    } else {
        None
    }
}

/// Destino de degradación de una celda que contiene piezas de arcilla.
pub fn water_degrade_target_for_parts(parts: &CellParts) -> Option<BlockId> {
    parts
        .pieces()
        .iter()
        .find_map(|piece| water_degrade_target(piece.block))
}

/// Comprueba si alguna pieza de arcilla llega a la cara en dirección de la vecina ortogonal.
pub fn clay_touches_face(parts: &CellParts, offset: [i32; 3]) -> bool {
    parts.pieces().iter().any(|piece| {
        water_degrade_target(piece.block).is_some()
            && offset
                .iter()
                .enumerate()
                .any(|(axis, direction)| match direction {
                    -1 => piece.bounds.min()[axis] == 0,
                    1 => piece.bounds.max()[axis] == UNITS,
                    _ => false,
                })
    })
}

/// Convierte la arcilla de una celda en el material del evento y conserva huecos y otras piezas.
pub fn water_degrade_parts(parts: &CellParts, target: BlockId) -> Option<CellParts> {
    parts.replace_material(CLAY, target)
}

/// Mezcla SplitMix64 (pura, entera y sin estado).
const fn mix(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

/// Ticks que tarda la arcilla en `cell` en degradarse a arena tras mojarse con la semilla
/// `seed` del mundo.
///
/// Pura, entera y determinista: devuelve siempre un valor en
/// `MIN_DELAY_TICKS..MIN_DELAY_TICKS + DELAY_JITTER_TICKS`.
#[must_use]
pub const fn delay_ticks(seed: u64, cell: [i32; 3]) -> u64 {
    const DOMAIN: u64 = 0x434C_4159_5F53_414E;
    let x = (cell[0] as u32) as u64;
    let y = (cell[1] as u32) as u64;
    let z = (cell[2] as u32) as u64;
    let hash = mix(seed ^ DOMAIN ^ mix(x ^ mix(y ^ mix(z))));
    MIN_DELAY_TICKS + (hash % DELAY_JITTER_TICKS)
}

/// Coordenada de sección de una celda de mundo.
#[inline]
fn section_of(cell: [i32; 3]) -> [i32; 3] {
    cell.map(|v| v.div_euclid(SEC as i32))
}

/// Índice lineal de una celda dentro de su sección (orden de [`crate::idx`]).
#[inline]
fn local_index(cell: [i32; 3]) -> u16 {
    let [x, y, z] = cell.map(|v| v.rem_euclid(SEC as i32) as usize);
    crate::idx(x, y, z) as u16
}

/// Celda de mundo a partir de su sección y su índice lineal local.
#[inline]
fn cell_of(section: [i32; 3], index: u16) -> [i32; 3] {
    let index = i32::from(index);
    let local = [index & 31, index >> 10, (index >> 5) & 31];
    std::array::from_fn(|axis| section[axis] * SEC as i32 + local[axis])
}

/// Estado pendiente de una celda de arcilla programada para degradarse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingDegrade {
    at_tick: u64,
    target: BlockId,
    /// Token vigente en la `EventQueue`; `0` cuando la sección está descargada o la celda está
    /// aparcada esperando a que cargue una sección vecina (conservando su `at_tick` original).
    token: u64,
}

/// Resultado de evaluar un evento vencido de degradación en [`DegradeField::tick`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DegradeStep {
    /// Arcilla en contacto comprobado con agua: transformada en `SAND`.
    Applied,
    /// Comprobado seco o ya no queda arcilla: cancelar sin editar.
    Cancel,
    /// Queda arcilla y al menos una de sus caras tiene una vecina sin cargar:
    /// conservar el evento y su `at_tick` original aparcado hasta que llegue esa vecina.
    DeferUnknown,
}

impl PendingDegrade {
    /// Tick absoluto en que se aplicará la degradación si siguen vigentes las condiciones.
    #[must_use]
    pub const fn at_tick(self) -> u64 {
        self.at_tick
    }

    /// Bloque destino (`SAND`).
    #[must_use]
    pub const fn target(self) -> BlockId {
        self.target
    }
}

/// Registro persistible de una degradación pendiente en una columna (para `ColumnCapture`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DegradeRecord {
    pub sy: i32,
    pub cell: u16,
    pub at_tick: u64,
    pub target: BlockId,
}

impl DegradeRecord {
    /// Convierte el registro al [`PendingEvent`] del formato v2/v3 (`kind = DEGRADE_EVENT_KIND`).
    #[must_use]
    pub const fn to_event(self) -> PendingEvent {
        PendingEvent {
            at_tick: self.at_tick,
            kind: DEGRADE_EVENT_KIND,
            sy: self.sy,
            cell: self.cell,
            payload: self.target as u64,
        }
    }

    /// Reconstruye un registro desde un [`PendingEvent`]; devuelve `None` si el evento pertenece
    /// a otro sistema o trae un índice/destino no soportado.
    #[must_use]
    pub fn from_event(event: &PendingEvent) -> Option<Self> {
        if event.kind != DEGRADE_EVENT_KIND || usize::from(event.cell) >= SEC_VOLUME {
            return None;
        }
        let target = BlockId::try_from(event.payload).ok()?;
        if target != SAND {
            return None;
        }
        Some(Self {
            sy: event.sy,
            cell: event.cell,
            at_tick: event.at_tick,
            target,
        })
    }
}

/// Entrada encolada en [`EventQueue`]. La validez se comprueba por `token` contra `sections`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScheduledDegrade {
    at_tick: u64,
    cell: [i32; 3],
    token: u64,
}

/// Calendario determinista de degradación local de arcilla por sección.
///
/// Las secciones descargadas conservan sus eventos pendientes (para guardado y recarga), pero
/// solo las cargadas permanecen activas en la [`EventQueue`].
#[derive(Default)]
pub struct DegradeField {
    seed: u64,
    sections: BTreeMap<[i32; 3], BTreeMap<u16, PendingDegrade>>,
    loaded: BTreeSet<[i32; 3]>,
    queue: EventQueue<ScheduledDegrade>,
    next_token: u64,
    live_queued: usize,
    dirty_columns: BTreeSet<[i32; 2]>,
    scratch: Vec<ScheduledDegrade>,
}

impl DegradeField {
    /// Campo vacío con la semilla del mundo.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            ..Self::default()
        }
    }

    /// Semilla usada para los temporizadores nuevos.
    #[must_use]
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Fija la semilla del mundo (solo afecta a eventos programados a partir de ahora).
    pub fn reseed(&mut self, seed: u64) {
        self.seed = seed;
    }

    /// Número total de eventos pendientes (secciones cargadas y descargadas).
    #[must_use]
    pub fn len(&self) -> usize {
        self.sections.values().map(BTreeMap::len).sum()
    }

    /// ¿No hay ninguna degradación pendiente?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }

    /// Eventos activos en secciones cargadas.
    #[must_use]
    pub fn scheduled(&self) -> usize {
        self.live_queued
    }

    /// Estado pendiente de una celda, si existe.
    #[must_use]
    pub fn get(&self, cell: [i32; 3]) -> Option<PendingDegrade> {
        self.sections
            .get(&section_of(cell))?
            .get(&local_index(cell))
            .copied()
    }

    fn alloc_token(&mut self) -> u64 {
        self.next_token = self.next_token.wrapping_add(1);
        if self.next_token == 0 {
            self.next_token = 1;
        }
        self.next_token
    }

    fn enqueue_live(&mut self, at_tick: u64, cell: [i32; 3]) -> u64 {
        let token = self.alloc_token();
        self.queue.push(
            at_tick,
            ScheduledDegrade {
                at_tick,
                cell,
                token,
            },
        );
        self.live_queued += 1;
        token
    }

    /// Reconstruye la cola desde las entradas vivas cuando se acumulan entradas canceladas.
    fn maybe_compact_queue(&mut self) {
        if self.queue.len() <= self.live_queued.saturating_mul(2).saturating_add(64) {
            return;
        }
        self.queue.clear();
        let mut live: Vec<(u64, [i32; 3], [i32; 3], u16)> = Vec::with_capacity(self.live_queued);
        for (&section, cells) in &self.sections {
            if !self.loaded.contains(&section) {
                continue;
            }
            for (&local, pending) in cells {
                // Respetar entradas aparcadas (`token == 0`) a la espera de una vecina.
                if pending.token == 0 {
                    continue;
                }
                live.push((pending.at_tick, cell_of(section, local), section, local));
            }
        }
        live.sort_unstable_by_key(|&(at_tick, cell, _, _)| (at_tick, cell));
        self.live_queued = 0;
        for (at_tick, cell, section, local) in live {
            let token = self.enqueue_live(at_tick, cell);
            if let Some(pending) = self
                .sections
                .get_mut(&section)
                .and_then(|cells| cells.get_mut(&local))
            {
                pending.token = token;
            }
        }
    }

    /// Programa la degradación de `cell` a `target` si su sección está cargada y la celda no
    /// tenía ya un evento pendiente.
    ///
    /// Devuelve `Some(at_tick)` solo si se programó un evento nuevo; si ya había uno pendiente
    /// conserva su fecha original sin duplicar ni reiniciar el temporizador (y si estaba aparcado
    /// por vecina sin cargar, lo reactiva en la cola con su `at_tick` original).
    pub fn schedule(&mut self, cell: [i32; 3], target: BlockId, now: u64) -> Option<u64> {
        let section = section_of(cell);
        if !self.loaded.contains(&section) || target != SAND {
            return None;
        }
        let local = local_index(cell);
        if let Some(existing) = self
            .sections
            .get(&section)
            .and_then(|cells| cells.get(&local))
            .copied()
        {
            if existing.token == 0 {
                let token = self.enqueue_live(existing.at_tick, cell);
                if let Some(pending) = self
                    .sections
                    .get_mut(&section)
                    .and_then(|cells| cells.get_mut(&local))
                {
                    pending.token = token;
                }
            }
            return None;
        }
        let at_tick = now.saturating_add(delay_ticks(self.seed, cell));
        let token = self.enqueue_live(at_tick, cell);
        self.sections.entry(section).or_default().insert(
            local,
            PendingDegrade {
                at_tick,
                target,
                token,
            },
        );
        self.dirty_columns.insert([section[0], section[2]]);
        Some(at_tick)
    }

    /// Cancela un evento pendiente de `cell` (porque desapareció el agua o la arcilla se rompió
    /// o sustituyó). Devuelve `true` si existía un evento pendiente.
    pub fn cancel(&mut self, cell: [i32; 3]) -> bool {
        let section = section_of(cell);
        let local = local_index(cell);
        let Some(cells) = self.sections.get_mut(&section) else {
            return false;
        };
        let Some(removed) = cells.remove(&local) else {
            return false;
        };
        if cells.is_empty() {
            self.sections.remove(&section);
        }
        if removed.token != 0 {
            self.live_queued = self.live_queued.saturating_sub(1);
        }
        self.dirty_columns.insert([section[0], section[2]]);
        self.maybe_compact_queue();
        true
    }

    /// Marca `section` como cargada y reactiva en la cola cualquier evento pendiente que tuviera.
    pub fn load_section(&mut self, section: [i32; 3]) {
        if !self.loaded.insert(section) {
            return;
        }
        let mut to_queue: Vec<(u64, [i32; 3], u16)> = match self.sections.get(&section) {
            Some(cells) => cells
                .iter()
                .map(|(&local, pending)| (pending.at_tick, cell_of(section, local), local))
                .collect(),
            None => return,
        };
        to_queue.sort_unstable_by_key(|&(at_tick, cell, _)| (at_tick, cell));
        for (at_tick, cell, local) in to_queue {
            let token = self.enqueue_live(at_tick, cell);
            if let Some(pending) = self
                .sections
                .get_mut(&section)
                .and_then(|cells| cells.get_mut(&local))
            {
                pending.token = token;
            }
        }
    }

    /// Marca `section` como descargada: saca sus eventos de la cola activa pero los conserva
    /// para guardado y recarga.
    pub fn unload_section(&mut self, section: [i32; 3]) {
        if !self.loaded.remove(&section) {
            return;
        }
        if let Some(cells) = self.sections.get_mut(&section) {
            for pending in cells.values_mut() {
                if pending.token != 0 {
                    pending.token = 0;
                    self.live_queued = self.live_queued.saturating_sub(1);
                }
            }
        }
        self.maybe_compact_queue();
    }

    /// Importa eventos guardados (`kind = DEGRADE_EVENT_KIND`) de una columna. Ignora eventos
    /// de otros sistemas y entradas inválidas.
    pub fn import(&mut self, column: [i32; 2], events: &[PendingEvent]) {
        let mut records: Vec<(DegradeRecord, [i32; 3], [i32; 3])> = events
            .iter()
            .filter_map(|event| {
                let record = DegradeRecord::from_event(event)?;
                let section = [column[0], record.sy, column[1]];
                let cell = cell_of(section, record.cell);
                Some((record, section, cell))
            })
            .collect();
        records.sort_unstable_by_key(|&(record, _, cell)| (record.at_tick, cell));
        for (record, section, cell) in records {
            let prev = self
                .sections
                .entry(section)
                .or_default()
                .remove(&record.cell);
            if let Some(prev) = prev {
                if prev.token != 0 {
                    self.live_queued = self.live_queued.saturating_sub(1);
                }
            }
            let token = if self.loaded.contains(&section) {
                self.enqueue_live(record.at_tick, cell)
            } else {
                0
            };
            self.sections.entry(section).or_default().insert(
                record.cell,
                PendingDegrade {
                    at_tick: record.at_tick,
                    target: record.target,
                    token,
                },
            );
        }
        self.maybe_compact_queue();
    }

    /// Celdas con degradación pendiente dentro de `section` (`O(pendientes en section)`).
    #[must_use]
    pub fn section_pending(&self, section: [i32; 3]) -> Vec<[i32; 3]> {
        let Some(cells) = self.sections.get(&section) else {
            return Vec::new();
        };
        let mut out: Vec<[i32; 3]> = cells.keys().map(|&local| cell_of(section, local)).collect();
        out.sort_unstable();
        out
    }

    /// Celdas con degradación pendiente dentro de `section` cuya coordenada local en `axis`
    /// (`0 = x`, `1 = y`, `2 = z`) coincide con `face_coord` (`0` o `31`).
    ///
    /// Coste `O(pendientes en section)`: no barre el mundo ni el terreno de la sección.
    #[must_use]
    pub fn border_pending(&self, section: [i32; 3], axis: usize, face_coord: u8) -> Vec<[i32; 3]> {
        let Some(cells) = self.sections.get(&section) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for &local in cells.keys() {
            let x = (local & 31) as u8;
            let z = ((local >> 5) & 31) as u8;
            let y = (local >> 10) as u8;
            let coord = match axis {
                0 => x,
                1 => y,
                _ => z,
            };
            if coord == face_coord {
                out.push(cell_of(section, local));
            }
        }
        out.sort_unstable();
        out
    }

    /// Procesa los eventos vencidos (`at_tick <= now`) en orden canónico `(at_tick, x, y, z)`,
    /// respetando el presupuesto por tick (`max_changes`, `max_sections`).
    ///
    /// Por cada evento vencido vivo:
    /// * [`DegradeStep::Applied`]: se retira el evento y `cell` entra en la lista devuelta (sin
    ///   doble disparo);
    /// * [`DegradeStep::Cancel`]: el contacto está comprobado seco o ya no queda arcilla;
    ///   el evento se cancela sin emitir edición;
    /// * [`DegradeStep::DeferUnknown`]: alguna cara vecina aún no está cargada; el evento se
    ///   conserva aparcado (`token = 0`) con su `at_tick` original hasta que cargue esa vecina;
    /// * si se alcanza el tope de bloques o secciones del tick, los eventos vencidos restantes
    ///   se reencolan con su `at_tick` original para el siguiente tick.
    pub fn tick(
        &mut self,
        now: u64,
        max_changes: usize,
        max_sections: usize,
        mut try_apply: impl FnMut([i32; 3], BlockId) -> DegradeStep,
    ) -> Vec<[i32; 3]> {
        if max_changes == 0 || max_sections == 0 {
            return Vec::new();
        }
        let mut applied = Vec::new();
        let mut touched_sections = BTreeSet::new();
        let mut scratch = std::mem::take(&mut self.scratch);
        let mut raw_popped = 0usize;

        while applied.len() < max_changes && raw_popped < EVENTS_PER_TICK_CAP {
            let Some(next_at) = self.queue.next_tick() else {
                break;
            };
            if next_at > now {
                break;
            }
            scratch.clear();
            let popped =
                self.queue
                    .drain_due(next_at, EVENTS_PER_TICK_CAP - raw_popped, &mut scratch);
            if popped == 0 {
                break;
            }
            raw_popped += popped;

            // Filtra entradas obsoletas o de secciones descargadas y ordena por `(x, y, z)`.
            let mut due: Vec<([i32; 3], BlockId)> = Vec::new();
            for entry in scratch.drain(..) {
                let section = section_of(entry.cell);
                if entry.token == 0 || !self.loaded.contains(&section) {
                    continue;
                }
                let local = local_index(entry.cell);
                let Some(pending) = self
                    .sections
                    .get(&section)
                    .and_then(|cells| cells.get(&local))
                    .copied()
                else {
                    continue;
                };
                if pending.token != entry.token {
                    continue;
                }
                due.push((entry.cell, pending.target));
            }
            due.sort_unstable_by_key(|&(cell, _)| cell);

            let mut deferred_from: Option<usize> = None;
            for (index, &(cell, target)) in due.iter().enumerate() {
                let section = section_of(cell);
                let over_changes = applied.len() >= max_changes;
                let over_sections =
                    touched_sections.len() >= max_sections && !touched_sections.contains(&section);
                if over_changes || over_sections {
                    deferred_from = Some(index);
                    break;
                }

                // Desengancha de la cola antes de evaluar; si el contacto es indeterminado
                // permanece aparcado (`token = 0`) con su `at_tick` intacto.
                let local = local_index(cell);
                if let Some(pending) = self
                    .sections
                    .get_mut(&section)
                    .and_then(|cells| cells.get_mut(&local))
                {
                    if pending.token != 0 {
                        pending.token = 0;
                        self.live_queued = self.live_queued.saturating_sub(1);
                    }
                }

                match try_apply(cell, target) {
                    DegradeStep::Applied => {
                        if let Some(cells) = self.sections.get_mut(&section) {
                            cells.remove(&local);
                            if cells.is_empty() {
                                self.sections.remove(&section);
                            }
                        }
                        self.dirty_columns.insert([section[0], section[2]]);
                        touched_sections.insert(section);
                        applied.push(cell);
                    }
                    DegradeStep::Cancel => {
                        if let Some(cells) = self.sections.get_mut(&section) {
                            cells.remove(&local);
                            if cells.is_empty() {
                                self.sections.remove(&section);
                            }
                        }
                        self.dirty_columns.insert([section[0], section[2]]);
                    }
                    DegradeStep::DeferUnknown => {}
                }
            }

            if let Some(start) = deferred_from {
                for &(cell, _) in &due[start..] {
                    let section = section_of(cell);
                    let local = local_index(cell);
                    let token = self.alloc_token();
                    self.queue.push(
                        next_at,
                        ScheduledDegrade {
                            at_tick: next_at,
                            cell,
                            token,
                        },
                    );
                    if let Some(pending) = self
                        .sections
                        .get_mut(&section)
                        .and_then(|cells| cells.get_mut(&local))
                    {
                        pending.token = token;
                    }
                }
                break;
            }
        }

        self.scratch = scratch;
        applied
    }

    /// Eventos pendientes de una columna en orden canónico `(at_tick, sy, cell)`.
    #[must_use]
    pub fn column(&self, column: [i32; 2]) -> Vec<DegradeRecord> {
        let mut records: Vec<DegradeRecord> = self
            .sections
            .range([column[0], i32::MIN, column[1]]..=[column[0], i32::MAX, column[1]])
            .filter(|(section, _)| section[2] == column[1])
            .flat_map(|(section, cells)| {
                cells.iter().map(|(&cell, &pending)| DegradeRecord {
                    sy: section[1],
                    cell,
                    at_tick: pending.at_tick,
                    target: pending.target,
                })
            })
            .collect();
        records.sort_unstable_by_key(|r| (r.at_tick, r.sy, r.cell));
        records
    }

    /// Columnas cuya lista de eventos pendientes cambió desde la última llamada.
    pub fn take_dirty_columns(&mut self) -> BTreeSet<[i32; 2]> {
        std::mem::take(&mut self.dirty_columns)
    }

    /// Huella FNV-1a determinista de los eventos pendientes (independiente de tokens/cola).
    #[must_use]
    pub fn hash(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut eat = |value: u64| {
            for byte in value.to_le_bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        };
        for (&section, cells) in &self.sections {
            for (&local, &pending) in cells {
                let cell = cell_of(section, local);
                for axis in cell {
                    eat(u64::from(axis as u32));
                }
                eat(pending.at_tick);
                eat(u64::from(pending.target));
            }
        }
        hash
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{with_state, AIR, DIRT, STONE};

    #[test]
    fn tabla_de_degradacion_solo_transforma_arcilla_a_arena() {
        assert_eq!(water_degrade_target(CLAY), Some(SAND));
        assert_eq!(water_degrade_target(with_state(CLAY, 7)), Some(SAND));
        for other in [AIR, STONE, DIRT, SAND, crate::WATER, crate::GRAVEL] {
            assert_eq!(water_degrade_target(other), None, "bloque {other}");
        }
    }

    #[test]
    fn temporizador_es_reproducible_variable_y_nunca_cero() {
        let mut delays_a = BTreeSet::new();
        for x in 0..32 {
            let cell = [x, 10, -x * 3];
            let d1 = delay_ticks(42, cell);
            let d2 = delay_ticks(42, cell);
            assert_eq!(d1, d2, "misma semilla y celda");
            assert!(
                (MIN_DELAY_TICKS..MIN_DELAY_TICKS + DELAY_JITTER_TICKS).contains(&d1),
                "demora fuera de rango: {d1}"
            );
            delays_a.insert(d1);
        }
        assert!(
            delays_a.len() >= 10,
            "las demoras deben variar según la posición: {delays_a:?}"
        );
        // Distinta semilla produce distribución distinta.
        let same_across_seeds =
            (0..16).all(|x| delay_ticks(42, [x, 5, 0]) == delay_ticks(99, [x, 5, 0]));
        assert!(
            !same_across_seeds,
            "distinta semilla debe variar el temporizador"
        );
    }

    #[test]
    fn programar_dos_veces_no_reinicia_ni_duplica_y_nunca_dispara_en_el_mismo_tick() {
        let mut field = DegradeField::new(7);
        field.load_section([0, 0, 0]);
        let cell = [4, 2, 6];
        let at = field.schedule(cell, SAND, 10).expect("programado");
        assert!(at >= 10 + MIN_DELAY_TICKS);
        // Un segundo mojado no cambia el plazo ni duplica la entrada.
        assert_eq!(field.schedule(cell, SAND, 15), None);
        assert_eq!(field.len(), 1);
        assert_eq!(field.scheduled(), 1);
        assert_eq!(field.get(cell).expect("pendiente").at_tick(), at);

        let mut writes = 0usize;
        for now in 10..at {
            let done = field.tick(
                now,
                MAX_DEGRADES_PER_TICK,
                MAX_DEGRADE_SECTIONS_PER_TICK,
                |_, _| {
                    writes += 1;
                    DegradeStep::Applied
                },
            );
            assert!(
                done.is_empty(),
                "no debe disparar antes de {at} (now={now})"
            );
        }
        let done = field.tick(
            at,
            MAX_DEGRADES_PER_TICK,
            MAX_DEGRADE_SECTIONS_PER_TICK,
            |_, _| {
                writes += 1;
                DegradeStep::Applied
            },
        );
        assert_eq!(done, vec![cell]);
        assert_eq!(writes, 1);
        assert!(field.is_empty());
        assert_eq!(field.scheduled(), 0);

        // Ticks posteriores nunca emiten ediciones duplicadas.
        for now in at + 1..=at + 200 {
            let again = field.tick(
                now,
                MAX_DEGRADES_PER_TICK,
                MAX_DEGRADE_SECTIONS_PER_TICK,
                |_, _| {
                    writes += 1;
                    DegradeStep::Applied
                },
            );
            assert!(again.is_empty());
        }
        assert_eq!(writes, 1);
    }

    #[test]
    fn cancelar_y_reprogramar_invalida_el_evento_anterior() {
        let mut field = DegradeField::new(123);
        field.load_section([0, 0, 0]);
        let cell = [3, 5, 7];
        let first_at = field.schedule(cell, SAND, 10).expect("primer evento");
        assert!(field.cancel(cell));
        assert!(!field.cancel(cell));
        assert!(field.is_empty());

        let second_at = field.schedule(cell, SAND, 25).expect("segundo evento");
        assert_eq!(second_at, first_at + 15);
        // Al pasar el primer plazo no debe disparar nada.
        let mut applied = Vec::new();
        for now in 10..second_at {
            applied.extend(field.tick(
                now,
                MAX_DEGRADES_PER_TICK,
                MAX_DEGRADE_SECTIONS_PER_TICK,
                |_, _| DegradeStep::Applied,
            ));
        }
        assert!(applied.is_empty());
        let done = field.tick(
            second_at,
            MAX_DEGRADES_PER_TICK,
            MAX_DEGRADE_SECTIONS_PER_TICK,
            |_, _| DegradeStep::Applied,
        );
        assert_eq!(done, vec![cell]);
    }

    #[test]
    fn empates_en_el_mismo_tick_se_procesan_en_orden_canonico_xyz() {
        // Dos campos programan las mismas celdas en orden inverso para el mismo `at_tick`
        // mediante importación: ambos deben emitir en orden estrictamente creciente `(x, y, z)`.
        let cells = [[9, 1, 2], [2, 1, 9], [2, 0, 9], [2, 1, 3]];
        let events_a: Vec<PendingEvent> = cells
            .iter()
            .map(|&c| {
                DegradeRecord {
                    sy: 0,
                    cell: local_index(c),
                    at_tick: 50,
                    target: SAND,
                }
                .to_event()
            })
            .collect();
        let events_b: Vec<PendingEvent> = events_a.iter().rev().copied().collect();

        let mut a = DegradeField::new(1);
        let mut b = DegradeField::new(1);
        a.load_section([0, 0, 0]);
        b.load_section([0, 0, 0]);
        a.import([0, 0], &events_a);
        b.import([0, 0], &events_b);
        assert_eq!(a.hash(), b.hash());

        let out_a = a.tick(50, 64, 2, |_, _| DegradeStep::Applied);
        let out_b = b.tick(50, 64, 2, |_, _| DegradeStep::Applied);
        let mut expected = cells.to_vec();
        expected.sort_unstable();
        assert_eq!(out_a, expected);
        assert_eq!(out_b, expected);
    }

    #[test]
    fn tope_de_secciones_por_tick_difiere_sin_perder_ni_duplicar() {
        let mut field = DegradeField::new(5);
        for sx in 0..4 {
            field.load_section([sx, 0, 0]);
            let event = DegradeRecord {
                sy: 0,
                cell: local_index([sx * 32 + 1, 1, 1]),
                at_tick: 40,
                target: SAND,
            }
            .to_event();
            field.import([sx, 0], &[event]);
        }
        let tick1 = field.tick(40, MAX_DEGRADES_PER_TICK, 2, |_, _| DegradeStep::Applied);
        assert_eq!(tick1, vec![[1, 1, 1], [33, 1, 1]]);
        assert_eq!(field.len(), 2);

        let tick2 = field.tick(41, MAX_DEGRADES_PER_TICK, 2, |_, _| DegradeStep::Applied);
        assert_eq!(tick2, vec![[65, 1, 1], [97, 1, 1]]);
        assert!(field.is_empty());
    }

    #[test]
    fn eventos_de_guardado_hacen_ida_y_vuelta_y_rechazan_otros_sistemas_o_destinos() {
        let mut a = DegradeField::new(42);
        a.load_section([1, 2, -1]);
        let cell = [35, 70, -20];
        let at = a.schedule(cell, SAND, 100).expect("programado");
        let records = a.column([1, -1]);
        assert_eq!(records.len(), 1);
        let ev = records[0].to_event();
        assert_eq!(ev.kind, DEGRADE_EVENT_KIND);
        assert_eq!(ev.at_tick, at);
        assert_eq!(ev.sy, 2);

        // Eventos ajenos o corruptos se ignoran.
        let foreign = PendingEvent {
            kind: crate::sim::plants::PLANT_EVENT_KIND,
            ..ev
        };
        let bad_target = PendingEvent {
            payload: u64::from(STONE),
            ..ev
        };
        let bad_cell = PendingEvent {
            cell: SEC_VOLUME as u16,
            ..ev
        };
        let mut b = DegradeField::new(42);
        b.import([1, -1], &[foreign, bad_target, bad_cell, ev]);
        assert_eq!(b.len(), 1);
        assert_eq!(b.hash(), a.hash());
        // Al cargar la sección se reactiva en la cola.
        b.load_section([1, 2, -1]);
        assert_eq!(b.scheduled(), 1);
        assert_eq!(b.tick(at, 64, 2, |_, _| DegradeStep::Applied), vec![cell]);
    }

    #[test]
    fn descargar_y_recargar_conserva_el_plazo_y_el_hash() {
        let mut field = DegradeField::new(77);
        field.load_section([0, 0, 0]);
        let cell = [8, 3, 9];
        let at = field.schedule(cell, SAND, 5).expect("programado");
        let hash_before = field.hash();

        field.unload_section([0, 0, 0]);
        assert_eq!(field.len(), 1);
        assert_eq!(field.scheduled(), 0);
        assert_eq!(field.hash(), hash_before);
        // Mientras está descargada no se aplica ni se pierde aunque pase `at`.
        assert!(field
            .tick(at + 10, 64, 2, |_, _| DegradeStep::Applied)
            .is_empty());
        assert_eq!(field.len(), 1);

        // Al recargar, se dispara en el primer tick con `now >= at`.
        field.load_section([0, 0, 0]);
        assert_eq!(field.scheduled(), 1);
        assert_eq!(
            field.tick(at + 10, 64, 2, |_, _| DegradeStep::Applied),
            vec![cell]
        );
        assert!(field.is_empty());
    }

    #[test]
    fn defer_unknown_conserva_plazo_original_sin_reencolar_ni_reiniciar() {
        let mut field = DegradeField::new(9);
        let cell = [31, 4, 5];
        let event = DegradeRecord {
            sy: 0,
            cell: local_index(cell),
            at_tick: 50,
            target: SAND,
        }
        .to_event();
        field.import([0, 0], &[event]);
        field.load_section([0, 0, 0]);
        assert_eq!(field.take_dirty_columns().len(), 0);

        // Vence con vecina sin cargar: queda aparcado sin ensuciar columna ni perder `at_tick = 50`.
        let mut calls = 0usize;
        assert!(field
            .tick(55, 64, 2, |_, _| {
                calls += 1;
                DegradeStep::DeferUnknown
            })
            .is_empty());
        assert_eq!(calls, 1);
        assert_eq!(field.len(), 1);
        assert_eq!(field.scheduled(), 0);
        assert_eq!(field.get(cell).expect("aparcado").at_tick(), 50);
        assert!(field.take_dirty_columns().is_empty());
        assert_eq!(field.border_pending([0, 0, 0], 0, 31), vec![cell]);

        // Ticks siguientes no re-evalúan mientras siga aparcado.
        for now in 56..70 {
            assert!(field
                .tick(now, 64, 2, |_, _| {
                    calls += 1;
                    DegradeStep::DeferUnknown
                })
                .is_empty());
        }
        assert_eq!(calls, 1, "sin giro por tick mientras la vecina falta");

        // Al confirmar contacto con agua (`schedule`), reactiva con el `at_tick` original (50).
        assert_eq!(field.schedule(cell, SAND, 70), None);
        assert_eq!(field.get(cell).expect("reactivado").at_tick(), 50);
        assert_eq!(field.scheduled(), 1);
        assert_eq!(
            field.tick(70, 64, 2, |_, _| DegradeStep::Applied),
            vec![cell]
        );
        assert!(field.is_empty());
    }
}
