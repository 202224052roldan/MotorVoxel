//! Inventario y barra rápida del jugador (`JG-1`): lógica pura de catálogo, objetos,
//! ranuras, barra de 10 huecos y serialización a texto.
//!
//! Este módulo nace desacoplado del bucle de juego y del render para probar sus invariantes
//! primero; `JG-2`..`JG-5` lo conectarán a la interacción, al HUD, a la consola (`give`) y a
//! `jugador.txt`.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU16;

use vx_core::BlockId;

#[cfg(test)]
mod tests;

/// Número de ranuras de la barra rápida (teclas `1`–`9` y `0`).
pub const HOTBAR_SLOTS: usize = 10;
/// Tamaño máximo de pila de un bloque colocable.
pub const BLOCK_MAX_STACK: u16 = 64;

/// Tablones (`material = 8` en el catálogo F4; sin constante nombrada en `vx_core`).
pub const PLANKS: BlockId = vx_core::block_id(8, 0);
/// Ladrillo (`material = 11` en el catálogo F4; sin constante nombrada en `vx_core`).
pub const BRICK: BlockId = vx_core::block_id(11, 0);
/// Vidrio (`material = 12` en el catálogo F4; sin constante nombrada en `vx_core`).
pub const GLASS: BlockId = vx_core::block_id(12, 0);

const NO_ENTRY: u8 = u8::MAX;

/// Ficha de un bloque colocable del catálogo oficial (F4 + F13-P6a).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockEntry {
    /// Identificador canónico del material (estado `0`).
    pub block: BlockId,
    /// Clave estable ASCII para serialización y comandos (`/give`).
    pub slug: &'static str,
    /// Nombre legible en español para HUD y mensajes.
    pub display: &'static str,
    /// Etiqueta corta (≤ 6 caracteres) para casillas de la barra rápida.
    pub short: &'static str,
}

/// Catálogo ordenado de los 40 materiales sólidos colocables de `vx_core::tex::TileMap`.
///
/// Quedan fuera el aire (`0`), el agua (`5`) y la hierba alta (`16`), que no son sólidos
/// colocables mediante boxels (`vx_core::boxels::is_solid`).
pub const BLOCK_CATALOG: &[BlockEntry] = &[
    BlockEntry {
        block: vx_core::STONE,
        slug: "piedra",
        display: "Piedra",
        short: "Piedra",
    },
    BlockEntry {
        block: vx_core::DIRT,
        slug: "tierra",
        display: "Tierra",
        short: "Tierra",
    },
    BlockEntry {
        block: vx_core::GRASS,
        slug: "hierba",
        display: "Hierba",
        short: "Hierba",
    },
    BlockEntry {
        block: vx_core::SAND,
        slug: "arena",
        display: "Arena",
        short: "Arena",
    },
    BlockEntry {
        block: vx_core::WOOD,
        slug: "tronco",
        display: "Tronco",
        short: "Tronco",
    },
    BlockEntry {
        block: vx_core::LEAVES,
        slug: "hojas",
        display: "Hojas",
        short: "Hojas",
    },
    BlockEntry {
        block: PLANKS,
        slug: "tablones",
        display: "Tablones",
        short: "Tablon",
    },
    BlockEntry {
        block: vx_core::ROCK,
        slug: "roca",
        display: "Roca",
        short: "Roca",
    },
    BlockEntry {
        block: vx_core::GRAVEL,
        slug: "grava",
        display: "Grava",
        short: "Grava",
    },
    BlockEntry {
        block: BRICK,
        slug: "ladrillo",
        display: "Ladrillo",
        short: "Ladril",
    },
    BlockEntry {
        block: GLASS,
        slug: "vidrio",
        display: "Vidrio",
        short: "Vidrio",
    },
    BlockEntry {
        block: vx_core::GOLD_ORE,
        slug: "mineral_oro",
        display: "Mineral de oro",
        short: "Oro",
    },
    BlockEntry {
        block: vx_core::SNOW,
        slug: "nieve",
        display: "Nieve",
        short: "Nieve",
    },
    BlockEntry {
        block: vx_core::SANDSTONE,
        slug: "arenisca",
        display: "Arenisca",
        short: "Arenis",
    },
    BlockEntry {
        block: vx_core::GRASS_DRY,
        slug: "hierba_seca",
        display: "Hierba seca",
        short: "Hi.sec",
    },
    BlockEntry {
        block: vx_core::GRASS_JUNGLE,
        slug: "hierba_selva",
        display: "Hierba de selva",
        short: "Hi.sel",
    },
    BlockEntry {
        block: vx_core::GRASS_COLD,
        slug: "hierba_fria",
        display: "Hierba fría",
        short: "Hi.fri",
    },
    BlockEntry {
        block: vx_core::GRASS_MEADOW,
        slug: "hierba_pradera",
        display: "Hierba de pradera",
        short: "Hi.pra",
    },
    BlockEntry {
        block: vx_core::DIRT_RED,
        slug: "tierra_roja",
        display: "Tierra roja",
        short: "T.roja",
    },
    BlockEntry {
        block: vx_core::SAND_RED,
        slug: "arena_roja",
        display: "Arena roja",
        short: "A.roja",
    },
    BlockEntry {
        block: vx_core::ROCK_RED,
        slug: "roca_roja",
        display: "Roca roja",
        short: "R.roja",
    },
    BlockEntry {
        block: vx_core::STRATA_RUST,
        slug: "estrato_oxido",
        display: "Estrato óxido",
        short: "Oxido",
    },
    BlockEntry {
        block: vx_core::STRATA_PALE,
        slug: "estrato_hueso",
        display: "Estrato hueso",
        short: "Hueso",
    },
    BlockEntry {
        block: vx_core::ICE,
        slug: "hielo",
        display: "Hielo",
        short: "Hielo",
    },
    BlockEntry {
        block: vx_core::WOOD_BIRCH,
        slug: "tronco_abedul",
        display: "Tronco de abedul",
        short: "Abedul",
    },
    BlockEntry {
        block: vx_core::WOOD_PINE,
        slug: "tronco_pino",
        display: "Tronco de pino",
        short: "Pino",
    },
    BlockEntry {
        block: vx_core::WOOD_JUNGLE,
        slug: "tronco_selva",
        display: "Tronco de selva",
        short: "T.selv",
    },
    BlockEntry {
        block: vx_core::WOOD_ACACIA,
        slug: "tronco_acacia",
        display: "Tronco de acacia",
        short: "Acacia",
    },
    BlockEntry {
        block: vx_core::WOOD_PALM,
        slug: "tronco_palmera",
        display: "Tronco de palmera",
        short: "Palma",
    },
    BlockEntry {
        block: vx_core::WOOD_DEAD,
        slug: "tronco_muerto",
        display: "Tronco muerto",
        short: "Muerto",
    },
    BlockEntry {
        block: vx_core::LEAVES_BIRCH,
        slug: "hojas_abedul",
        display: "Hojas de abedul",
        short: "Ho.abe",
    },
    BlockEntry {
        block: vx_core::LEAVES_PINE,
        slug: "hojas_pino",
        display: "Hojas de pino",
        short: "Ho.pin",
    },
    BlockEntry {
        block: vx_core::LEAVES_JUNGLE,
        slug: "hojas_selva",
        display: "Hojas de selva",
        short: "Ho.sel",
    },
    BlockEntry {
        block: vx_core::LEAVES_ACACIA,
        slug: "hojas_acacia",
        display: "Hojas de acacia",
        short: "Ho.aca",
    },
    BlockEntry {
        block: vx_core::LEAVES_PALM,
        slug: "hojas_palmera",
        display: "Hojas de palmera",
        short: "Ho.pal",
    },
    BlockEntry {
        block: vx_core::LEAVES_SWAMP,
        slug: "hojas_pantano",
        display: "Hojas de pantano",
        short: "Ho.pan",
    },
    BlockEntry {
        block: vx_core::CACTUS,
        slug: "cactus",
        display: "Cactus",
        short: "Cactus",
    },
    BlockEntry {
        block: vx_core::LIMESTONE,
        slug: "caliza",
        display: "Caliza",
        short: "Caliza",
    },
    BlockEntry {
        block: vx_core::CRYSTAL,
        slug: "cristal",
        display: "Cristal",
        short: "Crist",
    },
    BlockEntry {
        block: vx_core::CLAY,
        slug: "arcilla",
        display: "Arcilla",
        short: "Arcill",
    },
    BlockEntry {
        block: vx_core::TORCH,
        slug: "antorcha",
        display: "Antorcha",
        short: "Antor",
    },
];

