//! Recetas procedurales del catálogo de texturas (F4 · paso P2 y extensiones de F13-P6a).
//!
//! Cada identidad de [`TileId`] tiene su propia función: el `match` de [`paint_pixel`] es
//! exhaustivo y **sin brazo comodín**, así que añadir una identidad nueva rompe la
//! compilación en vez de caer en una receta genérica.
//!
//! Las paletas y parámetros siguen la especificación de texturas F4; el detalle de cada
//! receta (incluidos tablones, ladrillo, vidrio, nieve, arenisca, hierba alta y el matiz de
//! roca/grava) está en el comentario de su función.
//!
//! Determinismo: solo aritmética IEEE (+ - * /, sqrt, floor y round) y el seno propio de
//! [`super::noise`]. Nada de libm, nada de estado global.

use super::noise::{fbm_tiled, fract, h01, sin_turns, smoothstep, splitmix64, worley_tiled};
use super::{Recipe, TileId, TILE};

type Rgba = [u8; 4];

/// Alfa de todas las capas en F4 (sin transparencias hasta F5, spec §6.4-4).
const ALPHA: u8 = 255;

/// Paleta de piedra (spec §4.3). La comparten roca y grava.
const STONE_PAL: [Rgba; 6] = [
    [0x5B, 0x5B, 0x60, ALPHA],
    [0x66, 0x66, 0x6B, ALPHA],
    [0x71, 0x71, 0x76, ALPHA],
    [0x7C, 0x7C, 0x82, ALPHA],
    [0x51, 0x51, 0x55, ALPHA],
    [0x88, 0x88, 0x8E, ALPHA],
];

/// Paleta de tierra (spec §4.3).
const DIRT_PAL: [Rgba; 5] = [
    [0x5A, 0x3D, 0x22, ALPHA],
    [0x6B, 0x4A, 0x2B, ALPHA],
    [0x7A, 0x56, 0x32, ALPHA],
    [0x86, 0x61, 0x3A, ALPHA],
    [0x93, 0x70, 0x4A, ALPHA],
];

/// Paleta de hierba (spec §4.3).
const GRASS_PAL: [Rgba; 5] = [
    [0x3F, 0x73, 0x2B, ALPHA],
    [0x4E, 0x8C, 0x34, ALPHA],
    [0x5A, 0x9E, 0x3C, ALPHA],
    [0x66, 0xAE, 0x45, ALPHA],
    [0x72, 0xBA, 0x4F, ALPHA],
];

/// Paleta de arena (spec §4.3).
const SAND_PAL: [Rgba; 4] = [
    [0xC8, 0xB4, 0x76, ALPHA],
    [0xD9, 0xC8, 0x8A, ALPHA],
    [0xE3, 0xD4, 0x9B, ALPHA],
    [0xEF, 0xE2, 0xB0, ALPHA],
];

/// Paleta de agua (spec §4.3, un tono más para la cresta de las olas).
const WATER_PAL: [Rgba; 4] = [
    [0x2A, 0x63, 0xBB, ALPHA],
    [0x2F, 0x6F, 0xD0, ALPHA],
    [0x3A, 0x7C, 0xDC, ALPHA],
    [0x4E, 0x92, 0xE8, ALPHA],
];

/// Paleta de la corteza del tronco (spec §4.3).
const WOOD_SIDE_PAL: [Rgba; 4] = [
    [0x5C, 0x42, 0x27, ALPHA],
    [0x6B, 0x4E, 0x2E, ALPHA],
    [0x7A, 0x5B, 0x36, ALPHA],
    [0x86, 0x66, 0x3F, ALPHA],
];

/// Paleta de la testa del tronco (spec §4.3).
const WOOD_TOP_PAL: [Rgba; 4] = [
    [0x8A, 0x6A, 0x3C, ALPHA],
    [0x96, 0x73, 0x3F, ALPHA],
    [0xA9, 0x83, 0x4E, ALPHA],
    [0xB8, 0x95, 0x63, ALPHA],
];

/// Paleta de hojas (spec §4.3).
const LEAF_PAL: [Rgba; 4] = [
    [0x26, 0x57, 0x1F, ALPHA],
    [0x2F, 0x6B, 0x2A, ALPHA],
    [0x3A, 0x7F, 0x33, ALPHA],
    [0x46, 0x90, 0x3C, ALPHA],
];

/// Paleta de tablones: madera más clara y limpia que la corteza (decisión propia,
/// la spec no da paleta para este bloque).
const PLANK_PAL: [Rgba; 4] = [
    [0xA9, 0x7F, 0x4F, ALPHA],
    [0xB9, 0x8C, 0x58, ALPHA],
    [0xC7, 0x9A, 0x64, ALPHA],
    [0xD6, 0xAA, 0x76, ALPHA],
];

/// Paleta de ladrillo (decisión propia sobre §4.4: terracota + mortero claro).
const BRICK_PAL: [Rgba; 4] = [
    [0x7D, 0x33, 0x28, ALPHA],
    [0x8C, 0x3B, 0x2E, ALPHA],
    [0xA4, 0x46, 0x3A, ALPHA],
    [0xB0, 0x50, 0x3F, ALPHA],
];

/// Mortero entre ladrillos.
const MORTAR: Rgba = [0x9E, 0x95, 0x87, ALPHA];

/// Paleta de vidrio: azul muy pálido, marco más saturado.
const GLASS_PAL: [Rgba; 4] = [
    [0x9F, 0xC4, 0xD4, ALPHA],
    [0xC2, 0xE0, 0xEC, ALPHA],
    [0xD7, 0xEC, 0xF5, ALPHA],
    [0xEA, 0xF7, 0xFC, ALPHA],
];

/// Vetas de mineral: oro y su sombra (spec §4.3).
const GOLD_PAL: [Rgba; 2] = [[0xE8, 0xC2, 0x4A, ALPHA], [0xC9, 0xA0, 0x2F, ALPHA]];

/// Paleta de nieve (decisión propia: blancos con sombra azulada).
const SNOW_PAL: [Rgba; 4] = [
    [0xC8, 0xD9, 0xE8, ALPHA],
    [0xD6, 0xE4, 0xF0, ALPHA],
    [0xE4, 0xEE, 0xF7, ALPHA],
    [0xF2, 0xF7, 0xFB, ALPHA],
];

/// Paleta de arenisca (decisión propia: beige más pálido que la arena).
const SANDSTONE_PAL: [Rgba; 4] = [
    [0xC9, 0xB5, 0x83, ALPHA],
    [0xD8, 0xC4, 0x8F, ALPHA],
    [0xE3, 0xD2, 0xA2, ALPHA],
    [0xEF, 0xE0, 0xB8, ALPHA],
];

