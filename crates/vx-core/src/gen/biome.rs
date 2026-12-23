//! Catálogo de biomas y clima **entero** (F13-P6a).
//!
//! Un bioma es una **función pura** de `(kind, seed, x, y, z)` sin estado y sin coordinación
//! entre workers (spec §8.1/§8.2). La decisión **no usa `f32`**: el clima son dos campos de
//! ruido de valor con aritmética entera (`u16` en 0..65535), los umbrales están **cuantizados**
//! a 1/8192 y después se elige el bioma por **prototipo más cercano** en el plano
//! (temperatura, humedad) con desempate por orden del catálogo.
//!
//! Por qué el clima es entero: la spec §8.2 y el diagnóstico B14 piden que dos plataformas
//! decidan **el mismo bioma**. Un fBm en `f32` puede diferir en el último bit y cambiar un
//! umbral; con `u16` y umbrales múltiplos de 8 el resultado es idéntico en cualquier
//! plataforma que cumpla IEEE-754 para el hash (que es entero puro). El `f32` se queda donde ya
//! estaba: en la **forma** del relieve (Paisaje), cuya igualdad bit a bit entre plataformas no
//! está acreditada.
//!
//! ## Bordes
//!
//! Un clima "de libro" daría fronteras rectas. Aquí la temperatura y la humedad se desplazan
//! antes de clasificar con:
//!
//! 1. un **ruido de borde** de 64 bloques de longitud de onda (±1/8 del rango) que deforma la
//!    frontera — ya no es una recta ni una cuadrícula;
//! 2. un **jitter por columna** de ±1/128 cuantizado a 8, que entrelaza los dos biomas en la
//!    franja de transición (dithering determinista, sin estado).
//!
//! La franja resultante mide 10-30 bloques, así que un bioma "entra" en el otro.

use super::{hash2, vertical, WorldKind};

/// Nivel del mar del mundo vertical (384), compartido con `gen::vertical`.
pub const SEA_LEVEL: i32 = vertical::SEA_LEVEL;
/// Por encima de esta altura solo hay biomas de superficie (banda de cuevas por debajo).
pub const CAVE_TOP: i32 = 320;
/// Por debajo de esta altura empiezan las cavernas profundas.
pub const DEEP_TOP: i32 = 64;
/// Altura a la que empieza la alta montaña (roca y nieve).
pub const ALPINE_MIN: i32 = 540;
/// Línea de nieve de la alta montaña (y de las copas altas de taiga).
pub const SNOW_LINE: i32 = 640;

/// Biomas del mundo vertical. Los ids 0–13 pertenecen al catálogo original de F13.
///
/// El orden es estable y forma parte del contrato de hash: `as u8` es el valor que se
/// congela. Añadir un bioma al final es compatible con los goldens existentes; reordenar no.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum BiomeId {
    /// Pradera templada con colinas suaves y flores.
    Meadow = 0,
    /// Bosque caducifolio denso (roble y abedul).
    DeciduousForest = 1,
    /// Taiga de coníferas con nieve ligera.
    Taiga = 2,
    /// Tundra: permafrost, nieve y casi sin vegetación.
    Tundra = 3,
    /// Alta montaña rocosa con picos y nieve en altura.
    Alpine = 4,
    /// Desierto de dunas con cactus.
    Desert = 5,
    /// Badlands: mesas escalonadas con estratos de color.
    Badlands = 6,
    /// Sabana: hierba seca y acacias de copa plana.
    Savanna = 7,
    /// Selva: árboles muy altos, lianas y copa densa.
    Jungle = 8,
    /// Pantano: agua somera, juncos y árboles inclinados.
    Swamp = 9,
    /// Costa y playa.
    Coast = 10,
    /// Océano con fondo de arena y grava.
    Ocean = 11,
    /// Cueva caliza con estalactitas.
    CaveLimestone = 12,
    /// Caverna profunda con cristales.
    DeepCavern = 13,
}

