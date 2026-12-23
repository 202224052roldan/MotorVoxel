//! Serialización binaria, caché en disco versionada y horneado asíncrono con progreso
//! para [`RiverNetwork`] (RD-3).
//!
//! # Formato en disco (`VXRN`, versión 2)
//!
//! Todo little-endian, sin `serde` y con validación estricta al decodificar (sin `unsafe` ni
//! pánicos ante archivos truncados o corruptos):
//!
//! | Bytes | Campo |
//! |---|---|
//! | `0..4` | magia `VXRN` |
//! | `4..6` | versión de formato (`u16` = 2) |
//! | `6` | `NETWORK_ID` (`u8`) |
//! | `7` | código de [`WorldKind`] (`u8`) |
//! | `8..10` | `gen_version` (`u16`, `gen_version_with_hydro(kind, Some(NETWORK_ID))`) |
//! | `10..12` | reservado (`u16` = 0) |
//! | `12..16` | `seed` (`u32`) |
//! | `16..20` | `params.grid.cell` (`i32`) |
//! | `20..24` | `params.grid.size` (`u32`) |
//! | `24..28` | `params.threshold` (`u32`) |
//! | `28..32` | `params.freeboard` (`i32`) |
//! | `32..36` | `params.max_incision` (`i32`) |
//! | `36..40` | `params.bank_width` (`i32`) |
//! | `40..44` | `sea_level` (`i32`) |
//! | `44..52` | `grid_hash` (`u64`) |
//! | `52..60` | `net_hash` (`u64`) |
//! | `60..68` | longitud de carga útil (`u64`) |
//! | `68..68+N` | [`HydroGrid`], [`NetworkStats`], puntos [`RiverPoint`], aristas secundarias, lagos, islotes e índices espaciales |
//! | últimos 8 | suma de verificación (`u64`) sobre todos los bytes anteriores |
//!
//! Se serializan también `river_index` y `bank_index` con validación estricta de tablas,
//! desplazamientos e índices de punto al cargar, evitando reconstruirlos en arranque y
//! garantizando idéntica [`RiverNetwork::hash`] y [`HydroGrid::hash`] que un horneado en fresco.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use super::grid::{default_bake_threads, validate_params_checked, GridParams, HydroGrid};
use super::network::{
    compute_network_hash, round_fp, CellTable, NetworkParams, NetworkStats, RiverFeatures,
    RiverFork, RiverIsland, RiverLake, RiverNetwork, RiverPoint, SpatialIndex, FP_SCALE,
    MACRO_CELLS, MACRO_DIM, MAX_HALF_WIDTH, MIN_SOURCE_ELEV, NETWORK_ID, RUN_SHIFT, RUN_START_MASK,
    SPATIAL_SUB_DIV,
};
use crate::gen::vertical::{MAX_TERRAIN, MIN_TERRAIN};
use crate::gen::WorldKind;
use crate::world::gen_version_with_hydro;

/// Magia de los archivos de caché de [`RiverNetwork`].
pub const CACHE_MAGIC: [u8; 4] = *b"VXRN";
/// Versión actual del formato binario de [`RiverNetwork`].
pub const CACHE_FORMAT_VERSION: u16 = 2;
/// Tamaño fijo de la cabecera en bytes.
pub const CACHE_HEADER_LEN: usize = 68;
const CACHE_CHECKSUM_LEN: usize = 8;
const STATS_WIRE_BYTES: usize = 76;
const POINT_WIRE_BYTES: usize = 30;
const LAKE_WIRE_WORDS: usize = 8;
const ISLAND_WIRE_WORDS: usize = 6;
const FORK_WIRE_WORDS: usize = 3;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Etapa actual del horneado o carga de [`RiverNetwork`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BakeStage {
    /// Comprobación de caché en disco antes de hornear.
    CacheLookup,
    /// Muestreo del modelo digital de elevación (`HydroGrid`).
    DemSample,
    /// Relleno de depresiones mediante priority-flood.
    PriorityFlood,
    /// Direcciones de flujo D8 y acumulación de drenaje.
    FlowAccumulation,
    /// Rejilla de cuencas lacustres.
    BasinGrid,
    /// Trazado fino de polilíneas Catmull-Rom en punto fijo.
    TraceCurves,
    /// Evaluación de perfiles transversales y cota mínima local.
    EvaluateProfiles,
    /// Resolución de cotas de agua monótonas y poda por incisión.
    SolveWaterLevels,
    /// Construcción de los índices espaciales de cauce y talud.
    SpatialIndex,
    /// Escritura atómica del archivo de caché en disco.
    CacheWrite,
    /// Red lista para consultar.
    Done,
}

impl BakeStage {
    /// Etiqueta breve en español para interfaz o registro.
    pub const fn label_es(self) -> &'static str {
        match self {
            Self::CacheLookup => "comprobando caché de ríos",
            Self::DemSample => "muestreando elevación",
            Self::PriorityFlood => "rellenando cuencas (flood)",
            Self::FlowAccumulation => "calculando flujo D8",
            Self::BasinGrid => "mapeando cuencas de lagos",
            Self::TraceCurves => "trazando cauces",
            Self::EvaluateProfiles => "evaluando valles y orillas",
            Self::SolveWaterLevels => "resolviendo cotas de agua",
            Self::SpatialIndex => "indexando red espacial",
            Self::CacheWrite => "guardando caché de ríos",
            Self::Done => "red de ríos lista",
        }
    }
}

/// Estado de progreso monótono del horneado o carga de [`RiverNetwork`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BakeProgress {
    /// Etapa activa.
    pub stage: BakeStage,
    /// Progreso global en milésimas (`0..=1000`), monótono no decreciente.
    pub permille: u16,
    /// Unidades completadas dentro de la etapa actual.
    pub stage_done: u32,
    /// Unidades totales de la etapa actual (`>= 1`).
    pub stage_total: u32,
}

impl BakeProgress {
    /// Fracción global en `0.0..=1.0`.
    pub fn fraction(&self) -> f32 {
        f32::from(self.permille.min(1000)) / 1000.0
    }

    /// Porcentaje entero global en `0..=100`.
    pub fn percent(&self) -> u8 {
        (self.permille.min(1000) / 10) as u8
    }
}

/// Error de cancelación cooperativa durante el horneado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BakeCancelled;

impl fmt::Display for BakeCancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("horneado de ríos cancelado")
    }
}

impl std::error::Error for BakeCancelled {}

/// Error al esperar el resultado de un horneado asíncrono en segundo plano.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BakeError {
    /// El horneado se canceló de forma cooperativa antes de terminar.
    Cancelled,
    /// El hilo en segundo plano terminó con pánico inesperado.
    WorkerPanicked,
}

impl fmt::Display for BakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("horneado de ríos cancelado"),
            Self::WorkerPanicked => f.write_str("el hilo de horneado de ríos falló"),
        }
    }
}

impl std::error::Error for BakeError {}

/// Origen de la red devuelta por `load_or_bake_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheSource {
    /// Cargada desde un archivo de caché válido en disco.
    CacheHit,
    /// Horneada en fresco (porque la caché faltaba, era incompatible o estaba corrupta).
    BakedFresh {
        /// Indica si la red horneada se pudo guardar en disco tras hornearla.
        cache_saved: bool,
    },
}

/// Resultado completo de cargar desde caché o hornear [`RiverNetwork`].
pub struct CacheBakeOutcome {
    /// Red horneada o reconstruida.
    pub network: RiverNetwork,
    /// Procedencia de la red (`CacheHit` o `BakedFresh`).
    pub source: CacheSource,
    /// Ruta de caché asociada, si se configuró directorio de caché.
    pub cache_path: Option<PathBuf>,
}

/// Cabecera decodificada de un archivo `.vxrn`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiverCacheHeader {
    pub format_version: u16,
    pub network_id: u8,
    pub kind: WorldKind,
    pub gen_version: u16,
    pub seed: u32,
    pub params: NetworkParams,
    pub sea_level: i32,
    pub grid_hash: u64,
    pub net_hash: u64,
    pub payload_len: u64,
}

