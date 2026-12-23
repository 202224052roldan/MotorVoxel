//! Scheduler de entidades por nivel y buckets (spec §2.5).
//!
//! El scheduler reparte el trabajo sin recorrer entidades que no tocan:
//!
//! 1. **Nivel** por distancia horizontal a la ancla más cercana, con histéresis
//!    ([`Level::next`]). Se recalcula **escalonado**: cada tick un 1/20 de las entidades
//!    ([`RELEVEL_PERIOD`]), así que el coste por tick es 1/20 del barrido y el retraso de
//!    transición está acotado y declarado.
//! 2. **Bucket** por entidad: `(tick + bucket(id)) % periodo == 0`, con `bucket` un hash
//!    **estable** del id (SplitMix64 local, no `DefaultHasher`, que no promete estabilidad
//!    entre versiones de Rust).
//!
//! La lista de entidades está ordenada por `id`; la de «las que tocan» también, así que el
//! orden de actualización es determinista sin ordenar nada por tick (AGENTS §9). Sin
//! `HashMap` y sin asignar memoria por tick en estado estable: la lista de debidas se
//! reescribe en un `Vec` reutilizado.

use super::anchor::{Anchor, AnchorSet};
use super::levels::{Level, LEVEL_COUNT, LEVEL_PERIODS, RELEVEL_PERIOD, RELEVEL_SLOTS};

// El despacho por niveles escribe los periodos como constantes (`& 3` para 4 y
// `is_multiple_of(20)`), que es lo que permite al compilador no hacer divisiones. Esta
// aserción de compilación ata esos literales a [`LEVEL_PERIODS`]: si alguien cambia un
// periodo en `levels.rs` y se olvida del despacho, no compila.
const _: () = assert!(
    LEVEL_PERIODS[0] == 1
        && LEVEL_PERIODS[1] == 4
        && LEVEL_PERIODS[2] == 20
        && LEVEL_PERIODS[3] == 0
);

/// Mezclador SplitMix64: determinista, local y estable entre versiones (a diferencia de
/// `std::collections::hash_map::DefaultHasher`, que no lo promete).
const fn splitmix64(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

/// `bucket` estable de una entidad para el reparto de ticks (spec §2.5).
///
/// Depende solo del id (no del momento de creación ni del orden de registro): dos réplicas
/// reparten igual y un guardado/cargado no cambia el reparto.
pub const fn bucket_of(id: u64) -> u64 {
    splitmix64(id)
}

/// Una entidad registrada: id estable y posición en punto fijo 1/256 (la Y no cuenta para
/// el nivel).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entity {
    pub id: u64,
    pub pos: [i32; 3],
}