impl BiomeId {
    /// Catálogo original de F13, en orden de id.
    pub const ALL: [BiomeId; 14] = [
        BiomeId::Meadow,
        BiomeId::DeciduousForest,
        BiomeId::Taiga,
        BiomeId::Tundra,
        BiomeId::Alpine,
        BiomeId::Desert,
        BiomeId::Badlands,
        BiomeId::Savanna,
        BiomeId::Jungle,
        BiomeId::Swamp,
        BiomeId::Coast,
        BiomeId::Ocean,
        BiomeId::CaveLimestone,
        BiomeId::DeepCavern,
    ];

    /// Número de biomas del catálogo original.
    pub const COUNT: usize = BiomeId::ALL.len();

    /// Id estable del catálogo original.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Bioma de un id, si existe.
    #[inline]
    pub fn from_u8(value: u8) -> Option<BiomeId> {
        Self::ALL.get(usize::from(value)).copied()
    }

    /// Nombre legible (para logs, documentación y mensajes de test).
    #[inline]
    pub const fn name(self) -> &'static str {
        match self {
            BiomeId::Meadow => "pradera",
            BiomeId::DeciduousForest => "bosque caducifolio",
            BiomeId::Taiga => "taiga",
            BiomeId::Tundra => "tundra",
            BiomeId::Alpine => "alta montana",
            BiomeId::Desert => "desierto",
            BiomeId::Badlands => "badlands",
            BiomeId::Savanna => "sabana",
            BiomeId::Jungle => "selva",
            BiomeId::Swamp => "pantano",
            BiomeId::Coast => "costa",
            BiomeId::Ocean => "oceano",
            BiomeId::CaveLimestone => "cueva caliza",
            BiomeId::DeepCavern => "caverna profunda",
        }
    }

    /// ¿Es un bioma de superficie (clima) y no subterráneo?
    #[inline]
    pub const fn is_surface(self) -> bool {
        !self.is_underground()
    }

    /// ¿Es uno de los dos biomas subterráneos?
    #[inline]
    pub const fn is_underground(self) -> bool {
        matches!(self, BiomeId::CaveLimestone | BiomeId::DeepCavern)
    }
}

impl core::fmt::Display for BiomeId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.name())
    }
}

/// Biomas de superficie adicionales del mundo vertical con Paisaje.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum ScenicBiome {
    /// Costa de terrazas atravesadas por arcos marinos.
    ArchCoast = 14,
    /// Mesetas escalonadas, cañones y lagos altos.
    TerracedPlateaus = 15,
    /// Valles rocosos con agujas estriadas.
    SpireFields = 16,
    /// Aguas someras y farallones de roca.
    SeaStackCoast = 17,
    /// Cuencas lacustres con orillas bajas.
    LakeBasins = 18,
    /// Valles sobrevolados por pilares de roca suspendidos.
    FloatingPillars = 19,
}

impl ScenicBiome {
    /// Biomas nuevos, en orden de id.
    pub const ALL: [Self; 6] = [
        Self::ArchCoast,
        Self::TerracedPlateaus,
        Self::SpireFields,
        Self::SeaStackCoast,
        Self::LakeBasins,
        Self::FloatingPillars,
    ];

    /// Nombre del bioma para diagnósticos y herramientas de contenido.
    pub const fn name(self) -> &'static str {
        match self {
            Self::ArchCoast => "costa de arcos",
            Self::TerracedPlateaus => "mesetas escalonadas",
            Self::SpireFields => "campos de agujas",
            Self::SeaStackCoast => "costa de farallones",
            Self::LakeBasins => "región de cuencas",
            Self::FloatingPillars => "pilares flotantes",
        }
    }
}

/// El bioma efectivo de la columna puede provenir de F13 o del catálogo de Paisaje.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorldBiome {
    /// Bioma del catálogo de F13.
    Classic(BiomeId),
    /// Bioma de superficie de Paisaje.
    Scenic(ScenicBiome),
}

impl WorldBiome {
    /// Catálogo completo del modo de generación, en orden de id.
    pub fn catalog(kind: WorldKind) -> impl Iterator<Item = Self> {
        let extra = if kind == WorldKind::VerticalScenic {
            ScenicBiome::ALL.as_slice()
        } else {
            &[]
        };
        BiomeId::ALL
            .into_iter()
            .map(Self::Classic)
            .chain(extra.iter().copied().map(Self::Scenic))
    }