const fn build_material_index() -> [u8; vx_core::MATERIAL_COUNT] {
    assert!(BLOCK_CATALOG.len() < NO_ENTRY as usize);
    let mut table = [NO_ENTRY; vx_core::MATERIAL_COUNT];
    let mut i = 0;
    while i < BLOCK_CATALOG.len() {
        let material = vx_core::material_of(BLOCK_CATALOG[i].block) as usize;
        assert!(
            table[material] == NO_ENTRY,
            "material duplicado en BLOCK_CATALOG"
        );
        table[material] = i as u8;
        i += 1;
    }
    table
}

/// Mapa constante `material (0..=255) -> índice en BLOCK_CATALOG` para consulta `O(1)`.
const MATERIAL_TO_ENTRY: [u8; vx_core::MATERIAL_COUNT] = build_material_index();

/// Alias comunes normalizados para facilitar `/give` en español e inglés.
const BLOCK_ALIASES: &[(&str, BlockId)] = &[
    ("cesped", vx_core::GRASS),
    ("madera", vx_core::WOOD),
    ("oro", vx_core::GOLD_ORE),
    ("stone", vx_core::STONE),
    ("dirt", vx_core::DIRT),
    ("grass", vx_core::GRASS),
    ("sand", vx_core::SAND),
    ("wood", vx_core::WOOD),
    ("log", vx_core::WOOD),
    ("leaves", vx_core::LEAVES),
    ("planks", PLANKS),
    ("rock", vx_core::ROCK),
    ("gravel", vx_core::GRAVEL),
    ("brick", BRICK),
    ("glass", GLASS),
    ("gold_ore", vx_core::GOLD_ORE),
    ("snow", vx_core::SNOW),
    ("sandstone", vx_core::SANDSTONE),
    ("ice", vx_core::ICE),
    ("limestone", vx_core::LIMESTONE),
    ("crystal", vx_core::CRYSTAL),
    ("clay", vx_core::CLAY),
    ("torch", vx_core::TORCH),
];

/// Busca la ficha del bloque normalizando su material (el estado F13-P5 no cambia el objeto).
#[inline]
pub fn block_entry(block: BlockId) -> Option<&'static BlockEntry> {
    let idx = MATERIAL_TO_ENTRY[usize::from(vx_core::material_of(block))];
    (idx != NO_ENTRY).then(|| &BLOCK_CATALOG[usize::from(idx)])
}

