//! Mundo «Vertical con biomas» (F13-P6a): rango de P2 + clima, relieve por familia,
//! materiales de bioma, cuevas calizas/profundas y árboles.
//!
//! Es hijo de [super] (Paisaje) igual que `vertical`, y por la misma razón: reutiliza **su**
//! relieve base, **sus** rasgos celulares y **sus** constantes. Lo que añade sobre `vertical`:
//!
//! 1. **Clima entero** por columna (`gen::biome`): temperatura y humedad deciden el bioma con
//!    umbrales cuantizados y bordes con ruido (nada de `f32` en la decisión).
//! 2. **Modificador de relieve** por familia climática (dunas, mesas, colinas, crestas, llanura
//!    encharcada), continuo y acotado a ±26 bloques, encima del relieve de Paisaje.
//! 3. **Materiales de bioma** en la superficie, el subsuelo y los estratos (caliza en la banda
//!    de cuevas, bandas rojas en badlands, hielo en lagos fríos).
//! 4. **Cuevas** kársticas de P2 + **grandes cámaras** por debajo de 64, con estalactitas
//!    (caliza) y cristales (caverna profunda).
//! 5. **Árboles** de bloque completo descritos en partes (`biomes::trees`), con margen de 7
//!    columnas para que las copas crucen el borde de la sección sin cortarse.
//!
//! Reglas que no se rompen:
//!
//! * **Función pura** de `(x, y, z, semilla)`: sin estado global, sin RNG, y el orden de los
//!   workers no cambia nada. Mismo `(x, y, z)` -> mismo bloque en cualquier sección.
//! * **Continuidad entre secciones**: los rasgos se recogen con los alcances de Paisaje y los
//!   árboles con su margen; el estampado solo escribe dentro de la sección.
//! * **Determinismo del bioma**: `gen::biome` decide por entero; el relieve y las texturas
//!   siguen siendo `f32` como Paisaje (límite heredado, declarado en el documento).

use super::super::biome::{self, BiomeId, Climate, ScenicBiome, WorldBiome};
use super::super::hydro::{HydroColumn, HydroLayer};
use super::super::strata::{strata_for, StrataTable};
use super::super::{fbm2, hash2, hash3, mix, WorldKind};
use super::vertical::{self, SEA_LEVEL};
use super::vertical::{
    BEDROCK_LAYERS, MAX_TERRAIN, MIN_TERRAIN, MIN_Y, SECTIONS_HIGH, SY_MAX, SY_MIN,
};
use super::{cells, jitter, rnd, smooth, smoothstep, BASIN_CELL, BASIN_REACH, S_WARP_X, S_WARP_Z};

use crate::{
    BlockId, Section, AIR, CRYSTAL, DIRT, DIRT_RED, GRASS, GRASS_COLD, GRASS_DRY, GRASS_JUNGLE,
    GRASS_MEADOW, GRAVEL, ICE, LEAVES, LEAVES_ACACIA, LEAVES_BIRCH, LEAVES_JUNGLE, LEAVES_PALM,
    LEAVES_PINE, LEAVES_SWAMP, LIMESTONE, ROCK, ROCK_RED, SAND, SANDSTONE, SAND_RED, SEC,
    SEC_VOLUME, SNOW, STONE, STRATA_PALE, STRATA_RUST, WATER,
};

pub(crate) mod regions;
pub mod trees;

use trees::{PartKind, Species, TreeBlueprint};

use crate::boxels::{ShapeSection, ShapeSectionBuilder};
use std::sync::Arc;

/// Margen del plan alrededor de la sección, en columnas.
///
/// 7 = copa más ancha (selva, r 5 + lianas 1) + 1 de holgura. Es lo que permite que un árbol
/// anclado fuera de la sección estampe su copa dentro sin cortarse.
pub const BORDER: i32 = 7;
const SPAN: usize = SEC + 2 * BORDER as usize;
/// Secciones verticales del mundo.
const SECTIONS: usize = SECTIONS_HIGH as usize;
/// Celdas de una franja de una columna en el array lineal de la sección.
const STRIDE: usize = SEC * SEC;

/// Celda de la máscara kárstica (columnas con cuevas), en bloques.
const KARST_CELL: i32 = 96;
/// Porcentaje de celdas kársticas (0..=100).
const KARST_PERCENT: u32 = 46;
/// Umbral del campo de cuevas de la banda caliza.
///
/// Bajado de 0,655 a 0,64: las salas ganan volumen y, sobre todo, **conectan** entre sí, así
/// que un corte vertical de la banda muestra techos y paredes en lugar de grietas sueltas.
pub(crate) const CAVE_THRESHOLD: f32 = 0.64;
/// Umbral del campo de grandes cámaras (caverna profunda).
pub(crate) const BIG_CAVE_THRESHOLD: f32 = 0.60;
/// Capas de roca que se dejan intactas bajo la superficie antes de tallar: el techo de la cueva.
pub(crate) const ROOF_LAYERS: i32 = 3;
/// Sal del jitter del umbral de tallado por columna (rompe los fondos lisos de las salas).
pub(crate) const S_CAVE_JITTER: u32 = 0x5EED_0050;
/// Sal de las coladas (estalactitas de 2×2) de la cueva caliza.
const S_COLADA: u32 = 0x5EED_0051;
/// Lado de la celda de tallado: 2 bloques.
const CAVE_CELL: usize = 2;
/// Semilla de los árboles.
pub(crate) const S_TREE: u32 = 0x5EED_0031;
/// Semilla de las calvas de suelo desnudo.
const S_CALVA: u32 = 0x5EED_0032;
/// Semilla de las bandas de badlands.
const S_BADLANDS: u32 = 0x5EED_0034;
/// Semilla de las dunas.
const S_DUNE: u32 = 0x5EED_0035;
/// Semilla de las colinas del modificador.
const S_HILLMOD: u32 = 0x5EED_0036;
/// Semilla de la máscara kárstica.
const S_KARST: u32 = 0x5EED_0037;
/// Semilla del campo de cuevas.
pub(crate) const S_CAVE: u32 = 0x5EED_0038;
/// Semilla del campo de grandes cámaras.
pub(crate) const S_BIGCAVE: u32 = 0x5EED_0039;
/// Semilla del micro-relieve (bultos de 2-3 bloques que rompen los escalones del vóxel).
const S_MICRO: u32 = 0x5EED_003A;
/// Semilla de la continentalidad del relieve natural.
const S_CONT: u32 = 0x5EED_0044;
/// Semilla de las colinas.
const S_HILLS: u32 = 0x5EED_0045;
/// Semilla del detalle fino del relieve.
const S_ROUGH: u32 = 0x5EED_0046;
/// Semilla de las crestas de montaña.
const S_RIDGE: u32 = 0x5EED_0047;
/// Semilla de la máscara de cordillera.
const S_MOUNTAIN: u32 = 0x5EED_0048;
/// Semilla de la elevación de gran escala (valles y mesetas amplias).
const S_BROAD: u32 = 0x5EED_0049;
/// Sal del campo de régimen de relieve (G1 de ADR-011): llanura frente a cordillera.
const S_REGIME: u32 = 0x5EED_00A0;
/// Continentalidad de la línea de costa del relieve natural (0..1).
const COAST_CONT: f32 = 0.45;
/// Semilla de los parches de material (arena roja, calvas, nieve): ruido de baja frecuencia
/// para que los parches sean coherentes y no un moteado por columna.
const S_PATCH: u32 = 0x5EED_004A;
/// Semilla de las lenguas de nieve de la alta montaña (borde irregular de la cota).
const S_SNOW_EDGE: u32 = 0x5EED_004B;
/// Semilla de la roca de la alta montaña (canchales y parcelas de estrato).
const S_ALPINE_ROCK: u32 = 0x5EED_004C;
/// Semilla del dithering de material en los bordes de pendiente.
const S_DITHER: u32 = 0x5EED_004D;
/// Semilla de la mezcla de materiales en las transiciones de bioma.
const S_TRANS: u32 = 0x5EED_004F;
/// Pasadas de relajación de pendiente. Con cinco pasadas una ladera de 2-4 bloques por
/// columna (el escalón que se lee como "arrozal") queda convertida en pendiente continua; con
/// tres quedaban tramos a medias.
const RELAX_PASSES: usize = 5;
/// Pendiente máxima tolerada por pasada (bloques por columna).
pub(crate) const RELAX_STEP: i32 = 2;
/// Pendiente por debajo de la cual también se relajan los biomas abruptos (faldas).
///
/// Badlands y alta montaña conservan sus paredes y terrazas a propósito, pero sus faldas
/// suaves dibujan las mismas líneas de nivel que la llanura: se relajan igual.
pub(crate) const RELAX_SOFT_SLOPE: i32 = 4;
/// Semilla del desfase por columna de los estratos visibles de la alta montaña.
pub(crate) const S_ALPINE_STRATA: u32 = 0x5EED_004E;

/// Columna ya resuelta del plan.
#[derive(Clone, Copy)]
struct Column {
    /// Último bloque sólido de la columna (superficie).
    ground: i32,
    /// Altura del agua de la columna (inclusive); `<= ground` si no hay.
    water: i32,
    /// Material de la cara superior; `AIR` = roca expuesta (pendiente).
    top: BlockId,
    /// Material bajo la superficie.
    soil: BlockId,
    /// Espesor del suelo (0 = sin suelo, roca hasta la superficie).
    soil_depth: i32,
    /// Bioma de superficie de la columna.
    biome: BiomeId,
    scenic: Option<ScenicBiome>,
    /// ¿Permite tallar un arco marino cerca de la cota del mar?
    arch: bool,
    /// Roca apagada (agujas de Paisaje).
    muted: bool,
    /// Veta oscura dentro de la aguja.
    streak: bool,
    /// Pilar flotante `[lo, hi]` (vacío si `lo > hi`).
    float_lo: i32,
    float_hi: i32,
    /// ¿Columna kárstica (puede tener cuevas)?
    karst: bool,
    /// ¿La superficie del agua de esta columna está helada?
    frozen: bool,
    /// Desnivel hasta el vecino más bajo: cuánto asoma la columna en su ladera (0 = nada).
    drop: i16,
    /// Desfase por columna de las bandas de roca visible (solo alta montaña).
    warp: i8,
    /// ¿La capa de hidrografía talló un cauce en esta columna? (F13-P7)
    ///
    /// Se usa para **no tallar cuevas** debajo del agua del río: el fondo del cauce queda
    /// sólido y el agua nunca cuelga sobre una cueva (ver `build_with`).
    river: bool,
    /// ¿La columna actúa como caballón protector adyacente al agua del río? (`levee_at`, F9)
    ///
    /// Mantiene el significado intacto de `river` mientras impide que una cueva de la orilla
    /// se abra lateralmente en el muro de contención junto al agua.
    levee: bool,
}

impl Default for Column {
    fn default() -> Self {
        Self {
            ground: 0,
            water: 0,
            top: AIR,
            soil: AIR,
            soil_depth: 0,
            biome: BiomeId::Meadow,
            scenic: None,
            arch: false,
            muted: false,
            streak: false,
            float_lo: 1,
            float_hi: 0,
            karst: false,
            frozen: false,
            drop: 0,
            warp: 0,
            river: false,
            levee: false,
        }
    }
}

/// Campo de cuevas 3D de una sección: retícula de nodos a `step` bloques, interpolada.
///
/// Las muestras se toman en **coordenadas globales**, así que dos secciones vecinas comparten
/// los nodos del borde y las cuevas no se cortan en la frontera.
pub(crate) struct CaveField {
    /// Nodos por eje de la retícula (3 para paso 16, 5 para paso 8).
    nodes: usize,
    step: i32,
    values: Vec<f32>,
}

impl CaveField {
    /// `step` = 8 (banda caliza) o 16 (grandes cámaras). Nodos = `SEC / step + 1`.
    fn build(sx: i32, sy: i32, sz: i32, seed: u32, salt: u32, step: i32) -> Self {
        Self::build_span(
            sx * SEC as i32,
            sy * SEC as i32,
            sz * SEC as i32,
            SEC as i32,
            seed,
            salt,
            step,
        )
    }

    /// Construye la retícula de cuevas para un cubo de lado `span` bloques con origen `(ox, oy, oz)`.
    pub(crate) fn build_span(
        ox: i32,
        oy: i32,
        oz: i32,
        span: i32,
        seed: u32,
        salt: u32,
        step: i32,
    ) -> Self {
        let nodes = (span / step + 1) as usize;
        let mut values = vec![0.0f32; nodes * nodes * nodes];
        for iy in 0..nodes {
            for iz in 0..nodes {
                for ix in 0..nodes {
                    let gx = ox + ix as i32 * step;
                    let gy = oy + iy as i32 * step;
                    let gz = oz + iz as i32 * step;
                    values[(iy * nodes + iz) * nodes + ix] =
                        (hash3(gx, gy, gz, seed ^ salt) >> 8) as f32 / 16_777_216.0;
                }
            }
        }
        Self {
            nodes,
            step,
            values,
        }
    }

    /// Eje de la retícula para una coordenada local: (nodo, fracción suavizada).
    ///
    /// Se calcula **una vez** por coordenada y se reutiliza en el bucle de tallado: las
    /// divisiones y los módulos son lo más caro del muestreo (medido, ver §10 del documento).
    #[inline]
    pub(crate) fn axis(&self, value: usize) -> (usize, f32) {
        let step = self.step as usize;
        (
            (value / step).min(self.nodes - 2),
            smooth((value % step) as f32 / step as f32),
        )
    }

    /// Muestreo trilineal con los ejes ya resueltos.
    #[inline]
    pub(crate) fn sample_axes(&self, x: (usize, f32), y: (usize, f32), z: (usize, f32)) -> f32 {
        let n = self.nodes;
        let (ix, tx) = x;
        let (iy, ty) = y;
        let (iz, tz) = z;
        let v = &self.values;
        let b = (iy * n + iz) * n + ix;
        let c00 = v[b] + (v[b + 1] - v[b]) * tx;
        let c10 = v[b + n] + (v[b + n + 1] - v[b + n]) * tx;
        let c01 = v[b + n * n] + (v[b + n * n + 1] - v[b + n * n]) * tx;
        let c11 = v[b + n * n + n] + (v[b + n * n + n + 1] - v[b + n * n + n]) * tx;
        let c0 = c00 + (c10 - c00) * tz;
        let c1 = c01 + (c11 - c01) * tz;
        c0 + (c1 - c0) * ty
    }
}

