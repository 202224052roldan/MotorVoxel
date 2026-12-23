//! Catálogo de materiales y asignación de capas de textura (F4 · paso P1).
//!
//! Congela la **tabla de capas** del catálogo F4 y, desde P2, genera el
//! contenido procedural de cada capa con [`recipes`]. Las 19 identidades de F4 (más las 36
//! que añade F13-P6a para los biomas, al final del catálogo) tienen receta propia y estable;
//! los alias de capa (hierba -Y, arenisca -Y) no se deduplican por bytes.
//!
//! Lo que este módulo fija (contrato del vértice v2, spec §1.2):
//!
//! * Cada material registrado ocupa un tramo contiguo de capas 'base..base+tiles'.
//! * 'base' se asigna **en orden de registro y sin huecos** (lo garantiza el constructor).
//! * Una capa es un índice de 13 bits: 'CAP = 256' hoy, techo del vértice 8192.
//! * Las capas **no se deduplican por contenido**. Las baldosas compartidas (hierba '-Y' con
//!   la tierra; arenisca '-Y' con su '+Y') se declaran explícitamente, para no perder las
//!   19 identidades semánticas aunque hoy todas se rendericen igual.
//!
//! La dirección de cara usa el orden que ya emite el mesher (vx-mesh):
//! '0 = +X, 1 = -X, 2 = +Y, 3 = -Y, 4 = +Z, 5 = -Z'.
//!
//! Este módulo **no depende de vx-mesh ni de vx-render**: solo de crate::BlockId.

use crate::{block_id, material_of, BlockId, MATERIAL_COUNT};

pub mod crop;
pub mod foliage;
pub mod minefast;
pub mod mips;
pub mod noise;
pub mod recipes;
pub mod tga;

/// Lado del tile en texeles (spec §2.1).
pub const TILE: u32 = 32;

/// Niveles de mip: 32 -> 16 -> 8 -> 4 -> 2 -> 1 (spec §2.1).
pub const MIPS: u32 = 6;

/// Capas reservadas en el array A32 (spec §2.1).
pub const CAP: u16 = 256;

/// Techo de capas direccionables por el vértice v2: el campo 'layer' ocupa 13 bits.
pub const MAX_LAYERS: u16 = 8192;

/// Ids de bloque direccionables: 13 bits desde F13-P5 (8 de material << 5 | 5 de estado).
///
/// Ojo: **no** es el campo del vértice (ese es la capa de textura, [MAX_LAYERS]). Este
/// módulo consulta por material, así que el espacio de búsqueda real son 256 materiales.
pub const MAX_BLOCKS: usize = crate::ID_SPACE;

/// Capa que se devuelve para un material fuera del catálogo o una dirección inválida.
///
/// Deliberadamente la 0: siempre existe, nunca sale del array y es visible (magenta en P1,
/// piedra cuando P2 traiga las recetas). AIR nunca llega aquí desde el mesher, porque el
/// aire no genera caras; el valor es una red de seguridad, no un caso normal.
pub const FALLBACK_LAYER: u16 = 0;

/// Cara '+X' (orden del mesher).
pub const FACE_POS_X: u8 = 0;
/// Cara '-X'.
pub const FACE_NEG_X: u8 = 1;
/// Cara '+Y'.
pub const FACE_POS_Y: u8 = 2;
/// Cara '-Y'.
pub const FACE_NEG_Y: u8 = 3;
/// Cara '+Z'.
pub const FACE_POS_Z: u8 = 4;
/// Cara '-Z'.
pub const FACE_NEG_Z: u8 = 5;
/// Número de caras; toda dirección '>= FACE_COUNT' es inválida.
pub const FACE_COUNT: u8 = 6;

