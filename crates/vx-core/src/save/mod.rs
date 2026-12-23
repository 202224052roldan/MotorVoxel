//! Registro de ediciones (F8-P4.1): formato binario, códec y hash de contenido.
//!
//! El registro guarda **solo lo que tocó el jugador**, celda a celda y con su contenido
//! final; el terreno base se regenera desde la clave del mundo y encima se aplican estas
//! celdas (ADR-003 §4.2 y regla D4 de la spec multijugador). F8-P4.2 separa esa capa de las
//! formas del generador: [`EditLog::from_edits`] exporta solo
//! [`BoxelEdits::edited_sections`], así que una sección con ramas finas y una sola edición
//! guarda **una** celda, no las ramas.
//!
//! # Formato (versión [`FORMAT_VERSION`])
//!
//! Todo little-endian y sin `serde` (D-10). Varints LEB128 con tope; los enteros con signo
//! van en zigzag. Cabecera:
//!
//! | Bytes | Campo |
//! |---|---|
//! | 0..4 | magia `VXED` |
//! | 4 | versión mínima (`1` ediciones; `2` eventos; `3` agua) |
//! | 5 | longitud del **hueco del agua** (0 en v1/v2/v3; D-6) |
//! | 6..10 | semilla (u32) |
//! | 10 | tipo de mundo (código del formato, no el del enum) |
//! | 11..13 | versión del generador (u16) |
//! | 13..17 | primer bloque del rango vertical (i32) |
//! | 17..21 | último bloque del rango vertical (i32) |
//! | 21..23 | secciones por columna (u16) |
//!
//! Después, columnas en orden ascendente de (cx, cz). Cada columna lleva su `last_tick`
//! (u64, D-8: el tiempo dormido es por columna, ver [`ColumnEdits`]) y sus secciones en
//! orden ascendente de `sy`. En la versión 2 (F8-P4.6b), tras las secciones de cada columna
//! va su cola de [`PendingEvent`] en orden canónico `(at_tick, seq)`: número de eventos
//! (varint, `0..=MAX_EVENTS_PER_COLUMN`) y, por evento, desplazamiento `at_tick - last_tick`
//! (varint `>= 1`), `kind` (varint `u16`), `sy` (ivarint), `cell` (varint `0..32767`) y
//! `payload` (varint `u64`). El codificador escribe siempre la **versión mínima necesaria**:
//! sin agua ni eventos produce exactamente los bytes de v1; con eventos y sin agua, v2.
//! En v3, tras los eventos de cada columna se escribe el agua: número de secciones, `sy`
//! ascendente y, por sección, número de celdas, pares (delta de índice, byte no nulo) y
//! número de índices activos seguido de sus deltas. El primer delta parte de cero; los
//! siguientes son positivos. El reloj global del agua vive en el manifiesto `world.vxed`.
//!
//! Cada sección lleva un byte de tipo y el cuerpo:
//!
//! * delta (0): número de celdas y, por celda en orden ascendente de índice de sección,
//!   posición (varint, 0..32767), tipo de contenido y contenido:
//!   * 0 celda vacía (aire explícito: así se registra «aquí ya no hay rama»),
//!   * 1 bloque entero (varint con el `BlockId`),
//!   * 2 piezas (varint de cuántas y, por pieza, 3 bytes con la caja —mínimo y tamaño en
//!     pasos de 1/16, 3 bits por eje y campo— y varint con el `BlockId`);
//! * sección completa (1): RLE de la rejilla 32³ en orden de [`crate::idx`], con tramos
//!   maximales de (bloque, longitud). Solo puede expresar aire y bloques enteros; el
//!   snapshot se elige con [`choose_body`] cuando el delta pasa del umbral (D-3).
//!
//! El decodificador **valida y normaliza**: magia, versión, mundo, rango vertical coherente,
//! orden canónico estricto, varints dentro de su tope, cajas dentro de la celda y RLE
//! maximal. Cualquier cosa fuera de eso es un [`SaveError`]; nunca un pánico.

use std::collections::BTreeMap;
use std::fmt;

use crate::boxels::{BoxelEdits, CellParts, Cuboid, Piece};
use crate::gen::WorldKind;
use crate::world::WorldKey;
use crate::{BlockId, ID_SPACE, SEC, SEC_VOLUME};

mod bytes;
pub mod capture;
pub mod io;
pub mod store;
#[cfg(test)]
mod tests;
mod water_codec;
#[cfg(test)]
mod water_tests;
pub use water_codec::WaterSection;

use bytes::{fnv1a64, Reader, Writer};

/// Magia del registro: cuatro bytes ASCII al principio de todo.
pub const MAGIC: [u8; 4] = *b"VXED";
/// Versión 1 del formato (sin eventos pendientes). El codificador la emite cuando ninguna
/// columna lleva eventos (regla de versión mínima de F8-P4.6b).
pub const FORMAT_VERSION_V1: u8 = 1;
/// Versión 2 (eventos); se mantiene este nombre público para los lectores existentes.
pub const FORMAT_VERSION: u8 = 2;
/// Versión con capas y frente de agua; se conserva la constante v2 por compatibilidad.
pub const FORMAT_VERSION_V3: u8 = 3;
/// El hueco reservado permanece vacío en v1/v2/v3; v3 usa listas por columna.
pub const WATER_GAP_V1: u64 = 0;
/// Piezas máximas de una celda: la rejilla efectiva 8³.
pub const MAX_CELL_PIECES: usize = 512;
/// Eventos pendientes máximos por columna (F8-P4.6b): evita reservas absurdas ante datos
/// corruptos.
pub const MAX_EVENTS_PER_COLUMN: usize = 65_536;
/// Celdas de una sección (32³): tope del delta y longitud del RLE completo.
const SECTION_CELLS: u64 = SEC_VOLUME as u64;
/// Columnas máximas de un registro. Un lote de partida no llega ni de lejos; el tope evita
/// que un varint absurdo haga reservar memoria.
const MAX_COLUMNS: u64 = 1 << 20;
/// Secciones máximas de una columna: el mundo vertical tiene 33, y 64 deja aire.
const MAX_SECTIONS_PER_COLUMN: u64 = 64;
/// Umbral de D-3: por debajo de este delta no se intenta el snapshot completo.
///
/// Es el número del dueño (4 KB) y las medidas del banco lo respaldan como **tope inferior
/// seguro**: en una sección real de superficie (13 materiales) el snapshot completo solo
/// empieza a ganar a partir de ~8 192 ediciones (~34 KB de delta); en una sección casi
/// uniforme, a partir de ~256. Por encima del umbral la decisión no es el número: es
/// [`choose_body`], que compara los dos tamaños reales y nunca elige el más caro.
pub const SNAPSHOT_MIN_DELTA_BYTES: usize = 4096;

