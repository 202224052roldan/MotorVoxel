//! F8-P5.3: luz **incremental acotada** tras editar celdas, al estilo de Starlight.
//!
//! La propagación de [`crate::sky`] y [`crate::block_light`] recalcula una columna entera
//! (volumen de 62x62 celdas y toda la altura) aunque la edición cambie una sola celda. Este
//! módulo actualiza la luz **guardada** con dos pasadas sobre las celdas que de verdad
//! dependen de lo editado:
//!
//! 1. **Decremento.** Las celdas editadas se apagan y se encolan con su nivel viejo. Una vecina
//!    cuyo nivel estaba *derivado* de una celda apagada (`nivel == origen - peso`) se apaga
//!    también y se encola; una vecina con más luz de la que esa celda podía darle (tiene otro
//!    apoyo) se guarda como **semilla**.
//! 2. **Incremento.** Las celdas apagadas recuperan su fuente propia (cielo desde el techo del
//!    mundo, emisión) y se relaja por niveles de 15 a 1 desde las semillas y las fuentes, con
//!    los mismos pesos que la propagación completa.
//!
//! # Por qué es exacto
//!
//! La luz de cada canal es el **único** punto fijo de
//! `L(c) = max(fuente(c), max_n L(n) - peso(n -> c))` (con suelo en 0 y celdas opacas a 0):
//! todo ciclo cuesta al menos 1 (subir o ir de lado pesa `1 + filtro`, solo bajar sin filtro
//! pesa 0), así que no hay punto fijo «fantasma» que se sostenga a sí mismo. La propagación
//! completa calcula ese punto fijo; esta calcula el mismo partiendo del anterior:
//!
//! * lo que no se apaga conserva una cadena de apoyo intacta hasta una fuente que no cambió,
//!   así que su valor es una cota inferior del nuevo;
//! * toda arista que pudo quedar violada tiene una celda apagada en un extremo y el otro
//!   extremo es una semilla;
//! * la relajación termina cuando no queda ninguna arista violada, y ese estado es el punto
//!   fijo. Las pruebas lo comprueban byte a byte contra la propagación completa.
//!
//! # Qué no hace
//!
//! * No lee ni escribe lo que no está en la ventana de entrada ([`RelightSlot::Unknown`]): si
//!   la propagación llega a una celda así con luz suficiente para afectarla, devuelve
//!   [`RelightError::NeedsFull`] y el llamante recalcula las columnas enteras.
//! * Una columna ausente ([`RelightSlot::Absent`]) es opaca y sin luz, la misma política
//!   conservadora de P4.
//!
//! Orden de los datos y de las colas: estable y sin `HashMap`, así que la misma entrada da
//! siempre el mismo resultado.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::block_light::{cell_light_with, EmissionTable};
use crate::boxels::ShapeSection;
use crate::light::{LightSection, MAX_LIGHT};
use crate::sky::OPAQUE_COST;
use crate::{Section, SEC};

const SECI: i32 = SEC as i32;
/// Marca de «propiedades aún sin calcular» en la caché (coste 14 no existe).
const PROPS_UNSET: u8 = 0xFE;

/// Desplazamientos de las seis caras, en el orden `[-X, +X, -Y, +Y, -Z, +Z]`.
const DELTAS: [[i32; 3]; 6] = [
    [-1, 0, 0],
    [1, 0, 0],
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
];
/// Índice de la cara «hacia abajo» en [`DELTAS`].
const DOWN: usize = 2;

/// Qué hay en una sección de la ventana.
#[derive(Clone, Debug)]
pub enum RelightSlot {
    /// Sección cargada con su luz guardada: se lee y se puede reescribir.
    Lit {
        section: Arc<Section>,
        shapes: Option<Arc<ShapeSection>>,
        light: Arc<LightSection>,
    },
    /// Columna ausente: opaca y sin luz (política de P4 para lo desconocido).
    Absent,
    /// Cargada pero sin luz guardada (fuera de la banda): no se puede leer su luz.
    Unknown,
}