// --- F13-P6a: paletas de los materiales de bioma ---

/// Hierba seca (sabana/estepa): oliva pajizo.
const GRASS_DRY_PAL: [Rgba; 5] = [
    [0x6E, 0x6A, 0x25, ALPHA],
    [0x7E, 0x7A, 0x2E, ALPHA],
    [0x8F, 0x8A, 0x38, ALPHA],
    [0x9F, 0x9A, 0x42, ALPHA],
    [0xAF, 0xAA, 0x4E, ALPHA],
];

/// Hierba de selva: verde muy saturado y oscuro.
const GRASS_JUNGLE_PAL: [Rgba; 5] = [
    [0x1F, 0x4A, 0x22, ALPHA],
    [0x28, 0x60, 0x2B, ALPHA],
    [0x32, 0x73, 0x34, ALPHA],
    [0x3C, 0x85, 0x3D, ALPHA],
    [0x47, 0x98, 0x46, ALPHA],
];

/// Hierba fría (taiga/tundra): verde azulado.
const GRASS_COLD_PAL: [Rgba; 5] = [
    [0x3A, 0x5F, 0x45, ALPHA],
    [0x46, 0x6F, 0x50, ALPHA],
    [0x52, 0x7F, 0x5B, ALPHA],
    [0x5E, 0x8F, 0x66, ALPHA],
    [0x6A, 0x9F, 0x71, ALPHA],
];

/// Hierba de pradera: la templada, con sitio para las flores.
const GRASS_MEADOW_PAL: [Rgba; 5] = [
    [0x3E, 0x74, 0x2C, ALPHA],
    [0x4C, 0x8B, 0x35, ALPHA],
    [0x58, 0x9D, 0x3D, ALPHA],
    [0x64, 0xAD, 0x46, ALPHA],
    [0x70, 0xB9, 0x50, ALPHA],
];

/// Tierra roja de badlands.
const DIRT_RED_PAL: [Rgba; 5] = [
    [0x6B, 0x3A, 0x26, ALPHA],
    [0x7C, 0x46, 0x2E, ALPHA],
    [0x8E, 0x52, 0x36, ALPHA],
    [0xA0, 0x5E, 0x3E, ALPHA],
    [0xB2, 0x6A, 0x46, ALPHA],
];

/// Arena roja.
const SAND_RED_PAL: [Rgba; 4] = [
    [0xB4, 0x69, 0x3C, ALPHA],
    [0xC4, 0x79, 0x4A, ALPHA],
    [0xD0, 0x8A, 0x58, ALPHA],
    [0xE8, 0xAE, 0x76, ALPHA],
];

/// Roca roja de cañón.
const ROCK_RED_PAL: [Rgba; 6] = [
    [0x6E, 0x3B, 0x2A, ALPHA],
    [0x7E, 0x46, 0x32, ALPHA],
    [0x8E, 0x52, 0x3A, ALPHA],
    [0x9E, 0x5E, 0x42, ALPHA],
    [0xAE, 0x6A, 0x4A, ALPHA],
    [0xBE, 0x7A, 0x56, ALPHA],
];

/// Estrato de óxido (banda rojiza de las mesas).
const STRATA_RUST_PAL: [Rgba; 4] = [
    [0x8A, 0x4B, 0x2A, ALPHA],
    [0x9A, 0x58, 0x32, ALPHA],
    [0xAA, 0x64, 0x3A, ALPHA],
    [0xBA, 0x70, 0x42, ALPHA],
];

/// Estrato hueso (banda clara de las mesas).
const STRATA_PALE_PAL: [Rgba; 4] = [
    [0xC9, 0xB3, 0x94, ALPHA],
    [0xD8, 0xC3, 0xA4, ALPHA],
    [0xE4, 0xD0, 0xB2, ALPHA],
    [0xEF, 0xDC, 0xC0, ALPHA],
];

/// Hielo.
const ICE_PAL: [Rgba; 4] = [
    [0x8F, 0xB8, 0xD8, ALPHA],
    [0xA3, 0xC8, 0xE2, ALPHA],
    [0xB8, 0xD8, 0xEC, ALPHA],
    [0xCE, 0xE6, 0xF4, ALPHA],
];

/// Corteza de abedul: clara con vetas oscuras cortas.
const BIRCH_BARK_PAL: [Rgba; 4] = [
    [0xC8, 0xC4, 0xB8, ALPHA],
    [0xD4, 0xD0, 0xC4, ALPHA],
    [0xE0, 0xDC, 0xD0, ALPHA],
    [0xEC, 0xE8, 0xDC, ALPHA],
];

/// Corteza de pino/abeto: marrón rojizo oscuro.
const PINE_BARK_PAL: [Rgba; 4] = [
    [0x4A, 0x3A, 0x2A, ALPHA],
    [0x58, 0x44, 0x34, ALPHA],
    [0x66, 0x50, 0x3C, ALPHA],
    [0x74, 0x5A, 0x44, ALPHA],
];

/// Corteza de selva: gris-marrón.
const JUNGLE_BARK_PAL: [Rgba; 4] = [
    [0x5A, 0x4E, 0x3A, ALPHA],
    [0x6A, 0x5C, 0x46, ALPHA],
    [0x7A, 0x6C, 0x54, ALPHA],
    [0x8A, 0x7C, 0x62, ALPHA],
];

/// Corteza de acacia: marrón grisáceo.
const ACACIA_BARK_PAL: [Rgba; 4] = [
    [0x6A, 0x5A, 0x44, ALPHA],
    [0x7A, 0x6A, 0x52, ALPHA],
    [0x8A, 0x7A, 0x60, ALPHA],
    [0x9A, 0x8A, 0x6E, ALPHA],
];

/// Corteza de palmera: anillos claros.
const PALM_BARK_PAL: [Rgba; 4] = [
    [0x7A, 0x6A, 0x4E, ALPHA],
    [0x8A, 0x7A, 0x5C, ALPHA],
    [0x9A, 0x8A, 0x6A, ALPHA],
    [0xAA, 0x9A, 0x7A, ALPHA],
];

/// Tronco muerto: gris.
const DEAD_BARK_PAL: [Rgba; 4] = [
    [0x4E, 0x4A, 0x44, ALPHA],
    [0x5C, 0x58, 0x50, ALPHA],
    [0x6A, 0x66, 0x5E, ALPHA],
    [0x78, 0x74, 0x6A, ALPHA],
];

/// Hojas de abedul: verde claro.
const LEAVES_BIRCH_PAL: [Rgba; 4] = [
    [0x3E, 0x6B, 0x2A, ALPHA],
    [0x4A, 0x7C, 0x32, ALPHA],
    [0x56, 0x8D, 0x3A, ALPHA],
    [0x62, 0x9E, 0x44, ALPHA],
];