/// Códigos de tipo de mundo **del formato**. No siguen el orden del enum: se congelan aquí.
fn kind_code(kind: WorldKind) -> u8 {
    match kind {
        WorldKind::Plain => 0,
        WorldKind::Caves => 1,
        WorldKind::City => 2,
        WorldKind::Scenic => 3,
        WorldKind::Vertical => 4,
        WorldKind::VerticalBiomes => 5,
        WorldKind::VerticalScenic => 6,
    }
}

fn kind_from_code(code: u8) -> Result<WorldKind, SaveError> {
    Ok(match code {
        0 => WorldKind::Plain,
        1 => WorldKind::Caves,
        2 => WorldKind::City,
        3 => WorldKind::Scenic,
        4 => WorldKind::Vertical,
        5 => WorldKind::VerticalBiomes,
        6 => WorldKind::VerticalScenic,
        _ => return Err(SaveError::Corrupt("tipo de mundo desconocido")),
    })
}

/// Error del registro. Todo lo que puede salir mal al leer bytes de fuera tiene un caso y
/// un mensaje; ninguna ruta hace `unwrap` ni indexa sin comprobar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveError {
    /// El búfer se acaba antes de lo que pide un campo.
    Truncated { at: usize, needed: usize },
    /// La magia no es `VXED`: no es un registro de ediciones.
    BadMagic([u8; 4]),
    /// Otra versión del formato (D-9: se rechaza, no se migra en silencio).
    UnsupportedVersion { found: u8, expected: u8 },
    /// El registro es de otro mundo: semilla, tipo, **versión del generador** o rango.
    ForeignWorld { saved: WorldKey, expected: WorldKey },
    /// El hueco reservado (agua, P4.5) trae datos que esta versión no entiende.
    Reserved(u64),
    /// Varint con tope: más bytes de los que caben o valor fuera del rango del campo.
    Varint { at: usize },
    /// Estructura imposible: orden no canónico, RLE no maximal, contenido inválido…
    Corrupt(&'static str),
    /// Sobran bytes después del registro (longitud equivocada).
    Trailing(usize),
    /// Una sección completa necesita el terreno base para poder aplicarse.
    NeedsBase([i32; 3]),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated { at, needed } => write!(
                f,
                "registro truncado en el byte {at}: hacen falta {needed} bytes"
            ),
            Self::BadMagic(found) => {
                write!(f, "no es un registro de ediciones: magia {found:02x?}")
            }
            Self::UnsupportedVersion { found, expected } => write!(
                f,
                "versión del formato {found} no soportada (esta compilación lee la {expected})"
            ),
            Self::ForeignWorld { saved, expected } => write!(
                f,
                "el registro es de otro mundo: semilla {}/generador {}/rango {}..{} frente a \
                 semilla {}/generador {}/rango {}..{}",
                saved.seed(),
                saved.gen_version(),
                saved.vertical_min(),
                saved.vertical_max(),
                expected.seed(),
                expected.gen_version(),
                expected.vertical_min(),
                expected.vertical_max()
            ),
            Self::Reserved(found) => write!(
                f,
                "el hueco reservado del agua trae {found} bytes que la versión 1 no entiende"
            ),
            Self::Varint { at } => write!(f, "varint inválido o fuera de rango en el byte {at}"),
            Self::Corrupt(what) => write!(f, "registro corrupto: {what}"),
            Self::Trailing(extra) => write!(f, "sobran {extra} bytes al final del registro"),
            Self::NeedsBase(section) => write!(
                f,
                "la sección {section:?} está guardada completa y necesita el terreno base"
            ),
        }
    }
}

impl std::error::Error for SaveError {}

/// Tramo de la rejilla de una sección completa: un bloque repetido `len` celdas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RasterRun {
    pub block: BlockId,
    pub len: u16,
}

/// Celda de la generación original, antes de aplicar las ediciones del jugador.
///
/// Las ramas finas no viven en el raster de bloques: `Parts` aporta su contenido completo.
/// Comparar su borrado solo contra el `AIR` del raster perdería el hueco explícito y haría
/// reaparecer la rama al regenerarla. Sin formas se usa `Block`, que también distingue el
/// aire de agua y plantas (vaciar esas celdas sí es una edición).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GeneratedCell {
    Block(BlockId),
    Parts(CellParts),
}

impl From<BlockId> for GeneratedCell {
    fn from(block: BlockId) -> Self {
        Self::Block(block)
    }
}

impl From<CellParts> for GeneratedCell {
    fn from(parts: CellParts) -> Self {
        Self::Parts(parts)
    }
}

/// Tipo de contenido de una celda del delta.
const CELL_EMPTY: u8 = 0;
const CELL_BLOCK: u8 = 1;
const CELL_PIECES: u8 = 2;
/// Tipo de cuerpo de una sección.
const BODY_DELTA: u8 = 0;
const BODY_FULL: u8 = 1;

