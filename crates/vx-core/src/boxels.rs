//! Piezas ortogonales sobre una rejilla de 16 unidades por bloque, en pasos de dos.
//! El terreno paletizado queda intacto; solo las celdas editadas tienen almacenamiento extra.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::{is_opaque, tex::foliage, BlockId, AIR};

pub const UNITS: u8 = 16;
pub const STEPS: u8 = 8;
/// Marca aditiva de coordenadas en octavos; no consume bits de material o normal.
pub const POSITION_FLAG: u16 = 0x8000;
pub mod ray;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeError {
    Bounds,
    Material,
    Overlap,
    Unloaded,
    Coordinate,
}
impl std::fmt::Display for ShapeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Bounds => "origen y medidas deben ser pares, no vacíos y estar dentro de 0..16",
            Self::Material => "el material debe ser un sólido, no aire, agua o una planta",
            Self::Overlap => "la pieza se solapa con otra pieza sólida",
            Self::Unloaded => "la edición alcanza una celda no cargada",
            Self::Coordinate => "coordenada fuera del dominio del mundo",
        })
    }
}
impl std::error::Error for ShapeError {}

/// Intervalo semiabierto en unidades de 1/16; todos los extremos son pares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cuboid {
    min: [u8; 3],
    max: [u8; 3],
}
impl Cuboid {
    pub fn new(min: [u8; 3], size: [u8; 3]) -> Result<Self, ShapeError> {
        let mut max = [0; 3];
        for i in 0..3 {
            if !min[i].is_multiple_of(2) || size[i] == 0 || !size[i].is_multiple_of(2) {
                return Err(ShapeError::Bounds);
            }
            max[i] = min[i].checked_add(size[i]).ok_or(ShapeError::Bounds)?;
            if max[i] > UNITS {
                return Err(ShapeError::Bounds);
            }
        }
        Ok(Self { min, max })
    }
    pub fn min(self) -> [u8; 3] {
        self.min
    }
    pub fn max(self) -> [u8; 3] {
        self.max
    }
    pub fn size(self) -> [u8; 3] {
        std::array::from_fn(|i| self.max[i] - self.min[i])
    }
    pub fn volume(self) -> u16 {
        self.size().into_iter().map(u16::from).product()
    }
    fn overlaps(self, other: Self) -> bool {
        (0..3).all(|i| self.min[i] < other.max[i] && other.min[i] < self.max[i])
    }
    fn contains(self, point: [u8; 3]) -> bool {
        (0..3).all(|i| self.min[i] <= point[i] && point[i] < self.max[i])
    }
    /// Diferencia exacta de dos cajas: hasta seis cajas disjuntas, sin rasterizar.
    fn subtract(self, cut: Self) -> Vec<Self> {
        if !self.overlaps(cut) {
            return vec![self];
        }
        let mut core = self;
        let mut out = Vec::with_capacity(6);
        for axis in 0..3 {
            let lo = core.min[axis].max(cut.min[axis]);
            let hi = core.max[axis].min(cut.max[axis]);
            if core.min[axis] < lo {
                let mut part = core;
                part.max[axis] = lo;
                out.push(part);
                core.min[axis] = lo;
            }
            if hi < core.max[axis] {
                let mut part = core;
                part.min[axis] = hi;
                out.push(part);
                core.max[axis] = hi;
            }
        }
        out
    }
}

