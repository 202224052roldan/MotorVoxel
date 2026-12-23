//! Cultivos con calendario determinista por celda (F8-P6).
//!
//! Un cultivo no es un bloque del terreno: vive en un [`PlantField`] propio de la autoridad.
//! Para la luz, el agua, la física y la malla del terreno su celda sigue siendo **aire**, así
//! que plantar, crecer y cosechar no cambian la luz ni re-mallan el terreno (evita caer en
//! recálculos de columna entera por luz). El crecimiento se guarda
//! como evento de columna `kind = PLANT_EVENT_KIND` del formato v2, sin formato nuevo.
//!
//! **Una sola regla de avance** (ADR-003 §4.3): la etapa `k` dura
//! [`stage_ticks`]`(semilla, celda, k)` ticks, una función pura de enteros. El siguiente paso se
//! calcula desde la hora **programada** (`at + d`), nunca desde la hora en que se aplicó; por
//! eso el cercano (evento a evento, con tope de cambios por tick) y el lejano (forma cerrada
//! al cargar, [`Crop::advance`]) dan exactamente el mismo estado (ADR-003 §7 #2).
//!
//! Determinismo (AGENTS §9): solo `BTreeMap`/`BTreeSet`, enteros y una semilla explícita.

use std::collections::{BTreeMap, BTreeSet};

use crate::save::PendingEvent;

/// Tipo de evento del registro v2 para los cultivos (el 0 es del horno, F8-P4.6b).
pub const PLANT_EVENT_KIND: u16 = 1;

/// Última etapa: el cultivo está maduro y deja de crecer.
pub const MAX_STAGE: u8 = 7;

/// Duración mínima de una etapa: 60 s a 20 Hz.
pub const STAGE_BASE_TICKS: u64 = 1_200;

/// Variación por celda de cada etapa (0..400 ticks). Con siete etapas el peor caso es
/// 7 × 1 599 = 11 193 ticks (9,3 min): un cultivo abandonado 10 min vuelve maduro
/// (ADR-003 §7 #2).
pub const STAGE_JITTER_TICKS: u64 = 400;

/// Tope de cambios de etapa por tick en el cercano (acota la escritura y el re-mallado por
/// tick). Lo que no cabe se aplica en los ticks siguientes con su hora original.
pub const MAX_CHANGES_PER_TICK: usize = 86;

/// Especie del cultivo. Hoy solo trigo; el tipo existe para que el formato no cambie al
/// añadir otra (va en el `payload` del evento).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Species {
    #[default]
    Wheat = 0,
}

impl Species {
    /// Especie a partir de su código del formato.
    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Wheat),
            _ => None,
        }
    }
}

/// ¿Se puede sembrar sobre este bloque? Tierra y las superficies de hierba (las mismas que
/// decora la hierba alta, [`crate::is_grass_top`]). Se decide por material: el estado no cuenta.
pub fn is_soil(block: crate::BlockId) -> bool {
    crate::same_material(block, crate::DIRT)
        || crate::same_material(block, crate::DIRT_RED)
        || crate::is_grass_top(block)
}

/// Mezcla de 64 bits (splitmix64): reparte bien entradas consecutivas.
fn mix(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

/// Ticks que dura la etapa `stage` del cultivo de `cell` con la semilla del mundo `seed`.
///
/// Es la única fuente de tiempo del crecimiento: pura, entera y sin estado.
pub fn stage_ticks(seed: u64, cell: [i32; 3], stage: u8) -> u64 {
    let [x, y, z] = cell.map(|v| u64::from(v as u32));
    let key = mix(seed ^ mix(x ^ mix(y ^ mix(z ^ u64::from(stage)))));
    STAGE_BASE_TICKS + key % STAGE_JITTER_TICKS
}

/// Estado de un cultivo: especie, etapa y hora absoluta del siguiente paso.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Crop {
    species: Species,
    stage: u8,
    /// Tick absoluto del paso a la etapa siguiente; `None` si ya está maduro.
    next: Option<u64>,
}