/// Cuerpo de una sección dentro del registro.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SectionBody {
    /// Delta: solo las celdas del jugador, por índice lineal de sección ([`crate::idx`]).
    Delta(BTreeMap<u32, CellParts>),
    /// Sección completa (RLE). Solo aire y bloques enteros; el resto de celdas no cabe.
    Full(Vec<RasterRun>),
}

impl SectionBody {
    /// Delta desde celdas en coordenadas locales de la sección.
    pub fn delta(cells: impl IntoIterator<Item = ([u8; 3], CellParts)>) -> Result<Self, SaveError> {
        let mut map = BTreeMap::new();
        for (local, parts) in cells {
            map.insert(pos_of(local)?, parts);
        }
        Ok(Self::Delta(map))
    }

    /// Sección completa desde un raster en orden de [`crate::idx`] (32³ `BlockId`).
    pub fn full(raster: &[BlockId]) -> Result<Self, SaveError> {
        if raster.len() != SEC_VOLUME {
            return Err(SaveError::Corrupt("el raster no tiene 32^3 celdas"));
        }
        let mut runs: Vec<RasterRun> = Vec::new();
        for &block in raster {
            match runs.last_mut() {
                Some(run) if run.block == block => run.len += 1,
                _ => runs.push(RasterRun { block, len: 1 }),
            }
        }
        Ok(Self::Full(runs))
    }

    /// Celdas que lleva el cuerpo (las del delta; las de la sección completa, todas).
    pub fn cell_count(&self) -> usize {
        match self {
            Self::Delta(cells) => cells.len(),
            Self::Full(runs) => runs.iter().map(|run| usize::from(run.len)).sum(),
        }
    }

    /// Tamaño del cuerpo ya codificado, sin la cabecera de la sección (para el umbral D-3).
    pub fn encoded_len(&self) -> usize {
        let mut writer = Writer::new();
        self.write(&mut writer);
        writer.len()
    }

    fn write(&self, writer: &mut Writer) {
        match self {
            Self::Delta(cells) => {
                writer.u8(BODY_DELTA);
                writer.uvarint(cells.len() as u64);
                for (pos, parts) in cells {
                    write_cell(writer, *pos, parts);
                }
            }
            Self::Full(runs) => {
                writer.u8(BODY_FULL);
                writer.uvarint(runs.len() as u64);
                for run in runs {
                    writer.uvarint(u64::from(run.block));
                    writer.uvarint(u64::from(run.len));
                }
            }
        }
    }
}

/// Evento pendiente de un sistema con fecha límite (F8-P4.6b, ADR-003 §4.3).
///
/// Se guarda en el orden canónico de la cola `(at_tick, seq)`: el orden dentro de la lista
/// de la columna **es** el desempate entre eventos del mismo `at_tick` y se conserva en la
/// ida y vuelta del formato v2. En disco, `at_tick` se codifica como desplazamiento varint
/// estrictamente positivo (`at_tick - last_tick >= 1`) respecto al `last_tick` de la columna.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingEvent {
    /// Tick absoluto programado (`> last_tick` de la columna).
    pub at_tick: u64,
    /// Tipo de sistema o evento (p. ej. `0` para `FurnaceSystem`).
    pub kind: u16,
    /// Coordenada vertical de la sección (`sy`, en bloques/32) dentro del rango del mundo.
    pub sy: i32,
    /// Índice lineal de celda dentro de la sección (`0..32768`, orden de [`crate::idx`]).
    pub cell: u16,
    /// Carga opaca del sistema (p. ej. ciclos producidos acumulados).
    pub payload: u64,
}

/// Ediciones de una columna: su `last_tick`, sus secciones por `sy` y sus eventos pendientes.
///
/// El tiempo dormido va **por columna** y no por sección (D-8): el avance en bloque de
/// ADR-003 §4.3 es una propiedad del ancla y de la columna, el streamer carga y descarga por
/// columnas, y repetir el `u64` en las 33 secciones del mundo vertical costaría 264 B por
/// columna a cambio de nada.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnEdits {
    last_tick: u64,
    sections: BTreeMap<i32, SectionBody>,
    events: Vec<PendingEvent>,
    water: BTreeMap<i32, WaterSection>,
}

impl ColumnEdits {
    /// Último tick de juego de la columna (D-8).
    pub fn last_tick(&self) -> u64 {
        self.last_tick
    }

    /// Secciones de la columna, en orden ascendente de `sy`.
    pub fn sections(&self) -> impl Iterator<Item = (i32, &SectionBody)> {
        self.sections.iter().map(|(sy, body)| (*sy, body))
    }

    pub fn section(&self, sy: i32) -> Option<&SectionBody> {
        self.sections.get(&sy)
    }

    /// Eventos pendientes de la columna en orden canónico `(at_tick, seq)`.
    pub fn events(&self) -> &[PendingEvent] {
        &self.events
    }

    /// Agua en orden de sección ascendente.
    pub fn water(&self) -> &BTreeMap<i32, WaterSection> {
        &self.water
    }

    pub fn is_empty(&self) -> bool {
        self.sections.is_empty() && self.events.is_empty() && self.water.is_empty()
    }
}

/// Registro completo: cabecera con la clave del mundo y columnas con sus ediciones y eventos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditLog {
    world: WorldKey,
    columns: BTreeMap<[i32; 2], ColumnEdits>,
}

impl EditLog {
    /// Registro vacío de un mundo.
    pub fn new(world: WorldKey) -> Self {
        Self {
            world,
            columns: BTreeMap::new(),
        }
    }

