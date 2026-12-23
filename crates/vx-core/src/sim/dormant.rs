//! Avance en bloque de sistemas con fecha límite en columnas dormidas (F8-P4.6a).
//!
//! Cuando una columna vuelve del anillo dormido (L3 / disco), el reloj de juego ha seguido
//! avanzando (`column_sleep_ticks = ahora - last_tick`). Recuperar ese tiempo **nunca** pasa
//! por el [`Pacer`](crate::sim::Pacer) del hilo de simulación —que descarta el atraso con
//! [`MAX_CATCH_UP_TICKS`](crate::sim::MAX_CATCH_UP_TICKS)— ni por ejecutar miles de llamadas a
//! [`run_tick`](crate::sim::run_tick). En su lugar, cada sistema con fecha límite implementa
//! [`DeadlineSystem`] y salta directamente de evento en evento dentro de la ventana
//! `(last_tick, last_tick + dt]`, con `dt = min(ahora - last_tick, MAX_DORMANT_TICKS)`
//! (ADR-003 §3, §4.3 y §7).
//!
//! Reglas de determinismo (AGENTS §9):
//!
//! * **Solo enteros.** Fechas límite (`next_tick`), periodos (`period_ticks`) y producción
//!   acumulada son `u64`. Cero `f32`, cero `Instant`.
//! * **Una sola regla de avance (ADR-003 §4.3).** Avanzar `dt` ticks de golpe con [`advance`]
//!   produce exactamente el mismo estado, el mismo hash FNV-1a y la misma secuencia de eventos
//!   que `dt` avances de `1` tick.
//! * **Coste `O(eventos)`, nunca `O(dt)`.** Si en una ventana de `12_000` ticks una entidad
//!   dispara un único evento, se procesa una sola transición.
//! * **Cola [`EventQueue`] coherente.** Los eventos cuya fecha límite supera el final de la
//!   ventana (`at_tick > until_tick`) permanecen en la cola con su hora y secuencia intactas.

use crate::save::PendingEvent;
use crate::sim::schedule::{bucket_of, EventQueue};
use crate::SEC_VOLUME;

/// Tipo de evento en el formato de guardado v2 para [`FurnaceSystem`] (F8-P4.6b).
pub const FURNACE_EVENT_KIND: u16 = 0;

/// Tope máximo de tiempo dormido que se avanza al materializar una columna: **1 hora de juego**
/// a 20 Hz (`3_600 s × 20 ticks/s = 72_000 ticks`).
///
/// Lo que exceda este tope no se simula: se descarta y se contabiliza en
/// [`DormantReport::clipped_ticks`].
pub const MAX_DORMANT_TICKS: u64 = 72_000;

/// Periodo mínimo por defecto (en ticks) del sistema sintético de hornos (`200 s` a 20 Hz).
pub const MIN_FURNACE_PERIOD_TICKS: u64 = 4_000;

/// Periodo máximo por defecto (en ticks) del sistema sintético de hornos (`1_000 s` a 20 Hz).
pub const MAX_FURNACE_PERIOD_TICKS: u64 = 20_000;

/// Resultado de avanzar en bloque un sistema dormido mediante [`advance`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DormantReport {
    /// Ticks efectivamente avanzados (`min(now_tick - last_tick, MAX_DORMANT_TICKS)`).
    pub advanced_ticks: u64,
    /// Ticks recortados por superar [`MAX_DORMANT_TICKS`].
    pub clipped_ticks: u64,
    /// Eventos disparados dentro de la ventana avanzada `(last_tick, last_tick + advanced_ticks]`.
    pub events_fired: u64,
}

/// Sistema cuya simulación depende de fechas límite discretas (`next_tick`).
///
/// A diferencia de un sistema que camina cada tick, un `DeadlineSystem` conoce el tick exacto
/// de su próximo cambio de estado y avanza en `O(número de eventos)` dentro de `(from_tick, until_tick]`.
pub trait DeadlineSystem {
    /// Tick del próximo evento pendiente, o `None` si no hay eventos programados.
    fn next_deadline(&self) -> Option<u64>;

    /// Avanza el estado en la ventana `(from_tick, until_tick]` saltando de fecha límite en
    /// fecha límite (`O(eventos)`, nunca `O(dt)`).
    ///
    /// Devuelve el número de eventos disparados en `(from_tick, until_tick]`.
    fn advance_until(&mut self, from_tick: u64, until_tick: u64) -> u64;