impl Crop {
    /// Cultivo recién plantado en `cell` en el tick absoluto `now`.
    pub fn planted(species: Species, seed: u64, cell: [i32; 3], now: u64) -> Self {
        Self {
            species,
            stage: 0,
            next: Some(now.saturating_add(stage_ticks(seed, cell, 0))),
        }
    }

    pub fn species(self) -> Species {
        self.species
    }

    pub fn stage(self) -> u8 {
        self.stage
    }

    /// Hora absoluta del siguiente paso (`None` si está maduro).
    pub fn next(self) -> Option<u64> {
        self.next
    }

    /// ¿Ya no crece más?
    pub fn is_mature(self) -> bool {
        self.stage >= MAX_STAGE
    }

    /// Un paso de crecimiento, programado desde la hora prevista (no desde la real).
    #[must_use]
    pub fn step(self, seed: u64, cell: [i32; 3]) -> Self {
        let Some(at) = self.next else {
            return self;
        };
        let stage = self.stage + 1;
        let next = (stage < MAX_STAGE).then(|| at.saturating_add(stage_ticks(seed, cell, stage)));
        Self {
            species: self.species,
            stage,
            next,
        }
    }

    /// Forma cerrada: todos los pasos con hora `<= now` (ADR-003 §4.3). `O(etapas)`.
    #[must_use]
    pub fn advance(self, seed: u64, cell: [i32; 3], now: u64) -> Self {
        let mut crop = self;
        while crop.next.is_some_and(|at| at <= now) {
            crop = crop.step(seed, cell);
        }
        crop
    }

    /// Evento del registro v2 que guarda este cultivo. `mature_at` es la hora que se anota
    /// para un cultivo maduro (debe ser mayor que el `last_tick` de la columna).
    pub fn to_event(self, sy: i32, cell: u16, mature_at: u64) -> PendingEvent {
        PendingEvent {
            at_tick: self.next.unwrap_or(mature_at),
            kind: PLANT_EVENT_KIND,
            sy,
            cell,
            payload: u64::from(self.stage) | (u64::from(self.species as u8) << 8),
        }
    }

    /// Cultivo guardado en un evento `kind = PLANT_EVENT_KIND`; `None` si el evento es de
    /// otro sistema o trae una especie o etapa que este motor no conoce.
    pub fn from_event(event: &PendingEvent) -> Option<Self> {
        if event.kind != PLANT_EVENT_KIND {
            return None;
        }
        let stage = u8::try_from(event.payload & 0xFF).ok()?;
        let species = Species::from_code(u8::try_from((event.payload >> 8) & 0xFF).ok()?)?;
        if stage > MAX_STAGE {
            return None;
        }
        Some(Self {
            species,
            stage,
            next: (stage < MAX_STAGE).then_some(event.at_tick),
        })
    }
}

/// Coordenada de sección de una celda de mundo.
fn section_of(cell: [i32; 3]) -> [i32; 3] {
    cell.map(|v| v.div_euclid(32))
}

/// Índice lineal de una celda dentro de su sección (orden de [`crate::idx`]).
fn local_index(cell: [i32; 3]) -> u16 {
    let [x, y, z] = cell.map(|v| v.rem_euclid(32) as usize);
    // 32³ = 32 768 cabe en u16.
    crate::idx(x, y, z) as u16
}

/// Celda de mundo a partir de su sección y su índice local.
fn cell_of(section: [i32; 3], index: u16) -> [i32; 3] {
    let index = i32::from(index);
    let local = [index & 31, index >> 10, (index >> 5) & 31];
    std::array::from_fn(|axis| section[axis] * 32 + local[axis])
}

/// Un cultivo de una columna, listo para el registro: sección, celda local y estado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlantRecord {
    pub sy: i32,
    pub cell: u16,
    pub crop: Crop,
}