    /// Registro con las **celdas del jugador** de la capa (F8-P4.2: las formas generadas no
    /// entran). `last_tick` se aplica a todas las columnas exportadas.
    pub fn from_edits(edits: &BoxelEdits, world: WorldKey, last_tick: u64) -> Self {
        let mut log = Self::new(world);
        for (section, shapes) in edits.edited_sections() {
            let mut cells = BTreeMap::new();
            for (local, parts) in shapes.cells() {
                // Las celdas de la capa están siempre dentro de 0..32 (las valida la propia
                // capa al construirlas); una fuera de rango no se exporta.
                if let Ok(pos) = pos_of(*local) {
                    cells.insert(pos, parts.clone());
                }
            }
            if cells.is_empty() {
                continue;
            }
            let column = log
                .columns
                .entry([section[0], section[2]])
                .or_insert_with(|| ColumnEdits {
                    last_tick,
                    sections: BTreeMap::new(),
                    events: Vec::new(),
                    water: BTreeMap::new(),
                });
            column
                .sections
                .insert(section[1], SectionBody::Delta(cells));
        }
        log
    }

    pub fn world(&self) -> WorldKey {
        self.world
    }

    /// Columnas del registro, en orden ascendente de `(cx, cz)`.
    pub fn columns(&self) -> impl Iterator<Item = (&[i32; 2], &ColumnEdits)> {
        self.columns.iter()
    }

    pub fn column(&self, col: [i32; 2]) -> Option<&ColumnEdits> {
        self.columns.get(&col)
    }

    /// Extrae una columna conservando su reloj y eventos; las demás siguen en el registro.
    pub fn take_column_log(&mut self, col: [i32; 2]) -> Self {
        let mut log = Self::new(self.world);
        if let Some(column) = self.columns.remove(&col) {
            log.columns.insert(col, column);
        }
        log
    }

    /// Cuerpo de una sección concreta (coordenada de sección, en bloques/32).
    pub fn section(&self, section: [i32; 3]) -> Option<&SectionBody> {
        self.columns
            .get(&[section[0], section[2]])?
            .sections
            .get(&section[1])
    }

    pub fn last_tick(&self, col: [i32; 2]) -> Option<u64> {
        self.columns.get(&col).map(ColumnEdits::last_tick)
    }

    /// Eventos pendientes de una columna en orden canónico `(at_tick, seq)`.
    pub fn events(&self, col: [i32; 2]) -> &[PendingEvent] {
        self.columns.get(&col).map_or(&[], ColumnEdits::events)
    }

    /// Número total de eventos pendientes en el registro.
    pub fn event_count(&self) -> usize {
        self.columns.values().map(|col| col.events.len()).sum()
    }

    /// ¿Alguna columna tiene eventos pendientes? Determina si se codifica en v2 o en v1.
    pub fn has_events(&self) -> bool {
        self.columns.values().any(|col| !col.events.is_empty())
    }

    /// Versión mínima: `1` ediciones, `2` eventos sin agua, `3` agua.
    pub fn effective_version(&self) -> u8 {
        if self.has_water() {
            FORMAT_VERSION_V3
        } else if self.has_events() {
            FORMAT_VERSION
        } else {
            FORMAT_VERSION_V1
        }
    }

    pub fn is_empty(&self) -> bool {
        self.columns.values().all(ColumnEdits::is_empty)
    }

    /// Celdas del registro (las de una sección completa cuentan todas).
    pub fn cell_count(&self) -> usize {
        self.columns
            .values()
            .flat_map(|column| column.sections.values())
            .map(SectionBody::cell_count)
            .sum()
    }

    /// Añade (o sustituye) una sección y fija el `last_tick` de su columna.
    pub fn push_section(&mut self, col: [i32; 2], sy: i32, last_tick: u64, body: SectionBody) {
        let column = self.columns.entry(col).or_insert_with(|| ColumnEdits {
            last_tick,
            sections: BTreeMap::new(),
            events: Vec::new(),
            water: BTreeMap::new(),
        });
        column.last_tick = last_tick;
        column.sections.insert(sy, body);
    }

    /// Fija la cola de eventos pendientes de una columna y su `last_tick` (F8-P4.6b).
    ///
    /// Valida topes (`MAX_EVENTS_PER_COLUMN`, `at_tick > last_tick`, `sy` dentro del rango
    /// vertical del mundo, `cell < 32768`) y normaliza por `at_tick` ascendente con ordenación
    /// estable para conservar el orden de desempate entre eventos del mismo tick.
    pub fn set_column_events(
        &mut self,
        col: [i32; 2],
        last_tick: u64,
        events: impl IntoIterator<Item = PendingEvent>,
    ) -> Result<(), SaveError> {
        let mut list: Vec<PendingEvent> = events.into_iter().collect();
        if list.len() > MAX_EVENTS_PER_COLUMN {
            return Err(SaveError::Corrupt("demasiados eventos en la columna"));
        }
        for ev in &list {
            if ev.at_tick <= last_tick {
                return Err(SaveError::Corrupt(
                    "evento con fecha no posterior a last_tick",
                ));
            }
            if !section_in_range(ev.sy, self.world.vertical_min(), self.world.vertical_max()) {
                return Err(SaveError::Corrupt(
                    "sección de evento fuera del rango del mundo",
                ));
            }
            if u64::from(ev.cell) >= SECTION_CELLS {
                return Err(SaveError::Corrupt("celda de evento fuera de la sección"));
            }
        }
        list.sort_by_key(|ev| ev.at_tick);
        if list.is_empty() {
            if let Some(column) = self.columns.get_mut(&col) {
                column.last_tick = last_tick;
                column.events.clear();
                if column.is_empty() {
                    self.columns.remove(&col);
                }
            }
            return Ok(());
        }
        let column = self.columns.entry(col).or_insert_with(|| ColumnEdits {
            last_tick,
            sections: BTreeMap::new(),
            events: Vec::new(),
            water: BTreeMap::new(),
        });
        column.last_tick = last_tick;
        column.events = list;
        Ok(())
    }