    /// Desplaza todas las fechas límite pendientes `ticks` hacia delante sin disparar eventos.
    ///
    /// Cuando el tiempo dormido supera [`MAX_DORMANT_TICKS`], los ticks recortados se descartan
    /// corriendo las fechas pendientes: el mundo va más lento y no acumula deuda para el
    /// siguiente avance (ADR-003 y regla del `Pacer`).
    fn shift_deadlines(&mut self, ticks: u64);

    /// Exporta los eventos pendientes del sistema en el orden canónico `(at_tick, seq)` de su
    /// cola para el registro de ediciones v2 (F8-P4.6b). Por defecto no exporta nada.
    fn export_pending_events(&self) -> Vec<PendingEvent> {
        Vec::new()
    }

    /// Reconstruye el estado mínimo y la cola de eventos pendientes a partir de la semilla del
    /// mundo y de la lista canónica importada desde el registro v2 (F8-P4.6b).
    fn import_pending_events(&mut self, _seed: u64, _events: &[PendingEvent]) {}
}

impl DeadlineSystem for () {
    fn next_deadline(&self) -> Option<u64> {
        None
    }

    fn advance_until(&mut self, _from_tick: u64, _until_tick: u64) -> u64 {
        0
    }

    fn shift_deadlines(&mut self, _ticks: u64) {}
}

/// Avanza `system` desde `last_tick` hasta `now_tick`, aplicando el tope [`MAX_DORMANT_TICKS`].
///
/// Calcula `dt = min(now_tick.saturating_sub(last_tick), MAX_DORMANT_TICKS)`, ejecuta
/// [`DeadlineSystem::advance_until`] sobre `(last_tick, last_tick + dt]` y, si hubo recorte
/// (`clipped_ticks > 0`), llama a [`DeadlineSystem::shift_deadlines`] para descartar ese
/// tiempo sin dejar fechas vencidas en deuda.
pub fn advance<S: DeadlineSystem>(system: &mut S, last_tick: u64, now_tick: u64) -> DormantReport {
    let elapsed = now_tick.saturating_sub(last_tick);
    let advanced_ticks = elapsed.min(MAX_DORMANT_TICKS);
    let clipped_ticks = elapsed - advanced_ticks;
    let until_tick = last_tick.saturating_add(advanced_ticks);
    let events_fired = if advanced_ticks > 0 {
        system.advance_until(last_tick, until_tick)
    } else {
        0
    };
    if clipped_ticks > 0 {
        system.shift_deadlines(clipped_ticks);
    }
    DormantReport {
        advanced_ticks,
        clipped_ticks,
        events_fired,
    }
}

/// Periodo determinista `N` (en ticks) de una entidad sintética a partir de `(seed, id)`.
///
/// Usa el mezclador SplitMix64 ([`bucket_of`]) para repartir `N` en `min_period..=max_period`
/// (con suelo en `1` tick para garantizar progreso estricto).
pub fn furnace_period_in_range(seed: u64, id: u64, min_period: u64, max_period: u64) -> u64 {
    let lo = min_period.max(1);
    let hi = max_period.max(lo);
    let span = hi.saturating_sub(lo).saturating_add(1);
    let hash = bucket_of(seed ^ bucket_of(id ^ 0xF04E_ACE0_u64));
    lo + (hash % span)
}

/// Periodo determinista por defecto en [`MIN_FURNACE_PERIOD_TICKS`]..=[`MAX_FURNACE_PERIOD_TICKS`].
pub fn furnace_period(seed: u64, id: u64) -> u64 {
    furnace_period_in_range(seed, id, MIN_FURNACE_PERIOD_TICKS, MAX_FURNACE_PERIOD_TICKS)
}

/// Estado de una entidad sintética con fecha límite (estilo horno: cada `period_ticks` produce 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyntheticFurnace {
    /// Identificador estable de la entidad.
    pub id: u64,
    /// Ticks que tarda en producir una unidad (`N >= 1`).
    pub period_ticks: u64,
    /// Tick absoluto en el que completará la siguiente unidad.
    pub next_tick: u64,
    /// Unidades producidas acumuladas.
    pub produced: u64,
}

/// Evento emitido cuando un [`SyntheticFurnace`] alcanza su fecha límite y produce una unidad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FurnaceEvent {
    /// Tick exacto en que se disparó el evento.
    pub tick: u64,
    /// Identificador estable de la entidad.
    pub entity_id: u64,
    /// Total acumulado producido por la entidad tras este evento.
    pub produced: u64,
}