/// Lago de cuenca ajustado al relieve de biomas (`x`, `z`, radio y cota de agua).
#[derive(Clone, Copy)]
pub(crate) struct LakeBasin {
    pub(crate) x: f32,
    pub(crate) z: f32,
    pub(crate) r: f32,
    pub(crate) level: i32,
}

/// Convierte un candidato celular en lago de biomas, o `None` si caería demasiado cerca del mar.
#[inline]
pub(crate) fn lake_from_basin(basin: &super::Basin, seed: u32) -> Option<LakeBasin> {
    let center = natural_ground(basin.x as i32, basin.z as i32, seed);
    if center < (SEA_LEVEL + 12) as f32 {
        return None;
    }
    let level = (center as i32 - 4).clamp(SEA_LEVEL + 8, MAX_TERRAIN - 30);
    Some(LakeBasin {
        x: basin.x,
        z: basin.z,
        r: basin.r,
        level,
    })
}

/// Devuelve el lago de cuenca en la celda `(cx, cz)` de retícula `BASIN_CELL`, si existe.
pub(crate) fn lake_in_cell(cx: i32, cz: i32, seed: u32) -> Option<LakeBasin> {
    let basin = super::basin_in_cell(cx, cz, seed)?;
    lake_from_basin(&basin, seed)
}

/// La misma cuenca para el terreno jugable y para las macrocolumnas ×2/×4.
pub(crate) fn terrain_lake(
    cx: i32,
    cz: i32,
    seed: u32,
    hydro: Option<&dyn HydroLayer>,
) -> Option<LakeBasin> {
    let mut lake = lake_in_cell(cx, cz, seed)?;
    if let Some(layer) = hydro {
        lake.level = layer.lake_level([cx, cz], lake.level);
    }
    Some(lake)
}

impl LakeBasin {
    #[inline]
    pub(crate) fn distance(&self, fx: f32, fz: f32, seed: u32) -> f32 {
        let wx = (fbm2(fx * 0.02, fz * 0.02, seed ^ S_WARP_X, 2) - 0.5) * self.r * 0.9;
        let wz = (fbm2(fx * 0.02, fz * 0.02, seed ^ S_WARP_Z, 2) - 0.5) * self.r * 0.9;
        let (dx, dz) = (fx + wx - self.x, fz + wz - self.z);
        (dx * dx + dz * dz).sqrt() / self.r
    }
}

/// Aplica las cuencas `lakes` sobre una columna `(x, z)` devolviendo `(suelo_f32, water_level)`.
#[inline]
pub(crate) fn apply_lakes_to_column(
    x: i32,
    z: i32,
    seed: u32,
    mut g: f32,
    lakes: &[LakeBasin],
) -> (f32, i32) {
    let (fx, fz) = (x as f32, z as f32);
    let mut water_level = SEA_LEVEL;
    for lake in lakes {
        let d = lake.distance(fx, fz, seed);
        if d > 1.2 {
            continue;
        }
        let level = lake.level as f32;
        if d < 1.0 {
            let islands = (fbm2(fx * 0.06, fz * 0.06, seed ^ super::S_BASIN, 2) - 0.5) * 10.0;
            let bowl = level - 1.0 - 14.0 * (1.0 - d * d) + islands.max(-2.0);
            g = g.min(bowl);
            water_level = water_level.max(lake.level);
        } else if g < level + 1.0 {
            g = level + 1.0;
        }
    }
    (g, water_level)
}

/// Calcula el suelo y nivel de agua previos a la relajación de pendiente en `(x, z)`.
#[inline]
pub(crate) fn pre_relax_column(
    x: i32,
    z: i32,
    seed: u32,
    lakes: &[LakeBasin],
) -> (i32, i32, Climate, BiomeId) {
    let (base, factors) = natural_ground_and_relief(x, z, seed);
    pre_relax_from_ground(x, z, seed, lakes, base, factors)
}

fn pre_relax_from_ground(
    x: i32,
    z: i32,
    seed: u32,
    lakes: &[LakeBasin],
    base: f32,
    factors: ReliefFactors,
) -> (i32, i32, Climate, BiomeId) {
    let (g, mut water_level) = apply_lakes_to_column(x, z, seed, base, lakes);
    let mut ground = g.clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32;
    let classify_alt = if water_level > SEA_LEVEL {
        g.max(water_level as f32)
    } else {
        g
    }
    .clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32;
    let climate = biome::climate_at(seed, x, z);
    let biome = biome::surface_for_climate(climate, classify_alt);
    let shift = relief_shift(&climate, biome, classify_alt, x, z, seed, factors);
    ground = (ground as f32 + shift).clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32;
    // Pantano: se aplana a nivel del mar (agua somera entre islas).
    if biome == BiomeId::Swamp {
        let h = hash2(x, z, seed ^ 0x5EED_0041);
        let depth = (h % 3) as i32;
        ground = if h.is_multiple_of(7) {
            SEA_LEVEL + 1
        } else {
            SEA_LEVEL - depth
        };
        water_level = SEA_LEVEL;
    }
    (ground, water_level, climate, biome)
}

/// Calcula en una sola evaluación de `natural_ground` el suelo pre-relajación, el nivel de agua y
/// el DEM exacto de [`surface_height`].
#[inline]
pub(crate) fn pre_relax_and_surface(
    x: i32,
    z: i32,
    seed: u32,
    lakes: &[LakeBasin],
) -> (i32, i32, i32) {
    let (g0, factors) = natural_ground_and_relief(x, z, seed);
    let (g, mut water_level) = if lakes.is_empty() {
        (g0, SEA_LEVEL)
    } else {
        apply_lakes_to_column(x, z, seed, g0, lakes)
    };
    let climate = biome::climate_at(seed, x, z);

    let ground_lake = g.clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32;
    let alt_lake = if water_level > SEA_LEVEL {
        g.max(water_level as f32)
    } else {
        g
    }
    .clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32;
    let biome_lake = biome::surface_for_climate(climate, alt_lake);
    let shift_lake = relief_shift(&climate, biome_lake, alt_lake, x, z, seed, factors);
    let mut ground =
        (ground_lake as f32 + shift_lake).clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32;
    if biome_lake == BiomeId::Swamp {
        let h = hash2(x, z, seed ^ 0x5EED_0041);
        let depth = (h % 3) as i32;
        ground = if h.is_multiple_of(7) {
            SEA_LEVEL + 1
        } else {
            SEA_LEVEL - depth
        };
        water_level = SEA_LEVEL;
    }

    let surf_h = if (g - g0).abs() == 0.0 && water_level == SEA_LEVEL {
        if biome_lake == BiomeId::Swamp {
            SEA_LEVEL
        } else {
            (g0 + shift_lake).clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32
        }
    } else {
        let alt0 = g0.clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32;
        let biome0 = biome::surface_for_climate(climate, alt0);
        let shift0 = relief_shift(&climate, biome0, alt0, x, z, seed, factors);
        if biome0 == BiomeId::Swamp {
            SEA_LEVEL
        } else {
            (g0 + shift0).clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32
        }
    };
    (ground, water_level, surf_h)
}

/// Columnas 2D resueltas de una sección del mundo de biomas, más los árboles que la tocan.
pub struct ColumnPlan {
    sx: i32,
    sz: i32,
    ox: i32,
    oz: i32,
    cols: Vec<Column>,
    /// Material de estrato por altura (tabla compartida de `gen::strata`).
    strata: StrataTable,
    trees: Vec<TreeBlueprint>,
    /// ¿Hay algún bloque en esta sección?
    content: [bool; SECTIONS],
    /// ¿Toda la sección es agua?
    all_water: [bool; SECTIONS],
    max_ground: i32,
    karst_any: bool,
    seed: u32,
}

impl ColumnPlan {
    /// Construye el plan de una columna de secciones (determinista y puro).
    ///
    /// Es [`ColumnPlan::build_with`] sin capa de hidrografía: mismo camino y mismos bytes.
    pub fn build(sx: i32, sz: i32, seed: u32) -> Self {
        Self::build_with(sx, sz, seed, None)
    }

    /// Construye el plan con una **capa de hidrografía** opcional (F13-P7).
    ///
    /// El cauce se talla en el paso 2-ter (abajo), **después del relieve y de la
    /// relajación de pendiente** y **antes de los materiales de superficie y de los
    /// árboles**: así el fondo del cauce se materializa con las reglas que ya existen para
    /// «bajo el agua» (arena en la orilla, grava al fondo, roca en pendiente), no hay
    /// árboles dentro del río y no hace falta rehacer materiales. Con `None` no se ejecuta
    /// ni una línea nueva.
    pub fn build_with(sx: i32, sz: i32, seed: u32, hydro: Option<&dyn HydroLayer>) -> Self {
        Self::build_for(WorldKind::VerticalBiomes, sx, sz, seed, hydro)
    }

    /// Plan del mundo con Paisaje. Comparte bloques, formas y tallado con el plan de F13.
    pub fn build_scenic(sx: i32, sz: i32, seed: u32, hydro: Option<&dyn HydroLayer>) -> Self {
        Self::build_for(WorldKind::VerticalScenic, sx, sz, seed, hydro)
    }