/// Scheduler del mundo: niveles, buckets y anclas.
#[derive(Clone, Debug)]
pub struct Scheduler {
    /// Entidades **ordenadas por id** (y sus niveles y buckets en paralelo).
    entities: Vec<Entity>,
    levels: Vec<Level>,
    /// `bucket` de cada entidad, calculado **una vez** al registrarla: calcularlo por tick
    /// con SplitMix64 era la mitad del coste del scheduler.
    buckets: Vec<u64>,
    /// Índices (ordenados) de las entidades de cada **escalón de recálculo**. El escalón
    /// sale del id (`bucket_of(id) % RELEVEL_SLOTS`), no del índice: con altas y bajas
    /// frecuentes la fase por índice se desincronizaba y una entidad podía quedarse sin
    /// recalcular más de [`RELEVEL_PERIOD`] ticks.
    relevel_slots: [Vec<usize>; RELEVEL_SLOTS],
    /// Índices de las entidades que tocan este tick, en orden de id (buffer reutilizado).
    due: Vec<usize>,
    anchors: AnchorSet,
    /// Cuántas entidades hay en cada nivel (indexado por [`Level::index`]).
    counts: [u32; LEVEL_COUNT],
    /// Cambios de nivel acumulados (métrica de estabilidad de la histéresis).
    transitions: u64,
    /// Tick del último [`Scheduler::begin_tick`] (para no recalcular dos veces y para que
    /// las consultas detecten que se han usado sin preparar el tick).
    begun_tick: Option<u64>,
    /// Solo en pruebas: tick del último recálculo de cada entidad, para comprobar que la
    /// fase por id no se salta turnos con altas y bajas.
    #[cfg(test)]
    relevel_ticks: Vec<u64>,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler {
    /// Scheduler vacío.
    pub fn new() -> Self {
        Self::with_capacity(0)
    }

    /// Scheduler con capacidad reservada (sin asignar por tick en estado estable).
    pub fn with_capacity(entities: usize) -> Self {
        Self {
            entities: Vec::with_capacity(entities),
            levels: Vec::with_capacity(entities),
            buckets: Vec::with_capacity(entities),
            relevel_slots: std::array::from_fn(|_| Vec::with_capacity(entities / RELEVEL_SLOTS)),
            due: Vec::with_capacity(entities),
            anchors: AnchorSet::new(),
            counts: [0; LEVEL_COUNT],
            transitions: 0,
            begun_tick: None,
            #[cfg(test)]
            relevel_ticks: Vec::with_capacity(entities),
        }
    }

    /// Registra una entidad con su posición. Devuelve `false` si el id ya existía.
    ///
    /// El nivel inicial sale de la distancia actual a la ancla más cercana, con los
    /// umbrales de entrada (sin histéresis: no hay nivel anterior).
    pub fn register(&mut self, id: u64, pos: [i32; 3]) -> bool {
        let index = match self.entities.binary_search_by_key(&id, |entity| entity.id) {
            Ok(_) => return false,
            Err(index) => index,
        };
        let level = Level::next(Level::L3, self.anchors.nearest_distance_sq(pos));
        let bucket = bucket_of(id);
        self.entities.insert(index, Entity { id, pos });
        self.levels.insert(index, level);
        self.buckets.insert(index, bucket);
        #[cfg(test)]
        self.relevel_ticks
            .insert(index, self.begun_tick.unwrap_or(0));
        // Todas las entidades con índice >= `index` se han desplazado uno a la derecha.
        for slot in &mut self.relevel_slots {
            for position in slot.iter_mut() {
                if *position >= index {
                    *position += 1;
                }
            }
        }
        let phase = (bucket % RELEVEL_PERIOD) as usize;
        let slot = &mut self.relevel_slots[phase];
        let at = slot.partition_point(|position| *position < index);
        slot.insert(at, index);
        self.counts[level.index()] += 1;
        true
    }

    /// Quita una entidad. Devuelve `false` si no estaba.
    pub fn remove(&mut self, id: u64) -> bool {
        let Ok(index) = self.entities.binary_search_by_key(&id, |entity| entity.id) else {
            return false;
        };
        self.counts[self.levels[index].index()] -= 1;
        let phase = (self.buckets[index] % RELEVEL_PERIOD) as usize;
        if let Some(position) = self.relevel_slots[phase]
            .iter()
            .position(|entry| *entry == index)
        {
            self.relevel_slots[phase].remove(position);
        }
        // Todas las entidades con índice > `index` se han desplazado uno a la izquierda.
        for slot in &mut self.relevel_slots {
            for position in slot.iter_mut() {
                if *position > index {
                    *position -= 1;
                }
            }
        }
        self.entities.remove(index);
        self.levels.remove(index);
        self.buckets.remove(index);
        #[cfg(test)]
        self.relevel_ticks.remove(index);
        true
    }

    /// Posición de una entidad (None si no está).
    pub fn position(&self, id: u64) -> Option<[i32; 3]> {
        let index = self
            .entities
            .binary_search_by_key(&id, |entity| entity.id)
            .ok()?;
        self.entities.get(index).map(|entity| entity.pos)
    }

    /// Mueve una entidad. Devuelve `false` si no está.
    pub fn set_position(&mut self, id: u64, pos: [i32; 3]) -> bool {
        let Ok(index) = self.entities.binary_search_by_key(&id, |entity| entity.id) else {
            return false;
        };
        self.entities[index].pos = pos;
        true
    }

    /// Índice interno (en la tabla ordenada por id) de una entidad.
    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.entities
            .binary_search_by_key(&id, |entity| entity.id)
            .ok()
    }

    /// Entidad por índice interno.
    pub fn entity(&self, index: usize) -> Option<&Entity> {
        self.entities.get(index)
    }