/// Forma formada exclusivamente por cajas disjuntas (también permite escaleras).
/// Su mínimo se normaliza a cero: el anclaje mundial lo decide la colocación.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    boxes: Vec<Cuboid>,
}
impl Shape {
    pub fn new(mut boxes: Vec<Cuboid>) -> Result<Self, ShapeError> {
        if boxes.is_empty() || boxes.len() > 512 {
            return Err(ShapeError::Bounds);
        }
        let anchor: [u8; 3] =
            std::array::from_fn(|axis| boxes.iter().map(|b| b.min[axis]).min().unwrap_or(0));
        for bounds in &mut boxes {
            for (axis, offset) in anchor.into_iter().enumerate() {
                bounds.min[axis] -= offset;
                bounds.max[axis] -= offset;
            }
        }
        for (i, a) in boxes.iter().enumerate() {
            if boxes[..i].iter().any(|b| a.overlaps(*b)) {
                return Err(ShapeError::Overlap);
            }
        }
        boxes.sort_unstable();
        Ok(Self { boxes })
    }
    pub fn rectangular(size: [u8; 3]) -> Result<Self, ShapeError> {
        Self::new(vec![Cuboid::new([0; 3], size)?])
    }
    pub fn stairs() -> Self {
        // Dos cajas válidas y disjuntas por construcción.
        Self {
            boxes: vec![
                Cuboid {
                    min: [0; 3],
                    max: [16, 8, 16],
                },
                Cuboid {
                    min: [0, 8, 8],
                    max: [16; 3],
                },
            ],
        }
    }
    pub fn boxes(&self) -> &[Cuboid] {
        &self.boxes
    }
    pub fn size(&self) -> [u8; 3] {
        std::array::from_fn(|axis| self.boxes.iter().map(|b| b.max[axis]).max().unwrap_or(0))
    }
    pub fn rotated_y(&self) -> Self {
        let depth = self.size()[2];
        let mut boxes: Vec<_> = self
            .boxes
            .iter()
            .map(|b| Cuboid {
                min: [depth - b.max[2], b.min[1], b.min[0]],
                max: [depth - b.min[2], b.max[1], b.max[0]],
            })
            .collect();
        boxes.sort_unstable();
        Self { boxes }
    }
}

/// ¿Es un sólido del terreno (opaco y que no sea una planta)?
///
/// Se compara por **material** (F13-P5): una variante con estado del mismo material es
/// igual de sólida, y la hierba alta con estado sigue sin serlo.
pub fn is_solid(block: BlockId) -> bool {
    let b = crate::material_id(block);
    is_opaque(b) && b != foliage::BLOCK
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Piece {
    pub bounds: Cuboid,
    pub block: BlockId,
}

/// Contenido de una celda editada; una lista vacía significa aire explícito.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CellParts {
    pieces: Vec<Piece>,
}
impl CellParts {
    pub fn from_block(block: BlockId) -> Self {
        if is_solid(block) {
            Self {
                pieces: vec![Piece {
                    bounds: Cuboid {
                        min: [0; 3],
                        max: [16; 3],
                    },
                    block,
                }],
            }
        } else {
            Self::default()
        }
    }
    pub fn pieces(&self) -> &[Piece] {
        &self.pieces
    }
    /// ¿La celda corta la luz escalar por bloque?
    ///
    /// Es opaca solo si sus piezas cubren **por completo** la proyección 8×8 de la celda en
    /// al menos un eje: una losa, un muro, un escalón o una envolvente cerrada lo hacen y
    /// siguen tapando el cielo como un bloque lleno (sin fugas a través de suelos de losas).
    /// Una pieza fina que no tapa ninguna cara entera (rama, poste, valla) deja pasar la luz
    /// con el filtro de [`crate::sky::PARTIAL_COST`]; así no proyecta la sombra de un bloque
    /// entero ni ennegrece las esquinas vecinas. Una celda sin piezas es aire.
    pub fn blocks_light(&self) -> bool {
        // Máscaras de proyección por eje normal; bit `v * 8 + u` en el plano (u, v).
        let mut masks = [0u64; 3];
        for piece in &self.pieces {
            let lo = piece.bounds.min.map(|v| v / 2);
            let hi = piece.bounds.max.map(|v| v / 2);
            for (normal, mask) in masks.iter_mut().enumerate() {
                let (u, v) = ((normal + 1) % 3, (normal + 2) % 3);
                let row = ((1u64 << hi[u]) - 1) & !((1u64 << lo[u]) - 1);
                for line in lo[v]..hi[v] {
                    *mask |= row << (line * 8);
                }
            }
        }
        masks.contains(&u64::MAX)
    }
    /// Consulta un microcubo de la rejilla efectiva 8³, no un punto flotante.
    pub fn at(&self, point: [u8; 3]) -> BlockId {
        if point.iter().any(|&p| p >= STEPS) {
            return AIR;
        }
        let point = point.map(|p| p * 2);
        self.pieces
            .iter()
            .find(|p| p.bounds.contains(point))
            .map_or(AIR, |p| p.block)
    }
    /// Rasteriza la celda en la rejilla efectiva 8³; el índice es `(y * 8 + z) * 8 + x`.
    pub fn raster(&self) -> [BlockId; 512] {
        let mut values = [AIR; 512];
        for p in &self.pieces {
            let lo = p.bounds.min.map(|v| usize::from(v / 2));
            let hi = p.bounds.max.map(|v| usize::from(v / 2));
            for y in lo[1]..hi[1] {
                for z in lo[2]..hi[2] {
                    values[(y * 8 + z) * 8 + lo[0]..(y * 8 + z) * 8 + hi[0]].fill(p.block);
                }
            }
        }
        values
    }
    /// Descomposición canónica en cajas: depende solo del contenido, no del historial de
    /// ediciones. Recorre y,z,x y extiende cada caja primero en x, luego z y luego y.
    fn from_raster(values: &[BlockId; 512]) -> Self {
        let mut used = [false; 512];
        let mut pieces = Vec::new();
        for y in 0..8 {
            for z in 0..8 {
                for x in 0..8 {
                    let at = (y * 8 + z) * 8 + x;
                    let block = values[at];
                    if block == AIR || used[at] {
                        continue;
                    }
                    let free = |i: usize| !used[i] && values[i] == block;
                    let mut w = 1;
                    while x + w < 8 && free(at + w) {
                        w += 1;
                    }
                    let mut d = 1;
                    while z + d < 8 && (0..w).all(|dx| free(at + d * 8 + dx)) {
                        d += 1;
                    }
                    let mut h = 1;
                    while y + h < 8
                        && (0..d).all(|dz| (0..w).all(|dx| free(at + h * 64 + dz * 8 + dx)))
                    {
                        h += 1;
                    }
                    for dy in 0..h {
                        for dz in 0..d {
                            used[at + dy * 64 + dz * 8..at + dy * 64 + dz * 8 + w].fill(true);
                        }
                    }
                    pieces.push(Piece {
                        bounds: Cuboid {
                            min: [x as u8 * 2, y as u8 * 2, z as u8 * 2],
                            max: [(x + w) as u8 * 2, (y + h) as u8 * 2, (z + d) as u8 * 2],
                        },
                        block,
                    });
                }
            }
        }
        pieces.sort_unstable();
        Self { pieces }
    }
    /// Une cajas contiguas del mismo material; el resultado es canónico por contenido.
    fn normalize(&mut self) {
        if self.pieces.len() > 1 {
            *self = Self::from_raster(&self.raster());
        }
    }
    /// Sustituye un material sólido conservando el volumen ocupado de la celda.
    pub(crate) fn replace_material(&self, from: BlockId, to: BlockId) -> Option<Self> {
        if !is_solid(to) {
            return None;
        }
        let mut parts = self.clone();
        for piece in &mut parts.pieces {
            if crate::same_material(piece.block, from) {
                piece.block = to;
            }
        }
        parts.normalize();
        Some(parts)
    }