/// ¿El bloque pertenece al catálogo de materiales sólidos colocables?
#[inline]
pub fn is_placeable_block(block: BlockId) -> bool {
    block_entry(block).is_some()
}

/// Herramientas que ocupan una ranura de la barra rápida sin ser bloques colocables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ToolKind {
    /// Cincel para tallar microcubos `2×2×2` y formas finas `1/16` (F6).
    Chisel,
}

impl ToolKind {
    /// Clave estable ASCII para comandos y guardado.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Chisel => "cincel",
        }
    }

    /// Nombre legible en español.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Chisel => "Cincel",
        }
    }

    /// Etiqueta corta para la casilla del HUD.
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Chisel => "Cincel",
        }
    }
}

/// Objeto equipable en una ranura del inventario o barra rápida.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Item {
    /// Material sólido del catálogo (siempre normalizado a estado `0`).
    Block(BlockId),
    /// Herramienta especial (por ejemplo, el cincel).
    Tool(ToolKind),
}

impl Item {
    /// Construye un objeto de bloque si es colocable; normaliza el estado a `0` (F13-P5).
    pub fn block(id: BlockId) -> Option<Self> {
        let canonical = vx_core::material_id(id);
        is_placeable_block(canonical).then_some(Self::Block(canonical))
    }

    /// Herramienta cincel.
    pub const fn chisel() -> Self {
        Self::Tool(ToolKind::Chisel)
    }

    /// Identificador de bloque si este objeto es colocable.
    pub const fn as_block(self) -> Option<BlockId> {
        match self {
            Self::Block(id) => Some(id),
            Self::Tool(_) => None,
        }
    }

    /// ¿Es la herramienta cincel?
    pub const fn is_chisel(self) -> bool {
        matches!(self, Self::Tool(ToolKind::Chisel))
    }

    /// Límite de unidades por ranura en modo finito.
    pub const fn max_stack(self) -> u16 {
        match self {
            Self::Block(_) => BLOCK_MAX_STACK,
            Self::Tool(_) => 1,
        }
    }

    /// Clave estable ASCII para comandos y persistencia.
    pub fn slug(self) -> &'static str {
        match self {
            Self::Block(id) => block_entry(id).map_or("desconocido", |entry| entry.slug),
            Self::Tool(tool) => tool.slug(),
        }
    }

    /// Nombre legible en español para HUD y consola.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Block(id) => block_entry(id).map_or("Desconocido", |entry| entry.display),
            Self::Tool(tool) => tool.display_name(),
        }
    }

    /// Etiqueta corta (≤ 6 caracteres) para casillas de la barra rápida.
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Block(id) => block_entry(id).map_or("?", |entry| entry.short),
            Self::Tool(tool) => tool.short_label(),
        }
    }

    /// Interpreta un texto o número de material como un [`Item`] válido.
    pub fn parse(raw: &str) -> Result<Self, ItemParseError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ItemParseError::Empty);
        }

        let (scope, body) = split_scope_prefix(trimmed);
        let body = body.trim();
        if body.is_empty() {
            return Err(ItemParseError::Empty);
        }

        if let Ok(material) = body.parse::<u8>() {
            if scope == ParseScope::ToolOnly {
                return Err(ItemParseError::ScopeMismatch);
            }
            return parse_material_number(material);
        }

        let key = normalize_key(body);
        if key.is_empty() {
            return Err(ItemParseError::Unknown);
        }

        if scope != ParseScope::ToolOnly {
            if let Some(name) = non_placeable_name(&key) {
                return Err(ItemParseError::NonPlaceable(name));
            }
        }

        if matches!(key.as_str(), "cincel" | "chisel") {
            if scope == ParseScope::BlockOnly {
                return Err(ItemParseError::ScopeMismatch);
            }
            return Ok(Self::chisel());
        }

        if let Some(entry) = BLOCK_CATALOG.iter().find(|entry| entry.slug == key) {
            if scope == ParseScope::ToolOnly {
                return Err(ItemParseError::ScopeMismatch);
            }
            return Ok(Self::Block(entry.block));
        }

        if let Some(&(_, block)) = BLOCK_ALIASES.iter().find(|&&(alias, _)| alias == key) {
            if scope == ParseScope::ToolOnly {
                return Err(ItemParseError::ScopeMismatch);
            }
            return Ok(Self::Block(block));
        }

        Err(ItemParseError::Unknown)
    }
}