    /// Entidad por índice interno, para moverla o leer su estado en el trabajo del tick.
    pub fn entity_mut(&mut self, index: usize) -> Option<&mut Entity> {
        self.entities.get_mut(index)
    }

    /// Nivel de una entidad por id.
    pub fn level_of(&self, id: u64) -> Option<Level> {
        self.level_at(self.index_of(id)?)
    }

    /// Nivel por índice interno.
    pub fn level_at(&self, index: usize) -> Option<Level> {
        self.levels.get(index).copied()
    }

    /// Niveles de todas las entidades, en orden de id.
    pub fn levels(&self) -> &[Level] {
        &self.levels
    }

    /// Cuántas entidades hay en cada nivel (indexado por [`Level::index`]).
    pub fn level_counts(&self) -> [u32; LEVEL_COUNT] {
        self.counts
    }

    /// Anclas actuales.
    pub fn anchors(&self) -> &AnchorSet {
        &self.anchors
    }

    /// Anclas mutables: el mundo mueve las suyas aquí y el siguiente recálculo escalonado
    /// las ve.
    pub fn anchors_mut(&mut self) -> &mut AnchorSet {
        &mut self.anchors
    }

    /// Sustituye el conjunto de anclas de golpe (p. ej. al cargar una partida).
    pub fn set_anchors(&mut self, anchors: AnchorSet) {
        self.anchors = anchors;
    }

    /// Cambios de nivel acumulados desde el arranque.
    pub fn transitions(&self) -> u64 {
        self.transitions
    }

    /// Número de entidades.
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// ¿No hay entidades?
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Consulta qué entidades se actualizan este tick, **en orden de id**.
    ///
    /// Es una consulta **sin efectos**: el tick se prepara con [`Scheduler::begin_tick`]
    /// (que recalcula los niveles una sola vez). Llamar a `due` o `all_due` sin haberlo
    /// preparado es un error de uso y salta en `debug_assert`.
    ///
    /// Son índices de la tabla interna (no ids) para que el mundo aplique el trabajo sin
    /// buscar por id; el id de cada una está en [`Scheduler::entity`]. La lista se reescribe
    /// en el buffer reutilizado, así que en estado estable no se asigna memoria.
    ///
    /// El préstamo dura lo que dure la lista; para mover entidades o leer sus datos después
    /// (lo normal), usa [`Scheduler::due_into`], que copia a un buffer del llamante.
    pub fn due(&mut self, tick: u64) -> &[usize] {
        debug_assert_eq!(
            self.begun_tick,
            Some(tick),
            "due(tick) sin begin_tick: el tick no está preparado"
        );
        // Caso rápido: **todas en L0**. La lista es exactamente 0..len y se rellena de golpe;
        // es el caso del arranque del mundo y el que mide la aceptación de P3 (2 000
        // entidades en L0). Ahorra el recorrido con `match` por entidad.
        if self.counts[Level::L0.index()] as usize == self.entities.len() {
            let total = self.entities.len();
            self.due.resize(total, 0);
            for (index, slot) in self.due.iter_mut().enumerate() {
                *slot = index;
            }
            return &self.due;
        }
        self.due.clear();
        // Los periodos son constantes conocidas (1, 4, 20, 0): se despachan con `match` en
        // vez de con una división de 64 bits por entidad (una división entera de 64 bits
        // cuesta ~30 ciclos y era el 90 % del coste del scheduler). `bucket` está
        // precalculado; `% 20` es una constante y el compilador la convierte en multiplicación.
        for index in 0..self.entities.len() {
            let due = match self.levels[index] {
                Level::L0 => true,
                Level::L1 => tick.wrapping_add(self.buckets[index]) & 3 == 0,
                Level::L2 => tick.wrapping_add(self.buckets[index]).is_multiple_of(20),
                Level::L3 => false,
            };
            if due {
                self.due.push(index);
            }
        }
        &self.due
    }

    /// Como [`Scheduler::due`], pero copia la lista a `out` (buffer del llamante,
    /// reutilizable) y devuelve cuántas entidades tocan.
    ///
    /// Es la forma cómoda para el mundo: la copia libera el préstamo del scheduler, así que
    /// después se pueden mover entidades o leer su estado sin pelear con el `borrow checker`.
    /// La copia son 8 B por entidad debida; con 2 000 entidades son 16 KiB por tick.
    pub fn due_into(&mut self, tick: u64, out: &mut Vec<usize>) -> usize {
        out.clear();
        out.extend_from_slice(self.due(tick));
        out.len()
    }

