//! Cola de eventos con hora y tope por tick (spec §2.2 y §2.4).
//!
//! Los eventos van a un `BinaryHeap` ordenado por `(tick, seq)`: primero el tick, y dentro
//! del mismo tick el orden de inserción (FIFO). El `seq` es un contador monótono del propio
//! calendario, así que el orden no depende de la dirección de memoria ni del hasher
//! (AGENTS §9).
//!
//! Cada tick se drena como mucho [`EVENTS_PER_TICK_CAP`] eventos (el tope de la spec §2.4:
//! un circuito de redstone no puede comerse el frame). Lo que no cabe **no se pierde ni se
//! reordena**: se queda en el montículo con su hora original y sale en el tick siguiente,
//! antes que los eventos programados para ese tick siguiente (porque su `tick` es menor).

use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;

/// Tope de eventos que se drenan por tick (spec §2.4: 4 096 updates/tick).
pub const EVENTS_PER_TICK_CAP: usize = 4_096;

/// Evento con su hora. El orden es `(at_tick, seq)`; el payload no participa (si
/// participara, el orden dependería de sus campos y no del calendario).
struct Keyed<E> {
    at_tick: u64,
    seq: u64,
    payload: E,
}

impl<E> PartialEq for Keyed<E> {
    fn eq(&self, other: &Self) -> bool {
        self.at_tick == other.at_tick && self.seq == other.seq
    }
}

impl<E> Eq for Keyed<E> {}

impl<E> PartialOrd for Keyed<E> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<E> Ord for Keyed<E> {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.at_tick, self.seq).cmp(&(other.at_tick, other.seq))
    }
}

/// Calendario de eventos de un mundo.
///
/// `E` es el payload (por ejemplo un evento de crecimiento o una actualización de bloque).
/// No hay tope de tamaño: el productor es quien debe respetar los presupuestos de la spec;
/// aquí solo se garantiza el orden y el tope de drenaje.
pub struct EventQueue<E> {
    /// `Reverse` para que el mínimo `(tick, seq)` salga primero del `BinaryHeap` (que es
    /// un montículo de máximos).
    heap: BinaryHeap<Reverse<Keyed<E>>>,
    next_seq: u64,
}

impl<E> Default for EventQueue<E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E> EventQueue<E> {
    /// Calendario vacío.
    pub fn new() -> Self {
        Self {
            heap: BinaryHeap::new(),
            next_seq: 0,
        }
    }