/// Identidad semántica de una capa.
///
/// Es el nombre estable que usarán las recetas (P2) y el hot-reload (P9): aunque hoy todas
/// las capas sean magenta, cada identidad conserva **su propia capa**.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TileId {
    /// Piedra.
    Stone = 0,
    /// Tierra.
    Dirt = 1,
    /// Hierba, cara superior.
    GrassTop = 2,
    /// Hierba, caras laterales.
    GrassSide = 3,
    /// Arena.
    Sand = 4,
    /// Agua.
    Water = 5,
    /// Tronco, testas.
    LogTop = 6,
    /// Tronco, corteza.
    LogSide = 7,
    /// Hojas.
    Leaves = 8,
    /// Tablones.
    Planks = 9,
    /// Roca.
    Rock = 10,
    /// Grava.
    Gravel = 11,
    /// Ladrillo.
    Brick = 12,
    /// Vidrio.
    Glass = 13,
    /// Mineral de oro.
    GoldOre = 14,
    /// Nieve.
    Snow = 15,
    /// Arenisca, cara superior.
    SandstoneTop = 16,
    /// Arenisca, caras laterales.
    SandstoneSide = 17,
    /// Hierba alta (cutout, F5).
    TallGrass = 18,

    // --- F13-P6a: identidades de los biomas (materiales 17..=41) ---
    /// Hierba seca, cara superior (sabana/estepa).
    GrassDryTop = 19,
    /// Hierba seca, caras laterales.
    GrassDrySide = 20,
    /// Hierba de selva, cara superior.
    GrassJungleTop = 21,
    /// Hierba de selva, caras laterales.
    GrassJungleSide = 22,
    /// Hierba fría, cara superior (taiga/tundra).
    GrassColdTop = 23,
    /// Hierba fría, caras laterales.
    GrassColdSide = 24,
    /// Hierba de pradera con flores, cara superior.
    GrassMeadowTop = 25,
    /// Hierba de pradera con flores, caras laterales.
    GrassMeadowSide = 26,
    /// Tierra roja (badlands).
    DirtRed = 27,
    /// Arena roja (desierto cálido y badlands).
    SandRed = 28,
    /// Roca roja de los cañones.
    RockRed = 29,
    /// Estrato de óxido (banda rojiza de las mesas).
    StrataRust = 30,
    /// Estrato hueso (banda clara de las mesas).
    StrataPale = 31,
    /// Hielo (charcas heladas y lagos fríos).
    Ice = 32,
    /// Tronco de abedul, testa.
    LogTopBirch = 33,
    /// Tronco de abedul, corteza.
    LogSideBirch = 34,
    /// Tronco de pino/abeto, testa.
    LogTopPine = 35,
    /// Tronco de pino/abeto, corteza.
    LogSidePine = 36,
    /// Tronco de selva, testa.
    LogTopJungle = 37,
    /// Tronco de selva, corteza.
    LogSideJungle = 38,
    /// Tronco de acacia, testa.
    LogTopAcacia = 39,
    /// Tronco de acacia, corteza.
    LogSideAcacia = 40,
    /// Tronco de palmera, testa.
    LogTopPalm = 41,
    /// Tronco de palmera, corteza.
    LogSidePalm = 42,
    /// Tronco muerto, testa.
    LogTopDead = 43,
    /// Tronco muerto, corteza.
    LogSideDead = 44,
    /// Hojas de abedul.
    LeavesBirch = 45,
    /// Hojas de pino/abeto.
    LeavesPine = 46,
    /// Hojas de selva.
    LeavesJungle = 47,
    /// Hojas de acacia.
    LeavesAcacia = 48,
    /// Hojas de palmera.
    LeavesPalm = 49,
    /// Hojas de pantano.
    LeavesSwamp = 50,
    /// Cactus, testa.
    CactusTop = 51,
    /// Cactus, costillas.
    CactusSide = 52,
    /// Caliza de las cuevas.
    Limestone = 53,
    /// Cristal de las cavernas profundas.
    Crystal = 54,
    /// Arcilla (F9, criterio 4 de ADR-001).
    Clay = 55,
    /// Antorcha (JG-11).
    Torch = 56,
}

impl TileId {
    /// Todas las identidades del catálogo, en orden de capa.
    pub const ALL: [TileId; 57] = [
        TileId::Stone,
        TileId::Dirt,
        TileId::GrassTop,
        TileId::GrassSide,
        TileId::Sand,
        TileId::Water,
        TileId::LogTop,
        TileId::LogSide,
        TileId::Leaves,
        TileId::Planks,
        TileId::Rock,
        TileId::Gravel,
        TileId::Brick,
        TileId::Glass,
        TileId::GoldOre,
        TileId::Snow,
        TileId::SandstoneTop,
        TileId::SandstoneSide,
        TileId::TallGrass,
        TileId::GrassDryTop,
        TileId::GrassDrySide,
        TileId::GrassJungleTop,
        TileId::GrassJungleSide,
        TileId::GrassColdTop,
        TileId::GrassColdSide,
        TileId::GrassMeadowTop,
        TileId::GrassMeadowSide,
        TileId::DirtRed,
        TileId::SandRed,
        TileId::RockRed,
        TileId::StrataRust,
        TileId::StrataPale,
        TileId::Ice,
        TileId::LogTopBirch,
        TileId::LogSideBirch,
        TileId::LogTopPine,
        TileId::LogSidePine,
        TileId::LogTopJungle,
        TileId::LogSideJungle,
        TileId::LogTopAcacia,
        TileId::LogSideAcacia,
        TileId::LogTopPalm,
        TileId::LogSidePalm,
        TileId::LogTopDead,
        TileId::LogSideDead,
        TileId::LeavesBirch,
        TileId::LeavesPine,
        TileId::LeavesJungle,
        TileId::LeavesAcacia,
        TileId::LeavesPalm,
        TileId::LeavesSwamp,
        TileId::CactusTop,
        TileId::CactusSide,
        TileId::Limestone,
        TileId::Crystal,
        TileId::Clay,
        TileId::Torch,
    ];