    /// Serializa el registro completo (cabecera + cuerpo canónico) usando la versión mínima
    /// necesaria (`v1` ediciones, `v2` eventos sin agua, `v3` agua).
    pub fn encode(&self) -> Vec<u8> {
        let mut writer = Writer::new();
        writer.raw(&MAGIC);
        writer.u8(self.effective_version());
        writer.uvarint(WATER_GAP_V1);
        writer.u32(self.world.seed());
        writer.u8(kind_code(self.world.kind()));
        writer.u16(self.world.gen_version());
        writer.i32(self.world.vertical_min());
        writer.i32(self.world.vertical_max());
        writer.u16(self.world.sections_high());
        self.write_body(&mut writer, true);
        writer.into_bytes()
    }

    /// Lee un registro (v1, v2 o v3) y lo **valida** contra el mundo esperado (D-9: otra versión
    /// del generador o del formato es un error, no una carga a medias).
    pub fn decode(bytes: &[u8], expected: &WorldKey) -> Result<Self, SaveError> {
        let mut reader = Reader::new(bytes);
        let (version, world) = read_header(&mut reader)?;
        if !world.same_world(expected) {
            return Err(SaveError::ForeignWorld {
                saved: world,
                expected: *expected,
            });
        }
        let body_start = bytes.len() - reader.remaining();
        match decode_body(&mut reader, version, world) {
            Ok(log) => Ok(log),
            Err(err) => {
                if version >= FORMAT_VERSION {
                    let mut v1_reader = Reader::new(&bytes[body_start..]);
                    if let Ok(v1_log) = decode_body(&mut v1_reader, FORMAT_VERSION_V1, world) {
                        if !v1_log.is_empty() {
                            return Err(SaveError::UnsupportedVersion {
                                found: version,
                                expected: FORMAT_VERSION_V1,
                            });
                        }
                    }
                }
                Err(err)
            }
        }
    }

    /// Hash estable del contenido: FNV-1a de 64 bits sobre el **cuerpo canónico** (columnas,
    /// secciones, celdas y eventos pendientes). No cubre la clave del mundo, la versión del
    /// formato ni el `last_tick`: dos registros sin eventos con las mismas ediciones dan el
    /// mismo hash que en v1 aunque cambie el reloj de la partida.
    pub fn content_hash(&self) -> u64 {
        let mut writer = Writer::new();
        self.write_body(&mut writer, false);
        fnv1a64(writer.bytes())
    }

    /// Aplica el registro a una capa de edición (solo deltas). Una sección completa necesita
    /// el terreno base: [`Self::apply_to_with_base`].
    /// Si devuelve un error, la capa y la identidad de sus snapshots quedan intactas.
    pub fn apply_to(&self, edits: &mut BoxelEdits) -> Result<usize, SaveError> {
        self.apply_inner(edits, None)
    }

    /// Aplica el registro resolviendo las secciones completas contra el terreno base.
    ///
    /// `base` devuelve la celda **original completa** del generador, sin ediciones del jugador
    /// (o `None` si no está disponible). Para terreno sin formas acepta un `BlockId`; si hay
    /// ramas finas, hay que devolver [`GeneratedCell::Parts`] en esas celdas y
    /// [`GeneratedCell::Block`] en las demás. El raster por sí solo no describe las ramas.
    /// La base se aporta aunque las formas todavía no estén instaladas en `edits`.
    ///
    /// Una sección completa se convierte en el delta de las celdas que **difieren** de esa
    /// generación. Si falla cualquier sección, no se aplica ninguna parte del registro.
    pub fn apply_to_with_base<B: Into<GeneratedCell>>(
        &self,
        edits: &mut BoxelEdits,
        base: impl Fn([i32; 3]) -> Option<B>,
    ) -> Result<usize, SaveError> {
        let base = |cell| base(cell).map(Into::into);
        self.apply_inner(edits, Some(&base))
    }

    fn apply_inner(
        &self,
        edits: &mut BoxelEdits,
        base: Option<&dyn Fn([i32; 3]) -> Option<GeneratedCell>>,
    ) -> Result<usize, SaveError> {
        enum PreparedCells<'a> {
            Delta(&'a BTreeMap<u32, CellParts>),
            Full(Vec<([u8; 3], CellParts)>),
        }

        // Primero se resuelve todo lo que puede fallar, sin modificar la capa. Los deltas
        // se toman prestados y solo se almacenan las secciones completas ya resueltas:
        // no hace falta copiar el mapa de todas las ediciones de la sesión.
        let mut prepared = Vec::new();
        for (col, column) in &self.columns {
            for (sy, body) in &column.sections {
                let section = [col[0], *sy, col[1]];
                let cells = match body {
                    SectionBody::Delta(cells) => PreparedCells::Delta(cells),
                    SectionBody::Full(runs) => {
                        let base = base.ok_or(SaveError::NeedsBase(section))?;
                        PreparedCells::Full(full_to_delta(runs, section, base)?)
                    }
                };
                prepared.push((section, cells));
            }
        }
        // A partir de aquí no hay errores de carga: se publica el registro entero.
        let mut installed = 0;
        for (section, cells) in prepared {
            installed += match cells {
                PreparedCells::Delta(cells) => edits.install_cells(
                    section,
                    cells
                        .iter()
                        .map(|(pos, parts)| (cell_of(*pos), parts.clone())),
                ),
                PreparedCells::Full(cells) => edits.install_cells(section, cells),
            };
        }
        Ok(installed)
    }

    /// Cuerpo canónico del registro. El `last_tick` se escribe solo al serializar: el hash de
    /// contenido es el del resto del flujo. Cuando ninguna columna tiene eventos (`!v2`),
    /// emite exactamente el cuerpo v1 para conservar el hash canónico de los registros v1.
    fn write_body(&self, writer: &mut Writer, ticks: bool) {
        let v2 = self.effective_version() >= FORMAT_VERSION;
        let v3 = self.has_water();
        writer.uvarint(self.columns.len() as u64);
        for (col, column) in &self.columns {
            writer.ivarint(col[0]);
            writer.ivarint(col[1]);
            if ticks {
                writer.uvarint(column.last_tick);
            }
            writer.uvarint(column.sections.len() as u64);
            for (sy, body) in &column.sections {
                writer.ivarint(*sy);
                body.write(writer);
            }
            if v2 {
                writer.uvarint(column.events.len() as u64);
                for ev in &column.events {
                    let delta = ev.at_tick.saturating_sub(column.last_tick);
                    writer.uvarint(delta);
                    writer.uvarint(u64::from(ev.kind));
                    writer.ivarint(ev.sy);
                    writer.uvarint(u64::from(ev.cell));
                    writer.uvarint(ev.payload);
                }
            }
            if v3 {
                water_codec::write_water(writer, &column.water);
            }
        }
    }
}

