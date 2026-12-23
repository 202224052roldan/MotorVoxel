//! Luz horneada de una sección (F7-P2): datos de CPU, sin tocar el render.
//!
//! Dos canales de 4 bits por celda (`sky` y `block`, 0..=15) en una rejilla de 32³.
//! A un byte por celda —nibble bajo `sky`, nibble alto `block`— el payload denso mide
//! **32 768 B = 32 KiB por sección**. Esta capa es independiente de `Section`, de su
//! paleta y de `BlockId`, y **no se asigna automáticamente** a las secciones existentes:
//! solo existe cuando el llamante crea una entrada en `LightStore`.
//!
//! Las formas F6 (piezas parciales) no multiplican esta rejilla por 8³: aquí no se
//! almacena ninguna rejilla fina. Muestrear luz en piezas de 1/8 de bloque es trabajo de
//! P3/P4 y no está implementado.
//!
//! Los snapshots son `Arc<LightSection>` inmutables y se pueden enviar a workers. Editar
//! una sección usa copy-on-write: copia sus 32 KiB solo si hay snapshots vivos, y nunca
//! copia las demás. `LightStamp` identifica la foto para rechazar luz o mallas obsoletas.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use crate::{idx, SEC, SEC_VOLUME};

/// Bytes del payload denso de una sección: una celda por byte con dos nibbles.
pub const LIGHT_BYTES: usize = SEC_VOLUME;

/// Nivel máximo de cada canal de 4 bits.
pub const MAX_LIGHT: u8 = 15;

/// Los dos canales de una celda, ya validados a `0..=MAX_LIGHT`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LightCell {
    sky: u8,
    block: u8,
}

impl LightCell {
    /// Celda sin luz: los dos canales a cero.
    pub const DARK: Self = Self { sky: 0, block: 0 };

    /// Valida y construye una celda. Un nivel de 16 o más se rechaza, no se recorta.
    pub fn new(sky: u8, block: u8) -> Result<Self, LightError> {
        if sky > MAX_LIGHT {
            return Err(LightError::Level(sky));
        }
        if block > MAX_LIGHT {
            return Err(LightError::Level(block));
        }
        Ok(Self { sky, block })
    }

    /// Canal de cielo (0..=15).
    #[inline]
    pub const fn sky(self) -> u8 {
        self.sky
    }

    /// Canal de bloque (0..=15).
    #[inline]
    pub const fn block(self) -> u8 {
        self.block
    }

    /// Empaqueta para el payload: `sky` en el nibble bajo y `block` en el alto.
    #[inline]
    pub const fn pack(self) -> u8 {
        (self.block << 4) | self.sky
    }

    /// Desempaqueta un byte del payload; cualquier byte produce dos canales válidos.
    #[inline]
    pub const fn unpack(byte: u8) -> Self {
        Self {
            sky: byte & 0x0F,
            block: byte >> 4,
        }
    }
}

/// Errores de datos de luz. Se devuelven en vez de recortar niveles o envolver índices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightError {
    /// Coordenada fuera de `0..SEC` en al menos un eje.
    Coordinate([usize; 3]),
    /// Nivel de canal fuera de `0..=MAX_LIGHT`.
    Level(u8),
    /// Payload con una longitud distinta de [`LIGHT_BYTES`].
    Payload { expected: usize, found: usize },
    /// No quedan revisiones únicas; la operación se rechaza antes de mutar.
    RevisionExhausted,
}

impl std::fmt::Display for LightError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Coordinate(p) => write!(f, "coordenada de luz fuera de 0..{SEC}: {p:?}"),
            Self::Level(v) => write!(f, "nivel de luz fuera de 0..={MAX_LIGHT}: {v}"),
            Self::Payload { expected, found } => {
                write!(
                    f,
                    "payload de luz: esperaba {expected} B, llegaron {found} B"
                )
            }
            Self::RevisionExhausted => write!(f, "se agotaron las revisiones del almacén de luz"),
        }
    }
}

impl std::error::Error for LightError {}

/// Payload denso de luz de una sección: 32 768 B, una celda por byte.
///
/// El orden de bytes es exactamente [`crate::idx`]: X contigua, después Z y después Y.
/// Se construye explícitamente con [`LightSection::dark`] o [`LightSection::from_bytes`];
/// ninguna sección del mundo recibe luz por su cuenta.
#[derive(Clone, Debug)]
pub struct LightSection {
    bytes: Vec<u8>,
    /// ¿Algún nibble alto distinto de cero? Es estado redundante y **conservador**: se
    /// enciende al escribir un bloque > 0 y no se apaga al volver a 0 (una sección
    /// recalculada se crea de nuevo con `from_bytes` y queda exacta). Lo usa el mesher
    /// para ahorrarse el muestreo del canal block cuando no hay ninguna fuente en el halo;
    /// un falso positivo solo cuesta trabajo, nunca cambia un valor.
    has_block: bool,
}