    /// Número de identidades distintas (= capas de la tabla de §2.5).
    pub const COUNT: usize = TileId::ALL.len();

    /// Índice de la identidad, válido para indexar tablas internas.
    #[inline]
    pub const fn as_index(self) -> usize {
        self as usize
    }

    /// Identidad correspondiente a un índice, si existe.
    #[inline]
    pub fn from_index(index: usize) -> Option<TileId> {
        TileId::ALL.get(index).copied()
    }
}

/// Conjunto de baldosas de un bloque (spec §1, «Vocabulario»).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileSet {
    /// La misma baldosa en las seis caras.
    All,
    /// Arriba (+Y), laterales y abajo (-Y), con posible deduplicación.
    TopSideBottom,
    /// Tronco: testas en ±Y y corteza en las cuatro laterales.
    Log,
}

impl TileSet {
    /// Desplazamiento de la capa dentro del bloque para cada dirección (spec §2.4).
    ///
    /// Solo está definido para 'dir < FACE_COUNT'; el llamador lo comprueba.
    pub const fn offset(self, dir: u8) -> u16 {
        match self {
            TileSet::All => 0,
            TileSet::Log => match dir {
                FACE_POS_Y | FACE_NEG_Y => 0,
                _ => 1,
            },
            TileSet::TopSideBottom => match dir {
                FACE_POS_Y => 0,
                FACE_NEG_Y => 2,
                _ => 1,
            },
        }
    }
}

/// Excepción a la fórmula de TileSet::offset para la cara '-Y'.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BottomRule {
    /// Sin excepción: la cara '-Y' sale de TileSet::offset.
    Set,
    /// La cara '-Y' es la misma imagen que la '+Y' (arenisca).
    SameAsTop,
    /// La cara '-Y' reutiliza la capa de una baldosa ya registrada (hierba -> tierra).
    Alias(TileId),
}

/// Familia de receta de un material (una por fila de la tabla de §2.5).
///
/// Un mismo material puede tener varias imágenes (hierba +Y y lateral, tronco +Y y lateral,
/// arenisca +Y y lateral); la imagen concreta la elige la identidad de la capa en
/// [`recipes::render_layer`], no esta familia. La familia sirve para documentar y validar
/// que una capa pertenece al material que dice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recipe {
    /// Piedra.
    Stone,
    /// Tierra.
    Dirt,
    /// Hierba (superior y lateral).
    Grass,
    /// Arena.
    Sand,
    /// Agua.
    Water,
    /// Tronco (testas y corteza).
    Log,
    /// Hojas.
    Leaves,
    /// Tablones.
    Planks,
    /// Roca.
    Rock,
    /// Grava.
    Gravel,
    /// Ladrillo.
    Brick,
    /// Vidrio.
    Glass,
    /// Mineral de oro.
    GoldOre,
    /// Nieve.
    Snow,
    /// Arenisca (superior y lateral).
    Sandstone,
    /// Hierba alta.
    TallGrass,

    // --- F13-P6a: familias de los materiales de bioma ---
    /// Hierba seca (sabana, estepa).
    GrassDry,
    /// Hierba de selva.
    GrassJungle,
    /// Hierba fría (taiga, tundra).
    GrassCold,
    /// Hierba de pradera con flores.
    GrassMeadow,
    /// Tierra roja de badlands.
    DirtRed,
    /// Arena roja.
    SandRed,
    /// Roca roja.
    RockRed,
    /// Estrato de óxido.
    StrataRust,
    /// Estrato hueso.
    StrataPale,
    /// Hielo.
    Ice,
    /// Tronco de abedul.
    LogBirch,
    /// Tronco de pino/abeto.
    LogPine,
    /// Tronco de selva.
    LogJungle,
    /// Tronco de acacia.
    LogAcacia,
    /// Tronco de palmera.
    LogPalm,
    /// Tronco muerto.
    LogDead,
    /// Hojas de abedul.
    LeavesBirch,
    /// Hojas de pino.
    LeavesPine,
    /// Hojas de selva.
    LeavesJungle,
    /// Hojas de acacia.
    LeavesAcacia,
    /// Hojas de palmera.
    LeavesPalm,
    /// Hojas de pantano.
    LeavesSwamp,
    /// Cactus.
    Cactus,
    /// Caliza.
    Limestone,
    /// Cristal.
    Crystal,
    /// Arcilla.
    Clay,
    /// Antorcha.
    Torch,
}

/// Definición de un material registrado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileDef {
    /// Id del material con **estado 0** al que pertenece (F13-P5).
    pub block: BlockId,
    /// Nombre legible, para logs y mensajes de test.
    pub name: &'static str,
    /// Cómo se reparten las baldosas entre las caras.
    pub set: TileSet,
    /// Primera capa del bloque. Sin huecos entre bloques.
    pub base: u16,
    /// Familia de receta del material. La imagen concreta de cada capa la elige su
    /// identidad ([`TileId`]) en [`recipes::render_layer`].
    pub recipe: Recipe,
    /// Semilla estable del material (las recetas de P2 parten de aquí).
    pub seed: u64,
    /// Identidad de cada capa propia, de 'base' hacia arriba.
    pub layers: &'static [TileId],
    /// Excepción de la cara '-Y', si la hay.
    pub bottom: BottomRule,
}