/// Sistema sintético de prueba con fecha límite respaldado por [`EventQueue`].
///
/// Mantiene un conjunto de hornos sintéticos ordenados por `id` y una [`EventQueue`] donde
/// cada entidad tiene programado su próximo vencimiento `next_tick`. Al avanzar hasta
/// `until_tick`, se extraen en orden `(tick, seq)` únicamente los eventos vencidos
/// (`at_tick <= until_tick`) y se reprograma el siguiente ciclo `at_tick + period_ticks`.
/// Cuando el siguiente vencimiento supera `until_tick`, el bucle termina y la [`EventQueue`]
/// conserva todos los eventos futuros en estado coherente.
pub struct FurnaceSystem {
    seed: u64,
    min_period: u64,
    max_period: u64,
    entities: Vec<SyntheticFurnace>,
    queue: EventQueue<u32>,
    scratch: Vec<u32>,
    events: Vec<FurnaceEvent>,
    events_total: u64,
    event_hash: u64,
}

impl Default for FurnaceSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl FurnaceSystem {
    /// Sistema vacío sin entidades ni eventos pendientes.
    pub fn new() -> Self {
        Self::with_seed(0)
    }

    /// Sistema vacío asociado a `seed` (con el rango de periodos por defecto).
    pub fn with_seed(seed: u64) -> Self {
        Self {
            seed,
            min_period: MIN_FURNACE_PERIOD_TICKS,
            max_period: MAX_FURNACE_PERIOD_TICKS,
            entities: Vec::new(),
            queue: EventQueue::new(),
            scratch: Vec::with_capacity(1),
            events: Vec::new(),
            events_total: 0,
            event_hash: FNV_OFFSET_BASIS,
        }
    }

    /// Semilla determinista con la que se calculan los periodos de las entidades.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Crea `count` hornos sintéticos (`id = 0..count`) en `start_tick` con periodos en el
    /// rango por defecto [`MIN_FURNACE_PERIOD_TICKS`]..=[`MAX_FURNACE_PERIOD_TICKS`].
    pub fn spawn(seed: u64, count: u32, start_tick: u64) -> Self {
        Self::spawn_with_period_range(
            seed,
            count,
            start_tick,
            MIN_FURNACE_PERIOD_TICKS,
            MAX_FURNACE_PERIOD_TICKS,
        )
    }

    /// Crea `count` hornos sintéticos (`id = 0..count`) en `start_tick` con periodos
    /// deterministas dentro de `min_period..=max_period`.
    pub fn spawn_with_period_range(
        seed: u64,
        count: u32,
        start_tick: u64,
        min_period: u64,
        max_period: u64,
    ) -> Self {
        let cap = count as usize;
        let mut entities = Vec::with_capacity(cap);
        let mut queue = EventQueue::with_capacity(cap);
        for index in 0..count {
            let id = u64::from(index);
            let period_ticks = furnace_period_in_range(seed, id, min_period, max_period);
            let next_tick = start_tick.saturating_add(period_ticks);
            entities.push(SyntheticFurnace {
                id,
                period_ticks,
                next_tick,
                produced: 0,
            });
            queue.push(next_tick, index);
        }
        Self {
            seed,
            min_period,
            max_period,
            entities,
            queue,
            scratch: Vec::with_capacity(1),
            events: Vec::with_capacity(cap),
            events_total: 0,
            event_hash: FNV_OFFSET_BASIS,
        }
    }

    /// Entidades del sistema, en orden estable de `id`.
    pub fn entities(&self) -> &[SyntheticFurnace] {
        &self.entities
    }

    /// Número de entidades registradas.
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// ¿No hay entidades registradas?
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Eventos pendientes actualmente en la [`EventQueue`] interna.
    pub fn pending_events(&self) -> usize {
        self.queue.len()
    }

    /// Total acumulado de eventos disparados desde la creación del sistema.
    pub fn events_total(&self) -> u64 {
        self.events_total
    }

    /// Secuencia de eventos registrados en el historial del sistema, en orden exacto de disparo.
    pub fn events(&self) -> &[FurnaceEvent] {
        &self.events
    }

    /// Vacía el buffer de eventos observados sin alterar el estado ni el hash acumulado.
    pub fn clear_events(&mut self) {
        self.events.clear();
    }