    pub(crate) fn build_for(
        kind: WorldKind,
        sx: i32,
        sz: i32,
        seed: u32,
        hydro: Option<&dyn HydroLayer>,
    ) -> Self {
        let scenic = kind == WorldKind::VerticalScenic;
        let ox = sx * SEC as i32;
        let oz = sz * SEC as i32;
        let (ax0, az0) = (ox - BORDER, oz - BORDER);
        let (ax1, az1) = (ax0 + SPAN as i32, az0 + SPAN as i32);

        // Solo se consultan las celdas de cuencas: el plan clásico descartaba los
        // candidatos a agujas y pilares que el generador Paisaje también devolvía.
        let mut lakes = Vec::new();
        cells(
            ax0 - BASIN_REACH,
            ax1 + BASIN_REACH,
            az0 - BASIN_REACH,
            az1 + BASIN_REACH,
            BASIN_CELL,
            |cx, cz| lakes.extend(terrain_lake(cx, cz, seed, hydro)),
        );

        // 2) Alturas: relieve **natural propio** (continentes, colinas y cordilleras).
        //
        // El mundo vertical de P2 reescala el relieve de Paisaje ×1,6; sus acantilados en
        // terrazas, mesas y agujas, amplificados, dan un paisaje de cárcavas y escalones que
        // se come la identidad de los biomas (primera iteración de la evidencia visual, §13
        // del documento). El mundo de biomas usa su propia composición: océano/plataforma,
        // llanuras y colinas suaves, y cordilleras de crestas donde el ruido lo pide. La
        // **forma sigue siendo una función pura** del mismo hash entero del clima, y el
        // modificador por familia (dunas, mesas, crestas) se suma encima.
        //
        // Esto `Vertical` **no** lo paga: su generación y su contrato de P2 no cambian.
        let mut grounds = vec![0i32; SPAN * SPAN];
        let mut waters = vec![0i32; SPAN * SPAN];
        let mut climates: Vec<(Climate, BiomeId)> = Vec::with_capacity(SPAN * SPAN);
        let mut cols = vec![Column::default(); SPAN * SPAN];
        for j in 0..SPAN {
            for i in 0..SPAN {
                let k = j * SPAN + i;
                let (x, z) = (ax0 + i as i32, az0 + j as i32);
                let (ground, water_level, climate, biome) = if scenic {
                    let column = scenic_column_raw(x, z, seed, &lakes);
                    cols[k].scenic = column.scenic;
                    cols[k].arch = column.features.arch;
                    cols[k].muted = column.features.needle;
                    cols[k].streak = column.features.streak;
                    if let Some([lo, hi]) = column.features.floating {
                        cols[k].float_lo = lo;
                        cols[k].float_hi = hi;
                    }
                    (column.ground, column.water, column.climate, column.biome)
                } else {
                    pre_relax_column(x, z, seed, &lakes)
                };
                grounds[k] = ground;
                waters[k] = water_level;
                climates.push((climate, biome));
            }
        }

        // 2-ter-pre) Ribera de los lagos de Paisaje: el suelo de toda columna vecina de agua
        // de lago por encima del mar sube hasta la lámina. Es la misma regla que aplica
        // `scenic_column` al drenaje (`shore_rim`), evaluada aquí sobre la cuadrícula en vez de
        // volver a muestrear las vecinas. Las columnas con ribera se fijan: ni la relajación ni
        // el talud de orilla del río (más abajo) pueden volver a abrirlas.
        let mut shores = vec![0i32; SPAN * SPAN];
        if scenic {
            for j in 1..SPAN - 1 {
                for i in 1..SPAN - 1 {
                    let k = j * SPAN + i;
                    let neighbors =
                        [k - 1, k + 1, k - SPAN, k + SPAN].map(|n| (grounds[n], waters[n]));
                    shores[k] = shore_rim(waters[k], neighbors);
                }
            }
            for (ground, &rim) in grounds.iter_mut().zip(&shores) {
                *ground = (*ground).max(rim.min(MAX_TERRAIN));
            }
        }

        // 2-bis) Relajación de pendiente en los biomas suaves.
        //
        // El relieve de Paisaje se reescala ×1,6: las laderas que allí eran suaves quedan en
        // escalones de 2-4 bloques por columna y el paisaje se ve como arrozales (evidencia
        // visual, §13 del documento). Tres pasadas moviendo cada columna suave hacia la media
        // de sus vecinas convierten el acantilado en ladera sin tocar badlands ni alta
        // montaña, que conservan su perfil abrupto a propósito.
        let gentle: Vec<bool> = climates
            .iter()
            .map(|(_, biome)| is_gentle(*biome))
            .collect();
        for _ in 0..RELAX_PASSES {
            let snapshot = grounds.clone();
            for j in 1..SPAN - 1 {
                for i in 1..SPAN - 1 {
                    let k = j * SPAN + i;
                    // Los biomas suaves se relajan siempre; badlands y alta montaña solo en sus
                    // faldas (pendiente local pequeña), donde el vóxel dibuja las mismas líneas
                    // de nivel que en una llanura. Las paredes y terrazas se conservan.
                    if cols[k].scenic.is_some() || shores[k] > 0 {
                        continue;
                    }
                    if !gentle[k] && local_relief(&snapshot, i, j).0 > RELAX_SOFT_SLOPE {
                        continue;
                    }
                    let average = (snapshot[k - 1]
                        + snapshot[k + 1]
                        + snapshot[k - SPAN]
                        + snapshot[k + SPAN])
                        / 4;
                    let low = (average - RELAX_STEP).max(MIN_TERRAIN);
                    let high = (average + RELAX_STEP).min(MAX_TERRAIN);
                    grounds[k] = grounds[k].clamp(low, high);
                }
            }
        }

        // 2-ter) Hidrografía (F13-P7): el cauce se talla sobre el relieve **ya relajado**.
        //
        // Es el gancho del drenaje (D8) de ADR-001: F9 aporta la capa (el grafo horneado,
        // muestreado por columna) y este paso la aplica con tres decisiones:
        //
        // 1. Se talla **aquí**, después del relieve y antes de los materiales y de los
        //    árboles. La letra de la spec §9 dice «después de los materiales»; hacerlo así
        //    obligaría a rehacerlos (el cauce quedaría con hierba y el agua sobre GRASS) y
        //    a recalcular la pendiente de los bancos. El requisito que importa —un río no
        //    tiene un árbol dentro y el agua no cuelga sobre aire— se cumple igual, porque
        //    los árboles se siembran en el paso 4 sobre la columna ya tallada.
        // 2. El cauce **nunca sube** el terreno: el fondo es `min(suelo, bed)`. El agua sí
        //    puede subir hasta `H(s)` (un río atraviesa una depresión y la llena hasta su
        //    cota, que es lo que hace un río real), pero se normaliza para que quede al
        //    menos un bloque sobre el fondo y dentro del rango del mundo.
        // 3. Las **cuevas no se tallan** en la columna del cauce (ver `Column::river` y
        //    `carve_caves`): el agua se apoya en el fondo sólido. Una cueva de una columna
        //    vecina puede abrirse en el talud, nunca debajo del agua.
        let mut rivers: Vec<bool> = Vec::new();
        let mut levees: Vec<bool> = Vec::new();
        if let Some(hydro) = hydro {
            rivers = vec![false; SPAN * SPAN];
            levees = vec![false; SPAN * SPAN];
            for j in 0..SPAN {
                for i in 0..SPAN {
                    let (x, z) = (ax0 + i as i32, az0 + j as i32);
                    let k = j * SPAN + i;
                    match hydro.column_at(x, z) {
                        HydroColumn::None => {}
                        HydroColumn::Channel(sample) => {
                            // Normalización (una capa mal formada no puede inundar el mundo ni dejar
                            // agua colgando): el fondo no sube el terreno y cabe en el rango; el agua
                            // queda como mínimo un bloque por encima del fondo.
                            let bed = sample
                                .bed
                                .clamp(MIN_TERRAIN, MAX_TERRAIN - 1)
                                .min(grounds[k]);
                            let water = sample.water.clamp(bed + 1, MAX_TERRAIN).max(waters[k]);
                            if scenic || bed < grounds[k] || water > waters[k] {
                                grounds[k] = bed;
                                waters[k] = water;
                                rivers[k] = true;
                            }
                        }
                        HydroColumn::Bank { cap, levee } => {
                            if let Some(bank_cap) = cap {
                                // Orilla (talud seco): rebaja crestas colindantes sin poner agua ni
                                // marcar `rivers[k]`.
                                grounds[k] =
                                    grounds[k].min(bank_cap.clamp(MIN_TERRAIN, MAX_TERRAIN));
                            }
                            if let Some(levee_min) = levee {
                                // Caballón protector (vecino 4-conexo del agua): garantiza contención
                                // tras la relajación de pendiente y bloquea cuevas en ese muro sin
                                // alterar el significado de `rivers[k]`.
                                //
                                // Excepción: si la columna ya está sumergida con su lámina a la cota
                                // del río o por encima (mar o lago en la desembocadura), no hay nada
                                // que contener y subirla dejaría una fila de piedra dentro del agua.
                                // Se sigue marcando `levees[k]` para que las cuevas no abran el
                                // costado del cauce por debajo.
                                let submerged = grounds[k] < waters[k] && waters[k] >= levee_min;
                                if !submerged {
                                    grounds[k] =
                                        grounds[k].max(levee_min.clamp(MIN_TERRAIN, MAX_TERRAIN));
                                }
                                levees[k] = true;
                            }
                        }
                    }
                }
            }
            // El talud de orilla del río rebaja el terreno junto al cauce y puede destapar la
            // ribera de un lago contiguo: se restituye la cota exigida salvo en el propio cauce.
            for k in 0..SPAN * SPAN {
                if shores[k] > 0 && !rivers[k] {
                    grounds[k] = grounds[k].max(shores[k].min(MAX_TERRAIN));
                }
            }
        }

        // 3) Superficie y materiales por bioma, con la franja de transición ya resuelta.
        let transitions = transition_field(&climates);
        for j in 0..SPAN {
            for i in 0..SPAN {
                let k = j * SPAN + i;
                let g = grounds[k];
                let water = waters[k];
                let (x, z) = (ax0 + i as i32, az0 + j as i32);
                // Pendiente (materiales y vegetación) y desnivel hasta el vecino más bajo
                // (cara expuesta de la columna, para bandear la roca de la montaña).
                let (slope, drop) = local_relief(&grounds, i, j);
                let biome = climates[k].1;
                let warp = if biome == BiomeId::Alpine {
                    ((fbm2(x as f32 * 0.03, z as f32 * 0.03, seed ^ S_ALPINE_STRATA, 2) - 0.5)
                        * 14.0) as i8
                } else {
                    0
                };
                let (top, soil, soil_depth) = surface_materials(
                    SurfaceSite {
                        biome,
                        scenic: cols[k].scenic,
                        g,
                        water,
                        slope,
                        seed,
                        x,
                        z,
                    },
                    transitions[k],
                );
                let frozen = matches!(biome, BiomeId::Tundra | BiomeId::Alpine)
                    || (biome == BiomeId::Taiga && g >= biome::SNOW_LINE - 20);
                cols[k] = Column {
                    ground: g,
                    water,
                    top,
                    soil,
                    soil_depth,
                    biome,
                    karst: karst_at(x, z, seed),
                    frozen,
                    drop: drop.clamp(0, i16::MAX as i32) as i16,
                    warp,
                    // Solo cuando la capa talló un cauce en esta columna (F13-P7).
                    river: rivers.get(k).copied().unwrap_or(false),
                    levee: levees.get(k).copied().unwrap_or(false),
                    ..cols[k]
                };
            }
        }

        // 4) Árboles: anclas en rejilla con jitter sobre la columna final.
        let mut trees: Vec<TreeBlueprint> = Vec::new();
        const TREE_CELL: i32 = 5;
        cells(ax0, ax1, az0, az1, TREE_CELL, |cx, cz| {
            let h = hash2(cx, cz, seed ^ S_TREE);
            let (px, pz) = jitter(cx, cz, TREE_CELL, h);
            let (tx, tz) = (px as i32, pz as i32);
            let (i, j) = (tx - ax0, tz - az0);
            if i < 1 || j < 1 || i >= SPAN as i32 - 1 || j >= SPAN as i32 - 1 {
                return;
            }
            let k = j as usize * SPAN + i as usize;
            let c = cols[k];
            // La plantabilidad se decide con la **función pura** de la columna, no con
            // `c.top`: las columnas del margen pueden tener una mezcla de transición distinta
            // a la del plan vecino, y un árbol no puede cambiar de especie según quién lo
            // mire (la copa se estampa en las dos secciones).
            let (slope, _drop) = local_relief(&grounds, i as usize, j as usize);
            let noise = surface_noise(seed, tx, tz);
            let site = SurfaceSite {
                biome: c.biome,
                scenic: c.scenic,
                g: c.ground,
                water: c.water,
                slope,
                seed,
                x: tx,
                z: tz,
            };
            let (pure_top, _, _) = base_surface(&noise, &site);
            if c.ground < c.water || !plantable(pure_top) {
                return;
            }
            // La vegetación ralea con la **altura** y con la **pendiente**: antes
            // `tree_density` solo miraba el bioma, así que los árboles subían hasta la nieve y
            // una ladera vertical salía tan boscosa como el llano.
            let attenuation = altitude_factor(c.ground) * slope_factor(slope);
            let density = c
                .scenic
                .map_or_else(|| tree_density(c.biome, c.ground), regions::tree_density)
                * attenuation;
            if density <= 0.0 {
                return;
            }
            // Franja de transición: la especie del bioma vecino entra con probabilidad y las
            // densidades se mezclan, así que el borde del bosque no es una línea recta de
            // árboles iguales. La detección del vecino es una **función pura** de la columna
            // (no lee el plan): un árbol anclado en el margen tiene que dar la misma especie en
            // las dos secciones que comparten su copa.
            let mut species_biome = c.biome;
            let mut mixed = density;
            let neighbor = c
                .scenic
                .is_none()
                .then(|| neighbor_surface_biome(c.biome, seed, tx, tz, c.ground))
                .flatten();
            if let Some(other) = neighbor {
                let other_density = tree_density(other, c.ground) * attenuation;
                let fraction = 0.35;
                mixed = density * (1.0 - fraction) + other_density * fraction;
                if rnd(h, 11) < fraction {
                    species_biome = other;
                }
            }
            if mixed <= 0.0 || rnd(h, 3) > mixed {
                return;
            }
            let Some(species) = c.scenic.map_or_else(
                || species_for(species_biome, c.ground, h),
                |scenic| Some(regions::species(scenic)),
            ) else {
                return;
            };
            trees.push(trees::blueprint(h, species, tx, tz, c.ground + 1));
        });

        // 5) Estratos por altura (caliza en la banda de cuevas, roca oscura al fondo).
        // La tabla vive en `gen::strata` porque el render del horizonte necesita los mismos
        // materiales para pintar los acantilados lejanos: una sola fuente de verdad.
        let strata = strata_for(kind, seed).expect("mundo vertical");

        // 6) Resumen de contenido, agua uniforme y extensión de los árboles.
        let mut max_ground = i32::MIN;
        let mut water_min = i32::MAX;
        let mut rock_water_top = i32::MIN;
        let mut karst_any = false;
        let mut floating_sections = [false; SECTIONS];
        for j in 1..SPAN - 1 {
            for i in 1..SPAN - 1 {
                let c = &cols[j * SPAN + i];
                max_ground = max_ground.max(c.ground);
                water_min = water_min.min(c.water);
                rock_water_top = rock_water_top.max(c.ground).max(c.water);
                karst_any |= c.karst;
                if c.float_lo <= c.float_hi {
                    let from = (vertical::section_of(c.float_lo) - SY_MIN) as usize;
                    let to = (vertical::section_of(c.float_hi) - SY_MIN) as usize;
                    floating_sections[from..=to].fill(true);
                }
            }
        }
        let mut content = [false; SECTIONS];
        for (k, sy) in (SY_MIN..=SY_MAX).enumerate() {
            let y0 = sy * SEC as i32;
            content[k] = y0 <= rock_water_top || floating_sections[k];
        }
        // Los árboles también cuentan como contenido (copas por encima del terreno). Se usa
        // `reach` para que las piezas finas de P6b que sobresalen no caigan en una banda vacía.
        for tree in &trees {
            let from =
                (vertical::section_of(tree.reach[1]) - SY_MIN).clamp(0, SECTIONS_HIGH - 1) as usize;
            let to =
                (vertical::section_of(tree.reach[4]) - SY_MIN).clamp(0, SECTIONS_HIGH - 1) as usize;
            for flag in &mut content[from..=to] {
                *flag = true;
            }
        }
        let mut all_water = [false; SECTIONS];
        for (k, sy) in (SY_MIN..=SY_MAX).enumerate() {
            let y0 = sy * SEC as i32;
            let y1 = y0 + SEC as i32 - 1;
            // Una banda no es "agua uniforme" si hay árboles dentro (troncos en el agua).
            let tree_here = trees.iter().any(|t| {
                t.reach[1] <= y1
                    && t.reach[4] >= y0
                    && t.reach[3] >= ox
                    && t.reach[0] < ox + SEC as i32
                    && t.reach[5] >= oz
                    && t.reach[2] < oz + SEC as i32
            });
            all_water[k] =
                y0 > max_ground && y1 <= water_min && !tree_here && !floating_sections[k];
        }

        Self {
            sx,
            sz,
            ox,
            oz,
            cols,
            strata,
            trees,
            content,
            all_water,
            max_ground,
            karst_any,
            seed,
        }
    }

    /// Material de los estratos a una altura (por debajo del suelo).
    #[inline]
    fn strata_at(&self, y: i32) -> BlockId {
        self.strata.band(y)
    }

    /// Roca **global** de una fila (sin mirar la columna): es la que se rellena por planos.
    #[inline]
    fn row_material(&self, y: i32) -> BlockId {
        if y < 0 {
            if y < -128 {
                ROCK
            } else {
                STONE
            }
        } else {
            self.strata_at(y)
        }
    }

    /// Roca de una columna: estratos, bandas rojas (badlands) o roca apagada (agujas).
    #[inline]
    fn rock_at(&self, c: &Column, y: i32) -> BlockId {
        if c.muted {
            return if c.streak { ROCK } else { STONE };
        }
        if c.biome == BiomeId::Badlands && y >= 300 {
            return badlands_band(y, self.seed);
        }
        if y < 0 {
            return if y < -128 { ROCK } else { STONE };
        }
        self.strata_at(y)
    }