impl TileDef {
    /// Capas que ocupa el bloque.
    #[inline]
    pub fn tiles(&self) -> u16 {
        self.layers.len() as u16
    }

    /// Primera capa libre tras el bloque ('base + tiles').
    #[inline]
    pub fn end(&self) -> u16 {
        self.base + self.tiles()
    }
}

/// Fila de la tabla de §2.5 **sin base**: se asigna acumulando, sin huecos.
#[derive(Clone, Copy)]
struct Row {
    /// Material del catálogo (0..=255). El id se construye con estado 0 al registrar.
    material: u8,
    name: &'static str,
    set: TileSet,
    layers: &'static [TileId],
    bottom: BottomRule,
}

/// Registro estable de los 16 materiales de §2.5, en orden de 'base' creciente.
///
/// Añadir un material nuevo va **al final** (para no renumerar capas ya horneadas en un
/// mundo guardado) y en su propio paso de F4.
const ROWS: [Row; 43] = [
    Row {
        material: 1,
        name: "piedra",
        set: TileSet::All,
        layers: &[TileId::Stone],
        bottom: BottomRule::Set,
    },
    Row {
        material: 2,
        name: "tierra",
        set: TileSet::All,
        layers: &[TileId::Dirt],
        bottom: BottomRule::Set,
    },
    Row {
        material: 3,
        name: "hierba",
        set: TileSet::TopSideBottom,
        layers: &[TileId::GrassTop, TileId::GrassSide],
        bottom: BottomRule::Alias(TileId::Dirt),
    },
    Row {
        material: 4,
        name: "arena",
        set: TileSet::All,
        layers: &[TileId::Sand],
        bottom: BottomRule::Set,
    },
    Row {
        material: 5,
        name: "agua",
        set: TileSet::All,
        layers: &[TileId::Water],
        bottom: BottomRule::Set,
    },
    Row {
        material: 6,
        name: "tronco",
        set: TileSet::Log,
        layers: &[TileId::LogTop, TileId::LogSide],
        bottom: BottomRule::Set,
    },
    Row {
        material: 7,
        name: "hojas",
        set: TileSet::All,
        layers: &[TileId::Leaves],
        bottom: BottomRule::Set,
    },
    Row {
        material: 8,
        name: "tablones",
        set: TileSet::All,
        layers: &[TileId::Planks],
        bottom: BottomRule::Set,
    },
    Row {
        material: 9,
        name: "roca",
        set: TileSet::All,
        layers: &[TileId::Rock],
        bottom: BottomRule::Set,
    },
    Row {
        material: 10,
        name: "grava",
        set: TileSet::All,
        layers: &[TileId::Gravel],
        bottom: BottomRule::Set,
    },
    Row {
        material: 11,
        name: "ladrillo",
        set: TileSet::All,
        layers: &[TileId::Brick],
        bottom: BottomRule::Set,
    },
    Row {
        material: 12,
        name: "vidrio",
        set: TileSet::All,
        layers: &[TileId::Glass],
        bottom: BottomRule::Set,
    },
    Row {
        material: 13,
        name: "mineral de oro",
        set: TileSet::All,
        layers: &[TileId::GoldOre],
        bottom: BottomRule::Set,
    },
    Row {
        material: 14,
        name: "nieve",
        set: TileSet::All,
        layers: &[TileId::Snow],
        bottom: BottomRule::Set,
    },
    Row {
        material: 15,
        name: "arenisca",
        set: TileSet::TopSideBottom,
        layers: &[TileId::SandstoneTop, TileId::SandstoneSide],
        bottom: BottomRule::SameAsTop,
    },
    Row {
        material: 16,
        name: "hierba alta",
        set: TileSet::All,
        layers: &[TileId::TallGrass],
        bottom: BottomRule::Set,
    },
    // --- F13-P6a: materiales de bioma, añadidos AL FINAL para no renumerar capas ---
    Row {
        material: 17,
        name: "hierba seca",
        set: TileSet::TopSideBottom,
        layers: &[TileId::GrassDryTop, TileId::GrassDrySide],
        bottom: BottomRule::Alias(TileId::Dirt),
    },
    Row {
        material: 18,
        name: "hierba de selva",
        set: TileSet::TopSideBottom,
        layers: &[TileId::GrassJungleTop, TileId::GrassJungleSide],
        bottom: BottomRule::Alias(TileId::Dirt),
    },
    Row {
        material: 19,
        name: "hierba fria",
        set: TileSet::TopSideBottom,
        layers: &[TileId::GrassColdTop, TileId::GrassColdSide],
        bottom: BottomRule::Alias(TileId::Dirt),
    },
    Row {
        material: 20,
        name: "hierba de pradera",
        set: TileSet::TopSideBottom,
        layers: &[TileId::GrassMeadowTop, TileId::GrassMeadowSide],
        bottom: BottomRule::Alias(TileId::Dirt),
    },
    Row {
        material: 21,
        name: "tierra roja",
        set: TileSet::All,
        layers: &[TileId::DirtRed],
        bottom: BottomRule::Set,
    },
    Row {
        material: 22,
        name: "arena roja",
        set: TileSet::All,
        layers: &[TileId::SandRed],
        bottom: BottomRule::Set,
    },
    Row {
        material: 23,
        name: "roca roja",
        set: TileSet::All,
        layers: &[TileId::RockRed],
        bottom: BottomRule::Set,
    },
    Row {
        material: 24,
        name: "estrato oxido",
        set: TileSet::All,
        layers: &[TileId::StrataRust],
        bottom: BottomRule::Set,
    },
    Row {
        material: 25,
        name: "estrato hueso",
        set: TileSet::All,
        layers: &[TileId::StrataPale],
        bottom: BottomRule::Set,
    },
    Row {
        material: 26,
        name: "hielo",
        set: TileSet::All,
        layers: &[TileId::Ice],
        bottom: BottomRule::Set,
    },
    Row {
        material: 27,
        name: "tronco de abedul",
        set: TileSet::Log,
        layers: &[TileId::LogTopBirch, TileId::LogSideBirch],
        bottom: BottomRule::Set,
    },
    Row {
        material: 28,
        name: "tronco de pino",
        set: TileSet::Log,
        layers: &[TileId::LogTopPine, TileId::LogSidePine],
        bottom: BottomRule::Set,
    },
    Row {
        material: 29,
        name: "tronco de selva",
        set: TileSet::Log,
        layers: &[TileId::LogTopJungle, TileId::LogSideJungle],
        bottom: BottomRule::Set,
    },
    Row {
        material: 30,
        name: "tronco de acacia",
        set: TileSet::Log,
        layers: &[TileId::LogTopAcacia, TileId::LogSideAcacia],
        bottom: BottomRule::Set,
    },
    Row {
        material: 31,
        name: "tronco de palmera",
        set: TileSet::Log,
        layers: &[TileId::LogTopPalm, TileId::LogSidePalm],
        bottom: BottomRule::Set,
    },
    Row {
        material: 32,
        name: "tronco muerto",
        set: TileSet::Log,
        layers: &[TileId::LogTopDead, TileId::LogSideDead],
        bottom: BottomRule::Set,
    },
    Row {
        material: 33,
        name: "hojas de abedul",
        set: TileSet::All,
        layers: &[TileId::LeavesBirch],
        bottom: BottomRule::Set,
    },
    Row {
        material: 34,
        name: "hojas de pino",
        set: TileSet::All,
        layers: &[TileId::LeavesPine],
        bottom: BottomRule::Set,
    },
    Row {
        material: 35,
        name: "hojas de selva",
        set: TileSet::All,
        layers: &[TileId::LeavesJungle],
        bottom: BottomRule::Set,
    },
    Row {
        material: 36,
        name: "hojas de acacia",
        set: TileSet::All,
        layers: &[TileId::LeavesAcacia],
        bottom: BottomRule::Set,
    },
    Row {
        material: 37,
        name: "hojas de palmera",
        set: TileSet::All,
        layers: &[TileId::LeavesPalm],
        bottom: BottomRule::Set,
    },
    Row {
        material: 38,
        name: "hojas de pantano",
        set: TileSet::All,
        layers: &[TileId::LeavesSwamp],
        bottom: BottomRule::Set,
    },
    Row {
        material: 39,
        name: "cactus",
        set: TileSet::Log,
        layers: &[TileId::CactusTop, TileId::CactusSide],
        bottom: BottomRule::Set,
    },
    Row {
        material: 40,
        name: "caliza",
        set: TileSet::All,
        layers: &[TileId::Limestone],
        bottom: BottomRule::Set,
    },
    Row {
        material: 41,
        name: "cristal",
        set: TileSet::All,
        layers: &[TileId::Crystal],
        bottom: BottomRule::Set,
    },
    Row {
        material: 42,
        name: "arcilla",
        set: TileSet::All,
        layers: &[TileId::Clay],
        bottom: BottomRule::Set,
    },
    Row {
        material: 43,
        name: "antorcha",
        set: TileSet::All,
        layers: &[TileId::Torch],
        bottom: BottomRule::Set,
    },
];