/// Errores al serializar, validar o leer una caché de [`RiverNetwork`].
#[derive(Debug)]
pub enum RiverCacheError {
    Truncated,
    BadMagic([u8; 4]),
    UnsupportedFormat {
        found: u16,
        expected: u16,
    },
    IncompatibleNetworkId {
        found: u8,
        expected: u8,
    },
    IncompatibleGenVersion {
        found: u16,
        expected: u16,
    },
    ChecksumMismatch {
        expected: u64,
        actual: u64,
    },
    HashMismatch {
        field: &'static str,
        expected: u64,
        actual: u64,
    },
    Mismatch(&'static str),
    Corrupt(&'static str),
    Io {
        path: PathBuf,
        source: io::Error,
    },
}

impl fmt::Display for RiverCacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("archivo de caché de ríos truncado"),
            Self::BadMagic(m) => write!(f, "magia de caché inválida: {m:?}"),
            Self::UnsupportedFormat { found, expected } => {
                write!(f, "versión de caché {found} no soportada (esperada {expected})")
            }
            Self::IncompatibleNetworkId { found, expected } => write!(
                f,
                "NETWORK_ID incompatible en caché ({found}, esperado {expected})"
            ),
            Self::IncompatibleGenVersion { found, expected } => write!(
                f,
                "gen_version incompatible en caché ({found}, esperada {expected})"
            ),
            Self::ChecksumMismatch { expected, actual } => write!(
                f,
                "checksum de caché corrupto (esperado {expected:#018x}, leido {actual:#018x})"
            ),
            Self::HashMismatch {
                field,
                expected,
                actual,
            } => write!(
                f,
                "huella {field} incoherente en caché (esperada {expected:#018x}, calculada {actual:#018x})"
            ),
            Self::Mismatch(msg) | Self::Corrupt(msg) => f.write_str(msg),
            Self::Io { path, source } => write!(f, "E/S en caché {}: {source}", path.display()),
        }
    }
}

impl std::error::Error for RiverCacheError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Observador interno de progreso y cancelación cooperativa entre `grid.rs`, `network.rs` y `cache.rs`.
pub(crate) trait BakeObserver {
    fn is_cancelled(&self) -> bool;
    fn wants_batches(&self) -> bool;
    fn report(&mut self, stage: BakeStage, done: u32, total: u32);
}

/// Observador nulo para las llamadas síncronas clásicas (`bake` / `bake_with_threads`) sin sobrecoste.
pub(crate) struct NoopObserver;

impl BakeObserver for NoopObserver {
    #[inline]
    fn is_cancelled(&self) -> bool {
        false
    }

    #[inline]
    fn wants_batches(&self) -> bool {
        false
    }

    #[inline]
    fn report(&mut self, _stage: BakeStage, _done: u32, _total: u32) {}
}

struct ProgressTracker<'a, F> {
    cancel: Option<&'a AtomicBool>,
    on_progress: F,
    last_permille: u16,
    with_cache_stages: bool,
}

impl<'a, F: FnMut(BakeProgress)> ProgressTracker<'a, F> {
    fn new(cancel: Option<&'a AtomicBool>, on_progress: F, with_cache_stages: bool) -> Self {
        Self {
            cancel,
            on_progress,
            last_permille: 0,
            with_cache_stages,
        }
    }

    fn stage_bounds(&self, stage: BakeStage) -> (u16, u16) {
        if self.with_cache_stages {
            match stage {
                BakeStage::CacheLookup => (0, 10),
                BakeStage::BasinGrid => (10, 40),
                BakeStage::DemSample => (40, 155),
                BakeStage::PriorityFlood => (155, 230),
                BakeStage::FlowAccumulation => (230, 330),
                BakeStage::TraceCurves => (330, 380),
                BakeStage::EvaluateProfiles => (380, 865),
                BakeStage::SolveWaterLevels => (865, 905),
                BakeStage::SpatialIndex => (905, 975),
                BakeStage::CacheWrite => (975, 999),
                BakeStage::Done => (1000, 1000),
            }
        } else {
            match stage {
                BakeStage::CacheLookup => (0, 0),
                BakeStage::BasinGrid => (0, 30),
                BakeStage::DemSample => (30, 150),
                BakeStage::PriorityFlood => (150, 230),
                BakeStage::FlowAccumulation => (230, 330),
                BakeStage::TraceCurves => (330, 380),
                BakeStage::EvaluateProfiles => (380, 880),
                BakeStage::SolveWaterLevels => (880, 920),
                BakeStage::SpatialIndex => (920, 999),
                BakeStage::CacheWrite => (999, 999),
                BakeStage::Done => (1000, 1000),
            }
        }
    }
}

impl<F: FnMut(BakeProgress)> BakeObserver for ProgressTracker<'_, F> {
    fn is_cancelled(&self) -> bool {
        self.cancel.is_some_and(|flag| flag.load(Ordering::Acquire))
    }

    fn wants_batches(&self) -> bool {
        true
    }

    fn report(&mut self, stage: BakeStage, done: u32, total: u32) {
        let total_safe = total.max(1);
        let done_clamped = done.min(total_safe);
        let (start, end) = self.stage_bounds(stage);
        let span = u64::from(end.saturating_sub(start));
        let computed = start + ((span * u64::from(done_clamped)) / u64::from(total_safe)) as u16;
        let permille = computed.max(self.last_permille).min(1000);
        self.last_permille = permille;
        (self.on_progress)(BakeProgress {
            stage,
            permille,
            stage_done: done_clamped,
            stage_total: total_safe,
        });
    }
}

/// Controlador de una tarea en segundo plano que hornea o carga [`RiverNetwork`].
///
/// Al descartarse sin haber terminado, solicita la cancelación cooperativa del hilo de fondo.
pub struct RiverBakeHandle {
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    progress: Arc<Mutex<BakeProgress>>,
    join: Option<JoinHandle<Result<CacheBakeOutcome, BakeCancelled>>>,
}