/// La igualdad es la del **payload**, no la del estado redundante: dos secciones con los
/// mismos bytes son iguales aunque una arrastre un `has_block` conservador.
impl PartialEq for LightSection {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }
}

impl Eq for LightSection {}

impl Default for LightSection {
    fn default() -> Self {
        Self::dark()
    }
}

impl LightSection {
    /// Sección sin luz: todos los canales a cero.
    pub fn dark() -> Self {
        Self {
            bytes: vec![0; LIGHT_BYTES],
            has_block: false,
        }
    }

    /// Copia un payload ya empaquetado. Solo valida la longitud: todo byte son dos
    /// canales de 4 bits válidos.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, LightError> {
        if bytes.len() != LIGHT_BYTES {
            return Err(LightError::Payload {
                expected: LIGHT_BYTES,
                found: bytes.len(),
            });
        }
        Ok(Self {
            has_block: bytes.iter().any(|byte| byte & 0xF0 != 0),
            bytes: bytes.to_vec(),
        })
    }

    /// Payload empaquetado (nibble bajo `sky`, alto `block`), en el orden de `idx`.
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Bytes lógicos del payload: siempre [`LIGHT_BYTES`].
    #[inline]
    pub fn byte_size(&self) -> usize {
        self.bytes.len()
    }

    /// Índice lineal de una celda, validado. Coincide con [`crate::idx`].
    #[inline]
    pub fn index(x: usize, y: usize, z: usize) -> Result<usize, LightError> {
        if x >= SEC || y >= SEC || z >= SEC {
            return Err(LightError::Coordinate([x, y, z]));
        }
        Ok(idx(x, y, z))
    }

    /// Lee los dos canales de una celda.
    #[inline]
    pub fn get(&self, x: usize, y: usize, z: usize) -> Result<LightCell, LightError> {
        let index = Self::index(x, y, z)?;
        Ok(LightCell::unpack(self.bytes[index]))
    }

    /// Escribe los dos canales de una celda. La celda ya viene validada.
    #[inline]
    pub fn set(&mut self, x: usize, y: usize, z: usize, cell: LightCell) -> Result<(), LightError> {
        let index = Self::index(x, y, z)?;
        if cell.block() > 0 {
            self.has_block = true;
        }
        self.bytes[index] = cell.pack();
        Ok(())
    }

    /// Si todas las celdas tienen el mismo byte, ese byte (aire a cielo abierto, roca a 0).
    pub fn uniform_byte(&self) -> Option<u8> {
        let first = *self.bytes.first()?;
        self.bytes
            .iter()
            .all(|byte| *byte == first)
            .then_some(first)
    }

    /// ¿La sección puede contener algún nivel de bloque mayor que 0? Conservador: puede
    /// devolver `true` para una sección que ya se apagó con `set`, nunca `false` con luz.
    #[inline]
    pub fn has_block(&self) -> bool {
        self.has_block
    }

    /// Copia el canal `block` (nibble alto) de `other` **sin tocar** `sky`.
    ///
    /// El payload de un canal puro tiene el otro nibble a cero, pero se enmascaran ambos:
    /// así fusionar no depende de esa convención y no puede borrar el canal de cielo al
    /// recalcular el de bloque (ni al revés). Es idempotente.
    #[inline]
    pub fn merge_block_from(&mut self, other: &LightSection) {
        for (byte, block) in self.bytes.iter_mut().zip(other.bytes.iter()) {
            *byte = (*byte & 0x0F) | (*block & 0xF0);
        }
        self.has_block |= other.has_block;
    }
}

/// Identidad local de una foto: almacén, sección y revisión. No es un formato de disco.
#[derive(Clone, Debug)]
pub struct LightStamp {
    section: [i32; 3],
    revision: u64,
    // Weak conserva la identidad de la asignación aunque el almacén ya no exista.
    owner: Weak<()>,
}