/// Cuenta las capas de la tabla en tiempo de compilación.
const fn count_layers() -> usize {
    let mut total = 0;
    let mut i = 0;
    while i < ROWS.len() {
        total += ROWS[i].layers.len();
        i += 1;
    }
    total
}

/// Total de capas de la tabla de §2.5 ('L = 19').
pub const LAYERS: u16 = count_layers() as u16;

// La tabla no puede pasarse de CAP ni del techo de 13 bits del vértice: si alguien añade
// materiales sin control, esto rompe la compilación en vez de la GPU en tiempo de ejecución.
const _: () = assert!(LAYERS <= CAP);
const _: () = assert!(LAYERS <= MAX_LAYERS);

/// Semilla estable de un material (FNV-1a, misma familia que la spec §4.4).
///
/// Se hashea el **número de material** (1 piedra, 5 agua…), no el id: los ids cambiaron de
/// valor al meter el estado en ellos (F13-P5) y las capas de F4 no deben moverse.
const fn seed_of(material: u8) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    h ^= material as u64;
    h.wrapping_mul(0x100_0000_01B3)
}

/// 'by_block' guarda índices a 'defs'; este centinela marca «no registrado».
const NO_BLOCK: u16 = u16::MAX;
/// 'by_tile' guarda capas; este centinela marca «no asignada».
const NO_LAYER: u16 = u16::MAX;