    /// Checksum FNV-1a de 64 bits del estado completo (entidades en orden de `id`, total de
    /// eventos y hash incremental de la secuencia de eventos disparados).
    pub fn checksum(&self) -> u64 {
        let mut state = FNV_OFFSET_BASIS;
        for entity in &self.entities {
            fold(&mut state, entity.id);
            fold(&mut state, entity.period_ticks);
            fold(&mut state, entity.next_tick);
            fold(&mut state, entity.produced);
        }
        fold(&mut state, self.events_total);
        fold(&mut state, self.event_hash);
        state
    }
}

impl DeadlineSystem for FurnaceSystem {
    fn next_deadline(&self) -> Option<u64> {
        self.queue.next_tick()
    }

    fn advance_until(&mut self, from_tick: u64, until_tick: u64) -> u64 {
        if until_tick <= from_tick {
            return 0;
        }
        let mut fired = 0u64;
        while let Some(at_tick) = self.queue.next_tick() {
            if at_tick > until_tick {
                break;
            }
            self.scratch.clear();
            let drained = self.queue.drain_due(at_tick, 1, &mut self.scratch);
            if drained == 0 {
                break;
            }
            let index = self.scratch[0] as usize;
            if let Some(entity) = self.entities.get_mut(index) {
                entity.produced = entity.produced.saturating_add(1);
                let next_tick = at_tick.saturating_add(entity.period_ticks);
                entity.next_tick = next_tick;
                self.queue.push(next_tick, index as u32);
                let event = FurnaceEvent {
                    tick: at_tick,
                    entity_id: entity.id,
                    produced: entity.produced,
                };
                fold(&mut self.event_hash, event.tick);
                fold(&mut self.event_hash, event.entity_id);
                fold(&mut self.event_hash, event.produced);
                self.events.push(event);
                fired += 1;
            }
        }
        self.events_total = self.events_total.saturating_add(fired);
        fired
    }

    fn shift_deadlines(&mut self, ticks: u64) {
        if ticks == 0 || self.queue.is_empty() {
            return;
        }
        self.scratch.clear();
        self.queue
            .drain_due(u64::MAX, usize::MAX, &mut self.scratch);
        for &index in &self.scratch {
            if let Some(entity) = self.entities.get_mut(index as usize) {
                let shifted = entity.next_tick.saturating_add(ticks);
                entity.next_tick = shifted;
                self.queue.push(shifted, index);
            }
        }
    }

    fn export_pending_events(&self) -> Vec<PendingEvent> {
        let ordered = self.queue.iter_ordered();
        let mut out = Vec::with_capacity(ordered.len());
        let sec_vol = SEC_VOLUME as i64;
        for (at_tick, &index) in ordered {
            if let Some(entity) = self.entities.get(index as usize) {
                let signed_id = entity.id as i64;
                let sy = signed_id.div_euclid(sec_vol) as i32;
                let cell = signed_id.rem_euclid(sec_vol) as u16;
                out.push(PendingEvent {
                    at_tick,
                    kind: FURNACE_EVENT_KIND,
                    sy,
                    cell,
                    payload: entity.produced,
                });
            }
        }
        out
    }