/// Hojas de pino: verde azulado muy oscuro.
const LEAVES_PINE_PAL: [Rgba; 4] = [
    [0x1C, 0x3A, 0x24, ALPHA],
    [0x24, 0x48, 0x2C, ALPHA],
    [0x2C, 0x56, 0x34, ALPHA],
    [0x34, 0x64, 0x3C, ALPHA],
];

/// Hojas de selva: verde vivo profundo.
const LEAVES_JUNGLE_PAL: [Rgba; 4] = [
    [0x1A, 0x5A, 0x20, ALPHA],
    [0x22, 0x70, 0x28, ALPHA],
    [0x2A, 0x86, 0x30, ALPHA],
    [0x34, 0x9C, 0x3A, ALPHA],
];

/// Hojas de acacia: oliva.
const LEAVES_ACACIA_PAL: [Rgba; 4] = [
    [0x3A, 0x52, 0x20, ALPHA],
    [0x46, 0x62, 0x28, ALPHA],
    [0x52, 0x72, 0x30, ALPHA],
    [0x5E, 0x82, 0x38, ALPHA],
];

/// Hojas de palmera: verde amarillento.
const LEAVES_PALM_PAL: [Rgba; 4] = [
    [0x2F, 0x6B, 0x22, ALPHA],
    [0x3A, 0x7C, 0x2A, ALPHA],
    [0x46, 0x8D, 0x32, ALPHA],
    [0x52, 0x9E, 0x3A, ALPHA],
];

/// Hojas de pantano: verdín apagado.
const LEAVES_SWAMP_PAL: [Rgba; 4] = [
    [0x2A, 0x44, 0x20, ALPHA],
    [0x34, 0x54, 0x28, ALPHA],
    [0x3E, 0x64, 0x30, ALPHA],
    [0x48, 0x74, 0x38, ALPHA],
];

/// Cactus: verde con espinas claras.
const CACTUS_PAL: [Rgba; 4] = [
    [0x2F, 0x6B, 0x34, ALPHA],
    [0x3A, 0x7C, 0x3E, ALPHA],
    [0x46, 0x8D, 0x48, ALPHA],
    [0x52, 0x9E, 0x52, ALPHA],
];

/// Caliza de las cuevas: gris cálido pálido.
const LIMESTONE_PAL: [Rgba; 4] = [
    [0x8A, 0x8A, 0x80, ALPHA],
    [0x9A, 0x9A, 0x90, ALPHA],
    [0xAA, 0xAA, 0xA0, ALPHA],
    [0xBA, 0xBA, 0xB0, ALPHA],
];

/// Cristal de las cavernas: cian con facetas.
const CRYSTAL_PAL: [Rgba; 4] = [
    [0x3F, 0xA0, 0xB0, ALPHA],
    [0x50, 0xB8, 0xC8, ALPHA],
    [0x6A, 0xD0, 0xE0, ALPHA],
    [0x8A, 0xE8, 0xF0, ALPHA],
];

/// Arcilla (F9, criterio 4 de ADR-001): gris azulado fino y compacto.
const CLAY_PAL: [Rgba; 4] = [
    [0x7E, 0x86, 0x91, ALPHA],
    [0x8E, 0x96, 0xA1, ALPHA],
    [0x9D, 0xA5, 0xB0, ALPHA],
    [0xAC, 0xB4, 0xBE, ALPHA],
];

// --- JG-11: antorcha ---

/// Palo de la antorcha: madera oscura aclara por la veta.
const TORCH_WOOD: [Rgba; 3] = [
    [0x4A, 0x32, 0x1C, ALPHA],
    [0x6B, 0x4A, 0x2B, ALPHA],
    [0x8A, 0x63, 0x3A, ALPHA],
];

/// Llama: ascuas rojas, naranja, amarillo y núcleo casi blanco.
const TORCH_FLAME: [Rgba; 4] = [
    [0xB8, 0x3A, 0x0E, ALPHA],
    [0xE8, 0x6A, 0x1A, ALPHA],
    [0xFF, 0xB8, 0x33, ALPHA],
    [0xFF, 0xF0, 0xB0, ALPHA],
];

/// Fondo cálido y oscuro de la antorcha.
const TORCH_BG: Rgba = [0x1C, 0x16, 0x12, ALPHA];

/// Coordenada de muestreo de un texel, centrada en el texel (spec §4.3).
#[inline]
fn uv(x: u32, y: u32) -> (f32, f32) {
    let size = TILE as f32;
    ((x as f32 + 0.5) / size, (y as f32 + 0.5) / size)
}

/// Cuantiza un nivel [0,1] a la paleta, con alfa opaco.
#[inline]
fn quant(level: f32, palette: &[Rgba]) -> Rgba {
    let last = palette.len() - 1;
    let index = (level.clamp(0.0, 1.0) * last as f32).round() as usize;
    palette[index.min(last)]
}

/// Multiplica el color por un factor (en sRGB, como hace la spec con '×0.82').
#[inline]
fn shade(color: Rgba, factor: f32) -> Rgba {
    let scale = |channel: u8| ((channel as f32) * factor).clamp(0.0, 255.0).round() as u8;
    [scale(color[0]), scale(color[1]), scale(color[2]), ALPHA]
}

/// Mezcla lineal de dos colores.
#[inline]
fn mix(from: Rgba, to: Rgba, t: f32) -> Rgba {
    let blend = |a: u8, b: u8| {
        let value = (a as f32) + ((b as f32) - (a as f32)) * t.clamp(0.0, 1.0);
        value.round() as u8
    };
    [
        blend(from[0], to[0]),
        blend(from[1], to[1]),
        blend(from[2], to[2]),
        ALPHA,
    ]
}