fn decode_body(
    reader: &mut Reader<'_>,
    version: u8,
    world: WorldKey,
) -> Result<EditLog, SaveError> {
    let vertical_min = world.vertical_min();
    let vertical_max = world.vertical_max();
    let column_count = reader.uvarint(MAX_COLUMNS)?;
    let mut columns: BTreeMap<[i32; 2], ColumnEdits> = BTreeMap::new();
    let mut last_column: Option<[i32; 2]> = None;
    let mut total_events = 0usize;
    let mut has_water = false;
    for _ in 0..column_count {
        let col = [reader.ivarint()?, reader.ivarint()?];
        if last_column.is_some_and(|last| col <= last) {
            return Err(SaveError::Corrupt("columnas fuera de orden o repetidas"));
        }
        last_column = Some(col);
        let last_tick = reader.uvarint(u64::MAX)?;
        let section_count = reader.uvarint(MAX_SECTIONS_PER_COLUMN)?;
        if section_count == 0 && (version == FORMAT_VERSION_V1 || reader.remaining() == 0) {
            return Err(SaveError::Corrupt("columna sin secciones"));
        }
        let mut sections = BTreeMap::new();
        let mut last_sy: Option<i32> = None;
        for _ in 0..section_count {
            let sy = reader.ivarint()?;
            if last_sy.is_some_and(|last| sy <= last) {
                return Err(SaveError::Corrupt("secciones fuera de orden o repetidas"));
            }
            if !section_in_range(sy, vertical_min, vertical_max) {
                return Err(SaveError::Corrupt("sección fuera del rango del mundo"));
            }
            last_sy = Some(sy);
            sections.insert(sy, read_body(reader)?);
        }
        let mut events = Vec::new();
        if version >= FORMAT_VERSION {
            let event_count = reader.uvarint(MAX_EVENTS_PER_COLUMN as u64)?;
            if section_count == 0 && event_count == 0 && version == FORMAT_VERSION {
                return Err(SaveError::Corrupt("columna sin secciones ni eventos"));
            }
            events.reserve(event_count as usize);
            let mut prev_at_tick: Option<u64> = None;
            for _ in 0..event_count {
                let delta = reader.uvarint(u64::MAX)?;
                if delta == 0 {
                    return Err(SaveError::Corrupt("evento con desplazamiento de tick cero"));
                }
                let at_tick = last_tick
                    .checked_add(delta)
                    .ok_or(SaveError::Corrupt("desbordamiento en fecha de evento"))?;
                if prev_at_tick.is_some_and(|prev| at_tick < prev) {
                    return Err(SaveError::Corrupt("eventos fuera de orden de tick"));
                }
                prev_at_tick = Some(at_tick);
                let kind = u16::try_from(reader.uvarint(u64::from(u16::MAX))?)
                    .map_err(|_| SaveError::Corrupt("tipo de evento fuera de rango"))?;
                let sy = reader.ivarint()?;
                if !section_in_range(sy, vertical_min, vertical_max) {
                    return Err(SaveError::Corrupt(
                        "sección de evento fuera del rango del mundo",
                    ));
                }
                let cell = u16::try_from(reader.uvarint(SECTION_CELLS - 1)?)
                    .map_err(|_| SaveError::Corrupt("celda de evento fuera de la sección"))?;
                let payload = reader.uvarint(u64::MAX)?;
                events.push(PendingEvent {
                    at_tick,
                    kind,
                    sy,
                    cell,
                    payload,
                });
            }
            total_events += events.len();
        }
        let water = if version == FORMAT_VERSION_V3 {
            water_codec::read_water(reader, &world)?
        } else {
            BTreeMap::new()
        };
        if !water.is_empty() && col.iter().any(|v| !(-32768..32768).contains(v)) {
            return Err(SaveError::Corrupt("columna fuera del rango del agua"));
        }
        has_water |= !water.is_empty();
        if sections.is_empty() && events.is_empty() && water.is_empty() {
            return Err(SaveError::Corrupt("columna vacía"));
        }
        columns.insert(
            col,
            ColumnEdits {
                last_tick,
                sections,
                events,
                water,
            },
        );
    }
    if version == FORMAT_VERSION && total_events == 0 {
        return Err(SaveError::Corrupt(
            "registro v2 sin eventos: la versión mínima requerida es v1",
        ));
    }
    if version == FORMAT_VERSION_V3 && !has_water {
        return Err(SaveError::Corrupt("registro v3 sin agua"));
    }
    reader.expect_end()?;
    Ok(EditLog { world, columns })
}

/// Decide el cuerpo de una sección: delta, o **sección completa** si el delta pasa del
/// umbral de D-3 ([`SNAPSHOT_MIN_DELTA_BYTES`]) y sale más barato.
///
/// `raster` es el contenido efectivo de la sección en orden de [`crate::idx`] (32³ bloques),
/// si el llamante lo tiene a mano. Una sección completa solo puede expresar aire y bloques
/// enteros, así que si el delta lleva piezas parciales (losas, escalones, ramas) se queda en
/// delta: no hay pérdida silenciosa de contenido.
pub fn choose_body(
    cells: impl IntoIterator<Item = ([u8; 3], CellParts)>,
    raster: Option<&[BlockId]>,
) -> Result<SectionBody, SaveError> {
    let delta = SectionBody::delta(cells)?;
    let Some(raster) = raster else {
        return Ok(delta);
    };
    if delta.encoded_len() <= SNAPSHOT_MIN_DELTA_BYTES {
        return Ok(delta);
    }
    if !matches!(&delta, SectionBody::Delta(cells) if cells.values().all(is_plain_cell)) {
        return Ok(delta);
    }
    let full = SectionBody::full(raster)?;
    if full.encoded_len() < delta.encoded_len() {
        Ok(full)
    } else {
        Ok(delta)
    }
}