    /// Rellena la sección `sy` de esta columna (aire fuera de rango, como P2).
    pub fn section(&self, sy: i32) -> Section {
        self.section_with_shapes(sy).0
    }

    /// P6b: la sección `sy` y sus **formas generadas** (ramas finas y pie de los troncos),
    /// `None` si no tiene ninguna. Los bloques son exactamente los de [`Self::section`].
    pub fn section_with_shapes(&self, sy: i32) -> (Section, Option<Arc<ShapeSection>>) {
        if !(SY_MIN..=SY_MAX).contains(&sy) {
            return (Section::uniform(AIR), None);
        }
        let k = (sy - SY_MIN) as usize;
        if !self.content[k] {
            return (Section::uniform(AIR), None);
        }
        if self.all_water[k] {
            return (Section::uniform(WATER), None);
        }
        let y0 = sy * SEC as i32;
        let y1 = y0 + SEC as i32 - 1;
        let bedrock_top = MIN_Y + BEDROCK_LAYERS - 1;
        // Piedra maciza profunda y sin cuevas: la sección más barata posible.
        if y1 < 0 && y0 > bedrock_top && !self.karst_any {
            return (Section::uniform(STONE), None);
        }

        // Roca por filas (los estratos solo dependen de y): relleno plano y luego correcciones
        // por columna, igual que P2. Las columnas con roca propia (badlands, agujas) se
        // corrigen solo en su tramo de roca.
        let mut rows = [STONE; SEC];
        for (ly, cell) in rows.iter_mut().enumerate() {
            *cell = self.row_material(y0 + ly as i32);
        }
        let mut raw = vec![AIR; SEC_VOLUME];
        for (plane, &mat) in raw.chunks_exact_mut(STRIDE).zip(rows.iter()) {
            plane.fill(mat);
        }
        // Fondo no minable.
        if y0 <= bedrock_top {
            let last = (bedrock_top.min(y1) - y0).max(0) as usize;
            for plane in raw.chunks_exact_mut(STRIDE).take(last + 1) {
                plane.fill(ROCK);
            }
        }
        for lz in 0..SEC {
            for lx in 0..SEC {
                let c = &self.cols[(lz + BORDER as usize) * SPAN + lx + BORDER as usize];
                let base = lz * SEC + lx;
                let rock_top = c.ground - c.soil_depth;
                // Roca propia de la columna: bandas rojas de badlands o roca apagada de agujas.
                let terraced =
                    c.biome == BiomeId::Badlands || c.scenic == Some(ScenicBiome::TerracedPlateaus);
                let own_rock = c.muted || (terraced && rock_top >= 300);
                if own_rock {
                    let from = (y0.max(bedrock_top + 1) - y0).max(0);
                    let to = rock_top.min(y1) - y0;
                    if to >= from {
                        for ly in from..=to {
                            let y = y0 + ly;
                            raw[base + ly as usize * STRIDE] = if c.muted {
                                if c.streak {
                                    ROCK
                                } else {
                                    STONE
                                }
                            } else {
                                badlands_band(y, self.seed)
                            };
                        }
                    }
                }
                // Suelo y superficie.
                if c.top != AIR && c.ground >= y0 {
                    if c.soil_depth > 0 {
                        let s_lo = (c.ground - c.soil_depth + 1).max(y0);
                        let s_hi = (c.ground - 1).min(y1);
                        if s_hi >= s_lo {
                            fill_column(
                                &mut raw,
                                base,
                                (s_lo - y0) as usize,
                                (s_hi - y0) as usize,
                                c.soil,
                            );
                        }
                    }
                    if c.ground <= y1 {
                        raw[base + (c.ground - y0) as usize * STRIDE] = c.top;
                    }
                } else if c.top == AIR && (y0..=y1).contains(&c.ground) {
                    // Roca expuesta en pendiente: conserva la roca de su columna.
                    raw[base + (c.ground - y0) as usize * STRIDE] = if own_rock {
                        if c.muted {
                            if c.streak {
                                ROCK
                            } else {
                                STONE
                            }
                        } else {
                            badlands_band(c.ground, self.seed)
                        }
                    } else {
                        rows[(c.ground - y0) as usize]
                    };
                }
                // Estratos de la alta montaña en la **cara expuesta**: la ladera enseña una
                // secuencia de bandas de roca de 4 bloques con desfase por columna, en vez de
                // una masa de un solo color. Se escribe solo el tramo que asoma sobre el vecino
                // más bajo (`drop`), que es lo que se ve desde fuera; el resto de la roca se
                // queda con los estratos globales (baratos, rellenos por filas).
                if c.warp != 0 && c.drop > 0 {
                    let f_lo = (c.ground - c.drop as i32).max(y0).max(bedrock_top + 1);
                    let f_hi = (c.ground - 1).min(y1);
                    if f_hi >= f_lo {
                        for ly in (f_lo - y0) as usize..=(f_hi - y0) as usize {
                            let at = base + ly * STRIDE;
                            if raw[at] != AIR && raw[at] != WATER {
                                raw[at] =
                                    alpine_band(y0 + ly as i32 + i32::from(c.warp), self.seed);
                            }
                        }
                    }
                }
                // Agua del suelo al nivel de agua de la columna (hielo en la superficie si
                // el bioma es frío).
                let w_lo = (c.ground + 1).max(y0);
                let w_hi = c.water.min(y1);
                if w_hi >= w_lo {
                    let frozen_row = if c.frozen && c.water >= y0 && c.water <= y1 {
                        Some((c.water - y0) as usize)
                    } else {
                        None
                    };
                    fill_column(
                        &mut raw,
                        base,
                        (w_lo - y0) as usize,
                        (w_hi - y0) as usize,
                        WATER,
                    );
                    if let Some(ly) = frozen_row {
                        if ly < SEC {
                            raw[base + ly * STRIDE] = ICE;
                        }
                    }
                }
                // Aire por encima del agua (y del suelo).
                let a_lo = (c.ground.max(c.water) + 1).max(y0);
                if a_lo <= y1 {
                    fill_column(&mut raw, base, (a_lo - y0) as usize, SEC - 1, AIR);
                }
                if c.arch && !c.river && !c.levee {
                    let lo = (SEA_LEVEL - 3).max(y0);
                    // Se conserva el techo y el suelo de cualquier cauce cercano.
                    let hi = (SEA_LEVEL + 12).min(y1).min(c.ground - 3);
                    let x = self.ox + lx as i32;
                    let z = self.oz + lz as i32;
                    for y in lo..=hi {
                        if regions::marine_arch(x, y, z, self.seed) {
                            raw[base + (y - y0) as usize * STRIDE] =
                                if y <= c.water { WATER } else { AIR };
                        }
                    }
                }
                // Pilar flotante por encima del agua.
                if c.float_lo <= c.float_hi {
                    let f_lo = c.float_lo.max(y0).max(c.water + 1);
                    let f_hi = c.float_hi.min(y1);
                    if f_hi >= f_lo {
                        for ly in (f_lo - y0) as usize..=(f_hi - y0) as usize {
                            let y = y0 + ly as i32;
                            raw[base + ly * STRIDE] = if y == c.float_hi {
                                grass_of(c.biome)
                            } else if y >= c.float_hi - 2 {
                                DIRT
                            } else {
                                self.rock_at(c, y)
                            };
                        }
                    }
                }
            }
        }
        self.carve_caves(sy, y0, y1, bedrock_top, &mut raw);
        for tree in &self.trees {
            if tree.touches(self.ox, y0, y1, self.oz) {
                self.stamp_tree(tree, y0, &mut raw);
            }
        }
        let shapes = self.stamp_fine(y0, y1, &raw);
        (Section::from_raw(&raw), shapes)
    }

    /// P6b: piezas finas de los árboles que tocan la sección (ver [`stamp_fine_at`]).
    fn stamp_fine(&self, y0: i32, y1: i32, raw: &[BlockId]) -> Option<Arc<ShapeSection>> {
        stamp_fine_at(self.ox, self.oz, &self.trees, y0, y1, raw)
    }

    /// Talla las cuevas de P2 (banda caliza) y las grandes cámaras profundas.
    fn carve_caves(&self, sy: i32, y0: i32, y1: i32, bedrock_top: i32, raw: &mut [BlockId]) {
        if !self.karst_any || y1 < MIN_Y + BEDROCK_LAYERS || y0 > self.max_ground - ROOF_LAYERS {
            return;
        }
        // En la banda caliza se usan las dos retículas (cuevas de P2 + cámaras); en la banda
        // profunda, solo las cámaras grandes, muestreadas en celdas de 4 bloques (el campo de
        // 16 varía despacio y así se talla 4× más rápido).
        let deep_band = y1 < biome::DEEP_TOP;
        let field = if deep_band {
            None
        } else {
            Some(CaveField::build(self.sx, sy, self.sz, self.seed, S_CAVE, 8))
        };
        let big = if y0 < biome::DEEP_TOP {
            Some(CaveField::build(
                self.sx, sy, self.sz, self.seed, S_BIGCAVE, 16,
            ))
        } else {
            None
        };
        // Ejes precalculados: el muestreo por celda ya solo hace aritmética de interpolación.
        let field_axes: Vec<(usize, f32)> = match field.as_ref() {
            Some(field) => (0..SEC).map(|v| field.axis(v)).collect(),
            None => Vec::new(),
        };
        let big_axes: Vec<(usize, f32)> = match big.as_ref() {
            Some(field) => (0..SEC).map(|v| field.axis(v)).collect(),
            None => Vec::new(),
        };
        // Celda de tallado: 2 bloques en la banda caliza (cuevas pequeñas) y 4 en la profunda
        // (cámaras grandes). Es una decisión de coste declarada: el campo de 16 varía despacio.
        let cell = if deep_band { 4 } else { CAVE_CELL };
        let threshold = if deep_band {
            BIG_CAVE_THRESHOLD
        } else {
            CAVE_THRESHOLD
        };
        let mut carved = 0usize;
        for lz in 0..SEC {
            let (iz, tz) = field_axes.get(lz).copied().unwrap_or((0, 0.0));
            let (biz, btz) = big_axes.get(lz).copied().unwrap_or((0, 0.0));
            for lx in 0..SEC {
                let c = &self.cols[(lz + BORDER as usize) * SPAN + lx + BORDER as usize];
                // F13-P7: el cauce de un río no se talla. El fondo queda sólido y el agua
                // del río nunca cuelga sobre una cueva (una vecina puede abrirse en el talud).
                if !c.karst || c.river || c.levee {
                    continue;
                }
                let carve_top = (c.ground - ROOF_LAYERS).min(y1);
                let base = lz * SEC + lx;
                let (ix, tx) = field_axes.get(lx).copied().unwrap_or((0, 0.0));
                let (bix, btx) = big_axes.get(lx).copied().unwrap_or((0, 0.0));
                // Jitter del umbral **por columna** (un hash2 por columna kárstica): desplaza
                // la isosuperficie del campo entre columnas vecinas, así que el fondo y las
                // paredes de la sala dejan de ser superficies lisas y aparecen pilares,
                // repisas y recovecos a escala de bloque.
                let jitter = (rnd(
                    hash2(
                        self.ox + lx as i32,
                        self.oz + lz as i32,
                        self.seed ^ S_CAVE_JITTER,
                    ),
                    1,
                ) - 0.5)
                    * 0.06;
                let column_threshold = threshold + jitter;
                for cy in 0..(SEC / cell) {
                    let ly = cy * cell;
                    let y = y0 + ly as i32;
                    if y > carve_top || y <= bedrock_top {
                        continue;
                    }
                    let mut value = -1.0;
                    if let Some(field) = field.as_ref() {
                        value = field.sample_axes((ix, tx), field_axes[ly], (iz, tz));
                    }
                    if let Some(big) = big.as_ref() {
                        let big_value = big.sample_axes((bix, btx), big_axes[ly], (biz, btz));
                        value = value.max(big_value);
                    }
                    if value <= column_threshold {
                        continue;
                    }
                    for extra in 0..cell {
                        let ly = ly + extra;
                        if ly >= SEC || y0 + ly as i32 > carve_top {
                            break;
                        }
                        let at = base + ly * STRIDE;
                        let b = raw[at];
                        if b != AIR && b != WATER {
                            raw[at] = AIR;
                            carved += 1;
                        }
                    }
                }
            }
        }
        if carved > 0 {
            self.decorate_caves(y0, bedrock_top, raw);
        }
    }