/// Entrada de una actualización incremental: una caja de secciones y las celdas editadas.
#[derive(Clone, Debug)]
pub struct RelightInput {
    /// Primera sección de la caja `(sx, sy, sz)`.
    pub origin: [i32; 3],
    /// Número de secciones por eje.
    pub dims: [usize; 3],
    /// Secciones de la caja con `x` más rápido, luego `z` y luego `y`
    /// (`(iy * dims[2] + iz) * dims[0] + ix`).
    pub slots: Vec<RelightSlot>,
    /// Primera y última sección vertical del mundo: fuera de ese rango no hay celdas, y por
    /// encima de la última el cielo es 15.
    pub sy_min: i32,
    pub sy_max: i32,
    /// Celdas (coordenadas de mundo) cuyo coste de transmisión cambió: afectan al cielo.
    pub sky_cells: Vec<[i32; 3]>,
    /// Celdas cuyo coste, emisión o emisión por caras cambió: afectan al canal block.
    pub block_cells: Vec<[i32; 3]>,
    /// Tabla de emisión, o `None` si el mundo solo tiene cielo.
    pub emissions: Option<Arc<EmissionTable>>,
}

impl RelightInput {
    /// Índice lineal de una sección de la caja, si cae dentro.
    pub fn slot_index(&self, section: [i32; 3]) -> Option<usize> {
        let mut rel = [0usize; 3];
        for axis in 0..3 {
            let value = section[axis].checked_sub(self.origin[axis])?;
            let value = usize::try_from(value).ok()?;
            if value >= self.dims[axis] {
                return None;
            }
            rel[axis] = value;
        }
        Some((rel[1] * self.dims[2] + rel[2]) * self.dims[0] + rel[0])
    }

    /// Coordenada de sección del hueco `index`.
    pub fn slot_section(&self, index: usize) -> [i32; 3] {
        let ix = index % self.dims[0];
        let iz = (index / self.dims[0]) % self.dims[2];
        let iy = index / (self.dims[0] * self.dims[2]);
        [
            self.origin[0] + ix as i32,
            self.origin[1] + iy as i32,
            self.origin[2] + iz as i32,
        ]
    }
}

/// Por qué no se pudo actualizar de forma incremental.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelightError {
    /// Hay que recalcular las columnas enteras: lo que pasó no cabe en la ventana.
    NeedsFull(&'static str),
}

impl std::fmt::Display for RelightError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NeedsFull(reason) => write!(f, "luz incremental imposible: {reason}"),
        }
    }
}

impl std::error::Error for RelightError {}

/// Una sección cuya luz cambió de verdad.
#[derive(Clone, Debug)]
pub struct RelightChange {
    pub coord: [i32; 3],
    pub light: LightSection,
    /// Máscara de las 27 secciones (la propia incluida) que leen alguna celda cambiada:
    /// bit `(dx + 1) + 3 * (dy + 1) + 9 * (dz + 1)`. Una celda cambiada solo la leen las
    /// vecinas cuando está en la capa de borde, porque la malla mira una celda más allá.
    pub readers: u32,
}

/// Contadores de una actualización (para medir el trabajo real).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RelightStats {
    /// Celdas apagadas en la pasada de decremento (las editadas incluidas).
    pub removed: usize,
    /// Mejoras de nivel en la pasada de incremento.
    pub raised: usize,
    /// Secciones de la ventana que tocaron algún byte.
    pub touched_sections: usize,
    /// Celdas editadas que quedan emitiendo luz de bloque (el equivalente incremental del
    /// contador de emisores de la propagación por columna).
    pub emitters: usize,
}

/// Resultado: solo las secciones cuya luz es distinta de la de entrada.
#[derive(Clone, Debug, Default)]
pub struct RelightOutput {
    pub changes: Vec<RelightChange>,
    pub stats: RelightStats,
}