/// ¿La celda es aire o un bloque entero? Solo esas caben en un raster de `BlockId`.
fn is_plain_cell(parts: &CellParts) -> bool {
    match parts.pieces() {
        [] => true,
        [piece] => is_full_piece(piece),
        _ => false,
    }
}

/// ¿La pieza ocupa la celda entera?
fn is_full_piece(piece: &Piece) -> bool {
    piece.bounds.min() == [0; 3] && piece.bounds.max() == [16; 3]
}

fn write_cell(writer: &mut Writer, pos: u32, parts: &CellParts) {
    writer.uvarint(u64::from(pos));
    match parts.pieces() {
        [] => writer.u8(CELL_EMPTY),
        [piece] if is_full_piece(piece) => {
            writer.u8(CELL_BLOCK);
            writer.uvarint(u64::from(piece.block));
        }
        pieces => {
            writer.u8(CELL_PIECES);
            writer.uvarint(pieces.len() as u64);
            for piece in pieces {
                let min = piece.bounds.min();
                let max = piece.bounds.max();
                let mut packed = 0u32;
                for axis in 0..3 {
                    packed |= u32::from(min[axis] / 2) << (axis * 3);
                    packed |= u32::from((max[axis] - min[axis]) / 2 - 1) << (9 + axis * 3);
                }
                writer.u24(packed);
                writer.uvarint(u64::from(piece.block));
            }
        }
    }
}

fn read_block(reader: &mut Reader<'_>) -> Result<BlockId, SaveError> {
    let block = u16::try_from(reader.uvarint((ID_SPACE - 1) as u64)?)
        .map_err(|_| SaveError::Corrupt("id de bloque fuera de rango"))?;
    Ok(block)
}

fn read_cell(
    reader: &mut Reader<'_>,
    last: &mut Option<u32>,
) -> Result<(u32, CellParts), SaveError> {
    let pos = u32::try_from(reader.uvarint(SECTION_CELLS - 1)?)
        .map_err(|_| SaveError::Corrupt("posición de celda fuera de la sección"))?;
    if last.is_some_and(|previous| pos <= previous) {
        return Err(SaveError::Corrupt("celdas fuera de orden o repetidas"));
    }
    *last = Some(pos);
    let parts = match reader.u8()? {
        CELL_EMPTY => CellParts::default(),
        CELL_BLOCK => {
            let block = read_block(reader)?;
            let bounds = Cuboid::new([0; 3], [16; 3])
                .map_err(|_| SaveError::Corrupt("celda con caja inválida"))?;
            CellParts::from_encoded(vec![Piece { bounds, block }])
                .map_err(|_| SaveError::Corrupt("celda con contenido inválido"))?
        }
        CELL_PIECES => {
            let count = reader.uvarint(MAX_CELL_PIECES as u64)?;
            if count == 0 {
                return Err(SaveError::Corrupt("celda con cero piezas"));
            }
            let mut pieces = Vec::with_capacity(count as usize);
            for _ in 0..count {
                let packed = reader.u24()?;
                let mut min = [0u8; 3];
                let mut size = [0u8; 3];
                for axis in 0..3 {
                    min[axis] = ((packed >> (axis * 3)) & 0x7) as u8 * 2;
                    size[axis] = (((packed >> (9 + axis * 3)) & 0x7) as u8 + 1) * 2;
                }
                let bounds = Cuboid::new(min, size)
                    .map_err(|_| SaveError::Corrupt("pieza fuera de la celda"))?;
                let block = read_block(reader)?;
                pieces.push(Piece { bounds, block });
            }
            CellParts::from_encoded(pieces)
                .map_err(|_| SaveError::Corrupt("celda con piezas inválidas"))?
        }
        _ => return Err(SaveError::Corrupt("tipo de celda desconocido")),
    };
    Ok((pos, parts))
}

fn read_body(reader: &mut Reader<'_>) -> Result<SectionBody, SaveError> {
    match reader.u8()? {
        BODY_DELTA => {
            let count = reader.uvarint(SECTION_CELLS)?;
            if count == 0 {
                return Err(SaveError::Corrupt("delta de sección sin celdas"));
            }
            let mut cells = BTreeMap::new();
            let mut last = None;
            for _ in 0..count {
                let (pos, parts) = read_cell(reader, &mut last)?;
                cells.insert(pos, parts);
            }
            Ok(SectionBody::Delta(cells))
        }
        BODY_FULL => Ok(SectionBody::Full(read_full(reader)?)),
        _ => Err(SaveError::Corrupt("tipo de cuerpo de sección desconocido")),
    }
}

fn read_full(reader: &mut Reader<'_>) -> Result<Vec<RasterRun>, SaveError> {
    let run_count = reader.uvarint(SECTION_CELLS)?;
    if run_count == 0 {
        return Err(SaveError::Corrupt("sección completa sin tramos"));
    }
    let mut runs = Vec::with_capacity(run_count as usize);
    let mut total = 0u64;
    let mut previous: Option<BlockId> = None;
    for _ in 0..run_count {
        let block = read_block(reader)?;
        let len = reader.uvarint(SECTION_CELLS)?;
        if len == 0 {
            return Err(SaveError::Corrupt("tramo vacío en la sección completa"));
        }
        if previous == Some(block) {
            return Err(SaveError::Corrupt("RLE no maximal"));
        }
        previous = Some(block);
        total = total
            .checked_add(len)
            .ok_or(SaveError::Corrupt("sección completa demasiado grande"))?;
        if total > SECTION_CELLS {
            return Err(SaveError::Corrupt("sección completa demasiado grande"));
        }
        runs.push(RasterRun {
            block,
            len: u16::try_from(len).map_err(|_| SaveError::Corrupt("tramo demasiado largo"))?,
        });
    }
    if total != SECTION_CELLS {
        return Err(SaveError::Corrupt("sección completa incompleta"));
    }
    Ok(runs)
}

