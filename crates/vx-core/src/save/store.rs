//! F8-P4.3: contenedor regional de disco, sin dependencias ni cambios en `VXED`.
//!
//! Cada región contiene un registro canónico de hasta 16×16 columnas. La cabecera `VXRG`
//! lleva versión, coordenadas y longitud; el checksum final cubre cabecera y registro.
//! Un manifiesto `world.vxed` valida el mundo incluso cuando todavía no hay ediciones.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::bytes::fnv1a64;
use super::{ColumnEdits, EditLog, SaveError};
use crate::world::WorldKey;

pub const REGION_SIDE: i32 = 16;
pub const REGION_VERSION: u8 = 1;
pub const CACHE_REGIONS: usize = 16;
const HEADER: usize = 21;
const MAX_REGION_BYTES: u64 = 128 * 1024 * 1024;
pub type RegionCoord = [i32; 2];

pub fn region_of(column: [i32; 2]) -> RegionCoord {
    column.map(|v| v.div_euclid(REGION_SIDE))
}

#[derive(Debug)]
pub enum StoreError {
    Io { path: PathBuf, source: io::Error },
    Codec(SaveError),
    Invalid(&'static str),
    Worker(&'static str),
    Unavailable { path: PathBuf, reason: String },
    Message(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::Codec(error) => error.fmt(f),
            Self::Invalid(message) | Self::Worker(message) => f.write_str(message),
            Self::Unavailable { path, reason } => {
                write!(f, "región no disponible {}: {reason}", path.display())
            }
            Self::Message(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<SaveError> for StoreError {
    fn from(error: SaveError) -> Self {
        Self::Codec(error)
    }
}

fn io_error(path: &Path, source: io::Error) -> StoreError {
    StoreError::Io {
        path: path.to_owned(),
        source,
    }
}

/// Un reemplazo incluye también la ausencia de ediciones: permite borrar una columna vieja.
#[derive(Clone, Debug)]
pub struct ColumnUpdate {
    pub column: [i32; 2],
    pub edits: Option<ColumnEdits>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct IoSample {
    pub bytes: u64,
    pub columns: usize,
    pub elapsed_us: u64,
    pub validation_us: u64,
}

impl IoSample {
    pub fn us_per_column(self) -> f64 {
        self.elapsed_us as f64 / self.columns.max(1) as f64
    }
}

/// Almacén síncrono: el juego solo lo construye y usa dentro de `vx-save`.
pub struct RegionStore {
    root: PathBuf,
    world: WorldKey,
    max_tick: Cell<u64>,
    water_remainder: Cell<Option<u32>>,
    persisted_water: Cell<Option<u32>>,
    persisted_tick: Cell<Option<u64>>,
    cache: RefCell<BTreeMap<RegionCoord, (EditLog, u64)>>,
    access: Cell<u64>,
    disk_reads: Cell<u64>,
}

impl RegionStore {
    /// Valida el manifiesto y limpia temporales sin leer ninguna región.
    /// La inicialización puede esperar: se hace antes del primer frame, en el hilo de E/S.
    /// Mundo de la partida (la clave que validan todas las regiones).
    pub fn world(&self) -> WorldKey {
        self.world
    }

    pub fn open(root: impl AsRef<Path>, world: WorldKey) -> Result<Self, StoreError> {
        let root = root.as_ref().to_owned();
        fs::create_dir_all(&root).map_err(|e| io_error(&root, e))?;
        let manifest = root.join("world.vxed");
        let manifest_exists = manifest.try_exists().map_err(|e| io_error(&manifest, e))?;
        let (tick, legacy, water_remainder) = if manifest_exists {
            decode_manifest(&read_limited(&manifest, 1024)?, &world)?
        } else {
            (0, false, None)
        };
        let mut paths = fs::read_dir(&root)
            .map_err(|e| io_error(&root, e))?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()
            .map_err(|e| io_error(&root, e))?;
        paths.sort();
        let store = Self {
            root,
            world,
            max_tick: Cell::new(tick),
            water_remainder: Cell::new(water_remainder),
            persisted_water: Cell::new(water_remainder),
            persisted_tick: Cell::new((manifest_exists && !legacy).then_some(tick)),
            cache: RefCell::new(BTreeMap::new()),
            access: Cell::new(0),
            disk_reads: Cell::new(0),
        };
        if !manifest_exists
            && paths.iter().any(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .and_then(parse_region_name)
                    .is_some()
            })
        {
            return Err(StoreError::Invalid(
                "falta el manifiesto de una partida con regiones; no se modifica",
            ));
        }
        // Solo se borran temporales propios reconocidos, nunca el guardado de otro mundo.
        for path in paths {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let orphan = name == "world.vxed.tmp"
                || name
                    .strip_suffix(".tmp")
                    .and_then(parse_region_name)
                    .is_some();
            if orphan {
                fs::remove_file(&path).map_err(|e| io_error(&path, e))?;
            }
        }
        if !manifest_exists {
            store.checkpoint(tick)?;
        }
        Ok(store)
    }

    pub fn max_tick(&self) -> u64 {
        self.max_tick.get()
    }

    /// El manifiesto v1 contiene reloj y WorldKey bajo un checksum; VXED no cambia.
    pub fn checkpoint(&self, tick: u64) -> Result<(), StoreError> {
        let tick = tick.max(self.max_tick.get());
        self.max_tick.set(tick);
        if self.persisted_tick.get() != Some(tick)
            || self.persisted_water.get() != self.water_remainder.get()
        {
            atomic_write(
                &self.root.join("world.vxed"),
                &encode_water_manifest(self.world, tick, self.water_remainder.get()),
                || Ok(()),
            )?;
            self.persisted_tick.set(Some(tick));
            self.persisted_water.set(self.water_remainder.get());
        }
        Ok(())
    }

    /// Reloj global del agua, ausente en manifiestos anteriores.
    pub fn water_remainder(&self) -> Option<u32> {
        self.water_remainder.get()
    }

    pub fn checkpoint_water(&self, tick: u64, remainder: u32) -> Result<(), StoreError> {
        // Mismo rango que acepta la lectura (restos 0..4, hasta el periodo máximo admitido).
        if remainder >= crate::water::LEGACY_FLOW_PERIOD_TICKS {
            return Err(StoreError::Invalid("resto del agua inválido"));
        }
        self.water_remainder.set(Some(remainder));
        self.checkpoint(tick)
    }

    pub fn disk_reads(&self) -> u64 {
        self.disk_reads.get()
    }
    pub fn cached_regions(&self) -> usize {
        self.cache.borrow().len()
    }

    fn remember(&self, region: RegionCoord, log: EditLog) {
        let access = self.access.get().saturating_add(1);
        self.access.set(access);
        let mut cache = self.cache.borrow_mut();
        cache.insert(region, (log, access));
        if cache.len() > CACHE_REGIONS {
            if let Some(oldest) = cache
                .iter()
                .min_by_key(|(coord, (_, age))| (*age, **coord))
                .map(|(coord, _)| *coord)
            {
                cache.remove(&oldest);
            }
        }
    }

    pub fn region_path(&self, region: RegionCoord) -> PathBuf {
        self.root
            .join(format!("r.{}.{}.vxrg", region[0], region[1]))
    }

    pub fn read_region(&self, region: RegionCoord) -> Result<(EditLog, IoSample), StoreError> {
        let start = Instant::now();
        let cached = self.cache.borrow().get(&region).map(|(log, _)| log.clone());
        if let Some(log) = cached {
            self.remember(region, log.clone());
            let sample = IoSample {
                columns: log.columns.len(),
                elapsed_us: start.elapsed().as_micros() as u64,
                ..IoSample::default()
            };
            return Ok((log, sample));
        }
        let path = self.region_path(region);
        self.disk_reads.set(self.disk_reads.get() + 1);
        let bytes = match read_limited(&path, MAX_REGION_BYTES) {
            Ok(bytes) => bytes,
            Err(StoreError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                self.remember(region, EditLog::new(self.world));
                return Ok((
                    EditLog::new(self.world),
                    IoSample {
                        elapsed_us: start.elapsed().as_micros() as u64,
                        ..IoSample::default()
                    },
                ));
            }
            Err(error) => {
                return Err(StoreError::Unavailable {
                    path,
                    reason: error.to_string(),
                })
            }
        };
        let log =
            decode_region(&bytes, region, &self.world).map_err(|e| StoreError::Unavailable {
                path,
                reason: e.to_string(),
            })?;
        self.max_tick.set(
            log.columns()
                .map(|(_, c)| c.last_tick())
                .max()
                .unwrap_or(0)
                .max(self.max_tick.get()),
        );
        self.remember(region, log.clone());
        let sample = IoSample {
            bytes: bytes.len() as u64,
            columns: log.columns.len(),
            elapsed_us: start.elapsed().as_micros() as u64,
            validation_us: 0,
        };
        Ok((log, sample))
    }

    /// Reemplaza únicamente las columnas recibidas y conserva las demás de la región.
    pub fn update_region(
        &self,
        region: RegionCoord,
        updates: Vec<ColumnUpdate>,
    ) -> Result<IoSample, StoreError> {
        let start = Instant::now();
        let mut sample = self.update_region_data(region, updates)?;
        self.checkpoint(self.max_tick.get())?;
        sample.elapsed_us = start.elapsed().as_micros() as u64;
        Ok(sample)
    }

    /// El worker agrupa el reloj en un checkpoint, sin sincronizarlo por cada región.
    pub(super) fn update_region_data(
        &self,
        region: RegionCoord,
        updates: Vec<ColumnUpdate>,
    ) -> Result<IoSample, StoreError> {
        let start = Instant::now();
        let (mut log, _) = self.read_region(region)?;
        let count = updates.len();
        for update in updates {
            if region_of(update.column) != region {
                return Err(StoreError::Invalid("columna fuera de su región"));
            }
            match update.edits {
                Some(column) => {
                    log.columns.insert(update.column, column);
                }
                None => {
                    log.columns.remove(&update.column);
                }
            }
        }
        let (bytes, validation_us) = encode_region_timed(region, &log, &self.world)?;
        atomic_write(&self.region_path(region), &bytes, || Ok(()))?;
        self.max_tick.set(
            log.columns()
                .map(|(_, c)| c.last_tick())
                .max()
                .unwrap_or(0)
                .max(self.max_tick.get()),
        );
        self.remember(region, log);
        Ok(IoSample {
            bytes: bytes.len() as u64,
            columns: count,
            elapsed_us: start.elapsed().as_micros() as u64,
            validation_us,
        })
    }
}

fn parse_region_name(name: &str) -> Option<RegionCoord> {
    let mut parts = name.split('.');
    if parts.next()? != "r" {
        return None;
    }
    let region = [parts.next()?.parse().ok()?, parts.next()?.parse().ok()?];
    (parts.next()? == "vxrg" && parts.next().is_none()).then_some(region)
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, StoreError> {
    let file = File::open(path).map_err(|e| io_error(path, e))?;
    if file.metadata().map_err(|e| io_error(path, e))?.len() > limit {
        return Err(StoreError::Invalid("fichero de guardado demasiado grande"));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io_error(path, e))?;
    if bytes.len() as u64 > limit {
        return Err(StoreError::Invalid("fichero de guardado demasiado grande"));
    }
    Ok(bytes)
}

#[cfg(test)]
fn encode_region(
    region: RegionCoord,
    log: &EditLog,
    world: &WorldKey,
) -> Result<Vec<u8>, StoreError> {
    encode_region_timed(region, log, world).map(|(bytes, _)| bytes)
}

fn encode_region_timed(
    region: RegionCoord,
    log: &EditLog,
    world: &WorldKey,
) -> Result<(Vec<u8>, u64), StoreError> {
    let payload = log.encode();
    let validation_start = Instant::now();
    // Se valida también la entrada construida por una API pública, antes de tocar disco.
    let checked = EditLog::decode(&payload, world)?;
    if checked.columns().any(|(col, _)| region_of(*col) != region) {
        return Err(StoreError::Invalid("registro con columnas de otra región"));
    }
    let validation_us = validation_start.elapsed().as_micros() as u64;
    let mut bytes = Vec::with_capacity(HEADER + payload.len() + 8);
    bytes.extend_from_slice(b"VXRG");
    bytes.push(REGION_VERSION);
    for coord in region {
        bytes.extend_from_slice(&coord.to_le_bytes());
    }
    bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&payload);
    let hash = fnv1a64(&bytes);
    bytes.extend_from_slice(&hash.to_le_bytes());
    if bytes.len() as u64 > MAX_REGION_BYTES {
        return Err(StoreError::Invalid("región demasiado grande"));
    }
    Ok((bytes, validation_us))
}

fn encode_manifest(world: WorldKey, tick: u64) -> Vec<u8> {
    let mut bytes = b"VXWM\x01".to_vec();
    bytes.extend_from_slice(&tick.to_le_bytes());
    bytes.extend_from_slice(&EditLog::new(world).encode());
    bytes.extend_from_slice(&fnv1a64(&bytes).to_le_bytes());
    bytes
}

fn encode_water_manifest(world: WorldKey, tick: u64, remainder: Option<u32>) -> Vec<u8> {
    let Some(remainder) = remainder else {
        return encode_manifest(world, tick);
    };
    let mut bytes = b"VXWM\x02".to_vec();
    bytes.extend_from_slice(&tick.to_le_bytes());
    bytes.push(remainder as u8);
    bytes.extend_from_slice(&EditLog::new(world).encode());
    bytes.extend_from_slice(&fnv1a64(&bytes).to_le_bytes());
    bytes
}

/// Clave del mundo guardado en `root/world.vxed`, **sin abrir la partida**: no crea
/// carpetas, no borra temporales y no compara con ningún mundo esperado. `Ok(None)` si el
/// manifiesto no existe (partida sin estrenar). Un manifiesto ilegible, con checksum
/// incorrecto o de formato desconocido es un error.
///
/// La usa la lista de mundos del juego para marcar los de otra versión del generador antes
/// de intentar abrirlos.
pub fn read_world_key(root: impl AsRef<Path>) -> Result<Option<WorldKey>, StoreError> {
    let manifest = root.as_ref().join("world.vxed");
    if !manifest.try_exists().map_err(|e| io_error(&manifest, e))? {
        return Ok(None);
    }
    let bytes = read_limited(&manifest, 1024)?;
    let log = match manifest_parts(&bytes)? {
        // Manifiesto experimental sin reloj: el registro ocupa todo el archivo.
        ManifestParts::Bare => &bytes[..],
        ManifestParts::Clocked { record, .. } => {
            record.ok_or(StoreError::Invalid("manifiesto truncado"))?
        }
    };
    Ok(Some(super::peek_world_key(log)?))
}

/// Partes de un manifiesto `world.vxed` ya validadas en su estructura.
enum ManifestParts<'a> {
    /// Manifiesto experimental sin reloj: todo el archivo es un registro `VXED`.
    Bare,
    /// Manifiesto `VXWM` v1/v2 con el checksum correcto.
    Clocked {
        tick: u64,
        /// Byte del resto del agua (solo v2), sin validar su rango.
        remainder: Option<u8>,
        /// Registro con la clave del mundo; `None` si el manifiesto está truncado.
        record: Option<&'a [u8]>,
    },
}

/// Desentraña un manifiesto: cabecera `VXWM`, versión 1/2, longitud mínima, checksum de los
/// 8 bytes finales y comienzo del registro (13 en v1, 14 en v2). La comparten la apertura de
/// la partida y la lectura de solo clave.
fn manifest_parts(bytes: &[u8]) -> Result<ManifestParts<'_>, StoreError> {
    if bytes.starts_with(b"VXED") {
        return Ok(ManifestParts::Bare);
    }
    if bytes.len() < 21 || &bytes[..4] != b"VXWM" || ![1, 2].contains(&bytes[4]) {
        return Err(StoreError::Invalid(
            "manifiesto corrupto o versión no soportada",
        ));
    }
    let end = bytes.len() - 8;
    let hash = u64::from_le_bytes(std::array::from_fn(|i| bytes[end + i]));
    if fnv1a64(&bytes[..end]) != hash {
        return Err(StoreError::Invalid("checksum de manifiesto incorrecto"));
    }
    let tick = u64::from_le_bytes(std::array::from_fn(|i| bytes[5 + i]));
    let (start, remainder) = if bytes[4] == 2 {
        let value = *bytes
            .get(13)
            .ok_or(StoreError::Invalid("falta reloj del agua"))?;
        (14, Some(value))
    } else {
        (13, None)
    };
    Ok(ManifestParts::Clocked {
        tick,
        remainder,
        record: bytes.get(start..end),
    })
}

fn decode_manifest(bytes: &[u8], world: &WorldKey) -> Result<(u64, bool, Option<u32>), StoreError> {
    // Compatibilidad con el manifiesto experimental sin reloj: se preservan los ticks
    // de cada columna y su máximo se incorpora al leerla, sin barrer el guardado.
    let (tick, remainder, record) = match manifest_parts(bytes)? {
        ManifestParts::Bare => {
            if !EditLog::decode(bytes, world)?.is_empty() {
                return Err(StoreError::Invalid("el manifiesto contiene ediciones"));
            }
            return Ok((0, true, None));
        }
        ManifestParts::Clocked {
            tick,
            remainder,
            record,
        } => (tick, remainder, record),
    };
    let remainder = match remainder {
        Some(value) => {
            // Se admiten restos del periodo antiguo; `set_tick_remainder` los reduce al actual.
            if u32::from(value) >= crate::water::LEGACY_FLOW_PERIOD_TICKS {
                return Err(StoreError::Invalid("resto del agua inválido"));
            }
            Some(u32::from(value))
        }
        None => None,
    };
    if !EditLog::decode(
        record.ok_or(StoreError::Invalid("manifiesto truncado"))?,
        world,
    )?
    .is_empty()
    {
        return Err(StoreError::Invalid("el manifiesto contiene ediciones"));
    }
    Ok((tick, false, remainder))
}

fn decode_region(
    bytes: &[u8],
    region: RegionCoord,
    world: &WorldKey,
) -> Result<EditLog, StoreError> {
    if bytes.len() < HEADER + 8 || &bytes[..4] != b"VXRG" {
        return Err(StoreError::Invalid(
            "cabecera de región corrupta o truncada",
        ));
    }
    if bytes[4] != REGION_VERSION {
        return Err(StoreError::Invalid("versión de región no soportada"));
    }
    // Los accesos siguientes están acotados por la longitud mínima comprobada arriba.
    let i32_at = |at| i32::from_le_bytes(std::array::from_fn(|i| bytes[at + i]));
    if [i32_at(5), i32_at(9)] != region {
        return Err(StoreError::Invalid("coordenadas de región incorrectas"));
    }
    let length = u64::from_le_bytes(std::array::from_fn(|i| bytes[13 + i]));
    if length != (bytes.len() - HEADER - 8) as u64 {
        return Err(StoreError::Invalid("longitud de región incorrecta"));
    }
    let end = bytes.len() - 8;
    let saved_hash = u64::from_le_bytes(std::array::from_fn(|i| bytes[end + i]));
    if fnv1a64(&bytes[..end]) != saved_hash {
        return Err(StoreError::Invalid("checksum de región incorrecto"));
    }
    let log = EditLog::decode(&bytes[HEADER..end], world)?;
    if log.columns.len() > 256 || log.columns().any(|(col, _)| region_of(*col) != region) {
        return Err(StoreError::Invalid("columnas fuera de la región"));
    }
    Ok(log)
}

fn atomic_write(
    path: &Path,
    bytes: &[u8],
    before_rename: impl FnOnce() -> io::Result<()>,
) -> Result<(), StoreError> {
    let mut temporary = path.as_os_str().to_os_string();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temporary)
            .map_err(|e| io_error(&temporary, e))?;
        file.write_all(bytes).map_err(|e| io_error(&temporary, e))?;
        file.sync_all().map_err(|e| io_error(&temporary, e))?;
    }
    before_rename().map_err(|e| io_error(&temporary, e))?;
    // Nunca se elimina el destino antes del rename: Windows también reemplaza el existente.
    fs::rename(&temporary, path).map_err(|e| io_error(path, e))?;
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        match File::open(parent).and_then(|dir| dir.sync_all()) {
            Ok(()) => {}
            // Algunos sistemas de archivos no admiten fsync de directorios.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
                ) => {}
            Err(error) => return Err(io_error(parent, error)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