/// Familia de receta de una identidad (coincide con el material de la tabla de §2.5).
pub const fn family_of(tile: TileId) -> Recipe {
    match tile {
        TileId::Stone => Recipe::Stone,
        TileId::Dirt => Recipe::Dirt,
        TileId::GrassTop | TileId::GrassSide => Recipe::Grass,
        TileId::Sand => Recipe::Sand,
        TileId::Water => Recipe::Water,
        TileId::LogTop | TileId::LogSide => Recipe::Log,
        TileId::Leaves => Recipe::Leaves,
        TileId::Planks => Recipe::Planks,
        TileId::Rock => Recipe::Rock,
        TileId::Gravel => Recipe::Gravel,
        TileId::Brick => Recipe::Brick,
        TileId::Glass => Recipe::Glass,
        TileId::GoldOre => Recipe::GoldOre,
        TileId::Snow => Recipe::Snow,
        TileId::SandstoneTop | TileId::SandstoneSide => Recipe::Sandstone,
        TileId::TallGrass => Recipe::TallGrass,
        TileId::GrassDryTop | TileId::GrassDrySide => Recipe::GrassDry,
        TileId::GrassJungleTop | TileId::GrassJungleSide => Recipe::GrassJungle,
        TileId::GrassColdTop | TileId::GrassColdSide => Recipe::GrassCold,
        TileId::GrassMeadowTop | TileId::GrassMeadowSide => Recipe::GrassMeadow,
        TileId::DirtRed => Recipe::DirtRed,
        TileId::SandRed => Recipe::SandRed,
        TileId::RockRed => Recipe::RockRed,
        TileId::StrataRust => Recipe::StrataRust,
        TileId::StrataPale => Recipe::StrataPale,
        TileId::Ice => Recipe::Ice,
        TileId::LogTopBirch | TileId::LogSideBirch => Recipe::LogBirch,
        TileId::LogTopPine | TileId::LogSidePine => Recipe::LogPine,
        TileId::LogTopJungle | TileId::LogSideJungle => Recipe::LogJungle,
        TileId::LogTopAcacia | TileId::LogSideAcacia => Recipe::LogAcacia,
        TileId::LogTopPalm | TileId::LogSidePalm => Recipe::LogPalm,
        TileId::LogTopDead | TileId::LogSideDead => Recipe::LogDead,
        TileId::LeavesBirch => Recipe::LeavesBirch,
        TileId::LeavesPine => Recipe::LeavesPine,
        TileId::LeavesJungle => Recipe::LeavesJungle,
        TileId::LeavesAcacia => Recipe::LeavesAcacia,
        TileId::LeavesPalm => Recipe::LeavesPalm,
        TileId::LeavesSwamp => Recipe::LeavesSwamp,
        TileId::CactusTop | TileId::CactusSide => Recipe::Cactus,
        TileId::Limestone => Recipe::Limestone,
        TileId::Crystal => Recipe::Crystal,
        TileId::Clay => Recipe::Clay,
        TileId::Torch => Recipe::Torch,
    }
}

/// Semilla estable de una identidad a partir de la semilla del material.
///
/// La semilla del material es fija (FNV-1a del id de bloque, P1); aquí se mezcla con el
/// índice de la identidad para que las capas de un mismo material (hierba +Y y lateral)
/// no compartan patrón.
pub fn seed_for(material_seed: u64, tile: TileId) -> u64 {
    splitmix64(material_seed ^ (tile.as_index() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

/// Genera una capa completa en RGBA8 sRGB: 'TILE * TILE * 4' bytes, alfa 255.
pub fn render_layer(tile: TileId, seed: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity((TILE * TILE * 4) as usize);
    for y in 0..TILE {
        for x in 0..TILE {
            out.extend_from_slice(&paint_pixel(tile, x, y, seed));
        }
    }
    out
}

/// Color de un texel para una identidad concreta.
///
/// El 'match' es exhaustivo y sin comodín: cada identidad tiene su receta.
fn paint_pixel(tile: TileId, x: u32, y: u32, seed: u64) -> Rgba {
    match tile {
        TileId::Stone => stone_pixel(x, y, seed),
        TileId::Dirt => dirt_pixel(x, y, seed),
        TileId::GrassTop => grass_top_pixel(x, y, seed),
        TileId::GrassSide => grass_side_pixel(x, y, seed),
        TileId::Sand => sand_pixel(x, y, seed),
        TileId::Water => water_pixel(x, y, seed),
        TileId::LogTop => log_top_pixel(x, y, seed),
        TileId::LogSide => log_side_pixel(x, y, seed),
        TileId::Leaves => leaves_pixel(x, y, seed),
        TileId::Planks => planks_pixel(x, y, seed),
        TileId::Rock => rock_pixel(x, y, seed),
        TileId::Gravel => gravel_pixel(x, y, seed),
        TileId::Brick => brick_pixel(x, y, seed),
        TileId::Glass => glass_pixel(x, y, seed),
        TileId::GoldOre => gold_ore_pixel(x, y, seed),
        TileId::Snow => snow_pixel(x, y, seed),
        TileId::SandstoneTop => sandstone_top_pixel(x, y, seed),
        TileId::SandstoneSide => sandstone_side_pixel(x, y, seed),
        TileId::TallGrass => tall_grass_pixel(x, y, seed),
        TileId::GrassDryTop => grass_top_pal(x, y, seed, &GRASS_DRY_PAL),
        TileId::GrassDrySide => grass_side_pal(x, y, seed, &GRASS_DRY_PAL),
        TileId::GrassJungleTop => grass_top_pal(x, y, seed, &GRASS_JUNGLE_PAL),
        TileId::GrassJungleSide => grass_side_pal(x, y, seed, &GRASS_JUNGLE_PAL),
        TileId::GrassColdTop => grass_top_pal(x, y, seed, &GRASS_COLD_PAL),
        TileId::GrassColdSide => grass_side_pal(x, y, seed, &GRASS_COLD_PAL),
        TileId::GrassMeadowTop => {
            let base = grass_top_pal(x, y, seed, &GRASS_MEADOW_PAL);
            flower_speck(x, y, seed, base)
        }
        TileId::GrassMeadowSide => grass_side_pal(x, y, seed, &GRASS_MEADOW_PAL),
        TileId::DirtRed => dirt_tinted(x, y, seed, &DIRT_RED_PAL),
        TileId::SandRed => sand_tinted(x, y, seed, &SAND_RED_PAL),
        TileId::RockRed => rock_tinted(x, y, seed, &ROCK_RED_PAL),
        TileId::StrataRust => strata_tinted(x, y, seed, &STRATA_RUST_PAL),
        TileId::StrataPale => strata_tinted(x, y, seed, &STRATA_PALE_PAL),
        TileId::Ice => ice_pixel(x, y, seed),
        TileId::LogTopBirch => log_top_bark(x, y, seed, &BIRCH_BARK_PAL),
        TileId::LogSideBirch => log_side_bark(x, y, seed, &BIRCH_BARK_PAL, BarkStyle::Dashes),
        TileId::LogTopPine => log_top_bark(x, y, seed, &PINE_BARK_PAL),
        TileId::LogSidePine => log_side_bark(x, y, seed, &PINE_BARK_PAL, BarkStyle::Fibers),
        TileId::LogTopJungle => log_top_bark(x, y, seed, &JUNGLE_BARK_PAL),
        TileId::LogSideJungle => log_side_bark(x, y, seed, &JUNGLE_BARK_PAL, BarkStyle::Fibers),
        TileId::LogTopAcacia => log_top_bark(x, y, seed, &ACACIA_BARK_PAL),
        TileId::LogSideAcacia => log_side_bark(x, y, seed, &ACACIA_BARK_PAL, BarkStyle::Fibers),
        TileId::LogTopPalm => log_top_bark(x, y, seed, &PALM_BARK_PAL),
        TileId::LogSidePalm => log_side_bark(x, y, seed, &PALM_BARK_PAL, BarkStyle::Rings),
        TileId::LogTopDead => log_top_bark(x, y, seed, &DEAD_BARK_PAL),
        TileId::LogSideDead => log_side_bark(x, y, seed, &DEAD_BARK_PAL, BarkStyle::Fibers),
        TileId::LeavesBirch => leaves_tinted(x, y, seed, &LEAVES_BIRCH_PAL),
        TileId::LeavesPine => leaves_tinted(x, y, seed, &LEAVES_PINE_PAL),
        TileId::LeavesJungle => leaves_tinted(x, y, seed, &LEAVES_JUNGLE_PAL),
        TileId::LeavesAcacia => leaves_tinted(x, y, seed, &LEAVES_ACACIA_PAL),
        TileId::LeavesPalm => leaves_tinted(x, y, seed, &LEAVES_PALM_PAL),
        TileId::LeavesSwamp => leaves_tinted(x, y, seed, &LEAVES_SWAMP_PAL),
        TileId::CactusTop => cactus_top_pixel(x, y, seed),
        TileId::CactusSide => cactus_side_pixel(x, y, seed),
        TileId::Limestone => limestone_pixel(x, y, seed),
        TileId::Crystal => crystal_pixel(x, y, seed),
        TileId::Clay => clay_pixel(x, y, seed),
        TileId::Torch => torch_pixel(x, y, seed),
    }
}

/// Piedra (spec §4.3): Worley(4) para las motas + fBm(8, 3 octavas) + jitter por texel.
fn stone_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let w = worley_tiled(u, v, 4, 4, seed);
    let n = fbm_tiled(u, v, 8, 8, 3, seed ^ 0x9E37);
    let crack = smoothstep(0.20, 0.02, w);
    let mut level = 0.52 + 0.18 * (n - 0.5) - 0.22 * crack;
    level += (h01(x as i32, y as i32, seed ^ 0x5EED) - 0.5) * 0.05;
    quant(level, &STONE_PAL)
}

/// Tierra (spec §4.3): fBm(4, 3 octavas) y un 7 % de motas oscuras.
fn dirt_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 4, 4, 3, seed);
    let level = 0.45 + 0.35 * (n - 0.5);
    let mut color = quant(level, &DIRT_PAL);
    if h01(x as i32, y as i32, seed ^ 0xD1) > 0.93 {
        color = shade(color, 0.80);
    }
    color
}