impl RiverBakeHandle {
    /// Último progreso publicado por el hilo de fondo (sin bloquear).
    pub fn progress(&self) -> BakeProgress {
        *self.progress.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Indica si el hilo de fondo ya terminó (éxito o cancelación).
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    /// Solicita cancelar de forma cooperativa el horneado en curso.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    /// Recoge el resultado si el hilo ya terminó; en caso contrario devuelve `None` sin bloquear.
    pub fn try_take(&mut self) -> Option<Result<CacheBakeOutcome, BakeError>> {
        if !self.is_finished() {
            return None;
        }
        let handle = self.join.take()?;
        Some(map_join_result(handle.join()))
    }

    /// Espera a que termine el hilo de fondo y devuelve la red resultante.
    pub fn join(mut self) -> Result<CacheBakeOutcome, BakeError> {
        let Some(handle) = self.join.take() else {
            return Err(BakeError::WorkerPanicked);
        };
        map_join_result(handle.join())
    }
}

impl Drop for RiverBakeHandle {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

fn map_join_result(
    res: std::thread::Result<Result<CacheBakeOutcome, BakeCancelled>>,
) -> Result<CacheBakeOutcome, BakeError> {
    match res {
        Ok(Ok(outcome)) => Ok(outcome),
        Ok(Err(BakeCancelled)) => Err(BakeError::Cancelled),
        Err(_) => Err(BakeError::WorkerPanicked),
    }
}

/// Códigos congelados del formato para [`WorldKind`] (coherentes con `crate::save`).
fn kind_to_code(kind: WorldKind) -> u8 {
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

fn code_to_kind(code: u8) -> Option<WorldKind> {
    match code {
        0 => Some(WorldKind::Plain),
        1 => Some(WorldKind::Caves),
        2 => Some(WorldKind::City),
        3 => Some(WorldKind::Scenic),
        4 => Some(WorldKind::Vertical),
        5 => Some(WorldKind::VerticalBiomes),
        6 => Some(WorldKind::VerticalScenic),
        _ => None,
    }
}

fn kind_slug(kind: WorldKind) -> &'static str {
    match kind {
        WorldKind::Plain => "plain",
        WorldKind::Caves => "caves",
        WorldKind::City => "city",
        WorldKind::Scenic => "scenic",
        WorldKind::Vertical => "vertical",
        WorldKind::VerticalBiomes => "vertical-biomes",
        WorldKind::VerticalScenic => "vertical-scenic",
    }
}

fn expected_gen_version(kind: WorldKind) -> u16 {
    gen_version_with_hydro(kind, Some(NETWORK_ID))
}

fn params_fingerprint(params: NetworkParams) -> u32 {
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    for word in [
        u64::from(params.grid.cell as u32),
        params.grid.size as u64,
        u64::from(params.threshold),
        u64::from(params.freeboard as u32),
        u64::from(params.max_incision as u32),
        u64::from(params.bank_width as u32),
    ] {
        h ^= word;
        h = h.wrapping_mul(0x1000_0000_01B3);
    }
    ((h >> 32) ^ h) as u32
}

/// Suma de verificación determinista de 64 bits (4 carriles FNV-1a + mezcla SplitMix64).
fn checksum_fnv1a64_4lane(bytes: &[u8]) -> u64 {
    const P0: u64 = 0x1000_0000_01B3;
    const P1: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut s0 = 0xCBF2_9CE4_8422_2325u64;
    let mut s1 = 0x8422_2325_CBF2_9CE4u64;
    let mut s2 = 0xA5A5_5A5A_1234_5678u64;
    let mut s3 = 0x0F1E_2D3C_4B5A_6978u64;

    let mut chunks = bytes.chunks_exact(32);
    for chunk in &mut chunks {
        let w0 = u64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        let w1 = u64::from_le_bytes([
            chunk[8], chunk[9], chunk[10], chunk[11], chunk[12], chunk[13], chunk[14], chunk[15],
        ]);
        let w2 = u64::from_le_bytes([
            chunk[16], chunk[17], chunk[18], chunk[19], chunk[20], chunk[21], chunk[22], chunk[23],
        ]);
        let w3 = u64::from_le_bytes([
            chunk[24], chunk[25], chunk[26], chunk[27], chunk[28], chunk[29], chunk[30], chunk[31],
        ]);
        s0 = (s0 ^ w0).wrapping_mul(P0);
        s1 = (s1 ^ w1).wrapping_mul(P0);
        s2 = (s2 ^ w2).wrapping_mul(P0);
        s3 = (s3 ^ w3).wrapping_mul(P0);
    }

    let rem = chunks.remainder();
    let mut tail_words = rem.chunks_exact(8);
    for w in &mut tail_words {
        let v = u64::from_le_bytes([w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7]]);
        s0 = (s0 ^ v).wrapping_mul(P0);
    }
    for &b in tail_words.remainder() {
        s1 = (s1 ^ u64::from(b)).wrapping_mul(P0);
    }

    let mut h = s0 ^ s1.rotate_left(13) ^ s2.rotate_left(29) ^ s3.rotate_left(47);
    h ^= bytes.len() as u64;
    h = h.wrapping_mul(P1);
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^ (h >> 31)
}

#[inline]
fn read_u16_le(bytes: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([bytes[off], bytes[off + 1]])
}

#[inline]
fn read_u32_le(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

#[inline]
fn read_i32_le(bytes: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

#[inline]
fn read_u64_le(bytes: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
        bytes[off + 4],
        bytes[off + 5],
        bytes[off + 6],
        bytes[off + 7],
    ])
}

impl RiverCacheHeader {
    /// Decodifica y valida la cabecera fija (sin exigir aún el checksum final).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, RiverCacheError> {
        if bytes.len() < CACHE_HEADER_LEN {
            return Err(RiverCacheError::Truncated);
        }
        let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
        if magic != CACHE_MAGIC {
            return Err(RiverCacheError::BadMagic(magic));
        }
        let format_version = read_u16_le(bytes, 4);
        if format_version != CACHE_FORMAT_VERSION {
            return Err(RiverCacheError::UnsupportedFormat {
                found: format_version,
                expected: CACHE_FORMAT_VERSION,
            });
        }
        let network_id = bytes[6];
        let kind_code = bytes[7];
        let gen_version = read_u16_le(bytes, 8);
        let reserved = read_u16_le(bytes, 10);
        if reserved != 0 {
            return Err(RiverCacheError::Corrupt(
                "campo reservado no nulo en cabecera",
            ));
        }
        let Some(kind) = code_to_kind(kind_code) else {
            return Err(RiverCacheError::Corrupt("código de tipo de mundo inválido"));
        };
        let seed = read_u32_le(bytes, 12);
        let grid_cell = read_i32_le(bytes, 16);
        let grid_size = read_u32_le(bytes, 20) as usize;
        let threshold = read_u32_le(bytes, 24);
        let freeboard = read_i32_le(bytes, 28);
        let max_incision = read_i32_le(bytes, 32);
        let bank_width = read_i32_le(bytes, 36);
        let sea_level = read_i32_le(bytes, 40);
        let grid_hash = read_u64_le(bytes, 44);
        let net_hash = read_u64_le(bytes, 52);
        let payload_len = read_u64_le(bytes, 60);

        let params = NetworkParams {
            grid: GridParams {
                cell: grid_cell,
                size: grid_size,
            },
            threshold,
            freeboard,
            max_incision,
            bank_width,
        };

        Ok(Self {
            format_version,
            network_id,
            kind,
            gen_version,
            seed,
            params,
            sea_level,
            grid_hash,
            net_hash,
            payload_len,
        })
    }

    fn check_compatibility(&self) -> Result<(), RiverCacheError> {
        if self.network_id != NETWORK_ID.value() {
            return Err(RiverCacheError::IncompatibleNetworkId {
                found: self.network_id,
                expected: NETWORK_ID.value(),
            });
        }
        let expected_gen = expected_gen_version(self.kind);
        if self.gen_version != expected_gen {
            return Err(RiverCacheError::IncompatibleGenVersion {
                found: self.gen_version,
                expected: expected_gen,
            });
        }
        if self.params.freeboard < 0 || self.params.max_incision < 0 || self.params.bank_width < 0 {
            return Err(RiverCacheError::Corrupt("parámetros hidráulicos negativos"));
        }
        validate_params_checked(self.params.grid).map_err(RiverCacheError::Corrupt)?;
        Ok(())
    }

    fn check_expected(
        &self,
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
    ) -> Result<(), RiverCacheError> {
        if self.kind != kind {
            return Err(RiverCacheError::Mismatch("tipo de mundo distinto en caché"));
        }
        if self.seed != seed {
            return Err(RiverCacheError::Mismatch("semilla distinta en caché"));
        }
        if self.params != params {
            return Err(RiverCacheError::Mismatch(
                "parámetros de red distintos en caché",
            ));
        }
        Ok(())
    }
}

fn check_magic_and_version(bytes: &[u8]) -> Result<(), RiverCacheError> {
    if bytes.len() < CACHE_HEADER_LEN + CACHE_CHECKSUM_LEN {
        return Err(RiverCacheError::Truncated);
    }
    let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if magic != CACHE_MAGIC {
        return Err(RiverCacheError::BadMagic(magic));
    }
    let format_version = read_u16_le(bytes, 4);
    if format_version != CACHE_FORMAT_VERSION {
        return Err(RiverCacheError::UnsupportedFormat {
            found: format_version,
            expected: CACHE_FORMAT_VERSION,
        });
    }
    if read_u16_le(bytes, 10) != 0 {
        return Err(RiverCacheError::Corrupt(
            "campo reservado no nulo en cabecera",
        ));
    }
    Ok(())
}

fn spatial_index_wire_bytes(idx: &SpatialIndex) -> usize {
    let table_bytes = match &idx.cell_table {
        CellTable::Empty => 0,
        CellTable::SparseU16 {
            macro_dir,
            macro_cells,
            ..
        } => 12 + macro_dir.len() * 2 + macro_cells.len() * 2,
        CellTable::FlatU32(slots) => 4 + slots.len() * 4,
    };
    12 + table_bytes + idx.sub_offsets.len() * 4 + idx.sub_points.len() * 4
}