    /// Reserva capacidad para `capacity` eventos (sin asignar por evento en estado
    /// estable).
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            heap: BinaryHeap::with_capacity(capacity),
            next_seq: 0,
        }
    }

    /// Programa un evento para `at_tick`. Si esa hora ya pasó, saldrá en el próximo drenaje
    /// (y antes que los eventos de ticks posteriores).
    ///
    /// Devuelve la secuencia interna asignada, útil para instrumentar y para las pruebas.
    pub fn push(&mut self, at_tick: u64, payload: E) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.heap.push(Reverse(Keyed {
            at_tick,
            seq,
            payload,
        }));
        seq
    }

    /// Saca los eventos cuya hora ya llegó (`at_tick <= tick`), como mucho `cap`, y los
    /// **añade** a `out` en orden `(tick, seq)`.
    ///
    /// Devuelve cuántos se han sacado. Los que no caben se quedan para el próximo tick, en
    /// su orden original.
    pub fn drain_due(&mut self, tick: u64, cap: usize, out: &mut Vec<E>) -> usize {
        let mut drained = 0usize;
        while drained < cap {
            // Si la cabeza ya es de un tick futuro (o no hay nada), este tick terminó.
            match self.heap.peek() {
                Some(Reverse(next)) if next.at_tick <= tick => {}
                _ => break,
            }
            // El `if let` evita `unwrap`/`expect`: si entre la consulta y el `pop` no
            // queda nada, se termina sin pánico (no puede pasar en un solo hilo).
            if let Some(Reverse(next)) = self.heap.pop() {
                out.push(next.payload);
                drained += 1;
            } else {
                break;
            }
        }
        drained
    }

    /// Eventos pendientes (incluidos los que no caben en el tick actual).
    pub fn len(&self) -> usize {
        self.heap.len()
    }

    /// ¿No hay eventos pendientes?
    pub fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }

    /// Hora del evento más próximo, si hay alguno.
    pub fn next_tick(&self) -> Option<u64> {
        self.heap.peek().map(|Reverse(next)| next.at_tick)
    }

    /// Vacía el calendario y reinicia el contador de secuencia.
    pub fn clear(&mut self) {
        self.heap.clear();
        self.next_seq = 0;
    }

    /// Eventos pendientes en orden canónico `(at_tick, seq)`, sin consumir el montículo.
    pub fn iter_ordered(&self) -> Vec<(u64, &E)> {
        let mut items: Vec<&Keyed<E>> = self.heap.iter().map(|Reverse(k)| k).collect();
        items.sort_by_key(|k| (k.at_tick, k.seq));
        items.into_iter().map(|k| (k.at_tick, &k.payload)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn salen_en_orden_de_tick_y_de_insercion() {
        let mut queue = EventQueue::new();
        queue.push(7, 'a');
        queue.push(5, 'b');
        queue.push(7, 'c');
        queue.push(6, 'd');
        assert_eq!(queue.next_tick(), Some(5));
        assert_eq!(queue.len(), 4);
        let mut out = Vec::new();
        assert_eq!(queue.drain_due(7, 16, &mut out), 4);
        // Primero la hora; dentro de la misma hora, el orden de inserción.
        assert_eq!(out, vec!['b', 'd', 'a', 'c']);
        assert!(queue.is_empty());
        assert_eq!(queue.next_tick(), None);
    }

    #[test]
    fn los_eventos_de_una_hora_pasada_salen_antes_que_los_de_la_siguiente() {
        let mut queue = EventQueue::new();
        queue.push(9, "nueve");
        queue.push(5, "cinco");
        let mut out = Vec::new();
        assert_eq!(queue.drain_due(6, 16, &mut out), 1);
        assert_eq!(out, vec!["cinco"]);
        assert_eq!(queue.next_tick(), Some(9));
    }

    /// El tope no pierde ni reordena: lo que no cabe sale en el tick siguiente, en orden.
    #[test]
    fn el_tope_por_tick_pasa_el_resto_al_siguiente_en_orden() {
        let cap = 4;
        let mut queue = EventQueue::new();
        for value in 0..10u32 {
            queue.push(20, value);
        }
        let mut first = Vec::new();
        assert_eq!(queue.drain_due(20, cap, &mut first), cap);
        assert_eq!(first, vec![0, 1, 2, 3]);
        assert_eq!(queue.len(), 6);
        let mut second = Vec::new();
        assert_eq!(queue.drain_due(21, cap, &mut second), cap);
        assert_eq!(second, vec![4, 5, 6, 7]);
        let mut third = Vec::new();
        assert_eq!(queue.drain_due(22, cap, &mut third), 2);
        assert_eq!(third, vec![8, 9]);
        assert!(queue.is_empty());
    }

    #[test]
    fn el_tope_por_defecto_es_el_de_la_spec() {
        assert_eq!(EVENTS_PER_TICK_CAP, 4_096);
        let mut queue = EventQueue::new();
        for value in 0..5_000u32 {
            queue.push(1, value);
        }
        let mut first = Vec::new();
        assert_eq!(queue.drain_due(1, EVENTS_PER_TICK_CAP, &mut first), 4_096);
        assert_eq!(first.first(), Some(&0));
        assert_eq!(first.last(), Some(&4_095));
        let mut second = Vec::new();
        assert_eq!(queue.drain_due(2, EVENTS_PER_TICK_CAP, &mut second), 904);
        assert_eq!(second.first(), Some(&4_096));
        assert_eq!(second.last(), Some(&4_999));
        assert!(queue.is_empty());
    }

    /// Dos corridas con la misma secuencia de inserciones dan el mismo drenaje; y el orden
    /// de inserción dentro de una misma hora es el que manda (no el valor del payload).
    #[test]
    fn el_orden_es_estable_entre_corridas() {
        let script: Vec<(u64, i32)> = vec![(3, 10), (1, 20), (3, 30), (2, 40), (3, 50)];
        let drain = || {
            let mut queue = EventQueue::new();
            for (tick, value) in &script {
                queue.push(*tick, *value);
            }
            let mut out = Vec::new();
            queue.drain_due(3, 64, &mut out);
            out
        };
        assert_eq!(drain(), drain());
        assert_eq!(drain(), vec![20, 40, 10, 30, 50]);
    }
}