/// Hierba superior (spec §4.3): fBm(8) para el nivel, fBm(2) para el matiz y 3 % de briznas.
fn grass_top_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 8, 8, 3, seed);
    let tint = fbm_tiled(u, v, 2, 2, 2, seed ^ 0x6A09);
    let base = quant(0.45 + 0.55 * n, &GRASS_PAL);
    let mut color = mix(base, GRASS_PAL[3], 0.35 * tint);
    if h01(x as i32, y as i32, seed ^ 0xB1A5) > 0.97 {
        color = shade(color, 1.14);
    }
    color
}

/// Hierba lateral (spec §4.3): banda verde de borde irregular sobre la receta de tierra.
///
/// La altura del borde solo depende de 'u', así que la banda es continua en horizontal y
/// tilea al repetir el bloque.
fn grass_side_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    // §4.3 pide un borde irregular, pero el fBm normalizado por amplitud no llena [0,1]
    // (rango práctico ~[0.34, 0.66]): con el factor 4 el borde salía recto en las 32
    // columnas. Se cambia la sal local y se reescala la desviación para recorrer ~5-10 px.
    let field = fbm_tiled(u, 0.5, 2, 2, 2, seed ^ 0x5A17);
    let edge = 7.0 + 8.0 * (field - 0.5);
    let row = y as f32;
    if row < edge {
        let green = 0.50 + 0.30 * (fbm_tiled(u, v, 8, 8, 3, seed) - 0.5);
        let mut color = quant(green, &GRASS_PAL);
        if row < edge - 1.0 {
            color = shade(color, 0.90);
        }
        color
    } else {
        dirt_pixel(x, y, seed ^ 0x77)
    }
}

/// Arena (spec §4.3): fBm(16, 2 octavas), ondulación por seno propio y granos oscuros.
fn sand_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 16, 16, 2, seed);
    let level = 0.62 + 0.25 * (n - 0.5) + 0.02 * sin_turns(2.0 * v);
    let mut color = quant(level, &SAND_PAL);
    if h01(x as i32, y as i32, seed ^ 0x5A) > 0.96 {
        color = shade(color, 0.85);
    }
    color
}

/// Agua (spec §4.3): dos fBm desplazados. Opaca en F4 (alfa 255).
fn water_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let n1 = fbm_tiled(u, v, 4, 4, 3, seed);
    let n2 = fbm_tiled(u + 0.37, v - 0.23, 4, 4, 3, seed ^ 0x3C6E);
    let level = 0.50 + 0.35 * (n1 - 0.5) + 0.14 * (n2 - 0.5);
    quant(level, &WATER_PAL)
}

/// Corteza del tronco (spec §4.3): fBm estirado en vertical + vetas con el seno propio.
fn log_side_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 4, 1, 2, seed);
    let veins = 0.5 + 0.5 * sin_turns(4.0 * u + 3.0 * n);
    let level = 0.44 + 0.22 * (n - 0.5) + 0.20 * veins;
    quant(level, &WOOD_SIDE_PAL)
}

/// Testa del tronco (spec §4.3): anillos de radio con núcleo más oscuro.
fn log_top_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 4, 2, 2, seed);
    let (dx, dy) = (u - 0.5, v - 0.5);
    let radius = 2.0 * (dx * dx + dy * dy).sqrt() + 0.10 * (n - 0.5);
    let band = fract(radius * 3.0);
    let mut color = if band < 0.5 {
        WOOD_TOP_PAL[1]
    } else {
        WOOD_TOP_PAL[2]
    };
    if radius < 0.5 {
        color = shade(color, 0.80);
    }
    shade(color, 0.92 + 0.16 * n)
}

/// Hojas (spec §4.3): Worley(8) + fBm; los huecos se pintan oscuros porque F4 no tiene
/// cutout (el alfa queda en 255; el recorte real llega en F5).
fn leaves_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let w = worley_tiled(u, v, 8, 8, seed);
    let n = fbm_tiled(u, v, 8, 8, 2, seed ^ 0x77);
    let base = quant(0.45 + 0.45 * n, &LEAF_PAL);
    if w >= 0.42 {
        let shadow = if w < 0.50 { 0.70 } else { 0.55 };
        return shade(base, shadow);
    }
    base
}