/// Tabla de materiales -> capas de textura.
///
/// Se construye una vez al arrancar y es inmutable: el mesher (P5) y el uploader (P4) solo
/// consultan. Los índices son u16 y caben en el campo 'layer' del vértice v2.
#[derive(Clone, Debug)]
pub struct TileMap {
    defs: Vec<TileDef>,
    /// by_block[material] -> índice en 'defs', o NO_BLOCK.
    ///
    /// La clave es el **material** (0..=255): el estado del id no elige textura.
    by_block: Vec<u16>,
    /// by_tile[tile] -> capa, o NO_LAYER.
    by_tile: Vec<u16>,
}

impl TileMap {
    /// Construye la tabla de §2.5 y valida sus invariantes.
    ///
    /// Los 'assert!' de aquí solo pueden saltar si alguien edita ROWS mal: son errores de
    /// programación, no datos del usuario.
    pub fn new() -> TileMap {
        let mut defs = Vec::with_capacity(ROWS.len());
        let mut by_block = vec![NO_BLOCK; MATERIAL_COUNT];
        let mut by_tile = vec![NO_LAYER; TileId::COUNT];
        let mut base = 0u16;

        for row in ROWS {
            let tiles = row.layers.len() as u16;
            assert!(row.material != 0, "el aire no lleva textura");
            assert!(
                (row.material as usize) < MATERIAL_COUNT,
                "material {} fuera del espacio de 8 bits",
                row.material
            );
            assert!(
                by_block[row.material as usize] == NO_BLOCK,
                "material {} registrado dos veces",
                row.material
            );
            assert!(
                tiles > 0,
                "el material {} no declara ninguna capa",
                row.material
            );
            assert!(
                base + tiles <= CAP,
                "la tabla se pasa de CAP: base {} + {} capas > {}",
                base,
                tiles,
                CAP
            );
            assert!(
                row.set == TileSet::TopSideBottom || row.bottom == BottomRule::Set,
                "el material {} declara una excepción de -Y que su TileSet no usa",
                row.material
            );
            // Cuántas capas pide cada conjunto: All pide 1, Log pide 2, TopSideBottom pide 3
            // salvo que su cara -Y esté deduplicada (entonces 2). Si la fila no cuadra, la
            // tabla miente en algún sitio: mejor romper aquí que hornear capas de más.
            let capas_esperadas = match row.set {
                TileSet::All => 1,
                TileSet::Log => 2,
                TileSet::TopSideBottom => match row.bottom {
                    BottomRule::Set => 3,
                    BottomRule::SameAsTop | BottomRule::Alias(_) => 2,
                },
            };
            assert_eq!(
                tiles, capas_esperadas,
                "el material {} declara {} capas y su TileSet pide {}",
                row.material, tiles, capas_esperadas
            );

            for (i, &tile) in row.layers.iter().enumerate() {
                assert!(
                    by_tile[tile.as_index()] == NO_LAYER,
                    "la baldosa {tile:?} ya tenía capa"
                );
                by_tile[tile.as_index()] = base + i as u16;
            }
            if let BottomRule::Alias(tile) = row.bottom {
                assert!(
                    by_tile[tile.as_index()] != NO_LAYER,
                    "el alias {tile:?} del material {} apunta a una baldosa aún no registrada",
                    row.material
                );
            }

            defs.push(TileDef {
                // El id del catálogo es el del material con estado 0 (F13-P5).
                block: block_id(row.material, 0),
                name: row.name,
                set: row.set,
                base,
                recipe: recipes::family_of(row.layers[0]),
                // La semilla se calcula con el **material**, no con el id, para que las
                // texturas de F4 no cambien al meter el estado en el id.
                seed: seed_of(row.material),
                layers: row.layers,
                bottom: row.bottom,
            });
            by_block[row.material as usize] = defs.len() as u16 - 1;
            base += tiles;
        }

        debug_assert_eq!(base, LAYERS);
        TileMap {
            defs,
            by_block,
            by_tile,
        }
    }