/// Recorre en orden determinista todos los objetos disponibles (39 bloques + cincel).
pub fn all_items() -> impl Iterator<Item = Item> {
    BLOCK_CATALOG
        .iter()
        .map(|entry| Item::Block(entry.block))
        .chain(std::iter::once(Item::chisel()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParseScope {
    Any,
    BlockOnly,
    ToolOnly,
}

fn split_scope_prefix(raw: &str) -> (ParseScope, &str) {
    if let Some((prefix, rest)) = raw.split_once(':') {
        let lower = prefix.trim().to_ascii_lowercase();
        if lower == "bloque" {
            return (ParseScope::BlockOnly, rest);
        }
        if lower == "herramienta" {
            return (ParseScope::ToolOnly, rest);
        }
    }
    (ParseScope::Any, raw)
}

fn parse_material_number(material: u8) -> Result<Item, ItemParseError> {
    match material {
        0 => Err(ItemParseError::NonPlaceable("aire")),
        5 => Err(ItemParseError::NonPlaceable("agua")),
        16 => Err(ItemParseError::NonPlaceable("hierba alta")),
        _ => Item::block(vx_core::block_id(material, 0)).ok_or(ItemParseError::Unknown),
    }
}

fn non_placeable_name(normalized_key: &str) -> Option<&'static str> {
    match normalized_key {
        "aire" | "air" => Some("aire"),
        "agua" | "water" => Some("agua"),
        "hierba_alta" | "tall_grass" | "tallgrass" => Some("hierba alta"),
        _ => None,
    }
}

/// Normaliza un nombre de objeto a ASCII en minúsculas separado por `_` y sin conector `de`.
fn normalize_key(raw: &str) -> String {
    let mut ascii = String::with_capacity(raw.len());
    for ch in raw.chars() {
        for lower in ch.to_lowercase() {
            ascii.push(fold_spanish_accent(lower));
        }
    }
    let mut out = String::with_capacity(ascii.len());
    for word in ascii.split(|c: char| c.is_whitespace() || c == '_' || c == '-') {
        if word.is_empty() || word == "de" {
            continue;
        }
        if !out.is_empty() {
            out.push('_');
        }
        out.push_str(word);
    }
    out
}

const fn fold_spanish_accent(ch: char) -> char {
    match ch {
        'á' | 'à' | 'ä' | 'â' => 'a',
        'é' | 'è' | 'ë' | 'ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' => 'o',
        'ú' | 'ù' | 'ü' | 'û' => 'u',
        'ñ' => 'n',
        _ => ch,
    }
}

/// Error al interpretar un nombre o identificador de objeto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemParseError {
    Empty,
    Unknown,
    ScopeMismatch,
    NonPlaceable(&'static str),
}

impl fmt::Display for ItemParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("nombre de objeto vacío"),
            Self::Unknown => f.write_str("objeto desconocido"),
            Self::ScopeMismatch => f.write_str("el tipo de objeto no coincide con el prefijo"),
            Self::NonPlaceable(name) => write!(f, "«{name}» no es un bloque sólido colocable"),
        }
    }
}

impl std::error::Error for ItemParseError {}

/// Contenido de una ranura: objeto ilimitado (`count = None`, creativo) o pila finita.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    item: Item,
    count: Option<NonZeroU16>,
}

impl Slot {
    /// Ranura ilimitada (modo creativo).
    pub const fn unlimited(item: Item) -> Self {
        Self { item, count: None }
    }

    /// Ranura con pila finita (`1..=item.max_stack()`).
    pub fn finite(item: Item, count: u16) -> Option<Self> {
        if count == 0 || count > item.max_stack() {
            return None;
        }
        NonZeroU16::new(count).map(|n| Self {
            item,
            count: Some(n),
        })
    }

    /// Objeto guardado en la ranura.
    pub const fn item(self) -> Item {
        self.item
    }

    /// Cantidad de unidades; `None` significa ilimitado.
    pub fn count(self) -> Option<u16> {
        self.count.map(NonZeroU16::get)
    }

    /// ¿La ranura es ilimitada (modo creativo)?
    pub const fn is_unlimited(self) -> bool {
        self.count.is_none()
    }

    /// Serializa la ranura a su forma compacta (`<slug>` o `<slug> <n>`).
    pub fn format_token(self) -> String {
        match self.count {
            Some(n) => format!("{} {}", self.item.slug(), n.get()),
            None => self.item.slug().to_string(),
        }
    }

    /// Interpreta el valor de una ranura (`vacio`, `<slug>` o `<slug> <n>`).
    pub fn parse_token(raw: &str) -> Result<Option<Self>, InventoryParseError> {
        let mut parts = raw.split_whitespace();
        let Some(first) = parts.next() else {
            return Err(InventoryParseError::InvalidSlot);
        };
        if first.eq_ignore_ascii_case("vacio") {
            return if parts.next().is_none() {
                Ok(None)
            } else {
                Err(InventoryParseError::InvalidSlot)
            };
        }

        let item = Item::parse(first).map_err(InventoryParseError::Item)?;
        let Some(second) = parts.next() else {
            return Ok(Some(Self::unlimited(item)));
        };
        if parts.next().is_some() {
            return Err(InventoryParseError::InvalidSlot);
        }
        let count: u16 = second
            .parse()
            .map_err(|_| InventoryParseError::InvalidCount)?;
        Self::finite(item, count)
            .map(Some)
            .ok_or(InventoryParseError::InvalidCount)
    }
}

/// Barra rápida de 10 ranuras en orden fijo e índice seleccionado en `0..HOTBAR_SLOTS`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hotbar {
    slots: [Option<Slot>; HOTBAR_SLOTS],
    selected: usize,
}

impl Default for Hotbar {
    fn default() -> Self {
        Self::creative()
    }
}

impl Hotbar {
    /// Barra rápida inicial del modo creativo: 10 ranuras llenas e ilimitadas con
    /// materiales comunes variados y el Cincel en la última ranura (`0`).
    pub const fn creative() -> Self {
        Self {
            slots: [
                Some(Slot::unlimited(Item::Block(vx_core::STONE))),
                Some(Slot::unlimited(Item::Block(vx_core::DIRT))),
                Some(Slot::unlimited(Item::Block(vx_core::GRASS))),
                Some(Slot::unlimited(Item::Block(vx_core::SAND))),
                Some(Slot::unlimited(Item::Block(vx_core::WOOD))),
                Some(Slot::unlimited(Item::Block(PLANKS))),
                Some(Slot::unlimited(Item::Block(BRICK))),
                Some(Slot::unlimited(Item::Block(GLASS))),
                Some(Slot::unlimited(Item::Block(vx_core::LEAVES))),
                Some(Slot::unlimited(Item::chisel())),
            ],
            selected: 0,
        }
    }