/// Tablones (spec §4.4): 4 tablones de 8 px, grano estirado y junta oscura de 1 px.
fn planks_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let plank = (y / 8) as i32;
    let grain = fbm_tiled(u, v, 8, 1, 2, seed ^ (plank as u64).wrapping_mul(0x9E37));
    let jitter = (h01(plank, 0, seed ^ 0x91A) - 0.5) * 0.10;
    let level = 0.55 + 0.38 * (grain - 0.5) + jitter;
    let mut color = quant(level, &PLANK_PAL);
    if y.is_multiple_of(8) {
        color = shade(color, 0.45);
    }
    color
}

/// Roca (spec §4.3): Worley(6) con grietas oscuras y algunos granos claros.
fn rock_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let w = worley_tiled(u, v, 6, 6, seed);
    let n = fbm_tiled(u, v, 8, 8, 3, seed ^ 0x9E37);
    let crack = smoothstep(0.20, 0.02, w);
    let mut level = 0.50 + 0.20 * (n - 0.5) - 0.28 * crack;
    if h01(x as i32, y as i32, seed ^ 0x0C) > 0.94 {
        level += 0.10;
    }
    quant(level, &STONE_PAL)
}

/// Grava (spec §4.3 comparte fórmula con roca; se invierte el énfasis para que las dos
/// identidades no sean la misma imagen): cantos claros en el centro, sombra en los bordes.
fn gravel_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let w = worley_tiled(u, v, 6, 6, seed);
    let n = fbm_tiled(u, v, 8, 8, 2, seed ^ 0x51ED);
    let pebble = 1.0 - smoothstep(0.0, 0.45, w);
    let mut level = 0.30 + 0.42 * pebble + 0.12 * (n - 0.5);
    if h01(x as i32, y as i32, seed ^ 0x0C) > 0.94 {
        level += 0.10;
    }
    quant(level, &STONE_PAL)
}

/// Ladrillo (spec §4.4): rejilla de 16x8 px con hiladas alternas desplazadas, mortero de
/// 1 px y color por ladrillo desde el hash de (fila, columna).
fn brick_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    const BRICK_HEIGHT: u32 = 8;
    const BRICK_WIDTH: u32 = 16;
    // Ladrillos horizontales que caben en el tile. La identidad de columna DEBE envolverse:
    // en las hiladas desplazadas, el ladrillo que cruza el borde del tile ocupa las
    // columnas x=24..31 y x=0..7, y sin envolver recibiría dos tonos distintos.
    const BRICKS_PER_ROW: u32 = TILE / BRICK_WIDTH;
    let row = (y / BRICK_HEIGHT) as i32;
    let offset = if row % 2 == 0 { 0 } else { BRICK_WIDTH / 2 };
    let shifted = x + offset;
    if y.is_multiple_of(BRICK_HEIGHT) || shifted.is_multiple_of(BRICK_WIDTH) {
        return MORTAR;
    }
    let column = ((shifted / BRICK_WIDTH) % BRICKS_PER_ROW) as i32;
    let (u, v) = uv(x, y);
    let grain = fbm_tiled(u, v, 8, 8, 2, seed ^ 0x1234);
    let per_brick = h01(row, column, seed);
    let level = 0.30 + 0.55 * per_brick + 0.12 * (grain - 0.5);
    quant(level, &BRICK_PAL)
}

/// Vidrio (decisión propia): interior azul pálido con ruido suave, marco de 2 px y un
/// reflejo diagonal. Opaco en F4 (alfa 255); la transparencia es F5.
fn glass_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let border = 2;
    let inside = x >= border && y >= border && x < TILE - border && y < TILE - border;
    if !inside {
        let lit = x < border || y < border;
        return shade(GLASS_PAL[0], if lit { 1.00 } else { 0.82 });
    }
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 8, 8, 2, seed);
    let mut color = if n > 0.55 { GLASS_PAL[2] } else { GLASS_PAL[1] };
    if (x + y) % 22 < 3 {
        color = mix(color, GLASS_PAL[3], 0.75);
    }
    color
}

/// Mineral de oro (spec §4.3): base de piedra + vetas donde Worley(4) < 0.30, con borde
/// oscurecido en [0.30, 0.36].
fn gold_ore_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let base = stone_pixel(x, y, seed ^ 0xA1);
    let w = worley_tiled(u, v, 4, 4, seed);
    if w < 0.30 {
        let sparkle = h01(x as i32, y as i32, seed ^ 0x60);
        return if sparkle > 0.5 {
            GOLD_PAL[0]
        } else {
            GOLD_PAL[1]
        };
    }
    if w < 0.36 {
        return shade(base, 0.75);
    }
    base
}

/// Nieve (decisión propia): fBm(8, 3 octavas) en blancos con sombra azulada y destellos.
fn snow_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 8, 8, 3, seed);
    let level = 0.66 + 0.28 * (n - 0.5);
    let mut color = quant(level, &SNOW_PAL);
    if h01(x as i32, y as i32, seed ^ 0x5F) > 0.975 {
        color = SNOW_PAL[3];
    }
    color
}

/// Arenisca superior (decisión propia): beige pálido con grano fino y manchas suaves.
fn sandstone_top_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 8, 8, 3, seed);
    let wash = fbm_tiled(u, v, 2, 2, 2, seed ^ 0x33);
    let level = 0.58 + 0.26 * (n - 0.5) + 0.06 * (wash - 0.5);
    quant(level, &SANDSTONE_PAL)
}

/// Arenisca lateral (decisión propia): estratos horizontales de ~5 px con borde ondulado
/// y una línea de sedimento oscura en cada junta.
fn sandstone_side_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 4, 2, 2, seed);
    let warp = 0.10 * (fbm_tiled(u, 0.5, 4, 2, 2, seed ^ 0x77) - 0.5);
    let position = fract(v + warp) * 6.0;
    let band = position.floor();
    let band_tone = h01(band as i32, 0, seed ^ 0xB4);
    let mut level = 0.48 + 0.28 * band_tone + 0.10 * (n - 0.5);
    if position - band < 0.12 {
        level -= 0.12;
    }
    quant(level, &SANDSTONE_PAL)
}

/// Hierba alta (decisión propia): briznas verticales de altura variable sobre fondo muy
/// oscuro. Opaca en F4; el cutout real llega en F5 con el mesher de plantas.
fn tall_grass_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let blade = h01(x as i32, 0, seed ^ 0x44);
    let height = 8.0 + 22.0 * blade;
    let top = TILE as f32 - height;
    if (y as f32) < top {
        return shade(GRASS_PAL[0], 0.35);
    }
    let n = fbm_tiled(u, v, 8, 2, 2, seed ^ 0x99);
    let level = 0.45 + 0.45 * n;
    let mut color = quant(level, &GRASS_PAL);
    if (y as f32) < top + 1.0 {
        color = shade(color, 1.15);
    }
    color
}