    /// Nombre del bioma para mostrar al jugador.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Classic(BiomeId::Alpine) => "alta montaña",
            Self::Classic(BiomeId::Ocean) => "océano",
            Self::Classic(biome) => biome.name(),
            Self::Scenic(biome) => biome.name(),
        }
    }
}

/// Bioma efectivo en la posición, incluidos los de Paisaje cuando el mundo los admite.
pub fn world_biome_at(kind: WorldKind, seed: u32, x: i32, y: i32, z: i32) -> WorldBiome {
    if kind == WorldKind::VerticalScenic && y >= CAVE_TOP {
        if let Some(region) = super::biomes::scenic_surface_biome(x, z, seed) {
            return WorldBiome::Scenic(region);
        }
    }
    WorldBiome::Classic(biome_at(kind, seed, x, y, z))
}

/// Bioma de superficie que asigna el generador a una columna en un mundo de biomas.
pub fn surface_biome_at(kind: WorldKind, seed: u32, [x, z]: [i32; 2]) -> Option<WorldBiome> {
    matches!(kind, WorldKind::VerticalBiomes | WorldKind::VerticalScenic)
        .then(|| super::biomes::column_biome(kind, seed, x, z))
}

/// Busca la muestra más cercana de un bioma de superficie dentro del radio horizontal.
/// Muestrea cada 8 bloques en torno a `origin` y desempata por coordenadas `[x, z]`.
pub fn find_biome(
    kind: WorldKind,
    seed: u32,
    target: WorldBiome,
    origin: [i32; 2],
    max_radius: i32,
) -> Option<[i32; 2]> {
    const STEP: i32 = 8;
    if max_radius < 0
        || !matches!(kind, WorldKind::VerticalBiomes | WorldKind::VerticalScenic)
        || !match target {
            WorldBiome::Classic(biome) => biome.is_surface(),
            WorldBiome::Scenic(_) => kind == WorldKind::VerticalScenic,
        }
    {
        return None;
    }
    // La búsqueda y el plan del destino consultan las cuencas de las columnas vecinas.
    let margin = super::scenic::BASIN_REACH + 2 * crate::SEC as i32;
    for axis in origin {
        axis.checked_add(max_radius)?.checked_add(margin)?;
        axis.checked_sub(max_radius)?.checked_sub(margin)?;
    }
    if surface_biome_at(kind, seed, origin) == Some(target) {
        return Some(origin);
    }

    let radius_sq = i64::from(max_radius).pow(2);
    let mut best: Option<(i64, [i32; 2])> = None;
    for edge in (STEP..=max_radius).step_by(STEP as usize) {
        let limit = best.map_or(radius_sq, |(distance, _)| distance);
        // El centro del borde que sigue ya queda más lejos que la mejor muestra.
        if i64::from(edge).pow(2) > limit {
            break;
        }
        let offsets = (-edge..edge)
            .step_by(STEP as usize)
            .flat_map(|i| [[i, -edge], [edge, i], [-i, edge], [-edge, -i]]);
        for [dx, dz] in offsets {
            let distance = i64::from(dx).pow(2) + i64::from(dz).pow(2);
            let point = [origin[0] + dx, origin[1] + dz];
            let candidate = (distance, point);
            if distance <= limit
                && best.is_none_or(|winner| candidate < winner)
                && surface_biome_at(kind, seed, point) == Some(target)
            {
                best = Some(candidate);
            }
        }
    }
    best.map(|(_, point)| point)
}