/// Todos los cultivos que conoce la autoridad y su cola de crecimiento.
///
/// Las secciones descargadas conservan sus cultivos (se guardan y vuelven al recargar), pero
/// solo las **cargadas** están en la cola: al cargar se ponen al día con la forma cerrada.
#[derive(Clone, Debug, Default)]
pub struct PlantField {
    seed: u64,
    sections: BTreeMap<[i32; 3], BTreeMap<u16, Crop>>,
    loaded: BTreeSet<[i32; 3]>,
    queue: BTreeSet<(u64, [i32; 3])>,
    /// Celdas que cambiaron desde la última publicación (valor nuevo, `None` = sin cultivo).
    changes: BTreeMap<[i32; 3], Option<Crop>>,
}

impl PlantField {
    /// Campo vacío con la semilla del mundo.
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            ..Self::default()
        }
    }

    /// Semilla del calendario.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Número de cultivos (cargados o no).
    pub fn len(&self) -> usize {
        self.sections.values().map(BTreeMap::len).sum()
    }

    /// ¿No hay ningún cultivo?
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }

    /// Cultivos en la cola de crecimiento (los de secciones cargadas y no maduros).
    pub fn scheduled(&self) -> usize {
        self.queue.len()
    }

    /// Cultivo de la celda, si lo hay.
    pub fn get(&self, cell: [i32; 3]) -> Option<Crop> {
        self.sections
            .get(&section_of(cell))?
            .get(&local_index(cell))
            .copied()
    }

    /// Cultivos de una sección, por celda de mundo, en orden estable.
    pub fn section(&self, section: [i32; 3]) -> impl Iterator<Item = ([i32; 3], Crop)> + '_ {
        self.sections
            .get(&section)
            .into_iter()
            .flat_map(move |crops| crops.iter().map(move |(&i, &c)| (cell_of(section, i), c)))
    }

    fn insert(&mut self, cell: [i32; 3], crop: Crop) {
        let section = section_of(cell);
        if let Some(previous) = self
            .sections
            .entry(section)
            .or_default()
            .insert(local_index(cell), crop)
        {
            if let Some(at) = previous.next {
                self.queue.remove(&(at, cell));
            }
        }
        if self.loaded.contains(&section) {
            if let Some(at) = crop.next {
                self.queue.insert((at, cell));
            }
        }
        self.changes.insert(cell, Some(crop));
    }

    /// Planta en `cell` en el tick absoluto `now`. Devuelve `false` si ya había cultivo o la
    /// sección no está cargada (las comprobaciones de suelo y de aire son del llamante).
    pub fn plant(&mut self, cell: [i32; 3], species: Species, now: u64) -> bool {
        if self.get(cell).is_some() || !self.loaded.contains(&section_of(cell)) {
            return false;
        }
        let crop = Crop::planted(species, self.seed, cell, now);
        self.insert(cell, crop);
        true
    }

    /// Quita el cultivo de la celda (cosecha o rotura) y lo devuelve.
    pub fn remove(&mut self, cell: [i32; 3]) -> Option<Crop> {
        let section = section_of(cell);
        let crops = self.sections.get_mut(&section)?;
        let crop = crops.remove(&local_index(cell))?;
        if crops.is_empty() {
            self.sections.remove(&section);
        }
        if let Some(at) = crop.next {
            self.queue.remove(&(at, cell));
        }
        self.changes.insert(cell, None);
        Some(crop)
    }

    /// La sección entró: sus cultivos se ponen al día con la forma cerrada y entran en la
    /// cola. Los que cambian de etapa se publican.
    pub fn load_section(&mut self, section: [i32; 3], now: u64) {
        if !self.loaded.insert(section) {
            return;
        }
        let Some(crops) = self.sections.get_mut(&section) else {
            return;
        };
        for (&index, crop) in crops.iter_mut() {
            let cell = cell_of(section, index);
            let advanced = crop.advance(self.seed, cell, now);
            if advanced != *crop {
                *crop = advanced;
                self.changes.insert(cell, Some(advanced));
            }
            if let Some(at) = advanced.next {
                self.queue.insert((at, cell));
            }
        }
    }

    /// La sección salió: sus cultivos dejan la cola pero se conservan.
    pub fn unload_section(&mut self, section: [i32; 3]) {
        if !self.loaded.remove(&section) {
            return;
        }
        if let Some(crops) = self.sections.get(&section) {
            for (&index, crop) in crops {
                if let Some(at) = crop.next {
                    self.queue.remove(&(at, cell_of(section, index)));
                }
            }
        }
    }

    /// Instala los cultivos guardados de una columna (eventos `kind = PLANT_EVENT_KIND`). Los
    /// eventos de otros sistemas se ignoran. Si la sección ya está cargada se pone al día.
    pub fn import(&mut self, column: [i32; 2], events: &[PendingEvent], now: u64) {
        for event in events {
            let Some(crop) = Crop::from_event(event) else {
                continue;
            };
            let section = [column[0], event.sy, column[1]];
            let cell = cell_of(section, event.cell);
            let crop = if self.loaded.contains(&section) {
                crop.advance(self.seed, cell, now)
            } else {
                crop
            };
            self.insert(cell, crop);
        }
    }

    /// Cercano: aplica los pasos con hora `<= now`, como mucho `cap` por tick, en orden
    /// `(hora, celda)`. `keep` decide si el cultivo sigue en pie (suelo y aire); si no, se
    /// quita. Devuelve los pasos aplicados.
    pub fn tick(&mut self, now: u64, cap: usize, mut keep: impl FnMut([i32; 3]) -> bool) -> usize {
        let mut applied = 0;
        while applied < cap {
            let Some(&(at, cell)) = self.queue.first() else {
                break;
            };
            if at > now {
                break;
            }
            self.queue.pop_first();
            if !keep(cell) {
                self.remove(cell);
                continue;
            }
            // Mismo efecto que `get` + `insert`, con una sola búsqueda del cultivo: se avanza
            // en el sitio. La entrada `(at, cell)` ya salió de la cola, así que solo hay que
            // retirar la anterior si no era esa (no pasa mientras la cola siga a `next`).
            let seed = self.seed;
            let section = section_of(cell);
            let Some(crop) = self
                .sections
                .get_mut(&section)
                .and_then(|crops| crops.get_mut(&local_index(cell)))
            else {
                continue;
            };
            let previous = *crop;
            let stepped = previous.step(seed, cell);
            *crop = stepped;
            if let Some(old) = previous.next {
                if old != at {
                    self.queue.remove(&(old, cell));
                }
            }
            if self.loaded.contains(&section) {
                if let Some(next) = stepped.next {
                    self.queue.insert((next, cell));
                }
            }
            self.changes.insert(cell, Some(stepped));
            applied += 1;
        }
        applied
    }

    /// Cultivos de una columna para el registro (todas sus secciones, en orden estable).
    pub fn column(&self, column: [i32; 2]) -> Vec<PlantRecord> {
        self.sections
            .range([column[0], i32::MIN, column[1]]..=[column[0], i32::MAX, column[1]])
            .filter(|(section, _)| section[2] == column[1])
            .flat_map(|(section, crops)| {
                crops.iter().map(|(&cell, &crop)| PlantRecord {
                    sy: section[1],
                    cell,
                    crop,
                })
            })
            .collect()
    }

    /// Cambios desde la última llamada (para publicar al hilo principal).
    pub fn take_changes(&mut self) -> BTreeMap<[i32; 3], Option<Crop>> {
        std::mem::take(&mut self.changes)
    }

    /// Hash FNV-1a del estado completo (cultivos y horas), para las pruebas de determinismo.
    pub fn hash(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut eat = |value: u64| {
            for byte in value.to_le_bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        };
        for (section, crops) in &self.sections {
            for (&index, crop) in crops {
                let cell = cell_of(*section, index);
                for v in cell {
                    eat(u64::from(v as u32));
                }
                eat(u64::from(crop.stage) | (u64::from(crop.species as u8) << 8));
                eat(crop.next.unwrap_or(u64::MAX));
            }
        }
        hash
    }
}

#[cfg(test)]
mod tests;