    /// Construye una celda desde piezas sueltas (F8-P4): valida y canoniza.
    ///
    /// Es la única puerta de entrada del **códec de guardado**: bytes de disco nunca deben
    /// poder crear una celda que la capa de edición no habría producido. Rechaza materiales
    /// no sólidos, cajas fuera de la rejilla, solapes y más de 512 piezas; después deja la
    /// celda en su forma canónica (la misma que deja `place`). Una lista vacía es aire
    /// explícito, que es un contenido válido.
    pub fn from_pieces(pieces: Vec<Piece>) -> Result<Self, ShapeError> {
        let mut parts = Self::validated(pieces)?;
        parts.normalize();
        Ok(parts)
    }

    /// Como [`Self::from_pieces`] pero **sin** rehacer la descomposición canónica (F8-P4).
    ///
    /// El códec del registro guarda celdas ya canónicas, así que normalizar en la lectura
    /// sería trabajo tirado: la descomposición recorre las 512 posiciones de la rejilla
    /// efectiva y cuesta ~µs por celda con dos piezas. Se valida lo que sí puede venir mal de
    /// unos bytes (material sólido, cajas dentro de la rejilla, sin solapes, tope de piezas) y
    /// se ordena; un registro ajeno con dos piezas contiguas se acepta tal cual, y la
    /// geometría es la misma aunque no sea la forma canónica.
    pub(crate) fn from_encoded(pieces: Vec<Piece>) -> Result<Self, ShapeError> {
        Self::validated(pieces)
    }