/// Busca la región de un bioma de Paisaje más cercana al origen y devuelve un punto `[x, z]`
/// de su interior. Sirve a las herramientas para llevar la cámara a un bioma concreto.
///
/// Recorre celdas de 256 bloques en anillos crecientes hasta `max_distance` bloques. Una
/// celda vale si el bioma ocupa al menos `MIN_SAMPLES` de sus 256 muestras (una cada 16
/// bloques); el punto devuelto es la muestra del bioma más cercana al centro de todas.
pub fn find_scenic_biome(seed: u32, biome: ScenicBiome, max_distance: i32) -> Option<[i32; 2]> {
    const CELL: i32 = 256;
    const STEP: i32 = 16;
    const MIN_SAMPLES: usize = 24;
    let spot_in = |cx: i32, cz: i32| -> Option<[i32; 2]> {
        let mut hits: Vec<[i32; 2]> = Vec::new();
        for lz in (STEP / 2..CELL).step_by(STEP as usize) {
            for lx in (STEP / 2..CELL).step_by(STEP as usize) {
                let [x, z] = [cx * CELL + lx, cz * CELL + lz];
                if super::biomes::scenic_surface_biome(x, z, seed) == Some(biome) {
                    hits.push([x, z]);
                }
            }
        }
        if hits.len() < MIN_SAMPLES {
            return None;
        }
        let n = hits.len() as i64;
        let mean_x = hits.iter().map(|p| p[0] as i64).sum::<i64>() / n;
        let mean_z = hits.iter().map(|p| p[1] as i64).sum::<i64>() / n;
        hits.into_iter()
            .min_by_key(|p| (p[0] as i64 - mean_x).pow(2) + (p[1] as i64 - mean_z).pow(2))
    };
    for ring in 0..=max_distance.max(0) / CELL {
        // Orden fijo dentro del anillo: el resultado depende solo de la semilla.
        for cz in -ring - 1..=ring {
            for cx in -ring - 1..=ring {
                let on_ring = cx == -ring - 1 || cx == ring || cz == -ring - 1 || cz == ring;
                if !on_ring {
                    continue;
                }
                if let Some(spot) = spot_in(cx, cz) {
                    return Some(spot);
                }
            }
        }
    }
    None
}

/// Clima de una columna: temperatura y humedad en 0..65535 (centro 32768).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Climate {
    /// Temperatura (0 = polar, 65535 = tórrido).
    pub temperature: u16,
    /// Humedad (0 = desierto, 65535 = pluvisilva).
    pub humidity: u16,
}

// --- Sales del clima. Arbitrarias, fijas: cambiarlas cambia el mundo. ---
const S_TEMP: u32 = 0x5EED_0021;
const S_HUM: u32 = 0x5EED_0022;
const S_BORDER: u32 = 0x5EED_0023;
const S_JITTER: u32 = 0x5EED_0024;

/// Longitud de onda de la temperatura v1 (bloques), conservada para mundos sin biomas v2.
const TEMP_CELL_V1: i32 = 640;
/// Longitud de onda de la humedad v1 (bloques), conservada para mundos sin biomas v2.
const HUM_CELL_V1: i32 = 512;
/// Longitud de onda del ruido de borde v1 (bloques), conservada para mundos sin biomas v2.
const BORDER_CELL_V1: i32 = 128;
/// Factor de contraste del clima v1 (125/100).
const CONTRAST_V1: u32 = 125;

/// Longitud de onda de la temperatura v2 (bloques): escala continental (G2 de ADR-011).
const TEMP_CELL: i32 = 2560;
/// Longitud de onda de la humedad v2 (bloques): escala continental (G2 de ADR-011).
const HUM_CELL: i32 = 2048;
/// Longitud de onda del ruido de borde v2 (bloques).
const BORDER_CELL: i32 = 512;
/// Longitud de onda del rizo fino de frontera v2 (bloques).
const RIPPLE_CELL: i32 = 128;

/// Factor de contraste del clima v2 (centésimas): equilibrado para dar parches amplios en el centro templado.
const CONTRAST: u32 = 135;

/// Umbral en 1/1000 convertido al rango del clima (0..65535).
const fn permille(p: u32) -> u16 {
    ((p * 65536) / 1000) as u16
}

/// Suavizado `t²(3-2t)` para una fracción Q8.8 (`t` en 0..=256), resultado en 0..=256.
#[inline]
fn smooth_q8(t: u32) -> u32 {
    (t * t * (768 - 2 * t)) >> 16
}