    /// Definición de un material, si está registrado.
    ///
    /// Acepta cualquier estado: la capa la decide el material (F13-P5).
    #[inline]
    pub fn def(&self, block: BlockId) -> Option<&TileDef> {
        let index = *self.by_block.get(material_of(block) as usize)?;
        if index == NO_BLOCK {
            return None;
        }
        self.defs.get(index as usize)
    }

    /// ¿Está el material en el catálogo?
    #[inline]
    pub fn is_registered(&self, block: BlockId) -> bool {
        self.def(block).is_some()
    }

    /// Capa para la cara 'dir' de un material, o None si el material o la dirección no
    /// están registrados. Es la variante no silenciosa de TileMap::layer.
    pub fn try_layer(&self, block: BlockId, dir: u8) -> Option<u16> {
        if dir >= FACE_COUNT {
            return None;
        }
        let def = self.def(block)?;
        let layer = match def.set {
            TileSet::All => def.base,
            TileSet::Log => def.base + TileSet::Log.offset(dir),
            TileSet::TopSideBottom => match (dir, def.bottom) {
                (FACE_NEG_Y, BottomRule::SameAsTop) => def.base,
                (FACE_NEG_Y, BottomRule::Alias(tile)) => self.layer_of(tile)?,
                _ => def.base + TileSet::TopSideBottom.offset(dir),
            },
        };
        Some(layer)
    }

    /// Capa para la cara 'dir' de un material.
    ///
    /// Si el material no está en el catálogo o 'dir >= FACE_COUNT', devuelve
    /// FALLBACK_LAYER en vez de entrar en pánico. Contrato: la tabla nunca deja sin definir
    /// una capa dentro de '0..LAYERS'; FALLBACK_LAYER solo cubre entradas fuera del catálogo.
    #[inline]
    pub fn layer(&self, block: BlockId, dir: u8) -> u16 {
        self.try_layer(block, dir).unwrap_or(FALLBACK_LAYER)
    }

    /// Capa asignada a una baldosa, si tiene una.
    #[inline]
    pub fn layer_of(&self, tile: TileId) -> Option<u16> {
        let layer = *self.by_tile.get(tile.as_index())?;
        (layer != NO_LAYER).then_some(layer)
    }

    /// Capas totales de la tabla ('L').
    #[inline]
    pub fn layer_count(&self) -> u16 {
        LAYERS
    }

    /// Recorre las capas en orden: '(capa, baldosa)'. Es lo que subirá P4 a la GPU.
    pub fn tiles(&self) -> impl Iterator<Item = (u16, TileId)> + '_ {
        self.by_tile
            .iter()
            .enumerate()
            .filter_map(|(index, &layer)| {
                (layer != NO_LAYER).then_some((layer, TileId::ALL[index]))
            })
    }

    /// Definiciones registradas, en orden de 'base'.
    #[inline]
    pub fn defs(&self) -> &[TileDef] {
        &self.defs
    }

    /// Material al que pertenece una identidad, si está registrada.
    ///
    /// Cada identidad tiene exactamente un material dueño (invariante de la tabla, §2.5).
    pub fn def_of_tile(&self, tile: TileId) -> Option<&TileDef> {
        self.defs.iter().find(|def| def.layers.contains(&tile))
    }
}

impl Default for TileMap {
    fn default() -> TileMap {
        TileMap::new()
    }
}

/// Capa que no pertenece al material consultado en [`render_tile_id`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotInMaterial {
    /// Material consultado.
    pub block: BlockId,
    /// Identidad que se intentó pintar.
    pub tile: TileId,
}

impl core::fmt::Display for NotInMaterial {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "la baldosa {:?} no pertenece al material {}",
            self.tile, self.block
        )
    }
}

/// Genera una identidad concreta de un material en RGBA8 **sRGB** ('TILE * TILE * 4'
/// bytes, alfa 255).
///
/// Rechaza con [`NotInMaterial`] las identidades que no son capas propias del material:
/// hierba tiene {GrassTop, GrassSide} y pedirle la tierra es un error, no un alias. Los
/// alias de la tabla de §2.5 se resuelven en [`TileMap::layer`], no aquí.
///
/// La imagen es pura: mismas entradas -> mismos bytes, en cualquier hilo.
pub fn render_tile_id(def: &TileDef, tile: TileId) -> Result<Vec<u8>, NotInMaterial> {
    if !def.layers.contains(&tile) {
        return Err(NotInMaterial {
            block: def.block,
            tile,
        });
    }
    Ok(recipes::render_layer(
        tile,
        recipes::seed_for(def.seed, tile),
    ))
}