    /// Barra rápida con las 10 ranuras vacías y selección en la primera (`0`).
    pub const fn empty() -> Self {
        Self {
            slots: [None; HOTBAR_SLOTS],
            selected: 0,
        }
    }

    /// Barra de partida del jugador normal: pilas finitas, el Cincel ilimitado y huecos
    /// libres para la recogida directa de materiales nuevos.
    pub fn starter() -> Self {
        let mut bar = Self::empty();
        // Constantes válidas por construcción: 16 <= BLOCK_MAX_STACK y 1 = tope del Cincel.
        bar.slots[0] = Some(Slot::finite(Item::Block(vx_core::STONE), 16).expect("pila válida"));
        bar.slots[1] = Some(Slot::finite(Item::Block(vx_core::DIRT), 16).expect("pila válida"));
        bar.slots[9] = Some(Slot::unlimited(Item::chisel()));
        bar
    }

    /// Número de ranuras (`10`).
    pub const fn len(&self) -> usize {
        HOTBAR_SLOTS
    }

    /// Índice actualmente seleccionado (`0..10`).
    pub const fn selected_index(&self) -> usize {
        self.selected
    }

    /// Cambia la selección si `index < HOTBAR_SLOTS`.
    pub fn select(&mut self, index: usize) -> bool {
        if index >= HOTBAR_SLOTS {
            return false;
        }
        self.selected = index;
        true
    }

    /// Selecciona por tecla numérica: `1..=9` apunta a `0..=8` y `0` apunta a `9`.
    pub fn select_number_key(&mut self, key: u8) -> bool {
        match key {
            1..=9 => self.select(usize::from(key - 1)),
            0 => self.select(9),
            _ => false,
        }
    }

    /// Desplaza la selección con la rueda del ratón envolviendo las 10 ranuras.
    pub fn scroll(&mut self, delta: i32) {
        let len = HOTBAR_SLOTS as i64;
        self.selected = (self.selected as i64 + i64::from(delta)).rem_euclid(len) as usize;
    }

    /// Contenido de una ranura por índice.
    pub fn slot(&self, index: usize) -> Option<Slot> {
        self.slots.get(index).copied().flatten()
    }

    /// Vista inmutable de todas las ranuras.
    pub const fn slots(&self) -> &[Option<Slot>; HOTBAR_SLOTS] {
        &self.slots
    }

    /// Ranura activa actualmente.
    pub fn selected_slot(&self) -> Option<Slot> {
        self.slots[self.selected]
    }

    /// Objeto activo actualmente.
    pub fn selected_item(&self) -> Option<Item> {
        self.selected_slot().map(Slot::item)
    }

    /// Escribe o vacía una ranura concreta; devuelve `false` si el índice está fuera de rango.
    pub fn set_slot(&mut self, index: usize, slot: Option<Slot>) -> bool {
        let Some(target) = self.slots.get_mut(index) else {
            return false;
        };
        *target = slot;
        true
    }

    /// Vacía una ranura concreta.
    pub fn clear_slot(&mut self, index: usize) -> bool {
        self.set_slot(index, None)
    }

    /// Entrega o selecciona un objeto ilimitado y devuelve el índice elegido.
    ///
    /// Si el objeto ya está en alguna ranura (finita o ilimitada), lo normaliza a ilimitado y
    /// lo selecciona; si no está, usa el primer hueco vacío o reemplaza la ranura seleccionada.
    pub fn give_unlimited(&mut self, item: Item) -> usize {
        if let Some(existing) = self.find_item(item) {
            self.slots[existing] = Some(Slot::unlimited(item));
            self.selected = existing;
            return existing;
        }
        let target = self.first_empty().unwrap_or(self.selected);
        self.slots[target] = Some(Slot::unlimited(item));
        self.selected = target;
        target
    }

    /// Convierte toda ranura no vacía en ilimitada sin alterar la selección ni los huecos.
    pub fn make_unlimited(&mut self) {
        for slot_opt in &mut self.slots {
            if let Some(slot) = *slot_opt {
                *slot_opt = Some(Slot::unlimited(slot.item()));
            }
        }
    }

    /// Reemplaza la ranura seleccionada con `item` ilimitado, incluso si la barra está llena.
    pub fn equip_creative(&mut self, item: Item) {
        self.slots[self.selected] = Some(Slot::unlimited(item));
    }

    /// Apila unidades finitas en ranuras compatibles o huecos libres; devuelve el sobrante.
    ///
    /// Nunca modifica ranuras ilimitadas (creativo).
    pub fn add_finite(&mut self, item: Item, mut amount: u16) -> u16 {
        if amount == 0 {
            return 0;
        }
        let cap = item.max_stack();

        for slot_opt in &mut self.slots {
            if amount == 0 {
                break;
            }
            if let Some(slot) = *slot_opt {
                if slot.item() == item {
                    if let Some(current) = slot.count() {
                        let room = cap.saturating_sub(current);
                        if room > 0 {
                            let added = amount.min(room);
                            *slot_opt = Slot::finite(item, current + added);
                            amount -= added;
                        }
                    }
                }
            }
        }

        for slot_opt in &mut self.slots {
            if amount == 0 {
                break;
            }
            if slot_opt.is_none() {
                let added = amount.min(cap);
                *slot_opt = Slot::finite(item, added);
                amount -= added;
            }
        }

        amount
    }