/// Bit de la máscara `readers` para el desplazamiento `(dx, dy, dz)` en `-1..=1`.
#[inline]
pub fn reader_bit(offset: [i32; 3]) -> u32 {
    1 << ((offset[0] + 1) + 3 * (offset[1] + 1) + 9 * (offset[2] + 1))
}

/// Canal de luz.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Channel {
    Sky,
    Block,
}

impl Channel {
    #[inline]
    fn get(self, byte: u8) -> u8 {
        match self {
            Self::Sky => byte & 0x0F,
            Self::Block => byte >> 4,
        }
    }

    #[inline]
    fn put(self, byte: u8, level: u8) -> u8 {
        match self {
            Self::Sky => (byte & 0xF0) | level,
            Self::Block => (byte & 0x0F) | (level << 4),
        }
    }

    /// Peso de un paso hacia una celda de coste `cost` (no opaca) por la cara `dir`.
    #[inline]
    fn weight(self, dir: usize, cost: u8) -> u8 {
        match self {
            Self::Sky if dir == DOWN => cost,
            _ => 1 + cost,
        }
    }

    /// Peso mínimo posible de un paso por `dir` (para decidir si una celda desconocida
    /// podría recibir luz).
    #[inline]
    fn min_weight(self, dir: usize) -> u8 {
        match self {
            Self::Sky if dir == DOWN => 0,
            _ => 1,
        }
    }
}

/// Dónde cae una celda de mundo respecto a la ventana.
#[derive(Clone, Copy)]
enum Loc {
    /// Celda de un hueco con luz.
    Cell { slot: usize, idx: usize },
    /// Fuera del rango vertical del mundo.
    Void,
    /// Columna ausente.
    Absent,
    /// Dentro del mundo pero sin luz guardada o fuera de la caja.
    Unknown,
}

/// Estado de trabajo: copias perezosas de la luz y caché de propiedades de celda.
struct Engine<'a> {
    input: &'a RelightInput,
    table: &'a EmissionTable,
    /// Copia de trabajo de la luz de cada hueco, creada al primer cambio.
    work: Vec<Option<Box<[u8]>>>,
    /// Caché por hueco de `(emisión << 4) | coste`, perezosa.
    props: Vec<Option<Box<[u8]>>>,
    floor_y: i32,
    top_y: i32,
    stats: RelightStats,
}

/// Actualiza la luz tras editar las celdas de `input`.
///
/// Devuelve solo las secciones cuya luz cambió. Si la propagación necesita celdas fuera de la
/// ventana, devuelve [`RelightError::NeedsFull`] sin haber producido ningún cambio.
pub fn relight(input: &RelightInput) -> Result<RelightOutput, RelightError> {
    let expected = input.dims.iter().product::<usize>();
    if expected == 0 || input.slots.len() != expected {
        return Err(RelightError::NeedsFull("ventana mal formada"));
    }
    let Some(floor_y) = input.sy_min.checked_mul(SECI) else {
        return Err(RelightError::NeedsFull("dominio vertical"));
    };
    let Some(top_y) = input
        .sy_max
        .checked_add(1)
        .and_then(|value| value.checked_mul(SECI))
    else {
        return Err(RelightError::NeedsFull("dominio vertical"));
    };
    let empty = EmissionTable::default();
    let table: &EmissionTable = match &input.emissions {
        Some(table) => table,
        None => &empty,
    };
    // Con tabla vacía o ausente no hay canal block: nada que actualizar ahí.
    let run_block = input.emissions.as_ref().is_some_and(|t| !t.is_empty());
    let mut engine = Engine {
        input,
        table,
        work: vec![None; expected],
        props: vec![None; expected],
        floor_y,
        top_y,
        stats: RelightStats::default(),
    };
    if !input.sky_cells.is_empty() {
        engine.run(Channel::Sky, &input.sky_cells)?;
    }
    if run_block && !input.block_cells.is_empty() {
        engine.run(Channel::Block, &input.block_cells)?;
    }
    Ok(engine.finish())
}