    /// Estalactitas (caliza) y cristales (caverna profunda) en techos y suelos de cueva.
    fn decorate_caves(&self, y0: i32, bedrock_top: i32, raw: &mut [BlockId]) {
        if y0 > biome::CAVE_TOP {
            return;
        }
        let deep = y0 < biome::DEEP_TOP;
        for lz in 0..SEC {
            for lx in 0..SEC {
                let c = &self.cols[(lz + BORDER as usize) * SPAN + lx + BORDER as usize];
                // Las columnas del cauce no tienen cueva que decorar (F13-P7).
                if !c.karst || c.river || c.levee {
                    continue;
                }
                let base = lz * SEC + lx;
                // Techo: primera celda de aire con sólido justo encima.
                let mut ceiling: Option<i32> = None;
                // Hasta SEC-1: el sólido que hace de techo tiene que estar **en la sección**;
                // si el techo cae en la sección de arriba no se decora desde aquí (lo hará
                // esa sección, con el mismo hash global).
                for ly in (1..SEC - 1).rev() {
                    let y = y0 + ly as i32;
                    if y > c.ground - ROOF_LAYERS || y <= bedrock_top {
                        continue;
                    }
                    let here = raw[base + ly * STRIDE];
                    let above = raw[base + (ly + 1) * STRIDE];
                    if here == AIR && above != AIR {
                        ceiling = Some(ly as i32);
                        break;
                    }
                }
                if let Some(ly) = ceiling {
                    let (x, z) = (self.ox + lx as i32, self.oz + lz as i32);
                    let y = y0 + ly;
                    let h = hash3(x, y, z, self.seed ^ 0x5EED_0042);
                    // 2..6 bloques (antes 1..4): una estalactita corta no se lee ni de cerca.
                    let length = 2 + (h % 5) as i32;
                    // ~83 % de las columnas de techo cuelgan algo: el techo de una cueva de
                    // caliza es una cortina de goterones, no un plano liso con pinchos raros.
                    let chance = h % 6 < 5;
                    // La condicion de altura excluia TAMBIEN la caverna profunda: con
                    // "y >= DEEP_TOP + 2" y la banda profunda en "y < 64" ahi no colgaba nunca
                    // nada (solo habia cristales de suelo). En la banda profunda se permite el
                    // techo (los cristales cuelgan igual que en la caliza, con su propio hash) y
                    // en la caliza se mantiene la regla original del borde inferior.
                    let allowed = if deep {
                        y > bedrock_top
                    } else {
                        y >= biome::DEEP_TOP + 2
                    };
                    if chance && allowed {
                        let mat = if deep { CRYSTAL } else { LIMESTONE };
                        for step in 1..=length {
                            let ly2 = ly - step;
                            if ly2 < 0 {
                                break;
                            }
                            let at = base + ly2 as usize * STRIDE;
                            if raw[at] != AIR {
                                break;
                            }
                            raw[at] = mat;
                        }
                        // Colada de 2×2: una de cada seis celdas de 2 bloques. El ancla está en
                        // la celda **par** (x, z) a propósito: las cuatro columnas caen en la
                        // misma sección (las secciones empiezan en múltiplo de 32, que es par),
                        // así que la columna nunca se corta en el borde de la sección.
                        let colada = x.rem_euclid(2) == 0
                            && z.rem_euclid(2) == 0
                            && hash3(x.div_euclid(2), y, z.div_euclid(2), self.seed ^ S_COLADA)
                                .is_multiple_of(6);
                        if colada && lx + 1 < SEC && lz + 1 < SEC {
                            for (dx, dz) in [(1usize, 0usize), (0, 1), (1, 1)] {
                                let neighbor = (lz + dz) * SEC + (lx + dx);
                                for step in 1..=length {
                                    let ly2 = ly - step;
                                    if ly2 < 0 {
                                        break;
                                    }
                                    let at = neighbor + ly2 as usize * STRIDE;
                                    if raw[at] != AIR {
                                        break;
                                    }
                                    raw[at] = mat;
                                }
                            }
                        }
                    }
                }
                // Suelo: primera celda de aire con sólido justo debajo.
                let mut floor: Option<usize> = None;
                for ly in 1..SEC {
                    let y = y0 + ly as i32;
                    if y > c.ground - ROOF_LAYERS || y <= bedrock_top {
                        continue;
                    }
                    let here = raw[base + ly * STRIDE];
                    let below = raw[base + (ly - 1) * STRIDE];
                    if here == AIR && below != AIR {
                        floor = Some(ly);
                        break;
                    }
                }
                if let Some(ly) = floor {
                    let (x, z) = (self.ox + lx as i32, self.oz + lz as i32);
                    let y = y0 + ly as i32;
                    let h = hash3(x, y, z, self.seed ^ 0x5EED_0043);
                    // 1..4 bloques y ~60 % de las columnas de suelo: la estalagmita se ve al
                    // caminar por la cueva sin llenar el suelo de pinchos.
                    let length = 1 + (h % 4) as i32;
                    let chance = h % 5 < 3;
                    if chance {
                        let mat = if deep { CRYSTAL } else { LIMESTONE };
                        for step in 0..length {
                            let ly2 = ly + step as usize;
                            if ly2 >= SEC {
                                break;
                            }
                            let at = base + ly2 * STRIDE;
                            if raw[at] != AIR {
                                break;
                            }
                            raw[at] = mat;
                        }
                    }
                }
            }
        }
    }

    /// Estampa un árbol en la sección (ver [`stamp_tree_at`]).
    fn stamp_tree(&self, tree: &TreeBlueprint, y0: i32, raw: &mut [BlockId]) {
        stamp_tree_at(self.ox, self.oz, tree, y0, raw);
    }

    /// Altura del terreno de una columna del núcleo.
    pub fn ground_at(&self, lx: i32, lz: i32) -> i32 {
        let i = (lx + BORDER).clamp(0, SPAN as i32 - 1) as usize;
        let j = (lz + BORDER).clamp(0, SPAN as i32 - 1) as usize;
        self.cols[j * SPAN + i].ground
    }

    /// Cota de la lámina de agua de una columna del núcleo (hay agua si supera el terreno).
    pub fn water_at(&self, lx: i32, lz: i32) -> i32 {
        let i = (lx + BORDER).clamp(0, SPAN as i32 - 1) as usize;
        let j = (lz + BORDER).clamp(0, SPAN as i32 - 1) as usize;
        self.cols[j * SPAN + i].water
    }

    /// Bioma de superficie de una columna del núcleo.
    pub fn biome_at(&self, lx: i32, lz: i32) -> BiomeId {
        let i = (lx + BORDER).clamp(0, SPAN as i32 - 1) as usize;
        let j = (lz + BORDER).clamp(0, SPAN as i32 - 1) as usize;
        self.cols[j * SPAN + i].biome
    }

    /// Bioma efectivo, incluidos los seis biomas nuevos en un plan de Paisaje.
    pub fn world_biome_at(&self, lx: i32, lz: i32) -> WorldBiome {
        let i = (lx + BORDER).clamp(0, SPAN as i32 - 1) as usize;
        let j = (lz + BORDER).clamp(0, SPAN as i32 - 1) as usize;
        let column = self.cols[j * SPAN + i];
        column
            .scenic
            .map_or(WorldBiome::Classic(column.biome), WorldBiome::Scenic)
    }

    /// Árboles cuyo ancla cae en el área del plan (para pruebas y ejemplos).
    pub fn trees(&self) -> &[TreeBlueprint] {
        &self.trees
    }

    /// Coordenada X del primer bloque de la columna de secciones.
    #[inline]
    pub fn ox(&self) -> i32 {
        self.ox
    }

    /// Coordenada Z del primer bloque de la columna de secciones.
    #[inline]
    pub fn oz(&self) -> i32 {
        self.oz
    }
}

/// Rellena el tramo `[from, to]` (índices locales de y) de una columna del array lineal.
#[inline]
fn fill_column(raw: &mut [BlockId], base: usize, from: usize, to: usize, mat: BlockId) {
    let mut at = base + from * STRIDE;
    for _ in from..=to {
        raw[at] = mat;
        at += STRIDE;
    }
}

/// ¿El material admite un árbol encima?
pub(crate) fn plantable(top: BlockId) -> bool {
    // Se compara el **material canónico** (estado 0): el estado no cambia qué es plantable.
    let m = crate::material_id(top);
    matches!(
        m,
        m if m == GRASS
            || m == GRASS_MEADOW
            || m == GRASS_COLD
            || m == GRASS_JUNGLE
            || m == GRASS_DRY
            || m == SAND
            || m == SAND_RED
            || m == DIRT_RED
            || m == DIRT
    )
}

/// Estampa un árbol en la sección (solo dentro de sus límites).
fn stamp_tree_at(ox: i32, oz: i32, tree: &TreeBlueprint, y0: i32, raw: &mut [BlockId]) {
    for part in &tree.parts {
        let (px0, py0, pz0) = (part.x, part.y, part.z);
        let (px1, py1, pz1) = (
            part.x + i32::from(part.size[0]) - 1,
            part.y + i32::from(part.size[1]) - 1,
            part.z + i32::from(part.size[2]) - 1,
        );
        let x0 = px0.max(ox);
        let x1 = px1.min(ox + SEC as i32 - 1);
        let z0 = pz0.max(oz);
        let z1 = pz1.min(oz + SEC as i32 - 1);
        let ya0 = py0.max(y0);
        let ya1 = py1.min(y0 + SEC as i32 - 1);
        if x0 > x1 || z0 > z1 || ya0 > ya1 {
            continue;
        }
        // P6b: las ramas se dibujan con piezas finas (`stamp_fine`); su parte lógica no
        // escribe bloques.
        if part.kind == PartKind::Branch {
            continue;
        }
        let wood = matches!(
            part.kind,
            PartKind::Trunk | PartKind::Root | PartKind::Cactus
        );
        for y in ya0..=ya1 {
            for z in z0..=z1 {
                for x in x0..=x1 {
                    let i = ((y - y0) as usize) * STRIDE
                        + ((z - oz) as usize) * SEC
                        + (x - ox) as usize;
                    let current = raw[i];
                    let replace = if current == AIR {
                        true
                    } else if wood {
                        is_leaves(current)
                    } else {
                        false
                    };
                    if replace {
                        raw[i] = part.material;
                    }
                }
            }
        }
    }
}

/// P6b: escribe las piezas finas de los árboles que tocan la sección en una capa de
/// formas. Cada pieza vive en una sola celda; solo se pone sobre aire u hojas (nunca sobre
/// terreno ni tronco), una pieza que se solaparía con otra se descarta entera, y el pie del
/// tronco solo se pone si debajo hay algo (en ladera no flota). Determinista: el orden es el
/// de los árboles y el de sus piezas.
fn stamp_fine_at(
    ox: i32,
    oz: i32,
    trees: &[TreeBlueprint],
    y0: i32,
    y1: i32,
    raw: &[BlockId],
) -> Option<Arc<ShapeSection>> {
    let inside = |c: [i32; 3]| {
        (ox..ox + SEC as i32).contains(&c[0])
            && (y0..=y1).contains(&c[1])
            && (oz..oz + SEC as i32).contains(&c[2])
    };
    let raw_at = |c: [i32; 3]| {
        raw[((c[1] - y0) as usize) * STRIDE + ((c[2] - oz) as usize) * SEC + (c[0] - ox) as usize]
    };
    let mut builder = ShapeSectionBuilder::default();
    for tree in trees {
        if tree.fine.is_empty() || !tree.touches(ox, y0, y1, oz) {
            continue;
        }
        for fine in &tree.fine {
            let c = fine.cell();
            if !inside(c) {
                continue;
            }
            let current = raw_at(c);
            if current != AIR && !is_leaves(current) {
                continue;
            }
            if fine.kind == PartKind::Root {
                let below = [c[0], c[1] - 1, c[2]];
                if inside(below) && raw_at(below) == AIR {
                    continue;
                }
            }
            let local = [(c[0] - ox) as u8, (c[1] - y0) as u8, (c[2] - oz) as u8];
            let min = std::array::from_fn(|a| (fine.origin[a] - c[a] * 16) as u8);
            // La celda de hojas que atraviesa una rama queda como rama + aire; una pieza que se
            // solaparía con otra de la misma celda se descarta entera.
            let _ = builder.place(local, min, fine.size, fine.material);
        }
    }
    builder.build().map(Arc::new)
}

/// Escaparate de árboles (evidencia visual de P6b): estampa `trees` sobre una sección de
/// terreno `ground` con **las mismas reglas** que el mundo (bloques con [`stamp_tree_at`] y
/// piezas finas con [`stamp_fine_at`]). `ground(x, y, z)` da el bloque de mundo antes de los
/// árboles.
pub fn showcase_section(
    section: [i32; 3],
    ground: impl Fn(i32, i32, i32) -> BlockId,
    trees: &[TreeBlueprint],
) -> (Section, Option<Arc<ShapeSection>>) {
    let (ox, y0, oz) = (
        section[0] * SEC as i32,
        section[1] * SEC as i32,
        section[2] * SEC as i32,
    );
    let y1 = y0 + SEC as i32 - 1;
    let mut raw = vec![AIR; SEC * SEC * SEC];
    for ly in 0..SEC {
        for lz in 0..SEC {
            for lx in 0..SEC {
                raw[ly * STRIDE + lz * SEC + lx] =
                    ground(ox + lx as i32, y0 + ly as i32, oz + lz as i32);
            }
        }
    }
    for tree in trees {
        if tree.touches(ox, y0, y1, oz) {
            stamp_tree_at(ox, oz, tree, y0, &mut raw);
        }
    }
    let shapes = stamp_fine_at(ox, oz, trees, y0, y1, &raw);
    (Section::from_raw(&raw), shapes)
}

/// ¿El material del bloque es alguna de las hojas del catálogo?
fn is_leaves(b: BlockId) -> bool {
    let m = crate::material_id(b);
    matches!(
        m,
        m if m == LEAVES
            || m == LEAVES_BIRCH
            || m == LEAVES_PINE
            || m == LEAVES_JUNGLE
            || m == LEAVES_ACACIA
            || m == LEAVES_PALM
            || m == LEAVES_SWAMP
    )
}

/// Hierba de un bioma (para los pilares flotantes de Paisaje).
pub(crate) fn grass_of(biome: BiomeId) -> BlockId {
    match biome {
        BiomeId::Meadow => GRASS_MEADOW,
        BiomeId::DeciduousForest => GRASS,
        BiomeId::Taiga | BiomeId::Tundra | BiomeId::Alpine => GRASS_COLD,
        BiomeId::Jungle | BiomeId::Swamp => GRASS_JUNGLE,
        BiomeId::Savanna => GRASS_DRY,
        _ => GRASS,
    }
}

/// Ruidos por columna que deciden la **superficie**: parcelas coherentes, no moteado.
///
/// Los dos campos usan frecuencias de decenas de bloques (λ ≈ 22 y λ ≈ 9) para que las
/// calvas, la nieve y la roca formen **parcelas legibles**. Antes se elegían con un fBm de
/// λ ≈ 50 y un `fine > 0.55`: lo primero hacía calvas de cientos de columnas y lo segundo un
/// tablero de 1 bloque (visto en la evidencia visual, §13 del documento).
#[derive(Clone, Copy)]
pub(crate) struct SurfaceNoise {
    /// Parcelas de material (calvas, arena roja, nieve, hojarasca): λ ≈ 22 bloques.
    patch: f32,
    /// Borde de las parcelas y moteado fino: λ ≈ 9 bloques.
    edge: f32,
    /// Valor por columna para variar dentro de una parcela (no es ruido blanco de textura).
    pick: u32,
}