    fn validated(mut pieces: Vec<Piece>) -> Result<Self, ShapeError> {
        if pieces.len() > 512 {
            return Err(ShapeError::Bounds);
        }
        for piece in &pieces {
            if !is_solid(piece.block) {
                return Err(ShapeError::Material);
            }
        }
        for (i, piece) in pieces.iter().enumerate() {
            if pieces[..i]
                .iter()
                .any(|other| piece.bounds.overlaps(other.bounds))
            {
                return Err(ShapeError::Overlap);
            }
        }
        pieces.sort_unstable();
        Ok(Self { pieces })
    }
    /// ¿Esta celda es idéntica a lo que el terreno `base` ya produce sin ediciones?
    /// Solo aire y sólidos tienen esa forma implícita: un aire explícito sobre agua o
    /// plantas es una edición real (quita lo que había).
    pub(crate) fn matches_base(&self, base: BlockId) -> bool {
        if base == AIR {
            self.pieces.is_empty()
        } else {
            is_solid(base) && *self == Self::from_block(base)
        }
    }
    fn place(&mut self, piece: Piece) -> Result<(), ShapeError> {
        if self.pieces.iter().any(|p| p.bounds.overlaps(piece.bounds)) {
            return Err(ShapeError::Overlap);
        }
        self.pieces.push(piece);
        self.pieces.sort_unstable();
        Ok(())
    }
    fn erase(&mut self, bounds: Cuboid) {
        self.pieces = self
            .pieces
            .iter()
            .flat_map(|p| {
                p.bounds.subtract(bounds).into_iter().map(|bounds| Piece {
                    bounds,
                    block: p.block,
                })
            })
            .collect();
        self.pieces.sort_unstable();
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShapeSection {
    cells: BTreeMap<[u8; 3], CellParts>,
}
impl ShapeSection {
    pub fn cells(&self) -> impl Iterator<Item = (&[u8; 3], &CellParts)> {
        self.cells.iter()
    }
    pub fn get(&self, cell: [u8; 3]) -> Option<&CellParts> {
        self.cells.get(&cell)
    }
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }
}

/// P6b: constructor directo de una [`ShapeSection`] con piezas que **no cruzan celdas** (las
/// del generador de árboles). Es mucho más barato que [`BoxelEdits::place`], que planifica
/// ediciones atómicas entre celdas y secciones para el jugador.
#[derive(Default)]
pub struct ShapeSectionBuilder {
    cells: BTreeMap<[u8; 3], CellParts>,
}
impl ShapeSectionBuilder {
    /// Coloca una pieza en la celda local `cell` (0..32), con esquina `min` y tamaño `size`
    /// en dieciseisavos (pares). Una pieza que se solaparía con otra de la celda se rechaza y
    /// la celda queda como estaba (nunca se crea un aire explícito por un rechazo).
    pub fn place(
        &mut self,
        cell: [u8; 3],
        min: [u8; 3],
        size: [u8; 3],
        block: BlockId,
    ) -> Result<(), ShapeError> {
        if !is_solid(block) {
            return Err(ShapeError::Material);
        }
        if cell.iter().any(|&v| usize::from(v) >= 32) {
            return Err(ShapeError::Bounds);
        }
        let piece = Piece {
            bounds: Cuboid::new(min, size)?,
            block,
        };
        match self.cells.get_mut(&cell) {
            Some(parts) => parts.place(piece),
            None => {
                let mut parts = CellParts::default();
                parts.place(piece)?;
                self.cells.insert(cell, parts);
                Ok(())
            }
        }
    }
    /// La capa resultante (con cada celda en su forma canónica), o `None` si está vacía.
    pub fn build(mut self) -> Option<ShapeSection> {
        for parts in self.cells.values_mut() {
            parts.normalize();
        }
        (!self.cells.is_empty()).then_some(ShapeSection { cells: self.cells })
    }
}

/// Una celda cuyo contenido cambió en una edición (F8-P5.3).
///
/// `before` es lo que la capa de edición guardaba **antes** para esa celda: `None` significa
/// que no había edición y la celda era el terreno sin tocar. Lo de después se consulta con
/// [`BoxelEdits::cell`]. Con las dos mitades el streamer decide si la edición cambió lo que
/// la luz lee de la celda (coste de transmisión, emisión) o solo su forma.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellChange {
    /// Coordenada de mundo de la celda (en bloques).
    pub cell: [i32; 3],
    pub before: Option<CellParts>,
}