impl<'a> Engine<'a> {
    fn locate(&self, cell: [i32; 3]) -> Loc {
        if cell[1] < self.floor_y || cell[1] >= self.top_y {
            return Loc::Void;
        }
        let section = cell.map(|v| v.div_euclid(SECI));
        let Some(slot) = self.input.slot_index(section) else {
            return Loc::Unknown;
        };
        match &self.input.slots[slot] {
            RelightSlot::Lit { .. } => {
                let local = cell.map(|v| v.rem_euclid(SECI) as usize);
                Loc::Cell {
                    slot,
                    idx: (local[1] << 10) | (local[2] << 5) | local[0],
                }
            }
            RelightSlot::Absent => Loc::Absent,
            RelightSlot::Unknown => Loc::Unknown,
        }
    }

    #[inline]
    fn byte(&self, slot: usize, idx: usize) -> u8 {
        match &self.work[slot] {
            Some(work) => work[idx],
            None => match &self.input.slots[slot] {
                RelightSlot::Lit { light, .. } => light.as_bytes()[idx],
                _ => 0,
            },
        }
    }

    #[inline]
    fn level(&self, ch: Channel, slot: usize, idx: usize) -> u8 {
        ch.get(self.byte(slot, idx))
    }

    fn set_level(&mut self, ch: Channel, slot: usize, idx: usize, level: u8) {
        if self.work[slot].is_none() {
            if let RelightSlot::Lit { light, .. } = &self.input.slots[slot] {
                self.work[slot] = Some(light.as_bytes().to_vec().into_boxed_slice());
            }
        }
        if let Some(work) = &mut self.work[slot] {
            work[idx] = ch.put(work[idx], level);
        }
    }

    /// `(emisión << 4) | coste` de una celda, con la regla de la propagación completa.
    fn props(&mut self, slot: usize, idx: usize) -> u8 {
        if let Some(cache) = &self.props[slot] {
            if cache[idx] != PROPS_UNSET {
                return cache[idx];
            }
        }
        let RelightSlot::Lit {
            section, shapes, ..
        } = &self.input.slots[slot]
        else {
            return OPAQUE_COST;
        };
        let (x, y, z) = (idx & 31, idx >> 10, (idx >> 5) & 31);
        let parts = shapes
            .as_deref()
            .and_then(|shapes| shapes.get([x as u8, y as u8, z as u8]));
        let light = cell_light_with(parts, self.table, || section.get(x, y, z));
        let value = (light.emission << 4) | light.cost;
        let cache = self.props[slot]
            .get_or_insert_with(|| vec![PROPS_UNSET; SEC * SEC * SEC].into_boxed_slice());
        cache[idx] = value;
        value
    }

    /// Niveles de salida por cara de una celda emisora con emisión limitada, si la tiene.
    fn limited_faces(&self, slot: usize, idx: usize) -> Option<[u8; 6]> {
        let RelightSlot::Lit {
            section, shapes, ..
        } = &self.input.slots[slot]
        else {
            return None;
        };
        let (x, y, z) = (idx & 31, idx >> 10, (idx >> 5) & 31);
        let parts = shapes
            .as_deref()
            .and_then(|shapes| shapes.get([x as u8, y as u8, z as u8]))?;
        cell_light_with(Some(parts), self.table, || section.get(x, y, z)).faces
    }

    /// Fuente propia de una celda: cielo desde el techo del mundo, o su emisión.
    fn source(&mut self, ch: Channel, cell: [i32; 3], slot: usize, idx: usize) -> u8 {
        let props = self.props(slot, idx);
        match ch {
            Channel::Sky => {
                let cost = props & 0x0F;
                if cell[1] == self.top_y - 1 && cost != OPAQUE_COST {
                    MAX_LIGHT.saturating_sub(cost)
                } else {
                    0
                }
            }
            Channel::Block => props >> 4,
        }
    }

