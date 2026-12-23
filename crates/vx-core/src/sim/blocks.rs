//! Cola de updates de bloque. Cada generación se ordena y deduplica al drenar.

use std::collections::VecDeque;

use crate::cell_key::{checked_pack, unpack};

pub const MAX_UPDATES_PER_TICK: usize = 4_096;
pub const MAX_DEPTH: u8 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Update {
    key: u64,
    pub depth: u8,
}

impl Update {
    #[inline]
    pub fn cell(self) -> [i32; 3] {
        let (x, y, z) = unpack(self.key);
        [x, y, z]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueueStats {
    /// Emisiones válidas acumuladas, incluidas las diferidas.
    pub pushed: usize,
    pub deduped: usize,
    /// Entregas del último drenado.
    pub drained: usize,
    /// Pendientes elegibles tras el último drenado. Excluye generaciones futuras.
    pub carried: usize,
    pub deferred_depth: usize,
    pub rejected: usize,
    /// Pico de entradas pendientes antes de deduplicar.
    pub max_len: usize,
}

#[derive(Default)]
struct Batch {
    // Un bit más permite diferir aun si el tick de entrada es u64::MAX.
    generation: u128,
    // El bit bajo distingue profundidad cero. Ordena la clave primero y hace
    // que cero gane al deduplicar; las demás profundidades viven aparte.
    keys: Vec<u64>,
    depths: Vec<(u64, u8)>,
    head: usize,
    dirty: bool,
}

impl Batch {
    #[inline]
    fn push(&mut self, key: u64, depth: u8) {
        if self.head != 0 {
            let consumed = self.keys[self.head - 1] >> 1;
            self.depths.retain(|&(key, _)| key > consumed);
            self.keys.drain(..self.head);
            self.head = 0;
        }
        self.keys.push((key << 1) | u64::from(depth != 0));
        if depth != 0 {
            self.depths.push((key, depth));
        }
        self.dirty = true;
    }

    fn prepare(&mut self) -> usize {
        if !std::mem::take(&mut self.dirty) {
            return 0;
        }
        let before = self.keys.len();
        self.keys.sort_unstable();
        if self.depths.is_empty() {
            self.keys.dedup();
            return before - self.keys.len();
        }
        self.keys.dedup_by_key(|key| *key >> 1);
        self.depths.sort_unstable();
        self.depths.dedup_by_key(|entry| entry.0);
        self.depths
            .retain(|&(key, _)| self.keys.binary_search(&((key << 1) | 1)).is_ok());
        before - self.keys.len()
    }

    fn emit(&mut self, cap: usize, out: &mut Vec<Update>) {
        let end = self.head + (cap - out.len()).min(self.keys.len() - self.head);
        let keys = &self.keys[self.head..end];
        self.head = end;
        if self.depths.is_empty() {
            out.extend(keys.iter().map(|&encoded| Update {
                key: encoded >> 1,
                depth: 0,
            }));
            return;
        }
        out.extend(keys.iter().map(|&encoded| {
            let key = encoded >> 1;
            let depth = if encoded & 1 == 0 {
                0
            } else {
                // prepare conserva una profundidad para cada clave con este bit.
                self.depths[self.depths.partition_point(|&(other, _)| other < key)].1
            };
            Update { key, depth }
        }));
    }
}

/// Las generaciones antiguas se sirven primero. Los buffers se reciclan al vaciarlas.
#[derive(Default)]
pub struct BlockUpdateQueue {
    tick: u64,
    batches: VecDeque<Batch>,
    spare: Vec<Batch>,
    output: Vec<Update>,
    len: usize,
    stats: QueueStats,
}

impl BlockUpdateQueue {
    /// Fija la generación de los próximos pushes. La generación inicial es cero.
    pub fn begin_tick(&mut self, tick: u64) {
        self.tick = tick;
    }

    /// Encola una celda. Devuelve false si algún eje queda fuera de [-2²⁰, 2²⁰).
    #[inline]
    pub fn push(&mut self, cell: [i32; 3], mut depth: u8) -> bool {
        let Some(key) = checked_pack(cell) else {
            self.stats.rejected += 1;
            return false;
        };
        let mut generation = u128::from(self.tick);
        if depth > MAX_DEPTH {
            depth = 0;
            generation += 1;
            self.stats.deferred_depth += 1;
        }
        if let Some(batch) = self
            .batches
            .back_mut()
            .filter(|b| b.generation == generation)
        {
            batch.push(key, depth);
        } else {
            let index = self.batches.partition_point(|b| b.generation < generation);
            if self
                .batches
                .get(index)
                .is_none_or(|b| b.generation != generation)
            {
                let mut batch = self.spare.pop().unwrap_or_default();
                batch.generation = generation;
                self.batches.insert(index, batch);
            }
            self.batches[index].push(key, depth);
        }
        self.len += 1;
        self.stats.pushed += 1;
        self.stats.max_len = self.stats.max_len.max(self.len);
        true
    }

    /// Drena hasta el menor de cap y 4 096. La salida se reutiliza en el próximo drenado.
    pub fn drain(&mut self, tick: u64, cap: usize) -> &[Update] {
        self.begin_tick(tick);
        self.output.clear();
        let cap = cap.min(MAX_UPDATES_PER_TICK);
        let mut deduped = 0;
        let mut carried = 0;
        for batch in &mut self.batches {
            if batch.generation > u128::from(tick) {
                break;
            }
            deduped += batch.prepare();
            batch.emit(cap, &mut self.output);
            carried += batch.keys.len() - batch.head;
        }
        while self.batches.front().is_some_and(|b| b.head == b.keys.len()) {
            if let Some(mut batch) = self.batches.pop_front() {
                batch.keys.clear();
                batch.depths.clear();
                batch.head = 0;
                self.spare.push(batch);
            }
        }
        self.stats.drained = self.output.len();
        self.stats.carried = carried;
        self.stats.deduped += deduped;
        self.len -= self.output.len() + deduped;
        &self.output
    }

    /// Drena como [`BlockUpdateQueue::drain`], pero **mueve** la salida a `out`.
    ///
    /// Existe para que el motor de cascada pueda seguir encolando mientras procesa lo
    /// drenado: `drain` devuelve un préstamo de la cola y no deja tocarla. `out` se reutiliza
    /// (no asigna si ya tiene capacidad).
    pub fn drain_into(&mut self, tick: u64, cap: usize, out: &mut Vec<Update>) {
        out.clear();
        out.extend_from_slice(self.drain(tick, cap));
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn stats(&self) -> QueueStats {
        self.stats
    }

    /// Huella del multiconjunto pendiente. Antes de drenar incluye las repeticiones.
    /// Ignora buffers libres, contadores y posiciones ya entregadas.
    pub fn hash(&self) -> u64 {
        fn mix(mut value: u64) -> u64 {
            value ^= value >> 30;
            value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
            value ^= value >> 27;
            value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
            value ^ (value >> 31)
        }
        let mut hash = 0u64;
        for batch in &self.batches {
            let generation =
                mix(batch.generation as u64) ^ mix((batch.generation >> 64) as u64).rotate_left(32);
            let keys = &batch.keys[batch.head..];
            let mut batch_hash = keys
                .iter()
                .map(|&key| mix(key))
                .fold(0u64, u64::wrapping_add);
            let consumed = batch.head.checked_sub(1).map(|i| batch.keys[i] >> 1);
            for &(key, depth) in &batch.depths {
                if consumed.is_none_or(|last| key > last) {
                    batch_hash = batch_hash.wrapping_add(mix(key ^ mix(u64::from(depth))));
                }
            }
            hash = hash.rotate_left(7) ^ mix(generation ^ batch_hash ^ mix(keys.len() as u64));
        }
        hash
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orden_y_huella_independientes_del_barajado() {
        let ordered = [[-1, -1, 3], [3, 0, -1], [-1, 0, 1], [1, 0, 1]];
        let mut first = BlockUpdateQueue::default();
        let mut second = BlockUpdateQueue::default();
        for cell in ordered {
            first.push(cell, 0);
        }
        for i in [2, 0, 3, 1] {
            second.push(ordered[i], 0);
        }
        assert_eq!(first.hash(), second.hash());
        let drained = first.drain(0, 2);
        assert_eq!(drained, second.drain(0, 2));
        assert_eq!(
            drained.iter().map(|u| u.cell()).collect::<Vec<_>>(),
            ordered[..2]
        );
        assert_eq!(first.hash(), second.hash());
    }

    #[test]
    fn deduplica_por_generacion_con_la_profundidad_minima() {
        let mut queue = BlockUpdateQueue::default();
        for depth in [7, 3, 5] {
            queue.push([0; 3], depth);
        }
        queue.push([1, 0, 0], 9);
        queue.push([1, 0, 0], 0);
        queue.begin_tick(1);
        queue.push([0; 3], 8);
        let depths: Vec<_> = queue
            .drain(1, 10)
            .iter()
            .map(|u| (u.cell(), u.depth))
            .collect();
        assert_eq!(depths, [([0; 3], 3), ([1, 0, 0], 0), ([0; 3], 8)]);
        assert_eq!(queue.stats().deduped, 3);
    }

    #[test]
    fn diez_mil_se_vacian_en_tres_ticks() {
        let mut queue = BlockUpdateQueue::default();
        for x in (0..10_000).rev() {
            queue.push([x, 0, 0], 0);
        }
        let mut next = 0;
        for (tick, count) in [4_096, 4_096, 1_808].into_iter().enumerate() {
            let updates = queue.drain(tick as u64, usize::MAX);
            assert_eq!(updates.len(), count);
            for update in updates {
                assert_eq!(update.cell(), [next, 0, 0]);
                next += 1;
            }
            assert_eq!(queue.stats().carried, 10_000 - next as usize);
        }
        assert_eq!(next, 10_000);
        assert!(queue.is_empty());
    }

    #[test]
    fn una_clave_alta_arrastrada_adelanta_a_una_baja_nueva() {
        let mut queue = BlockUpdateQueue::default();
        queue.push([10, 0, 0], 0);
        queue.push([20, 0, 0], 0);
        assert_eq!(queue.drain(0, 1)[0].cell(), [10, 0, 0]);
        queue.begin_tick(1);
        queue.push([-20, 0, 0], 0);
        let updates = queue.drain(1, 2);
        assert_eq!(updates[0].cell(), [20, 0, 0]);
        assert_eq!(updates[1].cell(), [-20, 0, 0]);
    }

    #[test]
    fn difiere_profundidad_17_y_conserva_la_16() {
        let mut queue = BlockUpdateQueue::default();
        queue.begin_tick(19);
        queue.push([4; 3], 17);
        queue.push([6; 3], 16);
        assert_eq!(queue.drain(19, 5)[0].depth, 16);
        assert_eq!(
            (
                queue.len(),
                queue.stats().carried,
                queue.stats().deferred_depth
            ),
            (1, 0, 1)
        );
        let next = queue.drain(20, 5);
        assert_eq!((next[0].cell(), next[0].depth), ([4; 3], 0));
        assert!(queue.is_empty());
    }

    #[test]
    fn respeta_el_signo_y_rechaza_ejes_fuera_del_rango() {
        let mut queue = BlockUpdateQueue::default();
        let limit = 1 << 20;
        for cell in [
            [-limit, -1, limit - 1],
            [limit - 1, 3, -limit],
            [-limit + 1, 4, 0],
        ] {
            assert!(queue.push(cell, 0));
        }
        for axis in 0..3 {
            for invalid in [-limit - 1, limit, i32::MIN, i32::MAX] {
                let mut cell = [0; 3];
                cell[axis] = invalid;
                assert!(!queue.push(cell, 0));
            }
        }
        assert_eq!(queue.stats().rejected, 12);
        let cells: Vec<_> = queue.drain(0, 9).iter().map(|u| u.cell()).collect();
        assert_eq!(
            cells,
            [
                [-limit, -1, limit - 1],
                [limit - 1, 3, -limit],
                [-limit + 1, 4, 0]
            ]
        );
    }

    #[test]
    fn conserva_capacidades_tras_calentar() {
        let mut queue = BlockUpdateQueue::default();
        let capacity = |q: &BlockUpdateQueue| {
            let keys = q
                .batches
                .iter()
                .chain(&q.spare)
                .map(|b| b.keys.capacity())
                .sum::<usize>();
            let depths = q
                .batches
                .iter()
                .chain(&q.spare)
                .map(|b| b.depths.capacity())
                .sum::<usize>();
            (
                q.batches.capacity(),
                q.spare.capacity(),
                q.output.capacity(),
                keys,
                depths,
            )
        };
        let step = |q: &mut BlockUpdateQueue, tick| {
            q.begin_tick(tick);
            for x in (0..32).rev() {
                q.push([x, 0, 0], (x % 4) as u8);
            }
            q.push([40, 0, 0], 17);
            q.drain(tick, MAX_UPDATES_PER_TICK);
        };
        for tick in 0..4 {
            step(&mut queue, tick);
        }
        let warmed = capacity(&queue);
        for tick in 4..100 {
            step(&mut queue, tick);
            assert_eq!(capacity(&queue), warmed);
        }
    }
}