/// Genera la **primera capa propia** del material.
///
/// Es un acceso de conveniencia para los materiales de una sola imagen; en hierba,
/// tronco y arenisca devuelve solo la primera (superior), **no** la lateral. Para elegir
/// cara se usa [`render_tile_id`] o la capa de [`TileMap::layer`].
///
/// Nunca entra en pánico: todo `TileDef` de la tabla tiene al menos una capa (invariante
/// de [`TileMap::new`]); si alguien construyera uno vacío a mano, devolvería una imagen
/// vacía en vez de romper.
pub fn render_tile(def: &TileDef) -> Vec<u8> {
    match def.layers.first() {
        Some(&first) => render_tile_id(def, first).unwrap_or_default(),
        None => Vec::new(),
    }
}

/// Las capas ya generadas, en orden de capa (índice = capa de la tabla de §2.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileImages {
    tiles: Vec<Vec<u8>>,
}

impl TileImages {
    /// Valida un catálogo preparado/importado en orden de capa, sin cambiar la tabla.
    pub fn from_layers(tiles: Vec<Vec<u8>>) -> Result<Self, &'static str> {
        if tiles.len() != usize::from(LAYERS) {
            return Err("el catálogo debe contener exactamente las capas de TileMap (LAYERS)");
        }
        if tiles
            .iter()
            .any(|image| image.len() != (TILE * TILE * 4) as usize)
        {
            return Err("cada imagen debe contener 32x32 texeles RGBA8");
        }
        Ok(Self { tiles })
    }

    /// Número de capas generadas.
    #[inline]
    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    /// ¿No hay capas? (nunca en la tabla actual).
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    /// Imagen de una capa.
    ///
    /// # Panics
    ///
    /// Si `layer` no está en `0..self.len()`.
    #[inline]
    pub fn layer(&self, layer: u16) -> &[u8] {
        &self.tiles[layer as usize]
    }

    /// Recorre las capas: '(capa, imagen)'.
    pub fn layers(&self) -> impl Iterator<Item = (u16, &[u8])> + '_ {
        self.tiles
            .iter()
            .enumerate()
            .map(|(index, image)| (index as u16, image.as_slice()))
    }

    /// Bytes totales de las capas generadas.
    pub fn byte_len(&self) -> usize {
        self.tiles.iter().map(Vec::len).sum()
    }
}

/// Construye la imagen de una identidad a partir de su material dueño (invariante de la
/// tabla: toda identidad tiene exactamente un material dueño).
fn render_identity(map: &TileMap, tile: TileId) -> Vec<u8> {
    let def = map
        .def_of_tile(tile)
        .expect("invariante de la tabla: toda identidad tiene material dueño");
    recipes::render_layer(tile, recipes::seed_for(def.seed, tile))
}

/// Genera todas las capas del catálogo (`LAYERS`) en el hilo llamante, en orden de capa.
pub fn render_all(map: &TileMap) -> TileImages {
    let jobs: Vec<(u16, TileId)> = map.tiles().collect();
    let mut tiles = Vec::with_capacity(jobs.len());
    for (index, &(layer, tile)) in jobs.iter().enumerate() {
        assert_eq!(
            usize::from(layer),
            index,
            "la tabla de capas debe ser 0..L sin huecos"
        );
        tiles.push(render_identity(map, tile));
    }
    TileImages { tiles }
}

/// Genera todas las capas en `threads` hilos con 'std::thread::scope' y tramos disjuntos.
///
/// Cada hilo escribe en su propio tramo del vector de salida, así que no hace falta
/// sincronizar nada más ni ordenar después: el orden de capa es el del índice. El
/// resultado es idéntico byte a byte al de [`render_all`] (probado).
pub fn render_all_threads(map: &TileMap, threads: usize) -> TileImages {
    let jobs: Vec<(u16, TileId)> = map.tiles().collect();
    for (index, &(layer, _)) in jobs.iter().enumerate() {
        assert_eq!(
            usize::from(layer),
            index,
            "la tabla de capas debe ser 0..L sin huecos"
        );
    }

    let mut tiles: Vec<Vec<u8>> = vec![Vec::new(); jobs.len()];
    let threads = threads.max(1).min(jobs.len().max(1));
    if threads <= 1 {
        for (slot, &(_, tile)) in tiles.iter_mut().zip(jobs.iter()) {
            *slot = render_identity(map, tile);
        }
    } else {
        let chunk = jobs.len().div_ceil(threads);
        std::thread::scope(|scope| {
            for (slots, chunk_jobs) in tiles.chunks_mut(chunk).zip(jobs.chunks(chunk)) {
                scope.spawn(move || {
                    for (slot, &(_, tile)) in slots.iter_mut().zip(chunk_jobs.iter()) {
                        *slot = render_identity(map, tile);
                    }
                });
            }
        });
    }
    TileImages { tiles }
}

#[cfg(test)]
mod tests;