// ---------------------------------------------------------------------------
// F13-P6a: recetas de los materiales de bioma
// ---------------------------------------------------------------------------

/// Estilo de corteza de las especies nuevas. El tronco original (familia `Log`) no cambia.
#[derive(Clone, Copy)]
enum BarkStyle {
    /// Fibras verticales con vetas (pino, selva, acacia, muerto).
    Fibers,
    /// Fibras con vetas horizontales cortas (abedul).
    Dashes,
    /// Anillos horizontales marcados (palmera).
    Rings,
}

/// Hierba superior parametrizada por paleta (misma receta que la templada de F4).
fn grass_top_pal(x: u32, y: u32, seed: u64, pal: &[Rgba]) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 8, 8, 3, seed);
    let tint = fbm_tiled(u, v, 2, 2, 2, seed ^ 0x6A09);
    let base = quant(0.42 + 0.58 * n, pal);
    let mut color = mix(base, pal[3], 0.35 * tint);
    if h01(x as i32, y as i32, seed ^ 0xB1A5) > 0.97 {
        color = shade(color, 1.14);
    }
    color
}

/// Hierba lateral parametrizada: banda verde de borde irregular sobre la receta de tierra.
///
/// La banda de las variantes de bioma es más alta que la de F4 (7 px): en una ladera de
/// escalones de un bloque casi todo lo que se ve de la hierba son sus caras laterales, y una
/// banda corta deja el paisaje rayado de marrón. El material original `GRASS` **no** cambia.
fn grass_side_pal(x: u32, y: u32, seed: u64, pal: &[Rgba]) -> Rgba {
    let (u, v) = uv(x, y);
    let field = fbm_tiled(u, 0.5, 2, 2, 2, seed ^ 0x5A17);
    let edge = 29.0 + 3.0 * (field - 0.5);
    let row = y as f32;
    if row < edge {
        let green = 0.46 + 0.32 * (fbm_tiled(u, v, 8, 8, 3, seed) - 0.5);
        let mut color = quant(green, pal);
        if row < edge - 1.0 {
            color = shade(color, 0.92);
        }
        color
    } else {
        dirt_pixel(x, y, seed ^ 0x77)
    }
}

/// Motas de flor sobre la hierba de pradera (rojo, amarillo, blanco y malva).
///
/// Decisión de P6a: las flores son detalle de textura, no un mesher de plantas nuevo (§6 del
/// documento de la sub-fase). Ocupan ~2 % de los texeles y dan color a la pradera sin coste
/// de geometría.
fn flower_speck(x: u32, y: u32, seed: u64, base: Rgba) -> Rgba {
    let h = h01(x as i32, y as i32, seed ^ 0xF10E);
    if h > 0.982 {
        [0xE8, 0x5C, 0x50, ALPHA]
    } else if h > 0.962 {
        [0xF2, 0xD9, 0x5C, ALPHA]
    } else if h > 0.944 {
        [0xEE, 0xEE, 0xEE, ALPHA]
    } else if h > 0.936 {
        [0xC8, 0x8C, 0xE0, ALPHA]
    } else {
        base
    }
}

/// Tierra con paleta (la roja de badlands es la misma receta con otro color).
fn dirt_tinted(x: u32, y: u32, seed: u64, pal: &[Rgba]) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 4, 4, 3, seed);
    let level = 0.45 + 0.35 * (n - 0.5);
    let mut color = quant(level, pal);
    if h01(x as i32, y as i32, seed ^ 0xD1) > 0.93 {
        color = shade(color, 0.80);
    }
    color
}

/// Arena con paleta; la roja lleva la misma ondulación que la clara.
fn sand_tinted(x: u32, y: u32, seed: u64, pal: &[Rgba]) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 16, 16, 2, seed);
    let level = 0.60 + 0.26 * (n - 0.5) + 0.02 * sin_turns(2.0 * v);
    let mut color = quant(level, pal);
    if h01(x as i32, y as i32, seed ^ 0x5A) > 0.96 {
        color = shade(color, 0.85);
    }
    color
}

/// Roca con paleta: grietas de Worley(6) y granos, como la roca gris de F4.
fn rock_tinted(x: u32, y: u32, seed: u64, pal: &[Rgba]) -> Rgba {
    let (u, v) = uv(x, y);
    let w = worley_tiled(u, v, 6, 6, seed);
    let n = fbm_tiled(u, v, 8, 8, 3, seed ^ 0x9E37);
    let crack = smoothstep(0.20, 0.02, w);
    let mut level = 0.50 + 0.20 * (n - 0.5) - 0.28 * crack;
    if h01(x as i32, y as i32, seed ^ 0x0C) > 0.94 {
        level += 0.10;
    }
    quant(level, pal)
}

/// Estrato: bandas horizontales de 3-4 px con junta oscura, para las paredes de badlands.
fn strata_tinted(x: u32, y: u32, seed: u64, pal: &[Rgba]) -> Rgba {
    let (u, v) = uv(x, y);
    let warp = 0.06 * (fbm_tiled(u, 0.5, 4, 2, 2, seed ^ 0x77) - 0.5);
    let position = fract(v * 5.0 + warp) * 3.0;
    let band = position.floor();
    let tone = h01(band as i32, 0, seed ^ 0xB4);
    let grain = fbm_tiled(u, v, 8, 8, 2, seed);
    let mut level = 0.35 + 0.45 * tone + 0.10 * (grain - 0.5);
    if position - band < 0.10 {
        level -= 0.14;
    }
    quant(level, pal)
}

/// Hielo: ruido suave, grietas de Worley(4) y destellos.
fn ice_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 4, 4, 3, seed);
    let w = worley_tiled(u, v, 4, 4, seed ^ 0x1CE);
    let crack = smoothstep(0.16, 0.02, w);
    let level = 0.55 + 0.30 * (n - 0.5) - 0.20 * crack;
    let mut color = quant(level, &ICE_PAL);
    if h01(x as i32, y as i32, seed ^ 0x1C) > 0.975 {
        color = ICE_PAL[3];
    }
    color
}