/// Delta equivalente a una sección completa respecto al terreno base: las celdas que
/// **difieren** de lo que el generador produce. Un hueco explícito sobre agua o plantas sí
/// cuenta como edición, igual que al editar en vivo. La base incluye las formas del
/// generador: un aire que tapa una rama también es distinto de la generación original.
fn full_to_delta(
    runs: &[RasterRun],
    section: [i32; 3],
    base: &dyn Fn([i32; 3]) -> Option<GeneratedCell>,
) -> Result<Vec<([u8; 3], CellParts)>, SaveError> {
    let mut cells = Vec::new();
    let mut pos = 0u32;
    for run in runs {
        let parts = CellParts::from_block(run.block);
        for _ in 0..run.len {
            let local = cell_of(pos);
            let world =
                world_cell(section, local).ok_or(SaveError::Corrupt("celda fuera del mundo"))?;
            let generated = base(world).ok_or(SaveError::NeedsBase(section))?;
            let matches = match generated {
                GeneratedCell::Block(block) => parts.matches_base(block),
                GeneratedCell::Parts(original) => parts == original,
            };
            if !matches {
                cells.push((local, parts.clone()));
            }
            pos += 1;
        }
    }
    Ok(cells)
}

/// Celda de mundo a partir de una celda local y la sección que la contiene.
fn world_cell(section: [i32; 3], local: [u8; 3]) -> Option<[i32; 3]> {
    let mut world = [0i32; 3];
    for axis in 0..3 {
        world[axis] = section[axis]
            .checked_mul(SEC as i32)?
            .checked_add(i32::from(local[axis]))?;
    }
    Some(world)
}

/// Índice lineal de una celda local de sección (orden de [`crate::idx`]).
fn pos_of(local: [u8; 3]) -> Result<u32, SaveError> {
    if local.iter().any(|&value| usize::from(value) >= SEC) {
        return Err(SaveError::Corrupt("celda fuera de la sección"));
    }
    Ok(u32::from(local[0]) | (u32::from(local[2]) << 5) | (u32::from(local[1]) << 10))
}

/// Celda local de sección a partir del índice lineal.
fn cell_of(pos: u32) -> [u8; 3] {
    [
        (pos & 31) as u8,
        ((pos >> 10) & 31) as u8,
        ((pos >> 5) & 31) as u8,
    ]
}

/// ¿La sección `sy` cae dentro del rango vertical de la cabecera?
fn section_in_range(sy: i32, vertical_min: i32, vertical_max: i32) -> bool {
    let low = i64::from(vertical_min).div_euclid(SEC as i64);
    let high = i64::from(vertical_max).div_euclid(SEC as i64);
    let sy = i64::from(sy);
    sy >= low && sy <= high
}

/// Lee la cabecera de un registro (magia, versión, hueco del agua y clave del mundo).
fn read_header(reader: &mut Reader<'_>) -> Result<(u8, WorldKey), SaveError> {
    let magic = [reader.u8()?, reader.u8()?, reader.u8()?, reader.u8()?];
    if magic != MAGIC {
        return Err(SaveError::BadMagic(magic));
    }
    let version = reader.u8()?;
    if ![FORMAT_VERSION_V1, FORMAT_VERSION, FORMAT_VERSION_V3].contains(&version) {
        return Err(SaveError::UnsupportedVersion {
            found: version,
            expected: FORMAT_VERSION_V3,
        });
    }
    let gap = reader.uvarint(u64::from(u32::MAX))?;
    if gap != WATER_GAP_V1 {
        return Err(SaveError::Reserved(gap));
    }
    let seed = reader.u32()?;
    let kind = kind_from_code(reader.u8()?)?;
    let gen_version = reader.u16()?;
    let vertical_min = reader.i32()?;
    let vertical_max = reader.i32()?;
    let sections_high = reader.u16()?;
    validate_range(vertical_min, vertical_max, sections_high)?;
    let world = WorldKey::from_parts(
        seed,
        kind,
        gen_version,
        vertical_min,
        vertical_max,
        sections_high,
    );
    Ok((version, world))
}

/// Clave de mundo de la cabecera de un registro, **sin** compararla con ningún mundo
/// esperado ni leer el cuerpo. Sirve para saber de qué mundo es un guardado antes de abrirlo
/// (la lista de mundos del juego marca los de otra versión del generador).
pub fn peek_world_key(bytes: &[u8]) -> Result<WorldKey, SaveError> {
    read_header(&mut Reader::new(bytes)).map(|(_, world)| world)
}

/// El rango vertical de la cabecera tiene que cuadrar consigo mismo: extremos alineados a la
/// sección y `sections_high` igual al número de secciones que cubre. Rechaza cabeceras
/// corruptas antes de construir una clave imposible.
fn validate_range(
    vertical_min: i32,
    vertical_max: i32,
    sections_high: u16,
) -> Result<(), SaveError> {
    let min = i64::from(vertical_min);
    let max = i64::from(vertical_max);
    let span = max
        .checked_sub(min)
        .and_then(|value| value.checked_add(1))
        .ok_or(SaveError::Corrupt("rango vertical inválido"))?;
    if max < min
        || min.rem_euclid(SEC as i64) != 0
        || (max + 1).rem_euclid(SEC as i64) != 0
        || i64::from(sections_high) == 0
        || span / (SEC as i64) != i64::from(sections_high)
    {
        return Err(SaveError::Corrupt("rango vertical incoherente"));
    }
    Ok(())
}