impl LightStamp {
    pub fn section(&self) -> [i32; 3] {
        self.section
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
}

impl PartialEq for LightStamp {
    fn eq(&self, other: &Self) -> bool {
        self.section == other.section
            && self.revision == other.revision
            && Weak::ptr_eq(&self.owner, &other.owner)
    }
}

impl Eq for LightStamp {}

/// Identidad **por sección** de un payload de luz, aditiva a LightStamp.
///
/// La revisión global de LightStore::is_current es conservadora y sigue igual: sirve
/// para descartar cualquier foto tras cualquier mutación. Para que insertar la luz de una
/// columna no invalide los trabajos de todas las demás (hambre), esta identidad lleva un
/// serial **solo de su sección**, que sube al insertar, editar o quitar esa sección y
/// nunca se reutiliza (checked_add). El proyecto puede validar cada una de las 27 luces
/// que consumió una malla sin que las inserciones ajenas las tumben.
///
/// Incluye la identidad del almacén: un clon o un almacén recreado nunca revalida un
/// stamp, aunque el serial coincida.
#[derive(Clone, Debug)]
pub struct LightSectionStamp {
    section: [i32; 3],
    serial: u64,
    owner: Weak<()>,
}

impl LightSectionStamp {
    pub fn section(&self) -> [i32; 3] {
        self.section
    }

    pub fn serial(&self) -> u64 {
        self.serial
    }
}

impl PartialEq for LightSectionStamp {
    fn eq(&self, other: &Self) -> bool {
        self.section == other.section
            && self.serial == other.serial
            && Weak::ptr_eq(&self.owner, &other.owner)
    }
}

impl Eq for LightSectionStamp {}

/// Foto inmutable de la luz de una sección. Comparte el payload con el almacén; no copia.
#[derive(Clone, Debug)]
pub struct LightSnapshot {
    stamp: LightStamp,
    shared: Arc<LightSection>,
}

impl LightSnapshot {
    /// Identidad que debe viajar con la malla o el trabajo que use esta luz.
    #[inline]
    pub fn stamp(&self) -> LightStamp {
        self.stamp.clone()
    }

    /// Payload inmutable.
    #[inline]
    pub fn light(&self) -> &LightSection {
        &self.shared
    }

    /// Referencia compartida para transferirla a un worker sin copiar el payload.
    #[inline]
    pub fn shared(&self) -> &Arc<LightSection> {
        &self.shared
    }
}

/// Almacén explícito y perezoso de luz por sección, propiedad del hilo principal.
///
/// No hay estado global. [`LightStore::snapshot`] clona un `Arc` (barato);
/// [`LightStore::section_mut`] copia el payload de **esa** sección solo si hay snapshots
/// vivos. La revisión sube con cada mutación (`section_mut`, `insert`, `remove`), así
/// que una foto anterior deja de ser vigente. La invalidación de LightStamp es global
/// y conservadora; no se debilita. En paralelo, cada sección **presente** guarda la
/// revisión global de su última mutación (LightSectionStamp): así las inserciones de otras
/// columnas no invalidan un trabajo y el identificador no se reinicia al reinsertar una
/// sección quitada (la revisión global es monótona y con checked_add). Al quitar la
/// sección se borra su entrada; no hay historia por coordenada que pueda crecer.
///
/// F13: las secciones **uniformes** (todas las celdas con el mismo byte: aire a cielo
/// abierto, roca maciza a 0) comparten un único payload por valor. En un mundo vertical
/// son la mayoría de la banda de luz y cada copia costaba 32 KiB. `section_mut` sigue
/// siendo copy-on-write, así que compartir no cambia ningún valor observable.
#[derive(Debug, Default)]
pub struct LightStore {
    sections: BTreeMap<[i32; 3], Arc<LightSection>>,
    /// Revisión global de la última mutación de cada sección **presente**.
    versions: BTreeMap<[i32; 3], u64>,
    /// Payload compartido de cada valor uniforme que sigue en uso.
    uniform: BTreeMap<u8, Arc<LightSection>>,
    revision: u64,
    owner: Arc<()>,
}

/// Clonar crea otro almacén: comparte los payloads por COW, pero no acepta sus stamps.
impl Clone for LightStore {
    fn clone(&self) -> Self {
        Self {
            sections: self.sections.clone(),
            versions: self.versions.clone(),
            uniform: self.uniform.clone(),
            revision: self.revision,
            owner: Arc::new(()),
        }
    }
}

impl LightStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Revisión actual. No satura ni se reutiliza: al agotarse se rechaza la mutación.
    #[inline]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Número de secciones con luz asignada (las ausentes no ocupan memoria).
    pub fn len(&self) -> usize {
        self.sections.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }

    /// Foto inmutable de una sección, o `None` si aún no tiene luz asignada.
    pub fn snapshot(&self, section: [i32; 3]) -> Option<LightSnapshot> {
        let shared = self.sections.get(&section)?.clone();
        Some(LightSnapshot {
            stamp: LightStamp {
                section,
                revision: self.revision,
                owner: Arc::downgrade(&self.owner),
            },
            shared,
        })
    }

    /// Inserta o reemplaza la luz de una sección y devuelve su nueva identidad.
    pub fn insert(
        &mut self,
        section: [i32; 3],
        light: LightSection,
    ) -> Result<LightStamp, LightError> {
        let revision = self.next_revision()?;
        self.revision = revision;
        self.versions.insert(section, revision);
        let shared = match light.uniform_byte() {
            Some(byte) => self
                .uniform
                .entry(byte)
                .or_insert_with(|| Arc::new(light))
                .clone(),
            None => Arc::new(light),
        };
        if self.sections.insert(section, shared).is_some() {
            self.prune_uniform();
        }
        Ok(LightStamp {
            section,
            revision,
            owner: Arc::downgrade(&self.owner),
        })
    }

    /// Acceso mutable con copy-on-write. Crea la sección en cero si no existe y sube la
    /// revisión aunque el llamador no llegue a cambiar celdas.
    pub fn section_mut(&mut self, section: [i32; 3]) -> Result<&mut LightSection, LightError> {
        let revision = self.next_revision()?;
        self.revision = revision;
        self.versions.insert(section, revision);
        let shared = self
            .sections
            .entry(section)
            .or_insert_with(|| Arc::new(LightSection::dark()));
        Ok(Arc::make_mut(shared))
    }

    /// Olvida la luz de una sección (por ejemplo, al descargarla). Devuelve si existía.
    pub fn remove(&mut self, section: [i32; 3]) -> Result<bool, LightError> {
        if !self.sections.contains_key(&section) {
            return Ok(false);
        }
        let revision = self.next_revision()?;
        self.revision = revision;
        self.versions.remove(&section);
        self.sections.remove(&section);
        self.prune_uniform();
        Ok(true)
    }

    /// Bytes de payload **físicos**: cada asignación distinta cuenta una vez (los
    /// uniformes compartidos y los clones COW no se duplican). `len() * LIGHT_BYTES` es
    /// el tamaño lógico.
    pub fn physical_bytes(&self) -> usize {
        let distinct: std::collections::BTreeSet<*const LightSection> =
            self.sections.values().map(Arc::as_ptr).collect();
        distinct.len() * LIGHT_BYTES
    }

    /// Suelta los payloads uniformes que ya no usa ninguna sección (como mucho 256).
    fn prune_uniform(&mut self) {
        self.uniform
            .retain(|_, shared| Arc::strong_count(shared) > 1);
    }

    /// ¿La foto sigue siendo válida para este almacén?
    ///
    /// Comprueba el almacén de origen, la revisión y la existencia de la sección.
    /// Una malla que haya usado luz debe llevar su [`LightStamp`] y descartarse aquí.
    pub fn is_current(&self, stamp: &LightStamp) -> bool {
        Weak::ptr_eq(&Arc::downgrade(&self.owner), &stamp.owner)
            && self.revision == stamp.revision
            && self.sections.contains_key(&stamp.section)
    }

    /// Identidad por sección del payload actual, si la sección tiene luz.
    ///
    /// El serial es la revisión global de la última mutación de esta sección. Reinsertar
    /// tras quitar recibe una revisión mayor; no se vuelve a 1 ni se guarda historia de
    /// coordenadas ausentes.
    pub fn section_stamp(&self, section: [i32; 3]) -> Option<LightSectionStamp> {
        self.sections.get(&section)?;
        Some(LightSectionStamp {
            section,
            serial: self.versions.get(&section).copied().unwrap_or(0),
            owner: Arc::downgrade(&self.owner),
        })
    }

    /// ¿Esta identidad por sección sigue vigente en este almacén?
    pub fn is_section_current(&self, stamp: &LightSectionStamp) -> bool {
        Weak::ptr_eq(&Arc::downgrade(&self.owner), &stamp.owner)
            && self.sections.contains_key(&stamp.section)
            && self.versions.get(&stamp.section).copied() == Some(stamp.serial)
    }

    fn next_revision(&self) -> Result<u64, LightError> {
        self.revision
            .checked_add(1)
            .ok_or(LightError::RevisionExhausted)
    }
}

#[cfg(test)]
mod tests;