    /// Como [`Scheduler::due`], pero si **todas** las entidades tocan este tick devuelve
    /// `Some(total)` y **no construye la lista**: el llamante itera `0..total` directamente.
    ///
    /// Es el caso del arranque del mundo (todas en L0) y el que evita pagar el índice
    /// cuando no filtra nada. Si devuelve `None`, hay que llamar a [`Scheduler::due`]
    /// (ninguna de las dos prepara el tick: eso lo hace [`Scheduler::begin_tick`]).
    pub fn all_due(&mut self, tick: u64) -> Option<usize> {
        debug_assert_eq!(
            self.begun_tick,
            Some(tick),
            "all_due(tick) sin begin_tick: el tick no está preparado"
        );
        if self.counts[Level::L0.index()] as usize == self.entities.len() {
            Some(self.entities.len())
        } else {
            None
        }
    }

    /// Prepara el tick: recalcula los niveles del escalón que toca, **una sola vez**.
    ///
    /// La fase de cada entidad sale de su **id** (`bucket_of(id) % RELEVEL_PERIOD`), no de
    /// su índice en la tabla: con altas y bajas frecuentes la fase por índice se
    /// desincronizaba y una entidad podía quedarse sin recálculo muchos más de
    /// [`RELEVEL_PERIOD`] ticks (lo cubre el test de altas y bajas). Así, el retraso de
    /// transición está acotado por [`RELEVEL_PERIOD`] ticks de verdad.
    ///
    /// Hay que llamarlo antes de [`Scheduler::due`] o [`Scheduler::all_due`]; se comprueba
    /// con `debug_assert` (y que no se llame dos veces para el mismo tick).
    pub fn begin_tick(&mut self, tick: u64) {
        debug_assert!(
            self.begun_tick != Some(tick),
            "begin_tick se ha llamado dos veces en el tick {tick}"
        );
        self.begun_tick = Some(tick);
        let phase = (tick % RELEVEL_PERIOD) as usize;
        for &index in &self.relevel_slots[phase] {
            // `i64` saturado: la variante i128 acaba en `__multi3` y costaba ~60 ns por
            // entidad recalculada (el escalón de 20 ticks se notaba en el banco).
            let distance = self
                .anchors
                .nearest_distance_sq_i64(self.entities[index].pos)
                .map(i128::from);
            let next = Level::next(self.levels[index], distance);
            let previous = self.levels[index];
            if next != previous {
                self.counts[previous.index()] -= 1;
                self.counts[next.index()] += 1;
                self.levels[index] = next;
                self.transitions += 1;
            }
            #[cfg(test)]
            {
                self.relevel_ticks[index] = tick;
            }
        }
    }

    /// Solo para pruebas: tick del último recálculo de una entidad (None si no está).
    #[cfg(test)]
    pub fn relevel_tick(&self, id: u64) -> Option<u64> {
        let index = self.index_of(id)?;
        self.relevel_ticks.get(index).copied()
    }