/// Valor de un nodo de la retícula en 0..=65535.
#[inline]
fn lattice(x: i32, z: i32, seed: u32) -> u32 {
    hash2(x, z, seed) >> 16
}

/// Interpolación bilineal de un campo de valor entero en 0..=65535.
fn noise(x: i32, z: i32, cell: i32, seed: u32) -> u32 {
    let cell = cell.max(1);
    let (xi, xf) = (x.div_euclid(cell), x.rem_euclid(cell));
    let (zi, zf) = (z.div_euclid(cell), z.rem_euclid(cell));
    let tx = smooth_q8((xf * 256 / cell) as u32);
    let tz = smooth_q8((zf * 256 / cell) as u32);
    let lerp = |a: u32, b: u32, t: u32| -> u32 {
        (a as i64 + ((b as i64 - a as i64) * t as i64) / 256) as u32
    };
    let a = lattice(xi, zi, seed);
    let b = lattice(xi + 1, zi, seed);
    let c = lattice(xi, zi + 1, seed);
    let d = lattice(xi + 1, zi + 1, seed);
    let ab = lerp(a, b, tx);
    let cd = lerp(c, d, tx);
    lerp(ab, cd, tz)
}

/// fBm entero de tres octavas: 4·n0 + 2·n1 + n2, normalizado a 0..=65535.
fn fbm(x: i32, z: i32, cell: i32, seed: u32) -> u32 {
    let n0 = noise(x, z, cell, seed) as u64;
    let n1 = noise(x, z, (cell / 2).max(1), seed ^ 0x9E37_79B9) as u64;
    let n2 = noise(x, z, (cell / 4).max(1), seed ^ 0x85EB_CA6B) as u64;
    ((n0 * 4 + n1 * 2 + n2) / 7) as u32
}

/// fBm entero de tres octavas v2: dominante en la escala base para evitar micro-islas.
fn fbm_v2(x: i32, z: i32, cell: i32, seed: u32) -> u32 {
    let n0 = noise(x, z, cell, seed) as u64;
    let n1 = noise(x, z, (cell / 2).max(1), seed ^ 0x9E37_79B9) as u64;
    let n2 = noise(x, z, (cell / 4).max(1), seed ^ 0x85EB_CA6B) as u64;
    ((n0 * 8 + n1 * 2 + n2) / 11) as u32
}

/// Aplica contraste alrededor de 32768 (equivale a "subir el volumen" del clima).
#[inline]
fn contrast_with(value: u32, factor: u32) -> u32 {
    let centered = value as i32 - 32768;
    (32768 + centered * factor as i32 / 100).clamp(0, 65535) as u32
}

/// Clima v1 conservado para los mundos sin biomas v2 (`Vertical`, `Plain`, `Caves`, `Scenic`).
fn climate_at_v1(seed: u32, x: i32, z: i32) -> Climate {
    let border = noise(x, z, BORDER_CELL_V1, seed ^ S_BORDER) as i32 - 32768;
    let warp = border / 10;
    let ripple_t = (noise(x, z, 32, seed ^ S_JITTER) as i32 - 32768) / 24;
    let ripple_h = (noise(x, z, 32, seed ^ S_JITTER ^ 0xA5) as i32 - 32768) / 24;
    let t =
        contrast_with(fbm(x, z, TEMP_CELL_V1, seed ^ S_TEMP), CONTRAST_V1) as i32 + warp + ripple_t;
    let h = contrast_with(fbm(x, z, HUM_CELL_V1, seed ^ S_HUM), CONTRAST_V1) as i32
        + warp / 2
        + ripple_h;
    Climate {
        temperature: t.clamp(0, 65535) as u16,
        humidity: h.clamp(0, 65535) as u16,
    }
}