/// Corteza parametrizada con estilo (fibras, vetas horizontales o anillos).
fn log_side_bark(x: u32, y: u32, seed: u64, pal: &[Rgba], style: BarkStyle) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 4, 1, 2, seed);
    let veins = 0.5 + 0.5 * sin_turns(4.0 * u + 3.0 * n);
    let mut level = 0.44 + 0.22 * (n - 0.5) + 0.20 * veins;
    match style {
        BarkStyle::Fibers => {}
        BarkStyle::Dashes => {
            let dash = h01((x / 3) as i32, (y / 2) as i32, seed ^ 0x5D);
            if (y % 7) < 2 && dash > 0.45 {
                level -= 0.30;
            }
        }
        BarkStyle::Rings => {
            let ring = 0.5 + 0.5 * sin_turns(v * 7.0 + 0.4 * (n - 0.5));
            level = 0.40 + 0.30 * ring + 0.15 * (n - 0.5);
        }
    }
    quant(level, pal)
}

/// Testa parametrizada: anillos de radio con núcleo más oscuro.
fn log_top_bark(x: u32, y: u32, seed: u64, pal: &[Rgba]) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 4, 2, 2, seed);
    let (dx, dy) = (u - 0.5, v - 0.5);
    let radius = 2.0 * (dx * dx + dy * dy).sqrt() + 0.10 * (n - 0.5);
    let band = fract(radius * 3.0);
    let mut color = if band < 0.5 { pal[1] } else { pal[2] };
    if radius < 0.5 {
        color = shade(color, 0.80);
    }
    shade(color, 0.92 + 0.16 * n)
}

/// Hojas parametrizadas: Worley(8) para el racimo y sombra en los huecos.
fn leaves_tinted(x: u32, y: u32, seed: u64, pal: &[Rgba]) -> Rgba {
    let (u, v) = uv(x, y);
    let w = worley_tiled(u, v, 8, 8, seed);
    let n = fbm_tiled(u, v, 8, 8, 2, seed ^ 0x77);
    let base = quant(0.40 + 0.50 * n, pal);
    if w >= 0.42 {
        let shadow = if w < 0.50 { 0.70 } else { 0.55 };
        return shade(base, shadow);
    }
    base
}

/// Cactus lateral: costillas verticales y espinas claras.
fn cactus_side_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 4, 4, 2, seed);
    if h01(x as i32, y as i32, seed ^ 0x5B1) > 0.955 {
        return [0xE8, 0xE4, 0xC8, ALPHA];
    }
    let rib = 0.5 + 0.5 * sin_turns(u * 6.0);
    let level = 0.30 + 0.45 * rib + 0.14 * (n - 0.5);
    quant(level, &CACTUS_PAL)
}

/// Cactus superior: costillas radiales.
fn cactus_top_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let (dx, dy) = (u - 0.5, v - 0.5);
    let r = (dx * dx + dy * dy).sqrt() * 2.0;
    let rib = 0.5 + 0.5 * sin_turns(r * 5.0);
    let n = fbm_tiled(u, v, 8, 8, 2, seed ^ 0x51);
    let level = 0.30 + 0.45 * rib + 0.10 * (n - 0.5);
    quant(level, &CACTUS_PAL)
}

/// Caliza: ruido fino, juntas horizontales suaves y vetas oscuras escasas.
fn limestone_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let n = fbm_tiled(u, v, 8, 8, 3, seed);
    let seam = 0.5 + 0.5 * sin_turns(v * 3.0 + 0.5 * n);
    let mut level = 0.45 + 0.25 * (n - 0.5) + 0.10 * seam;
    if h01(x as i32, y as i32, seed ^ 0x71) > 0.965 {
        level -= 0.18;
    }
    quant(level, &LIMESTONE_PAL)
}

/// Cristal: facetas de Worley(4) con reflejos claros.
fn crystal_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let w = worley_tiled(u, v, 4, 4, seed);
    let facet = 1.0 - smoothstep(0.0, 0.5, w);
    let grain = fbm_tiled(u, v, 8, 8, 2, seed ^ 0x2C);
    let mut level = 0.25 + 0.55 * facet + 0.10 * (grain - 0.5);
    if h01(x as i32, y as i32, seed ^ 0x9C) > 0.97 {
        level = 1.0;
    }
    quant(level, &CRYSTAL_PAL)
}

/// Arcilla: grano fino suave con vetas sedosas y ligeras motas compactas.
fn clay_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let smooth = fbm_tiled(u, v, 4, 4, 3, seed);
    let fold = 0.5 + 0.5 * sin_turns(v * 2.0 + 0.35 * smooth);
    let mut level = 0.42 + 0.30 * (smooth - 0.5) + 0.14 * (fold - 0.5);
    if h01(x as i32, y as i32, seed ^ 0x4C) > 0.94 {
        level -= 0.16;
    }
    quant(level, &CLAY_PAL)
}

/// Antorcha (JG-11): fondo cálido, palo de madera y llama en gota con núcleo claro.
fn torch_pixel(x: u32, y: u32, seed: u64) -> Rgba {
    let (u, v) = uv(x, y);
    let grain = fbm_tiled(u, v, 4, 4, 2, seed ^ 0x70C);
    let mut color = mix(TORCH_BG, [0x3A, 0x2A, 0x1E, ALPHA], grain);
    // Halo cálido alrededor de la llama, para que la antorcha se lea encendida.
    let dx = u - 0.5;
    let dy = v - 0.30;
    let glow = (1.0 - (dx * dx + dy * dy).sqrt() * 2.6).max(0.0);
    color = mix(color, TORCH_FLAME[1], glow * 0.45);

    // Palo: columna central del tercio inferior, con veta y bordes sombreados.
    if (13..=18).contains(&x) && y >= 13 {
        let edge = if x == 13 || x == 18 { 0.72 } else { 1.0 };
        let grain = h01(x as i32, y as i32, seed ^ 0x51);
        let wood = TORCH_WOOD[(grain * 2.0) as usize];
        color = shade(wood, edge * (0.92 + 0.16 * grain));
    }

    // Llama en gota: ancha en el centro y afilada arriba, con borde irregular.
    let flame_y = (y as f32 - 2.0) / 15.0;
    if (0.0..=1.0).contains(&flame_y) {
        let half = 6.2 * (flame_y * (1.0 - flame_y) * 4.0).sqrt()
            + (h01(x as i32, y as i32, seed ^ 0xF1) - 0.5) * 1.1;
        let fx = (x as f32 - 15.5).abs();
        if fx <= half {
            let core =
                1.0 - (fx / half.max(0.5)).clamp(0.0, 1.0) * 0.65 - (flame_y - 0.55).abs() * 0.9;
            let level = core.clamp(0.0, 1.0);
            color = if level > 0.72 {
                TORCH_FLAME[3]
            } else if level > 0.48 {
                TORCH_FLAME[2]
            } else if level > 0.25 {
                TORCH_FLAME[1]
            } else {
                TORCH_FLAME[0]
            };
        }
    }

    // Chispa suelta por encima de la llama.
    if y < 6 && h01(x as i32, y as i32, seed ^ 0xE3) > 0.955 {
        color = TORCH_FLAME[2];
    }
    color
}