    /// Añade un ancla al conjunto (atajo de [`Scheduler::anchors_mut`]).
    pub fn add_anchor(&mut self, anchor: Anchor) -> bool {
        self.anchors.insert(anchor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed(blocks: i32) -> i32 {
        blocks * crate::sim::FIXED_ONE
    }

    #[test]
    fn all_due_evita_la_lista_cuando_no_hay_nada_que_filtrar() {
        let mut scheduler = Scheduler::new();
        scheduler.add_anchor(Anchor::new(
            1,
            super::super::AnchorKind::Player,
            [0, 0, 0],
            8,
        ));
        for id in 0..8u64 {
            assert!(scheduler.register(id, [fixed(10), 0, fixed(id as i32)]));
        }
        // Todas en L0: el atajo devuelve el total sin construir lista.
        scheduler.begin_tick(0);
        assert_eq!(scheduler.all_due(0), Some(8));
        scheduler.begin_tick(1);
        let due: Vec<usize> = scheduler.due(1).to_vec();
        assert_eq!(due, (0..8).collect::<Vec<_>>(), "en orden de id");
        // Una entidad en L1: ya no se puede atajar, y su lista sigue conteniendo las L0.
        assert!(scheduler.register(8, [fixed(100), 0, 0]));
        scheduler.begin_tick(2);
        assert_eq!(scheduler.all_due(2), None);
        let due = scheduler.due(2);
        assert!(
            due.contains(&0) && due.contains(&7),
            "las L0 siguen debiendo"
        );
    }

    #[test]
    fn el_bucket_solo_depende_del_id_y_se_reparte() {
        // Determinista.
        for id in [0u64, 1, 42, u64::MAX] {
            assert_eq!(bucket_of(id), bucket_of(id));
        }
        // Reparto por los 4 periodos posibles (ids 0..1024): ningún bucket se queda vacío
        // ni se lleva más de un tercio.
        let mut counts = [0u32; 4];
        for id in 0..1_024u64 {
            counts[(bucket_of(id) % 4) as usize] += 1;
        }
        for count in counts {
            assert!(
                count > 200 && count < 310,
                "reparto desequilibrado: {counts:?}"
            );
        }
        // El bucket no es el id (si lo fuera, el reparto sería trivial).
        assert_ne!(bucket_of(0), 0);
    }

    #[test]
    fn registrar_es_idempotente_y_mantiene_el_orden_por_id() {
        let mut scheduler = Scheduler::with_capacity(8);
        assert!(scheduler.register(9, [0, 0, 0]));
        assert!(scheduler.register(3, [0, 0, 0]));
        assert!(scheduler.register(7, [0, 0, 0]));
        assert!(!scheduler.register(7, [0, 0, 0]), "id repetido");
        let ids: Vec<u64> = (0..scheduler.len())
            .filter_map(|index| scheduler.entity(index).map(|entity| entity.id))
            .collect();
        assert_eq!(ids, vec![3, 7, 9]);
        assert_eq!(scheduler.index_of(7), Some(1));
        assert!(scheduler.remove(7));
        assert!(!scheduler.remove(7));
        assert_eq!(scheduler.len(), 2);
        assert_eq!(scheduler.level_counts().iter().sum::<u32>(), 2);
    }

    #[test]
    fn el_nivel_inicial_sale_de_la_distancia_y_sin_anclas_duerme() {
        let mut scheduler = Scheduler::new();
        scheduler.add_anchor(Anchor::new(
            1,
            super::super::AnchorKind::Player,
            [0, 0, 0],
            8,
        ));
        scheduler.register(1, [fixed(10), 0, 0]); // L0
        scheduler.register(2, [fixed(100), 0, 0]); // L1
        scheduler.register(3, [fixed(300), 0, 0]); // L2
        scheduler.register(4, [fixed(600), 0, 0]); // L3
        assert_eq!(scheduler.level_of(1), Some(Level::L0));
        assert_eq!(scheduler.level_of(2), Some(Level::L1));
        assert_eq!(scheduler.level_of(3), Some(Level::L2));
        assert_eq!(scheduler.level_of(4), Some(Level::L3));

        let mut sin_anclas = Scheduler::new();
        sin_anclas.register(1, [0, 0, 0]);
        assert_eq!(sin_anclas.level_of(1), Some(Level::L3));
    }

    #[test]
    fn los_buckets_reparten_las_actualizaciones_entre_los_ticks() {
        let mut scheduler = Scheduler::with_capacity(64);
        scheduler.add_anchor(Anchor::new(
            1,
            super::super::AnchorKind::Player,
            [0, 0, 0],
            8,
        ));
        // Todas en L1 (a 100 bloques): cada una toca 1 de cada 4 ticks.
        for id in 0..64u64 {
            scheduler.register(id, [fixed(100), 0, 0]);
        }
        // En 4 ticks seguidas se actualizan todas exactamente una vez.
        let mut seen = [false; 64];
        let mut due = Vec::with_capacity(64);
        for tick in 0..4u64 {
            scheduler.begin_tick(tick);
            scheduler.due_into(tick, &mut due);
            for &index in &due {
                let id = scheduler.entity(index).expect("entidad").id;
                assert!(!seen[id as usize], "id {id} duplicado");
                seen[id as usize] = true;
            }
        }
        assert!(seen.iter().all(|&value| value), "todos exactamente una vez");
    }
}