/// Entradas de superficie de una columna (todo lo que no es ruido ni transición).
///
/// Va en una estructura para no arrastrar siete parámetros por las funciones de material
/// (el límite de `clippy::too_many_arguments` es 7) y para que el mismo paquete se pueda
/// reutilizar tal cual en la prueba de plantabilidad de los árboles.
#[derive(Clone, Copy)]
pub(crate) struct SurfaceSite {
    /// Bioma de superficie de la columna.
    pub(crate) biome: BiomeId,
    pub(crate) scenic: Option<ScenicBiome>,
    /// Último bloque sólido de la columna.
    pub(crate) g: i32,
    /// Altura del agua (inclusive); `<= g` si no hay.
    pub(crate) water: i32,
    /// Pendiente local en bloques por columna.
    pub(crate) slope: i32,
    /// Semilla del mundo.
    pub(crate) seed: u32,
    /// Coordenada X global.
    pub(crate) x: i32,
    /// Coordenada Z global.
    pub(crate) z: i32,
}

/// Muestrea los ruidos de superficie de una columna (función pura de `(x, z, seed)`).
#[inline]
pub(crate) fn surface_noise(seed: u32, x: i32, z: i32) -> SurfaceNoise {
    let (fx, fz) = (x as f32, z as f32);
    SurfaceNoise {
        patch: fbm2(fx * 0.045, fz * 0.045, seed ^ S_PATCH, 2),
        edge: fbm2(fx * 0.11, fz * 0.11, seed ^ S_PATCH ^ 0x9E37, 2),
        pick: hash2(x, z, seed ^ S_CALVA),
    }
}

/// Perturba el umbral de una parcela con el borde fino: las fronteras dejan de ser contornos
/// suaves de un solo ruido y se rizan a escala de 4-9 bloques (parcelas, no tablero).
#[inline]
fn patch_field(n: &SurfaceNoise, amplitude: f32) -> f32 {
    n.patch + (n.edge - 0.5) * amplitude
}

/// Franja de transición de una columna: bioma vecino y peso (0 = interior del bioma).
#[derive(Clone, Copy, Default)]
struct Transition {
    /// Id del bioma de clima más cercano distinto al propio (0 = sin vecino).
    other: u8,
    /// Peso de la mezcla (0..=255): crece hacia la frontera.
    weight: u8,
}

/// Distancias (columnas) a las que se busca el bioma vecino de una transición.
const TRANS_PROBES: [usize; 3] = [2, 4, 6];

/// Campo de transición del plan: para cada columna del **núcleo**, el bioma distinto más cercano.
///
/// Solo se miran las cuatro direcciones cardinales a 2, 4 y 6 columnas sobre los biomas **ya
/// calculados** del plan (nada de ruido nuevo), así que cuesta una lectura de array por sonda.
/// La franja resultante mide ~6 columnas. Se recorre solo el núcleo porque la superficie del
/// margen no se escribe en ninguna sección (los árboles deciden su especie con una función
/// pura, no con este campo): así el coste baja a la mitad y el borde sigue siendo coherente.
fn transition_field(climates: &[(Climate, BiomeId)]) -> Vec<Transition> {
    use core::cmp::Ordering;
    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    let mut field = vec![Transition::default(); SPAN * SPAN];
    for j in BORDER as usize..SPAN - BORDER as usize {
        for i in BORDER as usize..SPAN - BORDER as usize {
            let k = j * SPAN + i;
            let own = climates[k].1.as_u8();
            let mut found: Option<(u8, usize)> = None;
            'busca: for &distance in TRANS_PROBES.iter() {
                for &(dx, dz) in DIRS.iter() {
                    let ni = i as i32 + dx * distance as i32;
                    let nj = j as i32 + dz * distance as i32;
                    if !(0..SPAN as i32).contains(&ni) || !(0..SPAN as i32).contains(&nj) {
                        continue;
                    }
                    let other = climates[nj as usize * SPAN + ni as usize].1.as_u8();
                    // Solo biomas de clima: la costa, el océano y los subterráneos tienen su
                    // propia regla de material (arena, agua) y no se mezclan aquí.
                    if other != own && other < BiomeId::Coast.as_u8() {
                        found = Some((other, distance));
                        break 'busca;
                    }
                }
            }
            if let Some((other, distance)) = found {
                let weight = match distance.cmp(&4) {
                    Ordering::Less => 255,
                    Ordering::Equal => 160,
                    Ordering::Greater => 80,
                };
                field[k] = Transition { other, weight };
            }
        }
    }
    field
}

/// Material blando del bioma vecino para una mezcla de transición.
///
/// Nunca devuelve roca: la franja mezcla **superficie** (hierbas, tierra, arena), que es lo
/// que el ojo lee como "el bioma entra en el otro"; las paredes de roca se quedan del bioma
/// propio y la montaña no siembra piedra en la pradera.
#[inline]
fn soft_surface(biome: BiomeId) -> Option<BlockId> {
    Some(match biome {
        BiomeId::Meadow => GRASS_MEADOW,
        BiomeId::DeciduousForest => GRASS,
        BiomeId::Taiga => GRASS_COLD,
        BiomeId::Tundra => GRASS_COLD,
        BiomeId::Jungle => GRASS_JUNGLE,
        BiomeId::Savanna => GRASS_DRY,
        BiomeId::Desert => SAND,
        BiomeId::Badlands => SAND_RED,
        BiomeId::Swamp => GRASS_JUNGLE,
        _ => return None,
    })
}

/// Materiales de superficie y subsuelo de un bioma, **sin** mezcla de transición.
///
/// Función pura de la columna (bioma, altura, agua, pendiente y ruidos ya muestreados): la
/// usan el plan y la prueba de plantabilidad de los árboles, que no puede mirar datos del
/// plan vecino (ver `build`).
pub(crate) fn base_surface(n: &SurfaceNoise, site: &SurfaceSite) -> (BlockId, BlockId, i32) {
    let SurfaceSite {
        biome,
        scenic,
        g,
        water,
        slope,
        seed,
        x,
        z,
    } = *site;
    if g < water {
        // Fondo bajo el agua: arena en la orilla somera, grava mar adentro.
        if slope >= 3 && g >= water - 10 {
            return (ROCK, ROCK, 0);
        }
        if g >= water - 6 {
            return (SAND, SAND, 2);
        }
        return (GRAVEL, GRAVEL, 1);
    }
    // Pendiente fuerte: roca desnuda (los estratos deciden el material). El borde ya no es un
    // corte recto: a 3 bloques por columna decide el ruido de borde y a 4 o más es roca.
    if slope >= 4 || (slope == 3 && n.edge > 0.38) {
        return (AIR, AIR, 0);
    }
    if let Some(scenic) = scenic {
        return regions::surface_material(scenic, g, water);
    }
    let (mut top, soil, soil_depth) = match biome {
        BiomeId::Alpine => alpine_surface(n, g, seed, x, z),
        BiomeId::Tundra => {
            let snow = g >= biome::SNOW_LINE - 120 || patch_field(n, 0.10) > 0.46;
            let top = if snow { SNOW } else { GRASS_COLD };
            (top, DIRT, 1 + (n.pick % 2) as i32)
        }
        BiomeId::Taiga => {
            let snow =
                (g >= biome::SNOW_LINE - 60 && patch_field(n, 0.10) > 0.5) || g >= biome::SNOW_LINE;
            let top = if snow { SNOW } else { GRASS_COLD };
            (top, DIRT, 3)
        }
        BiomeId::Meadow => {
            // Calva de tierra: parcela de decenas de columnas, no de cientos.
            let bare = patch_field(n, 0.14) > 0.72;
            let top = if bare && n.edge > 0.76 {
                STONE
            } else if bare {
                DIRT
            } else {
                GRASS_MEADOW
            };
            (top, DIRT, 3)
        }
        BiomeId::DeciduousForest => {
            let bare = patch_field(n, 0.14) > 0.74;
            let top = if bare && n.edge > 0.78 {
                STONE
            } else if bare {
                DIRT
            } else {
                GRASS
            };
            (top, DIRT, 3 + (n.pick % 2) as i32)
        }
        BiomeId::Jungle => {
            let bare = patch_field(n, 0.14) > 0.74;
            let top = if bare && n.edge > 0.80 {
                STONE
            } else if bare {
                DIRT
            } else {
                GRASS_JUNGLE
            };
            (top, DIRT, 3)
        }
        BiomeId::Savanna => {
            let bare = patch_field(n, 0.14) > 0.66;
            let top = if bare { DIRT_RED } else { GRASS_DRY };
            (top, DIRT, 3)
        }
        BiomeId::Desert => {
            let red = patch_field(n, 0.14) > 0.62;
            let top = if red { SAND_RED } else { SAND };
            (top, top, 4 + (n.pick % 2) as i32)
        }
        BiomeId::Badlands => {
            let top = if patch_field(n, 0.14) > 0.56 {
                DIRT_RED
            } else {
                SAND_RED
            };
            (top, DIRT_RED, 2)
        }
        BiomeId::Swamp => {
            if g <= SEA_LEVEL + 1 {
                (SAND, DIRT, 1)
            } else {
                (GRASS_JUNGLE, DIRT, 2)
            }
        }
        BiomeId::Coast => {
            let dune = g > SEA_LEVEL + 2 && patch_field(n, 0.14) > 0.62;
            let top = if dune { GRASS_DRY } else { SAND };
            (top, SAND, 3)
        }
        BiomeId::Ocean => (SAND, SAND, 2),
        BiomeId::CaveLimestone | BiomeId::DeepCavern => (AIR, AIR, 0),
    };
    // Dithering determinista en el borde de un escalón de 1-2 bloques. En una ladera suave
    // casi todo lo que se ve del borde es la cara lateral del bloque superior, así que la
    // línea de contorno se lee continua; cambiar el material del borde mota a mota (dentro
    // de un parche coherente de `edge`) la rompe sin tocar el relieve. El jitter de altura
    // ±1 por columna se probó y empeoró (§13 del documento).
    if (1..=2).contains(&slope) {
        let probability = (0.10 + 0.13 * slope as f32) * (0.40 + 0.80 * n.edge);
        if rnd(hash3(x, g, z, seed ^ S_DITHER), 1) < probability {
            top = edge_material(biome, top);
        }
    }
    (top, soil, soil_depth)
}

/// Materiales de la columna con el ruido ya muestreado y la mezcla de transición.
#[inline]
fn surface_materials(site: SurfaceSite, transition: Transition) -> (BlockId, BlockId, i32) {
    let n = surface_noise(site.seed, site.x, site.z);
    let mut surface = base_surface(&n, &site);
    // Transición: en la franja de ~6 columnas junto a otro bioma, la superficie se mezcla
    // con la suya. La probabilidad crece hacia la frontera (peso por distancia) y se agrupa
    // en parcelas (`patch`), así que el borde queda moteado de forma coherente, no en ruido
    // de una columna. Solo se mezcla superficie blanda sobre superficie blanda: la roca no
    // invade la hierba ni al revés.
    if transition.weight > 0 && site.g >= site.water && soft_surface_is(surface.0) {
        if let Some(other) = BiomeId::from_u8(transition.other) {
            if let Some(soft) = soft_surface(other) {
                let weight = f32::from(transition.weight) / 255.0;
                let probability = weight * (0.35 + 0.65 * n.patch);
                if rnd(hash3(site.x, site.g, site.z, site.seed ^ S_TRANS), 1) < probability {
                    surface.0 = soft;
                }
            }
        }
    }
    surface
}

/// ¿Es una superficie "blanda" (la que se deja mezclar en una transición)?
#[inline]
fn soft_surface_is(top: BlockId) -> bool {
    plantable(top) || crate::material_id(top) == SNOW
}

/// Superficie de la alta montaña: nieve con lenguas, canchales y roca en parcelas.
///
/// La nieve no se decide con una cota recta: dos ruidos de baja frecuencia (λ ≈ 90 y el rizo
/// de las parcelas) desplazan la línea por columna, así que el borde forma dedos y neveros.
/// La roca varía en dos escalas (canchal de gravilla en las faldas y parcelas de estrato)
/// para que la montaña no sea una masa de un solo material.
fn alpine_surface(n: &SurfaceNoise, g: i32, seed: u32, x: i32, z: i32) -> (BlockId, BlockId, i32) {
    let (fx, fz) = (x as f32, z as f32);
    let tongues =
        (fbm2(fx * 0.011, fz * 0.011, seed ^ S_SNOW_EDGE, 2) - 0.5) * 70.0 + (n.patch - 0.5) * 26.0;
    let snow_line = biome::SNOW_LINE as f32 + tongues;
    let nevero = g >= biome::SNOW_LINE - 90 && n.patch > 0.60 && n.edge > 0.42;
    if g as f32 >= snow_line || nevero {
        return (SNOW, STONE, 0);
    }
    let scree = n.edge;
    let strat = fbm2(fx * 0.028, fz * 0.028, seed ^ S_ALPINE_ROCK, 2);
    let top = if scree > 0.66 && g < biome::SNOW_LINE - 30 {
        GRAVEL
    } else if strat > 0.72 {
        SANDSTONE
    } else if strat < 0.40 {
        ROCK
    } else {
        STONE
    };
    (top, top, 1)
}

/// Material con el que se rompe la superficie en un borde de pendiente.
///
/// Mantiene la lectura del bioma (una ladera nevada se rompe con roca, no con hierba) y nunca
/// devuelve aire: el dithering es de material, no de relieve.
#[inline]
fn edge_material(biome: BiomeId, top: BlockId) -> BlockId {
    let m = crate::material_id(top);
    if m == SNOW {
        return if biome == BiomeId::Alpine {
            STONE
        } else {
            GRAVEL
        };
    }
    if m == SAND || m == SAND_RED {
        return SANDSTONE;
    }
    if m == GRAVEL || m == ROCK || m == STONE || m == SANDSTONE {
        return STONE;
    }
    if m == DIRT_RED {
        return ROCK_RED;
    }
    if biome == BiomeId::Savanna {
        return DIRT_RED;
    }
    if biome == BiomeId::Tundra || biome == BiomeId::Taiga {
        return GRAVEL;
    }
    DIRT
}