    /// Hueco total para `item`: pilas del mismo objeto con sitio más ranuras vacías.
    ///
    /// Vale `u32::MAX` si ya hay una ranura ilimitada (creativo): nunca se agota.
    pub fn room_for(&self, item: Item) -> u32 {
        let mut room = 0u32;
        for slot in self.slots.iter().flatten() {
            if slot.item() != item {
                continue;
            }
            match slot.count() {
                None => return u32::MAX,
                Some(count) => room += u32::from(item.max_stack() - count),
            }
        }
        let empty = self.slots.iter().filter(|slot| slot.is_none()).count() as u32;
        room.saturating_add(empty.saturating_mul(u32::from(item.max_stack())))
    }

    /// Consume `amount` unidades de una ranura concreta (siempre tiene éxito si es ilimitada).
    pub fn consume_at(&mut self, index: usize, amount: u16) -> bool {
        if amount == 0 {
            return true;
        }
        let Some(slot) = self.slots.get(index).copied().flatten() else {
            return false;
        };
        let Some(current) = slot.count() else {
            return true;
        };
        if current < amount {
            return false;
        }
        let remaining = current - amount;
        self.slots[index] = if remaining == 0 {
            None
        } else {
            Slot::finite(slot.item(), remaining)
        };
        true
    }

    /// Consume `amount` unidades de la ranura seleccionada.
    pub fn consume_selected(&mut self, amount: u16) -> bool {
        self.consume_at(self.selected, amount)
    }

    /// Índice de la primera ranura que contiene `item`.
    pub fn slot_index_of(&self, item: Item) -> Option<usize> {
        self.find_item(item)
    }

    /// Selecciona la ranura que ya contiene `item`; `false` si no está en la barra.
    pub fn select_item(&mut self, item: Item) -> bool {
        match self.slot_index_of(item) {
            Some(index) => {
                self.selected = index;
                true
            }
            None => false,
        }
    }

    /// Selecciona el objeto si ya existe en la barra o lo entrega como ilimitado.
    pub fn pick_or_insert(&mut self, item: Item) -> usize {
        if let Some(existing) = self.find_item(item) {
            self.selected = existing;
            return existing;
        }
        self.give_unlimited(item)
    }

    fn find_item(&self, item: Item) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.is_some_and(|s| s.item() == item))
    }

    fn first_empty(&self) -> Option<usize> {
        self.slots.iter().position(Option::is_none)
    }

    /// Serializa la barra rápida en formato `clave = valor` determinista (para `jugador.txt`).
    pub fn to_text(&self) -> String {
        use std::fmt::Write;
        let mut out = String::from("# Barra rápida del jugador (10 ranuras).\n");
        let _ = writeln!(out, "hotbar_seleccion = {}", self.selected + 1);
        for (i, slot) in self.slots.iter().enumerate() {
            match slot {
                Some(slot) => {
                    let _ = writeln!(out, "hotbar_{} = {}", i + 1, slot.format_token());
                }
                None => {
                    let _ = writeln!(out, "hotbar_{} = vacio", i + 1);
                }
            }
        }
        out
    }

    /// Lee un texto dedicado únicamente a la barra rápida (rechaza claves ajenas o vacías).
    pub fn from_text(text: &str) -> Result<Self, InventoryParseError> {
        parse_hotbar_lines(text, false)?.ok_or(InventoryParseError::Empty)
    }

    /// Lee la barra rápida dentro de un archivo mayor como `jugador.txt`.
    ///
    /// Devuelve `Ok(None)` si el archivo aún no contiene ninguna clave `hotbar_*` (guardados
    /// previos de `#206`), y valida estrictamente todas las claves `hotbar_*` presentes.
    pub fn from_kv_subset(text: &str) -> Result<Option<Self>, InventoryParseError> {
        parse_hotbar_lines(text, true)
    }
}

fn parse_hotbar_lines(
    text: &str,
    ignore_foreign_keys: bool,
) -> Result<Option<Hotbar>, InventoryParseError> {
    let mut hotbar = Hotbar::empty();
    let mut seen_selection = false;
    let mut seen_slots = [false; HOTBAR_SLOTS];
    let mut seen_any = false;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((raw_key, raw_value)) = line.split_once('=') else {
            if ignore_foreign_keys {
                continue;
            }
            return Err(InventoryParseError::Syntax);
        };
        let key = raw_key.trim();
        let value = raw_value.trim();

        if !key.starts_with("hotbar_") {
            if ignore_foreign_keys {
                continue;
            }
            return Err(InventoryParseError::UnknownKey);
        }

        seen_any = true;
        if key == "hotbar_seleccion" {
            if seen_selection {
                return Err(InventoryParseError::DuplicateKey);
            }
            let one_based: usize = value
                .parse()
                .map_err(|_| InventoryParseError::InvalidSelection)?;
            if !(1..=HOTBAR_SLOTS).contains(&one_based) {
                return Err(InventoryParseError::InvalidSelection);
            }
            hotbar.selected = one_based - 1;
            seen_selection = true;
        } else if let Some(index_str) = key.strip_prefix("hotbar_") {
            let one_based: usize = index_str
                .parse()
                .map_err(|_| InventoryParseError::UnknownKey)?;
            if !(1..=HOTBAR_SLOTS).contains(&one_based) {
                return Err(InventoryParseError::SlotIndexOutOfRange);
            }
            let idx = one_based - 1;
            if seen_slots[idx] {
                return Err(InventoryParseError::DuplicateKey);
            }
            seen_slots[idx] = true;
            hotbar.slots[idx] = Slot::parse_token(value)?;
        } else {
            return Err(InventoryParseError::UnknownKey);
        }
    }

    Ok(seen_any.then_some(hotbar))
}