/// Capa de edición de sesión. Los snapshots son inmutables para los workers (copy-on-write).
///
/// Desde F13-P2 puede llevar un **fondo no editable** (`floor`): el mundo vertical define
/// roca sólida en -256..-255 que no se puede minar. Es una propiedad del mundo y no del
/// material (el catálogo de F4 no tiene «bedrock»), así que se guarda la última altura no
/// editable y `edit` la respeta: esas celdas no se tocan. Sin fondo (`floor = None`) el
/// comportamiento es exactamente el de antes.
#[derive(Clone, Default)]
pub struct BoxelEdits {
    /// Contenido **efectivo** de las secciones con formas: las del jugador y las del
    /// generador ya superpuestas, tal como las ven la malla, la luz, el rayo y la oclusión.
    /// Es una sola capa a propósito: los trabajos en vuelo validan su entrada con
    /// `Arc::ptr_eq`, así que el snapshot de una sección tiene que conservar su identidad.
    sections: BTreeMap<[i32; 3], Arc<ShapeSection>>,
    /// Formas **del generador** mientras la sección está cargada: la copia intacta de las
    /// ramas finas de P6b. No se consulta para leer (ya están en `sections`); sirve para
    /// separar lo generado de lo editado al exportar el registro (F8-P4.2) y para restarlas
    /// al descargar la sección.
    generated: BTreeMap<[i32; 3], Arc<ShapeSection>>,
    /// Última coordenada Y que no se puede editar (inclusive); `None` = sin fondo.
    floor: Option<i32>,
}
impl BoxelEdits {
    /// Almacén con fondo no editable (por ejemplo el del mundo vertical).
    pub fn with_floor(floor: Option<i32>) -> Self {
        Self {
            sections: BTreeMap::new(),
            generated: BTreeMap::new(),
            floor,
        }
    }

    /// Última altura no editable, si la hay.
    pub fn floor(&self) -> Option<i32> {
        self.floor
    }