fn encode_spatial_index(idx: &SpatialIndex, out: &mut Vec<u8>) {
    let table_kind = match &idx.cell_table {
        CellTable::Empty => 0u8,
        CellTable::SparseU16 { .. } => 1u8,
        CellTable::FlatU32(_) => 2u8,
    };
    out.push(idx.sub_div as u8);
    out.push(u8::from(idx.packed_runs));
    out.push(table_kind);
    out.push(0);
    out.extend_from_slice(&(idx.sub_offsets.len() as u32).to_le_bytes());
    out.extend_from_slice(&(idx.sub_points.len() as u32).to_le_bytes());

    match &idx.cell_table {
        CellTable::Empty => {}
        CellTable::SparseU16 {
            macro_w,
            macro_dir,
            macro_cells,
        } => {
            out.extend_from_slice(&(*macro_w as u32).to_le_bytes());
            out.extend_from_slice(&(macro_dir.len() as u32).to_le_bytes());
            out.extend_from_slice(&(macro_cells.len() as u32).to_le_bytes());
            for &v in macro_dir {
                out.extend_from_slice(&v.to_le_bytes());
            }
            for &v in macro_cells {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        CellTable::FlatU32(slots) => {
            out.extend_from_slice(&(slots.len() as u32).to_le_bytes());
            for &v in slots {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }

    for &off in &idx.sub_offsets {
        out.extend_from_slice(&off.to_le_bytes());
    }
    for &pt in &idx.sub_points {
        out.extend_from_slice(&pt.to_le_bytes());
    }
}

fn decode_u32_vec(
    payload: &[u8],
    cursor: &mut usize,
    len: usize,
) -> Result<Vec<u32>, RiverCacheError> {
    let byte_len = len
        .checked_mul(4)
        .ok_or(RiverCacheError::Corrupt("desbordamiento en vector u32"))?;
    let end = cursor
        .checked_add(byte_len)
        .ok_or(RiverCacheError::Corrupt("desbordamiento de cursor"))?;
    if end > payload.len() {
        return Err(RiverCacheError::Truncated);
    }
    let out: Vec<u32> = payload[*cursor..end]
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    *cursor = end;
    Ok(out)
}

fn decode_u16_vec(
    payload: &[u8],
    cursor: &mut usize,
    len: usize,
) -> Result<Vec<u16>, RiverCacheError> {
    let byte_len = len
        .checked_mul(2)
        .ok_or(RiverCacheError::Corrupt("desbordamiento en vector u16"))?;
    let end = cursor
        .checked_add(byte_len)
        .ok_or(RiverCacheError::Corrupt("desbordamiento de cursor"))?;
    if end > payload.len() {
        return Err(RiverCacheError::Truncated);
    }
    let out: Vec<u16> = payload[*cursor..end]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    *cursor = end;
    Ok(out)
}

fn decode_spatial_index(
    payload: &[u8],
    cursor: &mut usize,
    grid_size: usize,
    points_len: usize,
) -> Result<SpatialIndex, RiverCacheError> {
    if payload.len().saturating_sub(*cursor) < 12 {
        return Err(RiverCacheError::Truncated);
    }
    let off = *cursor;
    let sub_div = usize::from(payload[off]);
    let packed_byte = payload[off + 1];
    let table_kind = payload[off + 2];
    let pad = payload[off + 3];
    let sub_offsets_len = read_u32_le(payload, off + 4) as usize;
    let sub_points_len = read_u32_le(payload, off + 8) as usize;
    *cursor += 12;

    if sub_div == 0 || sub_div > SPATIAL_SUB_DIV || packed_byte > 1 || pad != 0 {
        return Err(RiverCacheError::Corrupt(
            "cabecera de índice espacial inválida",
        ));
    }
    let packed_runs = packed_byte != 0;
    let sub_per_cell = sub_div * sub_div;

    let (cell_table, max_cell_slot) = match table_kind {
        0 => {
            if sub_offsets_len != 0 || sub_points_len != 0 {
                return Err(RiverCacheError::Corrupt(
                    "índice espacial vacío con subceldas",
                ));
            }
            return Ok(SpatialIndex::empty());
        }
        1 => {
            if payload.len().saturating_sub(*cursor) < 12 {
                return Err(RiverCacheError::Truncated);
            }
            let t_off = *cursor;
            let macro_w = read_u32_le(payload, t_off) as usize;
            let macro_dir_len = read_u32_le(payload, t_off + 4) as usize;
            let macro_cells_len = read_u32_le(payload, t_off + 8) as usize;
            *cursor += 12;

            let expected_mw = grid_size.div_ceil(MACRO_DIM);
            if macro_w != expected_mw
                || macro_dir_len != expected_mw.saturating_mul(expected_mw)
                || !macro_cells_len.is_multiple_of(MACRO_CELLS)
            {
                return Err(RiverCacheError::Corrupt(
                    "dimensiones inválidas en tabla dispersa",
                ));
            }
            let nonempty_macros = macro_cells_len / MACRO_CELLS;
            if nonempty_macros > u16::MAX as usize {
                return Err(RiverCacheError::Corrupt(
                    "demasiados macrobloques en tabla dispersa",
                ));
            }

            let macro_dir = decode_u16_vec(payload, cursor, macro_dir_len)?;
            for &m_slot in &macro_dir {
                if usize::from(m_slot) > nonempty_macros {
                    return Err(RiverCacheError::Corrupt(
                        "ranura de macrobloque fuera de rango",
                    ));
                }
            }
            let macro_cells = decode_u16_vec(payload, cursor, macro_cells_len)?;
            let max_slot = macro_cells.iter().copied().max().unwrap_or(0) as usize;
            (
                CellTable::SparseU16 {
                    macro_w,
                    macro_dir,
                    macro_cells,
                },
                max_slot,
            )
        }
        2 => {
            if payload.len().saturating_sub(*cursor) < 4 {
                return Err(RiverCacheError::Truncated);
            }
            let slots_len = read_u32_le(payload, *cursor) as usize;
            *cursor += 4;
            if slots_len != grid_size.saturating_mul(grid_size) {
                return Err(RiverCacheError::Corrupt("longitud inválida en tabla plana"));
            }
            let slots = decode_u32_vec(payload, cursor, slots_len)?;
            let max_slot = slots.iter().copied().max().unwrap_or(0) as usize;
            (CellTable::FlatU32(slots), max_slot)
        }
        _ => {
            return Err(RiverCacheError::Corrupt("tipo de tabla espacial inválido"));
        }
    };

    let expected_offsets_len = max_cell_slot
        .checked_mul(sub_per_cell)
        .and_then(|v| v.checked_add(1))
        .ok_or(RiverCacheError::Corrupt(
            "desbordamiento en sub_offsets de índice espacial",
        ))?;
    if max_cell_slot == 0 || sub_offsets_len != expected_offsets_len {
        return Err(RiverCacheError::Corrupt(
            "longitud de sub_offsets inconsistente",
        ));
    }

    let sub_offsets = decode_u32_vec(payload, cursor, sub_offsets_len)?;
    if sub_offsets.first().copied() != Some(0)
        || sub_offsets.last().copied() != Some(sub_points_len as u32)
        || sub_offsets.windows(2).any(|w| w[0] > w[1])
    {
        return Err(RiverCacheError::Corrupt(
            "sub_offsets inválidos o no monótonos",
        ));
    }

    let sub_points = decode_u32_vec(payload, cursor, sub_points_len)?;
    if packed_runs {
        for &entry in &sub_points {
            let start = (entry & RUN_START_MASK) as usize;
            let len = ((entry >> RUN_SHIFT) + 1) as usize;
            if start.checked_add(len).is_none_or(|end| end > points_len) {
                return Err(RiverCacheError::Corrupt(
                    "rango de puntos empaquetados fuera de límites",
                ));
            }
        }
    } else {
        for &pt_idx in &sub_points {
            if (pt_idx as usize) >= points_len {
                return Err(RiverCacheError::Corrupt(
                    "índice de punto fuera de límites en sub_points",
                ));
            }
        }
    }

    Ok(SpatialIndex {
        sub_div,
        packed_runs,
        cell_table,
        sub_offsets,
        sub_points,
    })
}

fn feature_wire_bytes(features: &RiverFeatures) -> usize {
    4 * (4
        + LAKE_WIRE_WORDS * features.lakes.len()
        + ISLAND_WIRE_WORDS * features.islands.len()
        + FORK_WIRE_WORDS * features.forks.len())
        + spatial_index_wire_bytes(&features.index)
}

fn encode_features(features: &RiverFeatures, out: &mut Vec<u8>) {
    let mut write = |words: &[u32]| {
        for &word in words {
            out.extend_from_slice(&word.to_le_bytes());
        }
    };
    write(&[
        features.lakes.len() as u32,
        features.islands.len() as u32,
        features.forks.len() as u32,
        u32::from(features.preserve_seabed),
    ]);
    for lake in &features.lakes {
        write(&[
            lake.x as u32,
            lake.z as u32,
            lake.radius as u32,
            lake.depth as u32,
            lake.water_y as u32,
            lake.river,
            lake.noise_seed,
            u32::from(lake.flow),
        ]);
    }
    for island in &features.islands {
        write(&[
            island.x as u32,
            island.z as u32,
            island.along as u32,
            island.across as u32,
            island.crest_y as u32,
            u32::from(island.flow),
        ]);
    }
    for fork in &features.forks {
        write(&[fork.split, fork.secondary, fork.rejoin.unwrap_or(u32::MAX)]);
    }
    encode_spatial_index(&features.index, out);
}

fn decode_features(
    payload: &[u8],
    cursor: &mut usize,
    grid: &HydroGrid,
    points: &[RiverPoint],
) -> Result<RiverFeatures, RiverCacheError> {
    if payload.len().saturating_sub(*cursor) < 16 {
        return Err(RiverCacheError::Truncated);
    }
    let count_lakes = read_u32_le(payload, *cursor) as usize;
    let count_islands = read_u32_le(payload, *cursor + 4) as usize;
    let count_forks = read_u32_le(payload, *cursor + 8) as usize;
    let seabed_flag = read_u32_le(payload, *cursor + 12);
    if seabed_flag > 1 {
        return Err(RiverCacheError::Corrupt("opción de lecho marino inválida"));
    }
    *cursor += 16;
    // Comprueba longitud antes de reservar memoria, incluso en plataformas de 32 bits.
    let words = [
        (count_lakes, LAKE_WIRE_WORDS),
        (count_islands, ISLAND_WIRE_WORDS),
        (count_forks, FORK_WIRE_WORDS),
    ]
    .into_iter()
    .try_fold(0usize, |sum, (count, width)| {
        count.checked_mul(width)?.checked_add(sum)
    })
    .ok_or(RiverCacheError::Corrupt("demasiados elementos fluviales"))?;
    if words > payload.len().saturating_sub(*cursor) / 4 {
        return Err(RiverCacheError::Truncated);
    }
    if count_lakes > points.len() || count_islands > points.len() || count_forks > points.len() {
        return Err(RiverCacheError::Corrupt("demasiados elementos fluviales"));
    }
    let mut read_words = |count: usize| {
        let start = *cursor;
        *cursor += count * 4;
        move |index: usize| read_u32_le(payload, start + index * 4)
    };
    let mut lakes = Vec::with_capacity(count_lakes);
    for _ in 0..count_lakes {
        let word = read_words(LAKE_WIRE_WORDS);
        let lake = RiverLake {
            x: word(0) as i32,
            z: word(1) as i32,
            radius: word(2) as i32,
            depth: word(3) as i32,
            water_y: word(4) as i32,
            river: word(5),
            noise_seed: word(6),
            flow: word(7) as u8,
        };
        if !(24..=75).contains(&lake.radius)
            || !(4..=12).contains(&lake.depth)
            || !(grid.sea_level().saturating_add(8)..=MAX_TERRAIN).contains(&lake.water_y)
            || word(7) >= 8
            || lake.river == 0
            || grid.cell_of(lake.x, lake.z).is_none()
        {
            return Err(RiverCacheError::Corrupt("lago fluvial inválido"));
        }
        lakes.push(lake);
    }
    let mut islands = Vec::with_capacity(count_islands);
    for _ in 0..count_islands {
        let word = read_words(ISLAND_WIRE_WORDS);
        let island = RiverIsland {
            x: word(0) as i32,
            z: word(1) as i32,
            along: word(2) as i32,
            across: word(3) as i32,
            crest_y: word(4) as i32,
            flow: word(5) as u8,
        };
        if !(1..=24).contains(&island.along)
            || !(1..=10).contains(&island.across)
            || !(grid.sea_level().saturating_add(1)..=MAX_TERRAIN).contains(&island.crest_y)
            || word(5) >= 8
            || grid.cell_of(island.x, island.z).is_none()
        {
            return Err(RiverCacheError::Corrupt("islote fluvial inválido"));
        }
        islands.push(island);
    }
    let mut forks = Vec::with_capacity(count_forks);
    for _ in 0..count_forks {
        let word = read_words(FORK_WIRE_WORDS);
        forks.push(RiverFork {
            split: word(0),
            secondary: word(1),
            rejoin: (word(2) != u32::MAX).then(|| word(2)),
        });
    }
    let index = decode_spatial_index(
        payload,
        cursor,
        grid.params().size,
        count_lakes + count_islands,
    )?;
    if index.sub_points.is_empty() != (count_lakes + count_islands == 0) {
        return Err(RiverCacheError::Corrupt(
            "índice de elementos fluviales incompleto",
        ));
    }
    Ok(RiverFeatures {
        preserve_seabed: seabed_flag != 0,
        lakes,
        islands,
        forks,
        index,
    })
}

fn validate_river_graph(
    grid: &HydroGrid,
    points: &[RiverPoint],
    forks: &[RiverFork],
) -> Result<(), RiverCacheError> {
    let sea = grid.sea_level();
    let mut incoming = vec![0usize; points.len()];
    let mut secondary = vec![None; points.len()];
    for point in points {
        if let Some(next) = point.downstream {
            let dest = &points[next as usize];
            if point.is_outlet || point.water < dest.water {
                return Err(RiverCacheError::Corrupt("enlace de río con cota inválida"));
            }
            incoming[next as usize] += 1;
        } else if !point.is_outlet
            || point.water != sea
            || !grid
                .cell_of(point.x, point.z)
                .is_some_and(|[x, z]| grid.is_sea(x, z))
        {
            return Err(RiverCacheError::Corrupt("desembocadura fuera del mar"));
        }
    }
    for fork in forks {
        let (split, arm) = (fork.split as usize, fork.secondary as usize);
        if split >= points.len()
            || arm >= points.len()
            || split == arm
            || points[split]
                .downstream
                .is_none_or(|next| next as usize == arm)
            || points[split].water < points[arm].water
            || points[split].river != points[arm].river
            || incoming[arm] != 0
            || secondary[split].is_some()
        {
            return Err(RiverCacheError::Corrupt("bifurcación de río inválida"));
        }
        secondary[split] = Some(arm);
        incoming[arm] += 1;

        let mut current = arm;
        loop {
            if Some(current as u32) == fork.rejoin {
                break;
            }
            match points[current].downstream {
                Some(next) if next as usize == current + 1 => current = next as usize,
                Some(next) if Some(next) == fork.rejoin => break,
                None if fork.rejoin.is_none() => break,
                _ => {
                    return Err(RiverCacheError::Corrupt(
                        "brazo de río sin reincorporación válida",
                    ))
                }
            }
        }
    }
    let mut queue = Vec::new();
    for (i, &degree) in incoming.iter().enumerate() {
        if degree == 0 {
            if points[i].water < sea.saturating_add(MIN_SOURCE_ELEV) {
                return Err(RiverCacheError::Corrupt(
                    "cabecera de río bajo la cota mínima",
                ));
            }
            queue.push(i);
        }
    }
    let mut next = 0;
    while next < queue.len() {
        let idx = queue[next];
        next += 1;
        let primary = points[idx].downstream.map(|id| id as usize);
        for to in [primary, secondary[idx]].into_iter().flatten() {
            incoming[to] -= 1;
            if incoming[to] == 0 {
                queue.push(to);
            }
        }
    }
    if queue.len() != points.len() {
        return Err(RiverCacheError::Corrupt("ciclo en la red de ríos"));
    }
    Ok(())
}

impl RiverNetwork {
    /// Inspecciona y valida únicamente la cabecera de un bloque `.vxrn` sin decodificar la carga útil.
    pub fn inspect_cache_header(bytes: &[u8]) -> Result<RiverCacheHeader, RiverCacheError> {
        let header = RiverCacheHeader::from_bytes(bytes)?;
        header.check_compatibility()?;
        Ok(header)
    }

    /// Serializa la red completa (rejilla [`HydroGrid`], estadísticas, puntos vivos, índices
    /// espaciales y cabecera versionada con checksum) a un búfer binario determinista.
    pub fn to_bytes(&self) -> Vec<u8> {
        let grid = self.grid();
        let params = self.params();
        let stats = self.stats();
        let points = self.live_points();
        let features = self.features_raw();
        let cells = grid.heights_raw().len();
        let grid_bytes = cells * (2 + 2 + 1 + 4);
        let points_bytes = 4 + points.len() * POINT_WIRE_BYTES;
        let river_idx_bytes = spatial_index_wire_bytes(self.river_index_raw());
        let bank_idx_bytes = spatial_index_wire_bytes(self.bank_index_raw());
        let payload_len = grid_bytes
            + STATS_WIRE_BYTES
            + points_bytes
            + river_idx_bytes
            + bank_idx_bytes
            + feature_wire_bytes(features);
        let total_len = CACHE_HEADER_LEN + payload_len + CACHE_CHECKSUM_LEN;

        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(&CACHE_MAGIC);
        out.extend_from_slice(&CACHE_FORMAT_VERSION.to_le_bytes());
        out.push(NETWORK_ID.value());
        out.push(kind_to_code(self.world_kind()));
        out.extend_from_slice(&expected_gen_version(self.world_kind()).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&self.seed().to_le_bytes());
        out.extend_from_slice(&params.grid.cell.to_le_bytes());
        out.extend_from_slice(&(params.grid.size as u32).to_le_bytes());
        out.extend_from_slice(&params.threshold.to_le_bytes());
        out.extend_from_slice(&params.freeboard.to_le_bytes());
        out.extend_from_slice(&params.max_incision.to_le_bytes());
        out.extend_from_slice(&params.bank_width.to_le_bytes());
        out.extend_from_slice(&grid.sea_level().to_le_bytes());
        out.extend_from_slice(&grid.hash().to_le_bytes());
        out.extend_from_slice(&self.hash().to_le_bytes());
        out.extend_from_slice(&(payload_len as u64).to_le_bytes());

        for &h in grid.heights_raw() {
            out.extend_from_slice(&h.to_le_bytes());
        }
        for &f in grid.filled_raw() {
            out.extend_from_slice(&f.to_le_bytes());
        }
        out.extend_from_slice(grid.direction_raw());
        for &acc in grid.accumulation_raw() {
            out.extend_from_slice(&acc.to_le_bytes());
        }

        out.extend_from_slice(&(stats.total_rivers as u64).to_le_bytes());
        out.extend_from_slice(&(stats.live_rivers as u64).to_le_bytes());
        out.extend_from_slice(&(stats.rivers_to_outlet as u64).to_le_bytes());
        out.extend_from_slice(&(stats.outlets_reached as u64).to_le_bytes());
        out.extend_from_slice(&(stats.traced_points as u64).to_le_bytes());
        out.extend_from_slice(&(stats.live_points as u64).to_le_bytes());
        out.extend_from_slice(&stats.traced_length.to_le_bytes());
        out.extend_from_slice(&stats.live_length.to_le_bytes());
        out.extend_from_slice(&(stats.incision_cuts as u64).to_le_bytes());
        out.extend_from_slice(&stats.max_half_width.to_le_bytes());

        out.extend_from_slice(&(points.len() as u32).to_le_bytes());
        for pt in points {
            out.extend_from_slice(&pt.x_fp.to_le_bytes());
            out.extend_from_slice(&pt.z_fp.to_le_bytes());
            out.extend_from_slice(&pt.half_width.to_le_bytes());
            out.extend_from_slice(&pt.water.to_le_bytes());
            out.extend_from_slice(&pt.depth.to_le_bytes());
            out.extend_from_slice(&pt.river.to_le_bytes());
            out.extend_from_slice(&pt.downstream.unwrap_or(u32::MAX).to_le_bytes());
            out.push(pt.flow);
            out.push(u8::from(pt.is_outlet));
        }
        encode_spatial_index(self.river_index_raw(), &mut out);
        encode_spatial_index(self.bank_index_raw(), &mut out);
        encode_features(features, &mut out);

        let checksum = checksum_fnv1a64_4lane(&out);
        out.extend_from_slice(&checksum.to_le_bytes());
        out
    }

    /// Reconstruye y valida una [`RiverNetwork`] desde bytes generados por [`RiverNetwork::to_bytes`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, RiverCacheError> {
        Self::from_bytes_inner(bytes, None)
    }

    /// Como [`RiverNetwork::from_bytes`], verificando además que `kind`, `seed` y `params` coincidan.
    pub fn from_bytes_for(
        bytes: &[u8],
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
    ) -> Result<Self, RiverCacheError> {
        Self::from_bytes_inner(bytes, Some((kind, seed, params)))
    }

    fn from_bytes_inner(
        bytes: &[u8],
        expected: Option<(WorldKind, u32, NetworkParams)>,
    ) -> Result<Self, RiverCacheError> {
        check_magic_and_version(bytes)?;

        let payload_len = read_u64_le(bytes, 60);
        let actual_payload = (bytes.len() - CACHE_HEADER_LEN - CACHE_CHECKSUM_LEN) as u64;
        if actual_payload < payload_len {
            return Err(RiverCacheError::Truncated);
        }
        if actual_payload > payload_len {
            return Err(RiverCacheError::Corrupt(
                "longitud de carga útil no coincide con el tamaño del búfer",
            ));
        }

        let body_end = bytes.len() - CACHE_CHECKSUM_LEN;
        let expected_sum = read_u64_le(bytes, body_end);
        let actual_sum = checksum_fnv1a64_4lane(&bytes[..body_end]);
        if actual_sum != expected_sum {
            return Err(RiverCacheError::ChecksumMismatch {
                expected: expected_sum,
                actual: actual_sum,
            });
        }

        let header = RiverCacheHeader::from_bytes(&bytes[..CACHE_HEADER_LEN])?;
        header.check_compatibility()?;
        if let Some((kind, seed, params)) = expected {
            header.check_expected(kind, seed, params)?;
        }

        let (total_cells, _) =
            validate_params_checked(header.params.grid).map_err(RiverCacheError::Corrupt)?;
        let grid_bytes = total_cells.checked_mul(9).ok_or(RiverCacheError::Corrupt(
            "desbordamiento en tamaño de rejilla",
        ))?;
        let min_payload =
            grid_bytes
                .checked_add(STATS_WIRE_BYTES + 4)
                .ok_or(RiverCacheError::Corrupt(
                    "desbordamiento en cabecera interna",
                ))?;
        let payload = &bytes[CACHE_HEADER_LEN..body_end];
        if payload.len() < min_payload {
            return Err(RiverCacheError::Truncated);
        }

        let mut cursor = 0usize;
        let heights: Vec<i16> = payload[cursor..cursor + total_cells * 2]
            .chunks_exact(2)
            .map(|chunk| i16::from_le_bytes([chunk[0], chunk[1]]))
            .collect();
        cursor += total_cells * 2;

        let filled: Vec<i16> = payload[cursor..cursor + total_cells * 2]
            .chunks_exact(2)
            .map(|chunk| i16::from_le_bytes([chunk[0], chunk[1]]))
            .collect();
        cursor += total_cells * 2;

        let direction = payload[cursor..cursor + total_cells].to_vec();
        cursor += total_cells;

        let accumulation: Vec<u32> = payload[cursor..cursor + total_cells * 4]
            .chunks_exact(4)
            .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect();
        cursor += total_cells * 4;

        let grid = HydroGrid::from_raw_parts(
            header.params.grid,
            header.sea_level,
            heights,
            filled,
            direction,
            accumulation,
        )
        .map_err(RiverCacheError::Corrupt)?;

        let actual_grid_hash = grid.hash();
        if actual_grid_hash != header.grid_hash {
            return Err(RiverCacheError::HashMismatch {
                field: "grid_hash",
                expected: header.grid_hash,
                actual: actual_grid_hash,
            });
        }

        let read_usize = |off: usize| -> Result<usize, RiverCacheError> {
            usize::try_from(read_u64_le(payload, off))
                .map_err(|_| RiverCacheError::Corrupt("contador excede usize en caché"))
        };
        let total_rivers = read_usize(cursor)?;
        let live_rivers = read_usize(cursor + 8)?;
        let rivers_to_outlet = read_usize(cursor + 16)?;
        let outlets_reached = read_usize(cursor + 24)?;
        let traced_points = read_usize(cursor + 32)?;
        let live_points = read_usize(cursor + 40)?;
        let traced_length = read_u64_le(payload, cursor + 48);
        let live_length = read_u64_le(payload, cursor + 56);
        let incision_cuts = read_usize(cursor + 64)?;
        let max_half_width = read_i32_le(payload, cursor + 72);
        cursor += STATS_WIRE_BYTES;

        let points_len = read_u32_le(payload, cursor) as usize;
        cursor += 4;
        if points_len != live_points || live_rivers > total_rivers || rivers_to_outlet > live_rivers
        {
            return Err(RiverCacheError::Corrupt(
                "estadísticas incoherentes en caché",
            ));
        }

        let expected_points_bytes =
            points_len
                .checked_mul(POINT_WIRE_BYTES)
                .ok_or(RiverCacheError::Corrupt(
                    "desbordamiento en tabla de puntos",
                ))?;
        let remaining = payload.len() - cursor;
        if remaining < expected_points_bytes {
            return Err(RiverCacheError::Truncated);
        }

        let origin = grid.origin();
        let span = i64::from(header.params.grid.cell) * header.params.grid.size as i64;
        let min_fp = (i64::from(origin[0]) - 32) * i64::from(FP_SCALE);
        let max_fp = (i64::from(origin[0]) + span + 32) * i64::from(FP_SCALE);
        let mut points = Vec::with_capacity(points_len);
        for idx in 0..points_len {
            let off = cursor + idx * POINT_WIRE_BYTES;
            let x_fp = read_i32_le(payload, off);
            let z_fp = read_i32_le(payload, off + 4);
            let half_width = read_i32_le(payload, off + 8);
            let water = read_i32_le(payload, off + 12);
            let depth = read_i32_le(payload, off + 16);
            let river = read_u32_le(payload, off + 20);
            let down_raw = read_u32_le(payload, off + 24);
            let flow = payload[off + 28];
            let flags = payload[off + 29];

            if !(2..=MAX_HALF_WIDTH).contains(&half_width)
                || !(1..=12).contains(&depth)
                || i16::try_from(water).is_err()
                || water < header.sea_level
                || flow >= 8
                || (flags & !1) != 0
                || river == 0
                || river as usize > total_rivers
                || ![x_fp, z_fp].into_iter().all(|fp| {
                    (min_fp..=max_fp).contains(&i64::from(fp)) && fp <= i32::MAX - FP_SCALE
                })
            {
                return Err(RiverCacheError::Corrupt("punto de río inválido en caché"));
            }
            let downstream = if down_raw == u32::MAX {
                None
            } else {
                let d = down_raw as usize;
                if d >= points_len || d == idx {
                    return Err(RiverCacheError::Corrupt("enlace downstream fuera de rango"));
                }
                Some(down_raw)
            };

            points.push(RiverPoint {
                x_fp,
                z_fp,
                x: round_fp(x_fp),
                z: round_fp(z_fp),
                half_width,
                water,
                depth,
                flow,
                river,
                is_outlet: (flags & 1) != 0,
                downstream,
            });
        }
        cursor += expected_points_bytes;

        let grid_size = header.params.grid.size;
        let river_index = decode_spatial_index(payload, &mut cursor, grid_size, points.len())?;
        let bank_index = decode_spatial_index(payload, &mut cursor, grid_size, points.len())?;
        let features = decode_features(payload, &mut cursor, &grid, &points)?;
        if cursor != payload.len() {
            return Err(RiverCacheError::Corrupt(
                "bytes sobrantes tras los índices espaciales de caché",
            ));
        }
        let actual_net_hash = compute_network_hash(
            actual_grid_hash,
            header.params,
            &points,
            &features,
            &river_index,
            &bank_index,
        );
        if actual_net_hash != header.net_hash {
            return Err(RiverCacheError::HashMismatch {
                field: "net_hash",
                expected: header.net_hash,
                actual: actual_net_hash,
            });
        }
        if features.preserve_seabed
            && points
                .iter()
                .any(|p| !(MIN_TERRAIN..=MAX_TERRAIN).contains(&p.water))
        {
            return Err(RiverCacheError::Corrupt("cota fuera del mundo de producto"));
        }
        if outlets_reached != points.iter().filter(|p| p.is_outlet).count()
            || max_half_width != points.iter().map(|p| p.half_width).max().unwrap_or(0)
            || live_length > traced_length
            || live_rivers != rivers_to_outlet
        {
            return Err(RiverCacheError::Corrupt(
                "estadísticas incoherentes en caché",
            ));
        }
        validate_river_graph(&grid, &points, &features.forks)?;

        let stats = NetworkStats {
            total_rivers,
            live_rivers,
            rivers_to_outlet,
            outlets_reached,
            traced_points,
            live_points,
            traced_length,
            live_length,
            incision_cuts,
            max_half_width,
            byte_size: 0,
        };

        Ok(Self::from_decoded_parts(
            grid,
            header.kind,
            header.seed,
            header.params,
            points,
            features,
            stats,
            actual_net_hash,
            river_index,
            bank_index,
        ))
    }

    /// Ruta determinista y portable en minúsculas para guardar la caché de una red concreta.
    pub fn cache_file_path(
        cache_dir: &Path,
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
    ) -> PathBuf {
        let name = format!(
            "rivers-v{}-g{}-n{}-{}-s{:08x}-p{:08x}.vxrn",
            CACHE_FORMAT_VERSION,
            expected_gen_version(kind),
            NETWORK_ID.value(),
            kind_slug(kind),
            seed,
            params_fingerprint(params),
        );
        cache_dir.join(name)
    }

    /// Escribe la red serializada de forma atómica en `path` (temporal + `sync_all` + `rename`).
    pub fn save_cache_file(&self, path: &Path) -> Result<(), RiverCacheError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|source| RiverCacheError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let bytes = self.to_bytes();
        atomic_write_cache(path, &bytes)
    }

    /// Lee y valida un archivo de caché `.vxrn` desde disco.
    pub fn load_cache_file(path: &Path) -> Result<Self, RiverCacheError> {
        let bytes = fs::read(path).map_err(|source| RiverCacheError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_bytes(&bytes)
    }

    /// Lee la cabecera de `path` primero para rechazar desajustes/versiones viejas antes de cargar
    /// toda la carga útil en memoria, y reconstruye la red si coincide con `(kind, seed, params)`.
    pub fn load_cache_file_for(
        path: &Path,
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
    ) -> Result<Self, RiverCacheError> {
        let mut file = File::open(path).map_err(|source| RiverCacheError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let mut hdr_buf = [0u8; CACHE_HEADER_LEN];
        match file.read_exact(&mut hdr_buf) {
            Ok(()) => {}
            Err(source) if source.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(RiverCacheError::Truncated);
            }
            Err(source) => {
                return Err(RiverCacheError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        }
        let header = RiverCacheHeader::from_bytes(&hdr_buf)?;
        header.check_compatibility()?;
        header.check_expected(kind, seed, params)?;

        let expected_total_u64 = (CACHE_HEADER_LEN as u64)
            .checked_add(header.payload_len)
            .and_then(|v| v.checked_add(CACHE_CHECKSUM_LEN as u64))
            .ok_or(RiverCacheError::Corrupt("tamaño de archivo desbordado"))?;
        let file_len = file
            .metadata()
            .map_err(|source| RiverCacheError::Io {
                path: path.to_path_buf(),
                source,
            })?
            .len();
        if file_len < expected_total_u64 {
            return Err(RiverCacheError::Truncated);
        }
        if file_len != expected_total_u64 {
            return Err(RiverCacheError::Corrupt(
                "el tamaño en disco no coincide con la cabecera de caché",
            ));
        }

        let expected_total = usize::try_from(expected_total_u64)
            .map_err(|_| RiverCacheError::Corrupt("archivo de caché demasiado grande"))?;
        let mut all = Vec::with_capacity(expected_total);
        all.extend_from_slice(&hdr_buf);
        all.resize(expected_total, 0);
        match file.read_exact(&mut all[CACHE_HEADER_LEN..]) {
            Ok(()) => {}
            Err(source) if source.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(RiverCacheError::Truncated);
            }
            Err(source) => {
                return Err(RiverCacheError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        }
        Self::from_bytes_for(&all, kind, seed, params)
    }

    /// Hornea una red completa informando el progreso por etapas.
    pub fn bake_with_progress<F>(
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
        on_progress: F,
    ) -> Self
    where
        F: FnMut(BakeProgress),
    {
        Self::bake_with_threads_progress(kind, seed, params, default_bake_threads(), on_progress)
    }

    /// Igual que [`RiverNetwork::bake_with_progress`], fijando explícitamente el número de hilos.
    pub fn bake_with_threads_progress<F>(
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
        threads: usize,
        on_progress: F,
    ) -> Self
    where
        F: FnMut(BakeProgress),
    {
        let mut tracker = ProgressTracker::new(None, on_progress, false);
        let net = match Self::bake_with_threads_observed(kind, seed, params, threads, &mut tracker)
        {
            Ok(net) => net,
            // Imposible por construcción: `ProgressTracker` con `cancel: None` nunca cancela.
            Err(BakeCancelled) => unreachable!("sin bandera de cancelación"),
        };
        tracker.report(BakeStage::Done, 1, 1);
        net
    }

    /// Hornea una red con progreso por etapas y cancelación cooperativa mediante `cancel`.
    pub fn bake_cancellable<F>(
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
        threads: usize,
        cancel: &AtomicBool,
        on_progress: F,
    ) -> Result<Self, BakeCancelled>
    where
        F: FnMut(BakeProgress),
    {
        let mut tracker = ProgressTracker::new(Some(cancel), on_progress, false);
        let net = Self::bake_with_threads_observed(kind, seed, params, threads, &mut tracker)?;
        tracker.report(BakeStage::Done, 1, 1);
        Ok(net)
    }

    /// Intenta cargar la red desde `cache_dir`; si falta, es incompatible o está corrupta, la
    /// hornea en fresco e intenta guardarla en caché de forma atómica.
    pub fn load_or_bake_cached<F>(
        cache_dir: &Path,
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
        on_progress: F,
    ) -> CacheBakeOutcome
    where
        F: FnMut(BakeProgress),
    {
        let cancel = AtomicBool::new(false);
        match Self::load_or_bake_cached_cancellable(
            cache_dir,
            kind,
            seed,
            params,
            default_bake_threads(),
            &cancel,
            on_progress,
        ) {
            Ok(outcome) => outcome,
            // Imposible por construcción: la bandera local `cancel` nunca se activa.
            Err(BakeCancelled) => unreachable!("cancelación local desactivada"),
        }
    }

    /// Igual que [`RiverNetwork::load_or_bake_cached`], con hilos explícitos y cancelación cooperativa.
    pub fn load_or_bake_cached_cancellable<F>(
        cache_dir: &Path,
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
        threads: usize,
        cancel: &AtomicBool,
        on_progress: F,
    ) -> Result<CacheBakeOutcome, BakeCancelled>
    where
        F: FnMut(BakeProgress),
    {
        let mut tracker = ProgressTracker::new(Some(cancel), on_progress, true);
        if tracker.is_cancelled() {
            return Err(BakeCancelled);
        }
        tracker.report(BakeStage::CacheLookup, 0, 1);
        let path = Self::cache_file_path(cache_dir, kind, seed, params);
        if let Ok(network) = Self::load_cache_file_for(&path, kind, seed, params) {
            tracker.report(BakeStage::CacheLookup, 1, 1);
            tracker.report(BakeStage::Done, 1, 1);
            return Ok(CacheBakeOutcome {
                network,
                source: CacheSource::CacheHit,
                cache_path: Some(path),
            });
        }
        tracker.report(BakeStage::CacheLookup, 1, 1);

        let network = Self::bake_with_threads_observed(kind, seed, params, threads, &mut tracker)?;
        if tracker.is_cancelled() {
            return Err(BakeCancelled);
        }
        tracker.report(BakeStage::CacheWrite, 0, 1);
        let cache_saved = network.save_cache_file(&path).is_ok();
        tracker.report(BakeStage::CacheWrite, 1, 1);
        tracker.report(BakeStage::Done, 1, 1);

        Ok(CacheBakeOutcome {
            network,
            source: CacheSource::BakedFresh { cache_saved },
            cache_path: Some(path),
        })
    }

    /// Lanza el horneado en un hilo de fondo sin bloquear el hilo actual.
    pub fn bake_async(kind: WorldKind, seed: u32, params: NetworkParams) -> RiverBakeHandle {
        Self::load_or_bake_async(None, kind, seed, params)
    }

    /// Lanza el horneado en segundo plano invocando `on_progress` desde el hilo trabajador.
    pub fn bake_async_with_callback<F>(
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
        on_progress: F,
    ) -> RiverBakeHandle
    where
        F: FnMut(BakeProgress) + Send + 'static,
    {
        Self::load_or_bake_async_with_callback(None, kind, seed, params, on_progress)
    }

    /// Lanza carga desde `cache_dir` (si `Some`) o horneado en segundo plano sin callback externo.
    pub fn load_or_bake_async(
        cache_dir: Option<PathBuf>,
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
    ) -> RiverBakeHandle {
        Self::load_or_bake_async_with_callback(cache_dir, kind, seed, params, |_| {})
    }

    /// Lanza carga desde `cache_dir` (si `Some`) o horneado en segundo plano, actualizando el
    /// progreso consultable mediante [`RiverBakeHandle::progress`] e invocando `on_progress`.
    pub fn load_or_bake_async_with_callback<F>(
        cache_dir: Option<PathBuf>,
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
        mut on_progress: F,
    ) -> RiverBakeHandle
    where
        F: FnMut(BakeProgress) + Send + 'static,
    {
        let cancel = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let initial_stage = if cache_dir.is_some() {
            BakeStage::CacheLookup
        } else {
            BakeStage::DemSample
        };
        let progress = Arc::new(Mutex::new(BakeProgress {
            stage: initial_stage,
            permille: 0,
            stage_done: 0,
            stage_total: 1,
        }));

        let cancel_bg = Arc::clone(&cancel);
        let finished_bg = Arc::clone(&finished);
        let progress_bg = Arc::clone(&progress);
        let threads = default_bake_threads();

        let join = std::thread::spawn(move || {
            let report = |p: BakeProgress| {
                *progress_bg.lock().unwrap_or_else(|e| e.into_inner()) = p;
                on_progress(p);
            };
            let result = match cache_dir {
                Some(dir) => Self::load_or_bake_cached_cancellable(
                    &dir, kind, seed, params, threads, &cancel_bg, report,
                ),
                None => Self::bake_cancellable(kind, seed, params, threads, &cancel_bg, report)
                    .map(|network| CacheBakeOutcome {
                        network,
                        source: CacheSource::BakedFresh { cache_saved: false },
                        cache_path: None,
                    }),
            };
            finished_bg.store(true, Ordering::Release);
            result
        });

        RiverBakeHandle {
            cancel,
            finished,
            progress,
            join: Some(join),
        }
    }
}

fn atomic_write_cache(path: &Path, bytes: &[u8]) -> Result<(), RiverCacheError> {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(format!(".tmp.{}.{seq}", std::process::id()));
    let tmp = PathBuf::from(tmp_os);

    let write_res = (|| -> io::Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(RiverCacheError::Io { path: tmp, source });
    }

    if let Err(source) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(RiverCacheError::Io {
            path: path.to_path_buf(),
            source,
        });
    }

    #[cfg(unix)]
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        match File::open(parent).and_then(|dir| dir.sync_all()) {
            Ok(()) => {}
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
                ) => {}
            Err(source) => {
                return Err(RiverCacheError::Io {
                    path: parent.to_path_buf(),
                    source,
                });
            }
        }
    }

    Ok(())
}