/// Error al leer o validar una barra rápida serializada en texto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InventoryParseError {
    Empty,
    Syntax,
    UnknownKey,
    DuplicateKey,
    InvalidSelection,
    SlotIndexOutOfRange,
    InvalidSlot,
    InvalidCount,
    Item(ItemParseError),
}

impl fmt::Display for InventoryParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("la definición de barra rápida está vacía"),
            Self::Syntax => f.write_str("línea sin formato `clave = valor` en la barra rápida"),
            Self::UnknownKey => f.write_str("clave desconocida en la barra rápida"),
            Self::DuplicateKey => f.write_str("clave duplicada en la barra rápida"),
            Self::InvalidSelection => {
                write!(f, "selección de barra rápida fuera de 1..={HOTBAR_SLOTS}")
            }
            Self::SlotIndexOutOfRange => {
                write!(f, "índice de ranura fuera de 1..={HOTBAR_SLOTS}")
            }
            Self::InvalidSlot => f.write_str("formato de ranura inválido en la barra rápida"),
            Self::InvalidCount => f.write_str("cantidad de pila inválida en la barra rápida"),
            Self::Item(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for InventoryParseError {}

/// Cambio de inventario que espera la confirmación de una edición del mundo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingEdit {
    /// Falta por ingresar una unidad del material minado.
    Grant(Item),
    /// Falta por gastar una unidad de la ranura al colocar.
    Consume { slot: usize, item: Item },
}

/// Resultado de resolver una confirmación pendiente.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingOutcome {
    /// La edición se confirmó y el objeto entró en la barra.
    Granted(Item),
    /// La edición se confirmó y la unidad se gastó.
    Consumed(Item),
    /// La edición se rechazó: el inventario no cambió.
    Rejected(Item),
    /// No había ningún cambio pendiente para esa secuencia.
    None,
    /// Defensivo: se confirmó la rotura pero ya no cabía el objeto.
    GrantLost(Item),
    /// Defensivo: se confirmó la colocación pero la unidad ya no estaba.
    ConsumeLost(Item),
}

/// Cambios de inventario pendientes de la autoridad, por secuencia de edición.
///
/// La barra no se toca al predecir la edición: se reserva capacidad o una unidad y el
/// cambio se aplica solo cuando la autoridad confirma. Un rechazo libera la reserva sin
/// duplicar ni perder objetos.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingEdits {
    entries: BTreeMap<u64, PendingEdit>,
}

impl PendingEdits {
    /// Reserva el ingreso de una unidad de `item` para la edición `sequence`.
    pub fn reserve_grant(&mut self, sequence: u64, item: Item) {
        self.entries.insert(sequence, PendingEdit::Grant(item));
    }

    /// Reserva el gasto de una unidad de `item` en `slot` para la edición `sequence`.
    pub fn reserve_consume(&mut self, sequence: u64, slot: usize, item: Item) {
        self.entries
            .insert(sequence, PendingEdit::Consume { slot, item });
    }

    /// Hueco para `item` descontando los ingresos ya reservados por ediciones pendientes.
    pub fn room_for(&self, hotbar: &Hotbar, item: Item) -> u32 {
        let mut reserved = hotbar.clone();
        // Materiales distintos también compiten por las mismas ranuras vacías.
        // Una colocación pendiente aún puede rechazarse y no libera sitio.
        for entry in self.entries.values() {
            if let PendingEdit::Grant(pending) = *entry {
                if reserved.room_for(pending) != u32::MAX && reserved.add_finite(pending, 1) != 0 {
                    return 0;
                }
            }
        }
        reserved.room_for(item)
    }

    /// ¿Cabe una unidad más de `item` descontando los ingresos ya reservados?
    pub fn can_grant(&self, hotbar: &Hotbar, item: Item) -> bool {
        self.room_for(hotbar, item) > 0
    }

    /// ¿Queda alguna unidad de la ranura `slot` sin reservar para colocar?
    pub fn can_consume(&self, hotbar: &Hotbar, slot: usize) -> bool {
        let Some(current) = hotbar.slot(slot) else {
            return false;
        };
        if current.is_unlimited() {
            return true;
        }
        let reserved = self
            .entries
            .values()
            .filter(|entry| matches!(entry, PendingEdit::Consume { slot: pending, .. } if *pending == slot))
            .count() as u32;
        u32::from(current.count().unwrap_or(0)) > reserved
    }