/// Clima v2 de una columna (G2 de ADR-011): función pura de `(seed, x, z)` en enteros.
///
/// Escala las celdas ×3 respecto a v1 y reduce a la mitad el rizo del borde para formar
/// parches amplios sin fragmentación en los bordes.
pub fn climate_at(seed: u32, x: i32, z: i32) -> Climate {
    let border = noise(x, z, BORDER_CELL, seed ^ S_BORDER) as i32 - 32768; // ±32768
    let warp = border / 16;
    let ripple_t = (noise(x, z, RIPPLE_CELL, seed ^ S_JITTER) as i32 - 32768) / 64;
    let ripple_h = (noise(x, z, RIPPLE_CELL, seed ^ S_JITTER ^ 0xA5) as i32 - 32768) / 64;
    let t =
        contrast_with(fbm_v2(x, z, TEMP_CELL, seed ^ S_TEMP), CONTRAST) as i32 + warp + ripple_t;
    let h =
        contrast_with(fbm_v2(x, z, HUM_CELL, seed ^ S_HUM), CONTRAST) as i32 + warp / 2 + ripple_h;
    Climate {
        temperature: t.clamp(0, 65535) as u16,
        humidity: h.clamp(0, 65535) as u16,
    }
}

/// Prototipos de clima v1 (conservados para los mundos sin biomas v2).
const PROTOTYPES_V1: [(BiomeId, u32, u32); 8] = [
    (BiomeId::Meadow, 500, 500),
    (BiomeId::DeciduousForest, 440, 660),
    (BiomeId::Taiga, 330, 600),
    (BiomeId::Tundra, 245, 400),
    (BiomeId::Desert, 665, 320),
    (BiomeId::Badlands, 620, 400),
    (BiomeId::Savanna, 585, 505),
    (BiomeId::Jungle, 630, 700),
];

/// Prototipo de clima v2 de un bioma de superficie, en 1/1000 (temperatura, humedad).
///
/// Más separados que en v1 para evitar micro-parches por transiciones estrechas en la zona
/// templada/cálida. `Swamp`, `Coast`, `Ocean` y `Alpine` se deciden por altura antes.
const PROTOTYPES: [(BiomeId, u32, u32); 8] = [
    (BiomeId::Meadow, 490, 450),
    (BiomeId::DeciduousForest, 415, 675),
    (BiomeId::Taiga, 295, 610),
    (BiomeId::Tundra, 190, 380),
    (BiomeId::Desert, 710, 270),
    (BiomeId::Badlands, 660, 380),
    (BiomeId::Savanna, 630, 540),
    (BiomeId::Jungle, 640, 725),
];

/// Parámetros de clasificación de superficie según versión de clima (v1 o v2).
struct SurfaceClassifier {
    ocean_max: i32,
    coast_max: i32,
    swamp_max: i32,
    swamp_h_min: u16,
    swamp_t_min: u16,
    prototypes: &'static [(BiomeId, u32, u32); 8],
}

const CLASSIFIER_V1: SurfaceClassifier = SurfaceClassifier {
    ocean_max: SEA_LEVEL - 4,
    coast_max: SEA_LEVEL + 3,
    swamp_max: SEA_LEVEL + 14,
    swamp_h_min: permille(680),
    swamp_t_min: permille(430),
    prototypes: &PROTOTYPES_V1,
};

const CLASSIFIER_V2: SurfaceClassifier = SurfaceClassifier {
    ocean_max: SEA_LEVEL - 20,
    coast_max: SEA_LEVEL + 5,
    swamp_max: SEA_LEVEL + 16,
    swamp_h_min: permille(730),
    swamp_t_min: permille(420),
    prototypes: &PROTOTYPES,
};

/// Bioma de superficie para un clima y una altura (v2).
///
/// Las excepciones de altura (océano, costa, montaña, pantano) se resuelven antes, como pide
/// la spec §8.1-3; después se elige el prototipo de clima más cercano. Todo entero.
pub fn surface_at(seed: u32, x: i32, z: i32, altitude: i32) -> BiomeId {
    surface_with_climate(&CLASSIFIER_V2, altitude, || climate_at(seed, x, z))
}

/// Bioma de superficie v1 para los mundos que conservan el clima original.
fn surface_at_v1(seed: u32, x: i32, z: i32, altitude: i32) -> BiomeId {
    surface_with_climate(&CLASSIFIER_V1, altitude, || climate_at_v1(seed, x, z))
}