/// Bioma de clima vecino más cercano a una columna, **función pura** de `(seed, x, z)`.
///
/// Se sondea `biome::surface_at` a 6 columnas en las cuatro direcciones cardinales usando la
/// altura de la propia columna: no lee el plan, así que la misma ancla da el mismo resultado
/// en cualquier sección (necesario para que una copa a caballo entre dos secciones no cambie
/// de especie según quién la estampe). Es la base de la mezcla de vegetación del borde.
pub(crate) fn neighbor_surface_biome(
    own: BiomeId,
    seed: u32,
    x: i32,
    z: i32,
    altitude: i32,
) -> Option<BiomeId> {
    const DISTANCE: i32 = 6;
    for &(dx, dz) in &[(DISTANCE, 0), (-DISTANCE, 0), (0, DISTANCE), (0, -DISTANCE)] {
        let other = biome::surface_at(seed, x + dx, z + dz, altitude);
        if other != own && other.is_surface() && other.as_u8() < BiomeId::Coast.as_u8() {
            return Some(other);
        }
    }
    None
}

/// Pendiente local (máximo |Δ| con los cuatro vecinos) y desnivel hasta el vecino más bajo.
///
/// La pendiente decide el material (roca desnuda, dithering de borde) y la densidad de
/// vegetación; el desnivel marca la **cara expuesta** de la columna (lo que se ve de ella en
/// una ladera) para poder bandearla en la alta montaña.
#[inline]
fn local_relief(grounds: &[i32], i: usize, j: usize) -> (i32, i32) {
    let k = j * SPAN + i;
    let g = grounds[k];
    let mut slope = 0;
    let mut lowest = g;
    if i > 0 {
        let other = grounds[k - 1];
        slope = slope.max((g - other).abs());
        lowest = lowest.min(other);
    }
    if i + 1 < SPAN {
        let other = grounds[k + 1];
        slope = slope.max((g - other).abs());
        lowest = lowest.min(other);
    }
    if j > 0 {
        let other = grounds[k - SPAN];
        slope = slope.max((g - other).abs());
        lowest = lowest.min(other);
    }
    if j + 1 < SPAN {
        let other = grounds[k + SPAN];
        slope = slope.max((g - other).abs());
        lowest = lowest.min(other);
    }
    (slope, g - lowest)
}

/// Atenuación de la vegetación por altura: 1 por debajo de 520 bloques y 0 desde 620.
///
/// La línea de nieve de la alta montaña ondula con las lenguas de `alpine_surface`, así que
/// el corte no es una cota dura: es una rampa que deja pinos enanos en la falda y nada en el
/// nevero. Afecta a todos los biomas: por encima de 600 un bosque no puede ser denso.
#[inline]
pub(crate) fn altitude_factor(ground: i32) -> f32 {
    ((620.0 - ground as f32) / 100.0).clamp(0.0, 1.0)
}

/// Atenuación de la vegetación por pendiente local (bloques por columna).
#[inline]
pub(crate) fn slope_factor(slope: i32) -> f32 {
    match slope {
        0 | 1 => 1.0,
        2 => 0.65,
        3 => 0.30,
        4 => 0.10,
        _ => 0.0,
    }
}

/// Densidad de árboles por bioma (probabilidad de que un ancla de 5×5 crie árbol).
pub(crate) fn tree_density(biome: BiomeId, ground: i32) -> f32 {
    match biome {
        BiomeId::Meadow => 0.20,
        BiomeId::DeciduousForest => 0.86,
        BiomeId::Taiga => 0.80,
        BiomeId::Tundra => 0.05,
        BiomeId::Alpine => {
            if ground < biome::SNOW_LINE - 20 {
                0.30
            } else {
                0.0
            }
        }
        BiomeId::Desert => 0.05,
        BiomeId::Badlands => 0.035,
        BiomeId::Savanna => 0.16,
        BiomeId::Jungle => 0.92,
        BiomeId::Swamp => 0.42,
        BiomeId::Coast => 0.12,
        BiomeId::Ocean => 0.0,
        BiomeId::CaveLimestone | BiomeId::DeepCavern => 0.0,
    }
}

/// Especie que crece en un bioma (con variedad por hash del ancla).
pub(crate) fn species_for(biome: BiomeId, ground: i32, h: u32) -> Option<Species> {
    let pick = rnd(h, 7);
    Some(match biome {
        BiomeId::Meadow => {
            if pick < 0.18 {
                Species::Birch
            } else if pick < 0.40 {
                Species::Shrub
            } else {
                Species::Oak
            }
        }
        BiomeId::DeciduousForest => {
            if pick < 0.32 {
                Species::Birch
            } else {
                Species::Oak
            }
        }
        BiomeId::Taiga => Species::Pine,
        BiomeId::Tundra => {
            if pick < 0.55 {
                Species::Dead
            } else {
                Species::Shrub
            }
        }
        BiomeId::Alpine => {
            if ground >= biome::SNOW_LINE - 20 {
                return None;
            }
            if pick < 0.6 {
                Species::Pine
            } else {
                Species::Shrub
            }
        }
        BiomeId::Desert => Species::Cactus,
        BiomeId::Badlands => Species::Dead,
        BiomeId::Savanna => {
            if pick < 0.78 {
                Species::Acacia
            } else {
                Species::Shrub
            }
        }
        BiomeId::Jungle => Species::Jungle,
        BiomeId::Swamp => {
            if pick < 0.55 {
                Species::SwampTree
            } else {
                Species::Dead
            }
        }
        BiomeId::Coast => Species::Palm,
        BiomeId::Ocean | BiomeId::CaveLimestone | BiomeId::DeepCavern => return None,
    })
}

pub(crate) struct ScenicColumn {
    pub(crate) ground: i32,
    pub(crate) water: i32,
    pub(crate) climate: Climate,
    pub(crate) biome: BiomeId,
    pub(crate) scenic: Option<ScenicBiome>,
    pub(crate) features: regions::Features,
    /// ¿Puede haber una columna de lago en alguna de las cuatro vecinas?
    lake_near: bool,
}

/// Cota de ribera que exige el agua de lago por encima del mar en las cuatro vecinas.
///
/// Una columna con agua `w > SEA_LEVEL` sobre su fondo solo queda contenida si cada vecina
/// llega a esa cota con suelo o con su propia lámina. Devuelve `0` si ninguna vecina tiene
/// lago, o si la columna ya lo contiene con su propia lámina; si no, la cota mínima que
/// debe alcanzar su suelo. Es una función pura de las cinco cotas, para que el plan por
/// secciones y el drenaje de la red de ríos lleguen siempre al mismo resultado.
pub(crate) fn shore_rim(water: i32, neighbors: [(i32, i32); 4]) -> i32 {
    let rim = neighbors
        .iter()
        .filter(|&&(ground, lake)| lake > SEA_LEVEL && ground < lake)
        .map(|&(_, lake)| lake)
        .max()
        .unwrap_or(0);
    if water >= rim {
        0
    } else {
        rim
    }
}

/// Suelo, agua y rasgos antes del tallado de F9, sin la ribera de los lagos.
pub(crate) fn scenic_column_raw(x: i32, z: i32, seed: u32, lakes: &[LakeBasin]) -> ScenicColumn {
    let (base, factors) = natural_ground_and_relief(x, z, seed);
    let (ground, water, climate, biome) = pre_relax_from_ground(x, z, seed, lakes, base, factors);
    // El desplazamiento de la lámina por ruido cabe en 0,64 radios; se deja margen de sobra.
    let lake_near = lakes.iter().any(|lake| {
        let (dx, dz) = (x as f32 - lake.x, z as f32 - lake.z);
        let reach = 2.0 * lake.r + 4.0;
        dx * dx + dz * dz < reach * reach
    });
    let mut column = ScenicColumn {
        ground,
        water,
        climate,
        biome,
        scenic: None,
        features: regions::Features::default(),
        lake_near,
    };
    if let Some(region) = regions::region_at(x, z, seed, base) {
        column.scenic = Some(region.biome);
        column.lake_near |= region.has_lake();
        let (ground, water, features) =
            region.shape(x, z, seed, column.ground as f32, column.water);
        column.ground = ground.clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32;
        column.water = water;
        column.features = features;
    }
    column
}

/// Suelo, agua y rasgos antes del tallado de F9. El borde parte del relieve base de F13 y
/// la ribera de los lagos sube hasta la lámina que contienen.
fn scenic_column(x: i32, z: i32, seed: u32, lakes: &[LakeBasin]) -> ScenicColumn {
    let mut column = scenic_column_raw(x, z, seed, lakes);
    if column.lake_near {
        let neighbors = [(x - 1, z), (x + 1, z), (x, z - 1), (x, z + 1)].map(|(nx, nz)| {
            let n = scenic_column_raw(nx, nz, seed, lakes);
            (n.ground, n.water)
        });
        let rim = shore_rim(column.water, neighbors);
        column.ground = column.ground.max(rim.min(MAX_TERRAIN));
    }
    column
}

/// Cotas del suelo y del agua previas al tallado. Se reutilizan en la red fina.
pub(in crate::gen) fn scenic_drainage(
    x: i32,
    z: i32,
    seed: u32,
    lakes: &[LakeBasin],
) -> (i32, i32) {
    let column = scenic_column(x, z, seed, lakes);
    (column.ground, column.water)
}

/// Mapa de alturas de Paisaje vertical, sin las estructuras suspendidas.
pub(in crate::gen) fn scenic_surface_height(x: i32, z: i32, seed: u32) -> i32 {
    let (ground, water) = scenic_drainage(x, z, seed, &[]);
    if water > SEA_LEVEL {
        ground.max(water)
    } else {
        ground
    }
}

pub(in crate::gen) fn scenic_surface_biome(x: i32, z: i32, seed: u32) -> Option<ScenicBiome> {
    regions::region_at(x, z, seed, natural_ground(x, z, seed)).map(|region| region.biome)
}

/// Etiqueta de superficie del plan, sin construir sus secciones ni aplicar el relieve del bioma.
pub(in crate::gen) fn column_biome(kind: WorldKind, seed: u32, x: i32, z: i32) -> WorldBiome {
    let mut ground = natural_ground(x, z, seed);
    if kind == WorldKind::VerticalScenic {
        if let Some(region) = regions::region_at(x, z, seed, ground) {
            return WorldBiome::Scenic(region.biome);
        }
    }

    let mut water_level = SEA_LEVEL;
    // El plan clasifica con el suelo de la cuenca antes de modificar el relieve por bioma.
    // En lagos interiores elevados, clasificamos usando al menos el nivel del agua para
    // evitar agujeros falsos de Costa/Océano en mitad del continente.
    cells(
        x.saturating_sub(BASIN_REACH),
        x.saturating_add(BASIN_REACH),
        z.saturating_sub(BASIN_REACH),
        z.saturating_add(BASIN_REACH),
        BASIN_CELL,
        |cx, cz| {
            if let Some(lake) = lake_in_cell(cx, cz, seed) {
                let (next_g, next_w) =
                    apply_lakes_to_column(x, z, seed, ground, std::slice::from_ref(&lake));
                ground = next_g;
                water_level = water_level.max(next_w);
            }
        },
    );
    let classify_g = if water_level > SEA_LEVEL {
        ground.max(water_level as f32)
    } else {
        ground
    };
    let altitude = classify_g.clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32;
    WorldBiome::Classic(biome::surface_at(seed, x, z, altitude))
}

/// Factores base evaluados junto al relieve natural sin re-llamar [`relief_regime`].
#[derive(Clone, Copy)]
struct ReliefFactors {
    relief: f32,
    shore: f32,
}

/// Relieve **natural** de una columna, en coordenadas del mundo vertical (sin lagos).
///
/// Continentes y plataforma, colinas suaves, cordilleras de crestas y una elevación de gran
/// escala que abre valles. Es la forma base del mundo de biomas; encima se suma el
/// modificador por familia ([relief_shift]) y, en el plan, los lagos de cuenca.
///
/// Función **pura**: el mismo `(x, z, seed)` da la misma altura en cualquier worker y en
/// cualquier orden. La usan el plan y [`surface_height`], así que el DEM del mundo y el
/// terreno real no se separan (lo que la spec §8.4 necesita para el LOD lejano).
pub fn natural_ground(x: i32, z: i32, seed: u32) -> f32 {
    natural_ground_and_relief(x, z, seed).0
}

/// Evalúa en un solo paso el relieve natural, el factor de llanura/colinas y `shore`.
#[inline]
fn natural_ground_and_relief(x: i32, z: i32, seed: u32) -> (f32, ReliefFactors) {
    let (fx, fz) = (x as f32, z as f32);
    let cont = fbm2(fx * 0.00045, fz * 0.00045, seed ^ S_CONT, 2);
    let shore = smoothstep(COAST_CONT - 0.04, COAST_CONT + 0.08, cont);
    let (relief, ranges) = relief_regime(x, z, seed);
    let hills = fbm2(fx * 0.0045, fz * 0.0045, seed ^ S_HILLS, 4);
    let rough = fbm2(fx * 0.013, fz * 0.013, seed ^ S_ROUGH, 2);
    let ridge = 1.0 - (2.0 * fbm2(fx * 0.0022, fz * 0.0022, seed ^ S_RIDGE, 4) - 1.0).abs();
    let mountain = smoothstep(
        0.52,
        0.68,
        fbm2(fx * 0.0008, fz * 0.0008, seed ^ S_MOUNTAIN, 3),
    ) * ranges
        * shore
        * shore;
    let raw_broad =
        (fbm2(fx * 0.0006, fz * 0.0006, seed ^ S_BROAD, 3) - 0.5) * 120.0 * shore * relief;
    let broad = raw_broad.max(0.0);
    let shelf = 1.0 - shore;
    let hills_damped = (hills * 22.0 + (rough - 0.5) * 6.0).max(0.0) * relief * shore * shore;
    let land = SEA_LEVEL as f32 - 2.0
        + shore * 8.0
        + hills_damped
        + broad * shore
        + mountain * ridge * ridge * 300.0;
    let sea = SEA_LEVEL as f32 - 6.0 - shelf * shelf * 170.0;
    (sea + (land - sea) * shore, ReliefFactors { relief, shore })
}