    /// Lo que una celda con nivel `level` aporta a su vecina por la cara `dir`.
    fn contribution(&mut self, ch: Channel, slot: usize, idx: usize, dir: usize, level: u8) -> u8 {
        if ch == Channel::Block && self.props(slot, idx) >> 4 > 0 {
            if let Some(faces) = self.limited_faces(slot, idx) {
                return faces[dir];
            }
        }
        level
    }

    #[inline]
    fn step(cell: [i32; 3], dir: usize) -> Option<[i32; 3]> {
        let delta = DELTAS[dir];
        Some([
            cell[0].checked_add(delta[0])?,
            cell[1].checked_add(delta[1])?,
            cell[2].checked_add(delta[2])?,
        ])
    }

    /// Un canal: decremento desde las celdas editadas e incremento hasta el punto fijo.
    fn run(&mut self, ch: Channel, edited: &[[i32; 3]]) -> Result<(), RelightError> {
        let mut edited = edited.to_vec();
        edited.sort_unstable();
        edited.dedup();
        let mut removal: VecDeque<([i32; 3], u8)> = VecDeque::new();
        let mut cleared: Vec<[i32; 3]> = Vec::new();
        let mut seeds: Vec<[i32; 3]> = Vec::new();

        // Fase 0: las celdas editadas se apagan y se encolan con su nivel viejo.
        for &cell in &edited {
            let Loc::Cell { slot, idx } = self.locate(cell) else {
                return Err(RelightError::NeedsFull("celda editada sin luz guardada"));
            };
            if matches!(ch, Channel::Block) && self.props(slot, idx) >> 4 > 0 {
                self.stats.emitters += 1;
            }
            let old = self.level(ch, slot, idx);
            if old > 0 {
                self.set_level(ch, slot, idx, 0);
                removal.push_back((cell, old));
            }
            cleared.push(cell);
            // Sus vecinas con luz se vuelven semillas: pueden llenar la celda con su nuevo
            // coste aunque la celda no tuviera luz antes.
            for dir in 0..6 {
                if let Some(next) = Self::step(cell, dir) {
                    seeds.push(next);
                }
            }
        }

        // Fase 1: decremento. Una vecina cuyo nivel cabe en lo que la celda apagada le daba
        // dependía de ella (si es igual, estaba derivada; si es menor no podría pasar con un
        // punto fijo, y apagarla solo costaría trabajo). Con más luz, tiene otro apoyo.
        while let Some((cell, value)) = removal.pop_front() {
            for dir in 0..6 {
                let Some(next) = Self::step(cell, dir) else {
                    continue;
                };
                match self.locate(next) {
                    Loc::Void | Loc::Absent => {}
                    Loc::Unknown => {
                        if value > ch.min_weight(dir) {
                            return Err(RelightError::NeedsFull("la luz alcanza lo desconocido"));
                        }
                    }
                    Loc::Cell { slot, idx } => {
                        let level = self.level(ch, slot, idx);
                        if level == 0 {
                            continue;
                        }
                        let cost = self.props(slot, idx) & 0x0F;
                        if cost == OPAQUE_COST {
                            // Una celda opaca no recibe luz de nadie (un emisor opaco se
                            // sostiene solo): no depende de la que se apaga.
                            continue;
                        }
                        let reach = value.saturating_sub(ch.weight(dir, cost));
                        if level <= reach {
                            self.set_level(ch, slot, idx, 0);
                            removal.push_back((next, level));
                            cleared.push(next);
                        } else {
                            seeds.push(next);
                        }
                    }
                }
            }
        }
        self.stats.removed += cleared.len();

        // Fase 2: las celdas apagadas recuperan su fuente y se relaja desde las semillas.
        let mut buckets: [Vec<[i32; 3]>; 16] = std::array::from_fn(|_| Vec::new());
        for &cell in &cleared {
            let Loc::Cell { slot, idx } = self.locate(cell) else {
                continue;
            };
            // Una celda apagada que linda con lo desconocido podría haber tenido su apoyo
            // allí, y esa luz no se puede leer: no hay forma exacta de reponerla.
            for dir in 0..6 {
                if let Some(next) = Self::step(cell, dir) {
                    if matches!(self.locate(next), Loc::Unknown) {
                        return Err(RelightError::NeedsFull(
                            "celda apagada junto a lo desconocido",
                        ));
                    }
                }
            }
            let source = self.source(ch, cell, slot, idx);
            if source > self.level(ch, slot, idx) {
                self.set_level(ch, slot, idx, source);
            }
            seeds.push(cell);
        }
        seeds.sort_unstable();
        seeds.dedup();
        for cell in seeds {
            if let Loc::Cell { slot, idx } = self.locate(cell) {
                let level = self.level(ch, slot, idx);
                if level > 0 {
                    buckets[level as usize].push(cell);
                }
            }
        }
        for level in (1..=MAX_LIGHT as usize).rev() {
            while let Some(cell) = buckets[level].pop() {
                let Loc::Cell { slot, idx } = self.locate(cell) else {
                    continue;
                };
                if self.level(ch, slot, idx) as usize != level {
                    continue;
                }
                for dir in 0..6 {
                    let Some(next) = Self::step(cell, dir) else {
                        continue;
                    };
                    match self.locate(next) {
                        Loc::Void | Loc::Absent => {}
                        Loc::Unknown => {
                            if level as u8 > ch.min_weight(dir) {
                                return Err(RelightError::NeedsFull(
                                    "la luz alcanza lo desconocido",
                                ));
                            }
                        }
                        Loc::Cell {
                            slot: next_slot,
                            idx: next_idx,
                        } => {
                            let cost = self.props(next_slot, next_idx) & 0x0F;
                            if cost == OPAQUE_COST {
                                continue;
                            }
                            let given = self.contribution(ch, slot, idx, dir, level as u8);
                            let candidate = given.saturating_sub(ch.weight(dir, cost));
                            if candidate == 0 || candidate <= self.level(ch, next_slot, next_idx) {
                                continue;
                            }
                            self.set_level(ch, next_slot, next_idx, candidate);
                            self.stats.raised += 1;
                            buckets[candidate as usize].push(next);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Compara las copias de trabajo con la luz de entrada y arma el resultado.
    fn finish(self) -> RelightOutput {
        let mut stats = self.stats;
        let mut changes = Vec::new();
        for (slot, work) in self.work.iter().enumerate() {
            let Some(work) = work else { continue };
            stats.touched_sections += 1;
            let RelightSlot::Lit { light, .. } = &self.input.slots[slot] else {
                continue;
            };
            let original = light.as_bytes();
            if original == &work[..] {
                continue;
            }
            let mut readers = reader_bit([0, 0, 0]);
            for (idx, (old, new)) in original.iter().zip(work.iter()).enumerate() {
                if old == new {
                    continue;
                }
                readers |= border_readers(idx);
            }
            let Ok(light) = LightSection::from_bytes(work) else {
                continue;
            };
            changes.push(RelightChange {
                coord: self.input.slot_section(slot),
                light,
                readers,
            });
        }
        RelightOutput { changes, stats }
    }
}

/// Máscara de lectores de una celda cambiada: solo las secciones que tocan su capa de borde.
pub fn border_readers(idx: usize) -> u32 {
    let local = [idx & 31, idx >> 10, (idx >> 5) & 31];
    let mut options: [[i32; 2]; 3] = [[0, 0]; 3];
    for axis in 0..3 {
        if local[axis] == 0 {
            options[axis][1] = -1;
        } else if local[axis] == SEC - 1 {
            options[axis][1] = 1;
        }
    }
    let mut mask = 0u32;
    for dx in options[0] {
        for dy in options[1] {
            for dz in options[2] {
                mask |= reader_bit([dx, dy, dz]);
            }
        }
    }
    mask
}

#[cfg(test)]
mod tests;