pub(super) fn surface_for_climate(climate: Climate, altitude: i32) -> BiomeId {
    surface_with_climate(&CLASSIFIER_V2, altitude, || climate)
}

fn surface_with_climate(
    cfg: &SurfaceClassifier,
    altitude: i32,
    climate: impl FnOnce() -> Climate,
) -> BiomeId {
    if altitude <= cfg.ocean_max {
        return BiomeId::Ocean;
    }
    if altitude <= cfg.coast_max {
        return BiomeId::Coast;
    }
    if altitude >= ALPINE_MIN {
        return BiomeId::Alpine;
    }
    let climate = climate();
    let t = climate.temperature as i64;
    let h = climate.humidity as i64;
    // Pantano: muy húmedo y casi al nivel del mar (tierra baja encharcable).
    if climate.humidity >= cfg.swamp_h_min
        && climate.temperature >= cfg.swamp_t_min
        && altitude <= cfg.swamp_max
    {
        return BiomeId::Swamp;
    }
    let mut best = BiomeId::Meadow;
    let mut best_distance = i64::MAX;
    for &(biome, pt, ph) in cfg.prototypes {
        // Los prototipos están en 1/1000 y el clima en 0..65535: se comparan en la misma
        // escala (umbrales cuantizados a 1/8192, spec §8.2).
        let dt = t - i64::from(permille(pt));
        let dh = h - i64::from(permille(ph));
        // La temperatura pesa el doble que la humedad: los biomas fríos/cálidos son más
        // "duros" que los húmedos/secos, y así la tundra no invade la sabana.
        let distance = dt * dt * 2 + dh * dh;
        if distance < best_distance {
            best_distance = distance;
            best = biome;
        }
    }
    best
}

/// Clasificación **subterránea** por altura absoluta (bandas de la spec §8.1-2).
#[inline]
pub fn underground_at(y: i32) -> BiomeId {
    if y < DEEP_TOP {
        BiomeId::DeepCavern
    } else {
        BiomeId::CaveLimestone
    }
}

/// **Bioma de una posición**: función pura, total y determinista (spec §8.1).
///
/// * En el mundo vertical (`Vertical`, `VerticalBiomes` y `VerticalScenic`) la banda vertical se
///   decide con `y` absoluta: por debajo de [DEEP_TOP] cavernas profundas, hasta [CAVE_TOP] cueva
///   caliza y por encima clima + altura (`VerticalBiomes` y `VerticalScenic` usan el clima v2;
///   `Vertical` conserva el clima v1).
/// * En los mundos clásicos (que no tienen rango vertical) las mismas bandas se escalan a su
///   altura de mundo (`y < 0` caverna, `y < 40` cueva) con el clima v1 intacto.
///
/// El resultado no depende del hilo, del orden de carga, del tamaño de sección ni de la
/// vecindad: no hay estado, ni caché, ni consulta a secciones.
#[inline]
pub fn biome_at(kind: WorldKind, seed: u32, x: i32, y: i32, z: i32) -> BiomeId {
    if kind.is_vertical() {
        if y < DEEP_TOP {
            return BiomeId::DeepCavern;
        }
        if y < CAVE_TOP {
            return BiomeId::CaveLimestone;
        }
        return if kind.is_biomes() {
            surface_at(seed, x, z, y)
        } else {
            surface_at_v1(seed, x, z, y)
        };
    }
    // Mundos clásicos: mismas bandas escaladas a su altura de mundo (0..95) con clima v1.
    const CLASSIC_DEEP_TOP: i32 = 8;
    const CLASSIC_CAVE_TOP: i32 = 40;
    const CLASSIC_SURFACE: i32 = 44;
    if y < CLASSIC_DEEP_TOP {
        BiomeId::DeepCavern
    } else if y < CLASSIC_CAVE_TOP {
        BiomeId::CaveLimestone
    } else {
        surface_at_v1(seed, x, z, SEA_LEVEL + (y - CLASSIC_SURFACE))
    }
}

#[cfg(test)]
mod tests;