/// Frecuencia del campo de régimen: longitud de onda del orden de 5 km.
const REGIME_FREQ: f32 = 0.00018;
/// Valor del régimen por debajo del cual el terreno es llanura (centro de la transición).
const PLAINS_CUT: f32 = 0.70;
/// Semianchura de la transición llanura/colinas del régimen.
const PLAINS_BLEND: f32 = 0.10;
/// Valor del régimen desde el que empieza a permitirse cordillera.
const RANGE_LO: f32 = 0.27;
/// Anchura de la rampa con la que la cordillera entra en el régimen.
const RANGE_RAMP: f32 = 0.12;
/// Fracción del relieve que conserva una llanura plena (el resto de colinas se apaga).
const PLAINS_RELIEF: f32 = 0.08;

/// Régimen de relieve de una columna (G1 de ADR-011): `(relieve, cordillera)`.
///
/// Un campo de ruido de gran escala (~5 km) decide qué tan accidentado es el terreno:
/// `relieve` va de [PLAINS_RELIEF] (llanura) a 1 (colinas) y escala las colinas, la rugosidad, la
/// elevación ancha y los modificadores por bioma de [relief_shift]; `cordillera` (0..1) deja
/// que las montañas solo se levanten donde el régimen es alto. Función **pura** de `(x, z, seed)`.
#[inline]
pub(crate) fn relief_regime(x: i32, z: i32, seed: u32) -> (f32, f32) {
    let regime = fbm2(
        x as f32 * REGIME_FREQ,
        z as f32 * REGIME_FREQ,
        seed ^ S_REGIME,
        3,
    );
    let plains = smoothstep(PLAINS_CUT + PLAINS_BLEND, PLAINS_CUT - PLAINS_BLEND, regime);
    let ranges = smoothstep(RANGE_LO, RANGE_LO + RANGE_RAMP, regime);
    (
        PLAINS_RELIEF + (1.0 - PLAINS_RELIEF) * (1.0 - plains),
        ranges,
    )
}
/// Altura **aproximada** de la superficie del mundo de biomas (sin lagos ni cuevas).
///
/// Es el DEM que la spec §8.4 pide para el LOD lejano y lo que usan las pruebas y la
/// evidencia visual para elegir escenarios. Incluye el modificador por familia climática.
pub fn surface_height(x: i32, z: i32, seed: u32) -> i32 {
    let (g, factors) = natural_ground_and_relief(x, z, seed);
    let altitude = g.clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32;
    let climate = biome::climate_at(seed, x, z);
    let biome = biome::surface_for_climate(climate, altitude);
    let shift = relief_shift(&climate, biome, altitude, x, z, seed, factors);
    let mut ground = (g + shift).clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32;
    if biome == BiomeId::Swamp {
        ground = SEA_LEVEL;
    }
    ground
}

/// Modificador de relieve por familia climática (continuo, acotado a ±26 bloques).
///
/// Las **amplitudes** salen del clima entero cuantizado (la decisión de forma sigue siendo
/// función pura del mismo hash); la **forma** usa el ruido de Paisaje (`f32`), que es el que ya
/// usaba el relieve. Fuera de su familia el peso es 0: un bioma no levanta el terreno del vecino.
fn relief_shift(
    climate: &Climate,
    biome: BiomeId,
    altitude: i32,
    x: i32,
    z: i32,
    seed: u32,
    factors: ReliefFactors,
) -> f32 {
    let t = f32::from(climate.temperature) / 65535.0;
    let h = f32::from(climate.humidity) / 65535.0;
    let arid = smoothstep(0.46, 0.34, h);
    let wet = smoothstep(0.56, 0.70, h);
    let cold = smoothstep(0.44, 0.32, t);
    let hot = smoothstep(0.58, 0.72, t);
    let alpine = smoothstep(480.0, 620.0, altitude as f32);
    let (fx, fz) = (x as f32, z as f32);
    let relief = factors.relief;

    let mut shift = 0.0;
    // Dunas: crestas amplias y suaves en el desierto cálido (conservan relieve en llanura, G2).
    // Amortiguadas cerca de la costa por `shore` para no abombar la plataforma ni la playa.
    if arid * hot > 0.01 {
        let dune_shore = smoothstep(0.90, 1.0, factors.shore);
        if dune_shore > 0.0 {
            let dune = (fbm2(fx * 0.0045, fz * 0.009, seed ^ S_DUNE, 2) - 0.5) * 2.0;
            let ridge = 1.0 - dune.abs();
            shift += dune_shore * relief.max(0.28) * arid * hot * ridge * 15.0;
        }
    }
    // Mesas escalonadas en badlands: escalones de 9 bloques con cañones.
    if biome == BiomeId::Badlands {
        let plateau = fbm2(fx * 0.006, fz * 0.006, seed ^ S_DUNE ^ 0x5A, 3);
        let steps = (plateau * 5.0).floor() * 9.0;
        shift += relief * steps.clamp(-18.0, 27.0);
    }
    // Colinas de pradera/bosque (redondeadas y suaves) y, con el mismo ruido, las crestas
    // de la alta montaña (valor absoluto) y las laderas de taiga.
    let hills = (fbm2(fx * 0.010, fz * 0.010, seed ^ S_HILLMOD, 4) - 0.5) * 2.0;
    shift += relief * (1.0 - arid) * (1.0 - hot) * hills * 9.0;
    shift += relief * cold * (1.0 - arid) * hills * 7.0;
    shift += relief * cold * arid * hills * 3.5;
    if alpine > 0.0 {
        shift += alpine * (1.0 - hills.abs()) * 26.0;
        // Crestas y valles propios de la alta montaña: sin ellos la masa de un macizo es un
        // domo liso. El ruido «ridged» (1 - |2n - 1|, al cuadrado) afila cumbres y deja
        // collados entre ellas; la media se resta para que la altura media no suba.
        let ridge =
            1.0 - (2.0 * fbm2(fx * 0.0065, fz * 0.0065, seed ^ S_HILLMOD ^ 0x77, 4) - 1.0).abs();
        shift += alpine * (ridge * ridge * 36.0 - 10.0);
    }
    // Selva: relieve quebrado de alta frecuencia (solo donde es cálido y húmedo).
    if hot * wet > 0.05 {
        let jungle = (fbm2(fx * 0.021, fz * 0.021, seed ^ S_HILLMOD ^ 0x3C, 2) - 0.5) * 2.0;
        shift += relief * hot * wet * jungle * 11.0;
    }
    // Micro-relieve de los biomas suaves: bultos de 2-3 bloques que rompen la regularidad de
    // los escalones del vóxel (sin él, una ladera suave se ve como un arrozal concéntrico).
    if is_gentle(biome) {
        // Ojo: un jitter por columna de ±1 bloque **empeora** el paisaje: crea saltos de 3
        // entre vecinos, dispara la regla de "pendiente => roca desnuda" y motea el suelo de
        // piedra (se probó y se descartó, §13 del documento).
        let micro = (fbm2(fx * 0.055, fz * 0.055, seed ^ S_MICRO, 2) - 0.5) * 2.0;
        shift += relief * micro * 2.6;
    }
    shift
}

/// ¿Es un bioma de relieve **suave** (colinas, llanuras, bosque…)?
///
/// La relajación de pendiente y el micro-relieve solo se aplican aquí: badlands, desierto y
/// alta montaña conservan el perfil abrupto que les da identidad.
#[inline]
pub(crate) fn is_gentle(biome: BiomeId) -> bool {
    matches!(
        biome,
        BiomeId::Meadow
            | BiomeId::DeciduousForest
            | BiomeId::Taiga
            | BiomeId::Tundra
            | BiomeId::Savanna
            | BiomeId::Jungle
            | BiomeId::Swamp
            | BiomeId::Coast
    )
}

/// Bandas de color de badlands por altura (estratos horizontales de 2-5 bloques).
#[inline]
pub(crate) fn badlands_band(y: i32, seed: u32) -> BlockId {
    let band = y.div_euclid(4) as u32;
    let h = mix(band ^ seed ^ S_BADLANDS);
    match h % 10 {
        0..=3 => ROCK_RED,
        4..=6 => STRATA_RUST,
        7..=8 => STRATA_PALE,
        _ => STONE,
    }
}

/// Bandas de roca de la alta montaña: 4 bloques de espesor y desfase por columna.
///
/// Se escriben solo en la cara expuesta de la columna (ver `section`), así que la secuencia
/// se lee como geología en la ladera; el `warp` por columna hace que las bandas ondulen en
/// lugar de ser anillos horizontales perfectos.
#[inline]
pub(crate) fn alpine_band(y: i32, seed: u32) -> BlockId {
    let band = y.div_euclid(4) as u32;
    match mix(band ^ seed ^ S_ALPINE_STRATA) % 100 {
        0..=39 => STONE,
        40..=64 => ROCK,
        65..=76 => SANDSTONE,
        77..=88 => GRAVEL,
        89..=94 => STRATA_PALE,
        _ => STRATA_RUST,
    }
}

/// Máscara kárstica: ¿puede tener cuevas esta columna? Solo depende de (x, z, seed).
#[inline]
pub(crate) fn karst_at(x: i32, z: i32, seed: u32) -> bool {
    hash2(
        x.div_euclid(KARST_CELL),
        z.div_euclid(KARST_CELL),
        seed ^ S_KARST,
    )
    .rem_euclid(100)
        < KARST_PERCENT
}

#[cfg(test)]
mod tests {
    use super::*;

    /// El plan y el render del horizonte leen **la misma** tabla de estratos.
    #[test]
    fn los_estratos_del_plan_son_la_tabla_exportada() {
        for seed in [20261027, 7, 0] {
            for (build, kind) in [
                (ColumnPlan::build(0, 0, seed), WorldKind::VerticalBiomes),
                (
                    ColumnPlan::build_scenic(0, 0, seed, None),
                    WorldKind::VerticalScenic,
                ),
            ] {
                let table = strata_for(kind, seed).expect("mundo vertical");
                for y in -8..(MAX_TERRAIN + 24) {
                    assert_eq!(build.strata_at(y), table.band(y), "seed {seed}, y {y}");
                }
            }
        }
    }

    #[test]
    fn la_ribera_sube_solo_donde_el_lago_vecino_no_esta_contenido() {
        let lake = (400, 420);
        let dry = (430, SEA_LEVEL);
        // Sin lago vecino, o con lago bajo el mar, no se exige nada.
        assert_eq!(shore_rim(SEA_LEVEL, [dry; 4]), 0);
        assert_eq!(shore_rim(SEA_LEVEL, [(380, SEA_LEVEL); 4]), 0);
        // Un lago vecino exige su lámina a quien no la alcanza con agua.
        assert_eq!(shore_rim(SEA_LEVEL, [dry, lake, dry, dry]), 420);
        // La orilla del propio lago, con la misma lámina o más alta, ya lo contiene.
        assert_eq!(shore_rim(420, [dry, lake, dry, dry]), 0);
        assert_eq!(shore_rim(430, [dry, lake, dry, dry]), 0);
        // Con dos lagos vecinos manda el más alto.
        assert_eq!(shore_rim(SEA_LEVEL, [lake, (405, 440), dry, dry]), 440);
        // Un vecino con suelo a la lámina (o sobre ella) no es agua.
        assert_eq!(shore_rim(SEA_LEVEL, [(420, 420), dry, dry, dry]), 0);
    }

    /// El drenaje que lee la red de ríos ve el mismo suelo y la misma lámina que el plan
    /// de la sección, incluida la ribera de los lagos (sin relajación en Paisaje ni río).
    #[test]
    fn el_drenaje_coincide_con_el_plan_en_las_columnas_de_paisaje() {
        let seed = 20261027;
        let mut compared = 0;
        let mut raised = 0;
        // Recorremos secciones deterministas de Paisaje con lagos hasta reunir > 1000 columnas
        // y al menos un tramo de ribera elevado (cualquier punto afectado por un lago).
        'scan: for sz in (-120..=120).step_by(3) {
            for sx in (-120..=120).step_by(3) {
                let cx0 = sx * SEC as i32;
                let cz0 = sz * SEC as i32;
                if scenic_surface_biome(cx0 + 16, cz0 + 16, seed).is_none() {
                    continue;
                }
                let mut lakes = Vec::new();
                let (ax0, az0) = (cx0 - BORDER, cz0 - BORDER);
                cells(
                    ax0 - BASIN_REACH,
                    ax0 + SPAN as i32 + BASIN_REACH,
                    az0 - BASIN_REACH,
                    az0 + SPAN as i32 + BASIN_REACH,
                    BASIN_CELL,
                    |cx, cz| lakes.extend(lake_in_cell(cx, cz, seed)),
                );
                if lakes.is_empty() {
                    continue;
                }
                let plan = ColumnPlan::build_scenic(sx, sz, seed, None);
                for lz in 0..SEC as i32 {
                    for lx in 0..SEC as i32 {
                        let (x, z) = (cx0 + lx, cz0 + lz);
                        if !matches!(plan.world_biome_at(lx, lz), WorldBiome::Scenic(_)) {
                            continue;
                        }
                        let (ground, water) = scenic_drainage(x, z, seed, &lakes);
                        let raw = scenic_column_raw(x, z, seed, &lakes);
                        compared += 1;
                        raised += usize::from(ground > raw.ground);
                        assert_eq!(
                            (plan.ground_at(lx, lz), plan.water_at(lx, lz)),
                            (ground, water),
                            "drenaje y plan difieren en ({x}, {z})"
                        );
                    }
                }
                if compared > 1000 && raised > 0 {
                    break 'scan;
                }
            }
        }
        assert!(compared > 1000, "muestra pobre: {compared}");
        assert!(raised > 0, "ningún tramo de ribera elevado en la muestra");
    }
}