    /// Resuelve la confirmación de `sequence` aplicando o descartando el cambio.
    pub fn resolve(
        &mut self,
        hotbar: &mut Hotbar,
        sequence: u64,
        accepted: bool,
    ) -> PendingOutcome {
        let Some(edit) = self.entries.remove(&sequence) else {
            return PendingOutcome::None;
        };
        match edit {
            PendingEdit::Grant(item) => {
                if !accepted {
                    return PendingOutcome::Rejected(item);
                }
                // En creativo la ranura ilimitada ya representa el objeto: no se duplica.
                if hotbar.room_for(item) == u32::MAX || hotbar.add_finite(item, 1) == 0 {
                    PendingOutcome::Granted(item)
                } else {
                    PendingOutcome::GrantLost(item)
                }
            }
            PendingEdit::Consume { slot, item } => {
                if !accepted {
                    return PendingOutcome::Rejected(item);
                }
                if hotbar.slot(slot).is_some_and(|entry| entry.item() == item)
                    && hotbar.consume_at(slot, 1)
                {
                    PendingOutcome::Consumed(item)
                } else {
                    PendingOutcome::ConsumeLost(item)
                }
            }
        }
    }

    /// Cambios aún sin confirmar.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// ¿No queda ningún cambio pendiente?
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Descarta todo (al cambiar de mundo o reiniciar la sesión).
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod creative_tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn creative_hotbar_is_full_varied_unlimited_and_ends_with_chisel() {
        let bar = Hotbar::creative();
        assert_eq!(bar, Hotbar::default());
        assert_eq!(bar.len(), HOTBAR_SLOTS);
        assert_eq!(bar.selected_index(), 0);

        let mut seen = BTreeSet::new();
        for index in 0..HOTBAR_SLOTS {
            let slot = bar.slot(index).expect("ranura creativa ocupada");
            assert!(slot.is_unlimited(), "ranura {index} debe ser ilimitada");
            assert!(
                seen.insert(slot.item()),
                "objeto repetido en la barra creativa: {:?}",
                slot.item()
            );
        }
        assert_eq!(
            bar.slot(HOTBAR_SLOTS - 1).map(Slot::item),
            Some(Item::chisel())
        );
        assert_eq!(
            Hotbar::from_text(&bar.to_text()).expect("ida y vuelta creativa"),
            bar
        );
    }

    #[test]
    fn make_unlimited_converts_non_empty_slots_without_changing_selection_or_gaps() {
        let stone = Item::Block(vx_core::STONE);
        let clay = Item::Block(vx_core::CLAY);
        let torch = Item::Block(vx_core::TORCH);
        let mut bar = Hotbar::empty();
        assert!(bar.set_slot(0, Slot::finite(stone, 12)));
        assert!(bar.set_slot(3, Some(Slot::unlimited(torch))));
        assert!(bar.set_slot(7, Slot::finite(clay, 1)));
        assert!(bar.select(5));

        bar.make_unlimited();
        assert_eq!(bar.selected_index(), 5);
        assert_eq!(bar.slot(0), Some(Slot::unlimited(stone)));
        assert_eq!(bar.slot(3), Some(Slot::unlimited(torch)));
        assert_eq!(bar.slot(7), Some(Slot::unlimited(clay)));
        for empty in [1, 2, 4, 5, 6, 8, 9] {
            assert_eq!(bar.slot(empty), None, "el hueco {empty} debe conservarse");
        }

        let once = bar.clone();
        bar.make_unlimited();
        assert_eq!(bar, once, "convertir dos veces debe ser idempotente");
    }

    #[test]
    fn equip_creative_replaces_selected_slot_even_when_full() {
        let mut bar = Hotbar::creative();
        let before = bar.clone();
        let crystal = Item::Block(vx_core::CRYSTAL);
        assert!(bar.select(4));

        bar.equip_creative(crystal);
        assert_eq!(bar.selected_index(), 4);
        assert_eq!(bar.slot(4), Some(Slot::unlimited(crystal)));
        for index in 0..HOTBAR_SLOTS {
            if index != 4 {
                assert_eq!(
                    bar.slot(index),
                    before.slot(index),
                    "la ranura {index} no debe cambiar"
                );
            }
        }

        let mut empty = Hotbar::empty();
        assert!(empty.select(2));
        empty.equip_creative(crystal);
        assert_eq!(empty.selected_index(), 2);
        assert_eq!(empty.slot(2), Some(Slot::unlimited(crystal)));
        assert_eq!(empty.slots().iter().flatten().count(), 1);
    }

    #[test]
    fn creative_helpers_do_not_corrupt_pending_edits() {
        let stone = Item::Block(vx_core::STONE);
        let dirt = Item::Block(vx_core::DIRT);
        let clay = Item::Block(vx_core::CLAY);
        let mut bar = Hotbar::empty();
        assert!(bar.set_slot(0, Slot::finite(stone, 1)));
        assert!(bar.set_slot(1, Slot::finite(dirt, 2)));
        assert!(bar.select(1));

        let mut pending = PendingEdits::default();
        pending.reserve_consume(10, 0, stone);
        pending.reserve_consume(11, 1, dirt);
        pending.reserve_grant(12, stone);

        // Restaurar en creativo convierte las ranuras a ilimitadas antes de confirmar.
        bar.make_unlimited();
        assert_eq!(
            pending.resolve(&mut bar, 10, true),
            PendingOutcome::Consumed(stone)
        );
        assert_eq!(bar.slot(0), Some(Slot::unlimited(stone)));
        assert_eq!(
            pending.resolve(&mut bar, 12, true),
            PendingOutcome::Granted(stone)
        );
        assert_eq!(bar.slots().iter().flatten().count(), 2);

        // Reemplazar la ranura seleccionada con otro material no gasta el nuevo.
        bar.equip_creative(clay);
        assert_eq!(
            pending.resolve(&mut bar, 11, true),
            PendingOutcome::ConsumeLost(dirt)
        );
        assert_eq!(bar.slot(1), Some(Slot::unlimited(clay)));
    }
}