    fn import_pending_events(&mut self, seed: u64, events: &[PendingEvent]) {
        self.seed = seed;
        self.entities.clear();
        self.queue.clear();
        self.scratch.clear();
        self.events.clear();
        self.events_total = 0;
        self.event_hash = FNV_OFFSET_BASIS;

        if events.is_empty() {
            return;
        }

        struct ImportedEntry {
            queue_rank: usize,
            furnace: SyntheticFurnace,
        }

        let sec_vol = SEC_VOLUME as i64;
        let mut entries = Vec::with_capacity(events.len());
        for (queue_rank, ev) in events.iter().enumerate() {
            if ev.kind != FURNACE_EVENT_KIND {
                continue;
            }
            let signed_id = i64::from(ev.sy)
                .saturating_mul(sec_vol)
                .saturating_add(i64::from(ev.cell));
            let id = signed_id as u64;
            let period_ticks =
                furnace_period_in_range(self.seed, id, self.min_period, self.max_period);
            entries.push(ImportedEntry {
                queue_rank,
                furnace: SyntheticFurnace {
                    id,
                    period_ticks,
                    next_tick: ev.at_tick,
                    produced: ev.payload,
                },
            });
        }

        entries.sort_by_key(|entry| entry.furnace.id);

        let count = entries.len();
        self.entities.reserve(count);
        let mut queue_order: Vec<(usize, u64, u32)> = Vec::with_capacity(count);
        for (entity_idx, entry) in entries.into_iter().enumerate() {
            queue_order.push((entry.queue_rank, entry.furnace.next_tick, entity_idx as u32));
            self.entities.push(entry.furnace);
        }

        let total_produced: u64 = self
            .entities
            .iter()
            .fold(0u64, |acc, e| acc.saturating_add(e.produced));
        let can_replay = total_produced > 0
            && total_produced <= 1_000_000
            && self.entities.iter().all(|e| {
                e.produced
                    .checked_mul(e.period_ticks)
                    .is_some_and(|span| span < e.next_tick)
            });
        if can_replay {
            let mut replay_queue = EventQueue::with_capacity(count);
            let mut remaining: Vec<u64> = Vec::with_capacity(count);
            let mut current_produced: Vec<u64> = vec![0; count];
            for (idx, entity) in self.entities.iter().enumerate() {
                let first_tick = entity.next_tick - entity.produced * entity.period_ticks;
                replay_queue.push(first_tick, idx as u32);
                remaining.push(entity.produced);
            }
            let mut pending_replay = total_produced;
            let mut replay_scratch = Vec::with_capacity(1);
            while pending_replay > 0 {
                let Some(at_tick) = replay_queue.next_tick() else {
                    break;
                };
                replay_scratch.clear();
                if replay_queue.drain_due(at_tick, 1, &mut replay_scratch) == 0 {
                    break;
                }
                let idx = replay_scratch[0] as usize;
                if remaining[idx] == 0 {
                    continue;
                }
                remaining[idx] -= 1;
                pending_replay -= 1;
                current_produced[idx] += 1;
                let entity = &self.entities[idx];
                let next_tick = at_tick.saturating_add(entity.period_ticks);
                replay_queue.push(next_tick, idx as u32);
                let event = FurnaceEvent {
                    tick: at_tick,
                    entity_id: entity.id,
                    produced: current_produced[idx],
                };
                fold(&mut self.event_hash, event.tick);
                fold(&mut self.event_hash, event.entity_id);
                fold(&mut self.event_hash, event.produced);
                self.events.push(event);
                self.events_total += 1;
            }
        } else {
            self.events_total = total_produced;
        }

        queue_order.sort_by_key(|&(rank, _, _)| rank);
        for (_, at_tick, entity_idx) in queue_order {
            self.queue.push(at_tick, entity_idx);
        }
    }
}

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fold(state: &mut u64, value: u64) {
    *state ^= value;
    *state = state.wrapping_mul(FNV_PRIME);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hash golden estable entre procesos para `1_000` entidades con `seed = 2026_1105`
    /// tras avanzar `12_000` ticks (10 min de juego) desde `tick = 0`.
    const GOLDEN_HASH_12K: u64 = 0xca18_e372_2d17_a73a;

    /// Hash golden estable entre procesos para `1_000` entidades con `seed = 2026_1105`
    /// tras avanzar `72_000` ticks (1 h de juego, [`MAX_DORMANT_TICKS`]) desde `tick = 0`.
    const GOLDEN_HASH_72K: u64 = 0x237d_c027_fcd9_062a;

    #[test]
    fn propiedad_10000_casos_advance_en_bloque_equivale_a_pasos_de_un_tick() {
        let boundary_dts: &[u64] = &[
            0,
            1,
            2,
            3,
            10,
            250,
            12_000,
            MAX_DORMANT_TICKS - 1,
            MAX_DORMANT_TICKS,
            MAX_DORMANT_TICKS + 1,
            MAX_DORMANT_TICKS + 5_432,
            MAX_DORMANT_TICKS * 2,
        ];

        for case in 0..10_000u64 {
            let noise = bucket_of(case ^ 0xD04D_A470_1105);
            let seed = bucket_of(noise ^ 0x9E37_79B9_7F4A_7C15);
            let start_tick = (noise & 0x3FF) + 1;
            let count = ((noise >> 10) % 8) as u32;

            let (raw_dt, min_p, max_p) = if (case as usize) < boundary_dts.len() {
                let dt = boundary_dts[case as usize];
                if dt >= 12_000 {
                    (dt, MIN_FURNACE_PERIOD_TICKS, MAX_FURNACE_PERIOD_TICKS)
                } else {
                    (dt, 1, 40)
                }
            } else {
                let dt = (noise >> 16) % 240;
                let lo = 1 + ((noise >> 32) % 25);
                let hi = lo + ((noise >> 40) % 50);
                (dt, lo, hi)
            };

            let mut bulk =
                FurnaceSystem::spawn_with_period_range(seed, count, start_tick, min_p, max_p);
            let mut step =
                FurnaceSystem::spawn_with_period_range(seed, count, start_tick, min_p, max_p);

            let now_tick = start_tick.saturating_add(raw_dt);
            let bulk_report = advance(&mut bulk, start_tick, now_tick);

            let expected_advanced = raw_dt.min(MAX_DORMANT_TICKS);
            let expected_clipped = raw_dt.saturating_sub(MAX_DORMANT_TICKS);
            assert_eq!(bulk_report.advanced_ticks, expected_advanced, "caso {case}");
            assert_eq!(bulk_report.clipped_ticks, expected_clipped, "caso {case}");

            let mut step_events = 0u64;
            for offset in 0..bulk_report.advanced_ticks {
                let t = start_tick + offset;
                let r = advance(&mut step, t, t + 1);
                assert_eq!(r.advanced_ticks, 1);
                assert_eq!(r.clipped_ticks, 0);
                step_events += r.events_fired;
            }
            if bulk_report.clipped_ticks > 0 {
                step.shift_deadlines(bulk_report.clipped_ticks);
            }

            assert_eq!(bulk_report.events_fired, step_events, "caso {case}");
            assert_eq!(bulk.checksum(), step.checksum(), "caso {case}");
            assert_eq!(bulk.events(), step.events(), "caso {case}");
            assert_eq!(bulk.entities(), step.entities(), "caso {case}");
            assert_eq!(bulk.next_deadline(), step.next_deadline(), "caso {case}");
            assert_eq!(bulk.pending_events(), count as usize, "caso {case}");
            assert_eq!(step.pending_events(), count as usize, "caso {case}");

            // Coherencia de EventQueue tras la ventana (incluyendo el desplazamiento por recorte):
            // el siguiente tramo arranca en `now_tick` sin deuda acumulada.
            let follow_dt = 37u64;
            let follow_bulk = advance(&mut bulk, now_tick, now_tick + follow_dt);
            let mut follow_step_events = 0u64;
            for offset in 0..follow_dt {
                let t = now_tick + offset;
                follow_step_events += advance(&mut step, t, t + 1).events_fired;
            }
            assert_eq!(follow_bulk.events_fired, follow_step_events, "caso {case}");
            assert_eq!(bulk.checksum(), step.checksum(), "caso {case} post-ventana");
            assert_eq!(bulk.events(), step.events(), "caso {case} post-ventana");
        }
    }

    #[test]
    fn diez_minutos_dormido_equivale_a_quedarse_mirando_doce_mil_ticks() {
        const TEN_MINUTES_TICKS: u64 = 12_000;
        const SEED: u64 = 42_002_026;
        const COUNT: u32 = 512;
        const START: u64 = 200;

        let mut dormido = FurnaceSystem::spawn(SEED, COUNT, START);
        let mut mirando = FurnaceSystem::spawn(SEED, COUNT, START);

        let report = advance(&mut dormido, START, START + TEN_MINUTES_TICKS);
        assert_eq!(report.advanced_ticks, TEN_MINUTES_TICKS);
        assert_eq!(report.clipped_ticks, 0);
        assert!(report.events_fired > 0);

        let mut watched_events = 0u64;
        for tick in START..START + TEN_MINUTES_TICKS {
            let step = advance(&mut mirando, tick, tick + 1);
            watched_events += step.events_fired;
        }

        assert_eq!(report.events_fired, watched_events);
        assert_eq!(dormido.checksum(), mirando.checksum());
        assert_eq!(dormido.events(), mirando.events());
        assert_eq!(dormido.next_deadline(), mirando.next_deadline());
    }

    #[test]
    fn por_encima_del_tope_avanza_72000_recorta_exacto_y_no_pierde_eventos() {
        const SEED: u64 = 99_123_456;
        const COUNT: u32 = 256;
        const START: u64 = 1_000;
        const RAW_DT: u64 = 100_000;
        const NOW: u64 = START + RAW_DT;

        let mut over = FurnaceSystem::spawn(SEED, COUNT, START);
        let mut exact_cap = FurnaceSystem::spawn(SEED, COUNT, START);

        let report_over = advance(&mut over, START, NOW);
        let report_cap = advance(&mut exact_cap, START, START + MAX_DORMANT_TICKS);
        exact_cap.shift_deadlines(RAW_DT - MAX_DORMANT_TICKS);

        assert_eq!(report_over.advanced_ticks, MAX_DORMANT_TICKS);
        assert_eq!(report_over.clipped_ticks, RAW_DT - MAX_DORMANT_TICKS);
        assert_eq!(report_over.events_fired, report_cap.events_fired);
        assert_eq!(over.checksum(), exact_cap.checksum());
        assert_eq!(over.events(), exact_cap.events());

        let window_end = START + MAX_DORMANT_TICKS;
        // Cuenta analítica independiente por entidad dentro de (START, START + 72_000],
        // con fechas límite corridas por el recorte para quedar después de `NOW`.
        let mut expected_total = 0u64;
        for entity in over.entities() {
            let expected_for_entity = MAX_DORMANT_TICKS / entity.period_ticks;
            assert_eq!(entity.produced, expected_for_entity);
            assert!(
                entity.next_tick > NOW,
                "la siguiente fecha límite debe quedar después de now={NOW}, fue {}",
                entity.next_tick
            );
            expected_total += expected_for_entity;
        }
        assert_eq!(report_over.events_fired, expected_total);
        assert_eq!(over.events().len() as u64, expected_total);
        assert!(over
            .events()
            .iter()
            .all(|ev| ev.tick > START && ev.tick <= window_end));
        assert_eq!(over.pending_events(), COUNT as usize);
        assert!(over.next_deadline().is_some_and(|t| t > NOW));
    }

    #[test]
    fn tras_un_recorte_no_queda_deuda_y_el_tramo_posterior_dispara_lo_esperado() {
        for (seed, count) in [(2026_1105_u64, 32_u32), (2026_1105_u64, 128_u32)] {
            let mut clipped = FurnaceSystem::spawn(seed, count, 100);
            let rep = advance(&mut clipped, 100, 80_100);
            assert_eq!(rep.advanced_ticks, MAX_DORMANT_TICKS);
            assert_eq!(rep.clipped_ticks, 8_000);
            assert!(
                clipped.entities().iter().all(|e| e.next_tick > 80_100),
                "ninguna entidad puede quedar con next_tick <= now tras recortar"
            );
            assert!(clipped.next_deadline().is_some_and(|t| t > 80_100));

            // Referencia: sistema que nunca se recortó (avanza 72 000 exactos) y corre sus
            // fechas los 8 000 ticks descartados antes de avanzar los 500 ticks siguientes.
            let mut reference = FurnaceSystem::spawn(seed, count, 100);
            let rep_ref = advance(&mut reference, 100, 100 + MAX_DORMANT_TICKS);
            assert_eq!(rep_ref.clipped_ticks, 0);
            reference.shift_deadlines(8_000);
            assert_eq!(clipped.checksum(), reference.checksum());

            let follow_clipped = advance(&mut clipped, 80_100, 80_600);
            let follow_ref = advance(&mut reference, 80_100, 80_600);
            assert_eq!(follow_clipped, follow_ref);
            // Sin el desplazamiento de fechas, el caso (2026_1105, 32) acumulaba 29 entidades
            // vencidas y disparaba 34 eventos de golpe en estos 500 ticks.
            assert!(
                follow_clipped.events_fired < u64::from(count),
                "ráfaga de deuda tras recorte: disparados {}",
                follow_clipped.events_fired
            );
            if count == 128 {
                assert!(follow_clipped.events_fired > 0);
            }
            assert_eq!(clipped.checksum(), reference.checksum());
            assert_eq!(clipped.events(), reference.events());
        }
    }

    #[test]
    fn el_hash_golden_es_estable_entre_procesos() {
        let mut sys_12k = FurnaceSystem::spawn(2026_1105, 1_000, 0);
        let rep_12k = advance(&mut sys_12k, 0, 12_000);
        assert_eq!(rep_12k.advanced_ticks, 12_000);
        assert_eq!(rep_12k.clipped_ticks, 0);
        assert_eq!(
            sys_12k.checksum(),
            GOLDEN_HASH_12K,
            "hash golden para dt=12_000 cambió: 0x{:016x}",
            sys_12k.checksum()
        );

        let mut sys_72k = FurnaceSystem::spawn(2026_1105, 1_000, 0);
        let rep_72k = advance(&mut sys_72k, 0, MAX_DORMANT_TICKS);
        assert_eq!(rep_72k.advanced_ticks, MAX_DORMANT_TICKS);
        assert_eq!(rep_72k.clipped_ticks, 0);
        assert_eq!(
            sys_72k.checksum(),
            GOLDEN_HASH_72K,
            "hash golden para dt=72_000 cambió: 0x{:016x}",
            sys_72k.checksum()
        );
    }

    #[test]
    fn unidad_no_exporta_eventos_y_furnace_conserva_empates_e_id_a_celda() {
        let mut unit = ();
        assert!(unit.export_pending_events().is_empty());
        unit.import_pending_events(42, &[]);
        assert!(unit.export_pending_events().is_empty());

        let seed = 2026_1105_u64;
        let mut sys = FurnaceSystem::spawn(seed, 40_000, 100);
        let rep = advance(&mut sys, 100, 6_500);
        assert!(rep.events_fired > 0);
        let exported = sys.export_pending_events();
        assert_eq!(exported.len(), 40_000);
        // Las entidades con id >= 32768 caen en sy = 1 y cell = id - 32768.
        assert!(exported.iter().any(|ev| ev.sy == 1));

        let mut restored = FurnaceSystem::new();
        restored.import_pending_events(seed, &exported);
        assert_eq!(restored.checksum(), sys.checksum());
        assert_eq!(restored.events(), sys.events());
        assert_eq!(restored.entities(), sys.entities());
        assert_eq!(restored.export_pending_events(), exported);
    }

    #[test]
    fn cero_eventos_perdidos_guardar_a_mitad_de_ciclo_dormir_y_recargar_bajo_y_sobre_el_tope() {
        use crate::gen::WorldKind;
        use crate::save::EditLog;
        use crate::world::WorldKey;

        let world = WorldKey::from_parts(42, WorldKind::Plain, 1, 0, 127, 4);
        let seed = u64::from(world.seed());

        // Probamos tanto N < MAX_DORMANT_TICKS (15 000 ticks) como N > MAX_DORMANT_TICKS
        // (90 000 ticks, con recorte de 18 000 ticks mediante shift_deadlines), y dos puntos
        // de guardado a mitad de ciclo: antes del primer disparo (tick=2 500) y tras varios
        // ciclos parciales (tick=9 500).
        for mid_tick in [2_500_u64, 9_500_u64] {
            for sleep_ticks in [15_000_u64, MAX_DORMANT_TICKS + 18_000] {
                let mut continuous = FurnaceSystem::spawn(seed, 64, 100);
                let _ = advance(&mut continuous, 100, mid_tick);

                // Guardar a mitad de ciclo en EditLog v2, serializar a bytes y decodificar.
                let mut log = EditLog::new(world);
                log.set_column_events([0, 0], mid_tick, continuous.export_pending_events())
                    .unwrap();
                let bytes = log.encode();
                let decoded = EditLog::decode(&bytes, &world).unwrap();
                assert_eq!(decoded.last_tick([0, 0]), Some(mid_tick));

                // Descargar y recargar en un sistema nuevo tras dormir `sleep_ticks`.
                let mut reloaded = FurnaceSystem::new();
                reloaded.import_pending_events(seed, decoded.events([0, 0]));
                assert_eq!(
                    reloaded.checksum(),
                    continuous.checksum(),
                    "el estado importado en mid_tick={mid_tick} debe coincidir antes de dormir"
                );

                let wake_tick = mid_tick + sleep_ticks;
                let rep_reloaded = advance(&mut reloaded, mid_tick, wake_tick);
                let rep_continuous = advance(&mut continuous, mid_tick, wake_tick);

                assert_eq!(rep_reloaded, rep_continuous);
                assert_eq!(
                    reloaded.checksum(),
                    continuous.checksum(),
                    "0 eventos perdidos falló para mid_tick={mid_tick}, sleep={sleep_ticks}"
                );
                assert_eq!(reloaded.events(), continuous.events());
                assert_eq!(reloaded.entities(), continuous.entities());
                assert_eq!(reloaded.next_deadline(), continuous.next_deadline());
            }
        }
    }
}