    /// ¿Esta celda es del fondo no editable del mundo?
    #[inline]
    pub fn is_bedrock(&self, y: i32) -> bool {
        self.floor.is_some_and(|floor| y <= floor)
    }

    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }
    /// Vista **efectiva** de una sección (generadas y jugador ya superpuestas).
    ///
    /// Devuelve el `Arc` de la capa sin fundir nada: la identidad del snapshot es lo que usan
    /// los trabajos de luz y de malla para saber si su entrada sigue vigente (`Arc::ptr_eq` en
    /// el streamer). F8-P4.2 separa lo generado **sin** tocar esta capa.
    pub fn snapshot(&self, section: [i32; 3]) -> Option<Arc<ShapeSection>> {
        self.sections.get(&section).cloned()
    }
    /// ¿La sección tiene celdas propias del **jugador**, distintas de lo que generó el mundo?
    ///
    /// Una sección con solo ramas generadas no cuenta como editada; una con una sola celda
    /// distinta, sí. Es lo que decide si la sección entra en el registro guardado.
    pub fn has_edits(&self, section: [i32; 3]) -> bool {
        let Some(current) = self.sections.get(&section) else {
            return false;
        };
        match self.generated.get(&section) {
            None => !current.is_empty(),
            Some(pristine) => current
                .cells()
                .any(|(local, parts)| pristine.get(*local) != Some(parts)),
        }
    }
    /// Celdas **del jugador** de una sección: solo ellas, sin las generadas (F8-P4.2).
    pub fn edited_section(&self, section: [i32; 3]) -> Option<ShapeSection> {
        let current = self.sections.get(&section)?;
        let cells = match self.generated.get(&section) {
            None => current.cells.clone(),
            Some(pristine) => Self::player_cells(current, pristine),
        };
        (!cells.is_empty()).then_some(ShapeSection { cells })
    }
    /// Secciones con celdas del jugador, en orden de coordenada (determinista).
    ///
    /// Es la vista que exporta el registro de F8-P4.2: las formas del generador no viajan,
    /// se regeneran al cargar y las celdas del jugador se aplican encima.
    pub fn edited_sections(&self) -> Vec<([i32; 3], ShapeSection)> {
        let mut out = Vec::new();
        for (section, current) in &self.sections {
            let cells = match self.generated.get(section) {
                None => current.cells.clone(),
                Some(pristine) => Self::player_cells(current, pristine),
            };
            if !cells.is_empty() {
                out.push((*section, ShapeSection { cells }));
            }
        }
        out
    }
    /// Celdas de `current` que no son la copia intacta del generador.
    fn player_cells(
        current: &ShapeSection,
        pristine: &ShapeSection,
    ) -> BTreeMap<[u8; 3], CellParts> {
        let mut cells = BTreeMap::new();
        for (local, parts) in current.cells() {
            if pristine.get(*local) != Some(parts) {
                cells.insert(*local, parts.clone());
            }
        }
        cells
    }
    /// P6b: instala las formas **generadas** de una sección (ramas finas del mundo).
    ///
    /// Se guardan como copia intacta (`generated`) y se **suman** a la capa efectiva sin
    /// pisar lo que el jugador ya tenga fijado: al recargar, las ramas se regeneran y las
    /// ediciones quedan encima. Una sección que ya tiene capa generada no se reinstala.
    pub fn install_generated(&mut self, section: [i32; 3], shapes: Arc<ShapeSection>) -> bool {
        if shapes.is_empty() || self.generated.contains_key(&section) {
            return false;
        }
        match self.sections.get_mut(&section) {
            Some(current) => {
                let target = Arc::make_mut(current);
                for (local, parts) in shapes.cells() {
                    target.cells.entry(*local).or_insert_with(|| parts.clone());
                }
            }
            None => {
                self.sections.insert(section, Arc::clone(&shapes));
            }
        }
        self.generated.insert(section, shapes);
        true
    }
    /// P6b/F8-P4.2: retira las formas **generadas** de una sección al descargarla.
    ///
    /// Solo desaparece la celda que sigue siendo exactamente la del generador. Lo que el
    /// jugador puso encima —incluido el hueco explícito que borra una rama— se queda: es su
    /// edición y sobrevive a la recarga.
    pub fn remove_generated(&mut self, section: [i32; 3]) -> bool {
        let Some(pristine) = self.generated.remove(&section) else {
            return false;
        };
        if let Some(current) = self.sections.get_mut(&section) {
            let target = Arc::make_mut(current);
            for (local, generated_parts) in pristine.cells() {
                if target.cells.get(local) == Some(generated_parts) {
                    target.cells.remove(local);
                }
            }
            if target.cells.is_empty() {
                self.sections.remove(&section);
            }
        }
        true
    }
    /// Retira la sección entera (generadas y jugador).
    pub fn remove_section(&mut self, section: [i32; 3]) -> bool {
        self.generated.remove(&section);
        self.sections.remove(&section).is_some()
    }
    /// Instala celdas del jugador en una sección (F8-P4.2: importar un registro guardado).
    ///
    /// Sustituye **las celdas del jugador** de esa sección y respeta la capa generada si ya
    /// estuviera puesta (las ramas quedan por debajo). Las celdas del fondo no editable se
    /// ignoran: el fondo es propiedad del mundo, no del registro. Devuelve cuántas entraron.
    pub fn install_cells(
        &mut self,
        section: [i32; 3],
        cells: impl IntoIterator<Item = ([u8; 3], CellParts)>,
    ) -> usize {
        let mut effective = BTreeMap::new();
        if let Some(pristine) = self.generated.get(&section) {
            for (local, parts) in pristine.cells() {
                effective.insert(*local, parts.clone());
            }
        }
        let mut installed = 0;
        for (local, parts) in cells {
            let world_y = i64::from(section[1]) * 32 + i64::from(local[1]);
            if self.floor.is_some_and(|floor| world_y <= i64::from(floor)) {
                continue;
            }
            effective.insert(local, parts);
            installed += 1;
        }
        if effective.is_empty() {
            self.sections.remove(&section);
        } else {
            self.sections
                .insert(section, Arc::new(ShapeSection { cells: effective }));
        }
        installed
    }
    /// D-1: instala una celda del jugador sin volver a interpretar una forma.
    /// `None` retira el override y restaura la forma generada, si existe.
    /// El valor ya fue validado por el productor del delta.
    /// Conserva la base generada y los Arc de las otras secciones.
    pub fn set_player_cell(
        &mut self,
        world: [i32; 3],
        value: Option<CellParts>,
    ) -> Option<CellChange> {
        if self.is_bedrock(world[1]) {
            return None;
        }
        let value = value.or_else(|| {
            self.generated
                .get(&world.map(|v| v.div_euclid(32)))
                .and_then(|section| section.get(world.map(|v| v.rem_euclid(32) as u8)))
                .cloned()
        });
        let before = self.cell(world).cloned();
        if before == value {
            return None;
        }
        let coord = world.map(|v| v.div_euclid(32));
        let local = world.map(|v| v.rem_euclid(32) as u8);
        match value {
            Some(parts) => {
                Arc::make_mut(self.sections.entry(coord).or_default())
                    .cells
                    .insert(local, parts);
            }
            None => {
                if let Some(section) = self.sections.get_mut(&coord) {
                    Arc::make_mut(section).cells.remove(&local);
                    if section.is_empty() {
                        self.sections.remove(&coord);
                    }
                }
            }
        }
        Some(CellChange {
            cell: world,
            before,
        })
    }

    /// Celda del registro del jugador; una forma intacta del generador no es una edición.
    pub fn player_cell(&self, world: [i32; 3]) -> Option<&CellParts> {
        let current = self.cell(world)?;
        let generated = self
            .generated
            .get(&world.map(|v| v.div_euclid(32)))
            .and_then(|section| section.get(world.map(|v| v.rem_euclid(32) as u8)));
        (generated != Some(current)).then_some(current)
    }

    /// Base de formas compartida, separada de las predicciones del jugador.
    pub fn generated_snapshot(&self, coord: [i32; 3]) -> Option<Arc<ShapeSection>> {
        self.generated.get(&coord).cloned()
    }

    /// Celda de la capa **generada** en esta posición, si la hay.
    ///
    /// Es la rama que reaparecería al regenerar: mientras exista, la celda tiene que quedar
    /// guardada explícita aunque su contenido coincida con el terreno (F8-P4.2).
    pub fn generated_at(&self, world: [i32; 3]) -> Option<&CellParts> {
        self.generated
            .get(&world.map(|v| v.div_euclid(32)))?
            .get(world.map(|v| v.rem_euclid(32) as u8))
    }

    /// ¿Hay una forma **generada** en esta celda?
    #[inline]
    pub fn has_generated(&self, world: [i32; 3]) -> bool {
        self.generated_at(world).is_some()
    }

    /// Celda efectiva: la capa ya lleva las generadas y las del jugador superpuestas.
    pub fn cell(&self, world: [i32; 3]) -> Option<&CellParts> {
        self.sections
            .get(&world.map(|v| v.div_euclid(32)))?
            .get(world.map(|v| v.rem_euclid(32) as u8))
    }
    pub fn sample(&self, world: [i32; 3], micro: [u8; 3], base: BlockId) -> BlockId {
        self.cell(world)
            .map_or_else(|| if is_solid(base) { base } else { AIR }, |c| c.at(micro))
    }
    /// Colocación atómica, incluso si la forma cruza celdas o secciones.
    /// `origin` está en unidades mundiales de 1/16; debe estar alineado a dos.
    pub fn place(
        &mut self,
        origin: [i64; 3],
        shape: &Shape,
        block: BlockId,
        base: impl FnMut([i32; 3]) -> Option<BlockId>,
    ) -> Result<Vec<[i32; 3]>, ShapeError> {
        self.place_cells(origin, shape, block, base)
            .map(|cells| Self::sections_of(&cells))
    }
    pub fn erase(
        &mut self,
        origin: [i64; 3],
        shape: &Shape,
        base: impl FnMut([i32; 3]) -> Option<BlockId>,
    ) -> Result<Vec<[i32; 3]>, ShapeError> {
        self.erase_cells(origin, shape, base)
            .map(|cells| Self::sections_of(&cells))
    }
    /// Como [`BoxelEdits::place`], pero devuelve las **celdas** que cambiaron (con lo que
    /// había antes) en vez de solo sus secciones. Mismo efecto sobre la capa.
    pub fn place_cells(
        &mut self,
        origin: [i64; 3],
        shape: &Shape,
        block: BlockId,
        base: impl FnMut([i32; 3]) -> Option<BlockId>,
    ) -> Result<Vec<CellChange>, ShapeError> {
        if !is_solid(block) {
            return Err(ShapeError::Material);
        }
        self.edit(origin, shape, Some(block), base)
    }
    /// Como [`BoxelEdits::erase`], pero devuelve las celdas que cambiaron.
    pub fn erase_cells(
        &mut self,
        origin: [i64; 3],
        shape: &Shape,
        base: impl FnMut([i32; 3]) -> Option<BlockId>,
    ) -> Result<Vec<CellChange>, ShapeError> {
        self.edit(origin, shape, None, base)
    }
    /// Secciones (ordenadas, sin repetir) que contienen las celdas dadas.
    fn sections_of(cells: &[CellChange]) -> Vec<[i32; 3]> {
        let mut sections: Vec<[i32; 3]> = cells
            .iter()
            .map(|change| change.cell.map(|v| v.div_euclid(32)))
            .collect();
        sections.sort_unstable();
        sections.dedup();
        sections
    }
    fn edit(
        &mut self,
        origin: [i64; 3],
        shape: &Shape,
        block: Option<BlockId>,
        mut base: impl FnMut([i32; 3]) -> Option<BlockId>,
    ) -> Result<Vec<CellChange>, ShapeError> {
        if origin.iter().any(|v| v.rem_euclid(2) != 0) {
            return Err(ShapeError::Bounds);
        }
        let mut planned = BTreeMap::<[i32; 3], (CellParts, BlockId)>::new();
        for bounds in shape.boxes() {
            let mut lo = [0i64; 3];
            let mut hi = [0i64; 3];
            for i in 0..3 {
                lo[i] = origin[i]
                    .checked_add(i64::from(bounds.min[i]))
                    .ok_or(ShapeError::Coordinate)?;
                hi[i] = origin[i]
                    .checked_add(i64::from(bounds.max[i]))
                    .ok_or(ShapeError::Coordinate)?;
            }
            for y in lo[1].div_euclid(16)..=(hi[1] - 1).div_euclid(16) {
                for z in lo[2].div_euclid(16)..=(hi[2] - 1).div_euclid(16) {
                    for x in lo[0].div_euclid(16)..=(hi[0] - 1).div_euclid(16) {
                        let cell = [x, y, z];
                        let mut world = [0i32; 3];
                        for i in 0..3 {
                            world[i] =
                                i32::try_from(cell[i]).map_err(|_| ShapeError::Coordinate)?;
                        }
                        // Fondo no editable (mundo vertical): ni se coloca ni se mina.
                        if self.floor.is_some_and(|floor| world[1] <= floor) {
                            continue;
                        }
                        if let std::collections::btree_map::Entry::Vacant(entry) =
                            planned.entry(world)
                        {
                            let original = base(world).ok_or(ShapeError::Unloaded)?;
                            entry.insert((
                                self.cell(world)
                                    .cloned()
                                    .unwrap_or_else(|| CellParts::from_block(original)),
                                original,
                            ));
                        }
                        let min =
                            std::array::from_fn(|i| (lo[i].max(cell[i] * 16) - cell[i] * 16) as u8);
                        let max = std::array::from_fn(|i| {
                            (hi[i].min(cell[i] * 16 + 16) - cell[i] * 16) as u8
                        });
                        let part = Cuboid { min, max };
                        let (content, _) = planned.get_mut(&world).ok_or(ShapeError::Coordinate)?;
                        if let Some(block) = block {
                            content.place(Piece {
                                bounds: part,
                                block,
                            })?;
                        } else {
                            content.erase(part);
                        }
                    }
                }
            }
        }
        let mut changed = Vec::new();
        for (world, (mut parts, original)) in planned {
            parts.normalize();
            let section = world.map(|v| v.div_euclid(32));
            let local = world.map(|v| v.rem_euclid(32) as u8);
            // Lo que se ve ahora en la celda: la capa del jugador o, si no hay, la generada.
            let previous_parts = self.cell(world).cloned();
            let generated_here = self
                .generated
                .get(&section)
                .is_some_and(|shapes| shapes.cells.contains_key(&local));
            let unchanged = match &previous_parts {
                Some(old) => *old == parts,
                None => parts.matches_base(original),
            };
            if unchanged {
                continue;
            }
            if !generated_here && is_solid(original) && parts.matches_base(original) {
                // Vuelve a ser terreno sólido sin editar: no se conserva almacenamiento extra.
                // Un hueco explícito sobre aire sí se conserva (es el contenido editado).
                if let Some(target) = self.sections.get_mut(&section) {
                    Arc::make_mut(target).cells.remove(&local);
                    if target.cells.is_empty() {
                        self.sections.remove(&section);
                    }
                }
            } else {
                // Con una forma generada debajo, la celda se guarda **siempre** explícita
                // aunque su contenido coincida con el terreno: es la huella de «aquí ya no
                // hay rama», y sin ella la rama reaparecería al regenerar (F8-P4.2).
                let target = self.sections.entry(section).or_default();
                Arc::make_mut(target).cells.insert(local, parts);
            }
            changed.push(CellChange {
                cell: world,
                before: previous_parts,
            });
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests;
