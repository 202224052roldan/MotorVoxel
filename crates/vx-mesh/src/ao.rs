//! AO por vértice (F7-P3) en una ruta de meshing **aditiva**.
//!
//! Convenio explícito, igual que el resto de F7:
//!
//! * `AO = 3` es una esquina totalmente abierta y `AO = 0` la oclusión máxima.
//! * La fórmula es la estándar de vóxeles:
//!   `side1 && side2 ? 0 : 3 - (side1 + side2 + corner)`, donde cada booleano vale 1
//!   si el microcubo correspondiente de la capa exterior está ocupado por un sólido.
//!
//! La oclusión se calcula a resolución **1/8 de bloque** (la rejilla efectiva de F6) con
//! consultas locales: nunca se materializa una rejilla 256³. Un cubo lleno ocupa sus 8³
//! microcubos y una celda editada se consulta con `CellParts`, sin duplicar la geometría.
//! El agua y las plantas **no** son cubos oclusores: el predicado es `is_solid`, el mismo
//! que usa la construcción F6.
//!
//! ## Entrada
//!
//! `mesh_ao` recibe el `Padded` de siempre (centro y seis caras) y un `AoHalo` que puede
//! llevar las **20 secciones diagonales** (aristas y esquinas) y snapshots de
//! formas para los **27 slots** (centro + 26 vecinos). Las seis caras se resuelven con el
//! halo de `Padded` para no duplicar la fuente de verdad de la geometría; las aristas y
//! esquinas salen de `AoHalo`. Política de vecino ausente: **se trata como aire**, la misma
//! que el halo legacy, de forma explícita y provisional; no demuestra ausencia de costuras
//! en un mundo activo. La integración con streamer/jobs/GPU es P4/P8 y no está aquí.
//!
//! ## Greedy con AO
//!
//! La fusión es **conservadora**: solo se fusionan celdas contiguas del mismo material
//! cuyas cuatro muestras de esquina son iguales (región de AO uniforme). Una celda con AO
//! no uniforme se emite 1×1 con sus cuatro valores. Así ninguna discontinuidad interior de
//! un rectángulo grande se pierde; el resto de regiones se subdivide. La variante no toca
//! `mesh_greedy` ni `mesh_binary` ni sus goldens.
//!
//! ## Salida
//!
//! `AoMesh` conserva la geometría gruesa (celdas no refinadas), la fina (octavos con
//! `POSITION_FLAG`) y las plantas del camino visual. `AoMesh::build_buffers` produce
//! posiciones/normal/capa con el mismo encoding que los builders existentes más el AO por
//! vértice; el llamante aporta `sky`, `block` y `flags` al construir `LitVertex` (P2). Esta
//! ruta **no** propaga luz, no conecta con el streamer y no cambia la imagen.

use std::sync::Arc;

use vx_core::boxels::{is_solid, CellParts, ShapeSection, POSITION_FLAG};
use vx_core::mesh_input::Padded;
use vx_core::tex::TileMap;
use vx_core::{BlockId, Section, AIR, SEC, SEC_VOLUME};

use crate::{dir_offset, foliage, plane_to_xyz, Quad, TextureLayerError};

/// Esquina completamente abierta.
pub const AO_OPEN: u8 = 3;
/// Esquina completamente ocluida.
pub const AO_OCCLUDED: u8 = 0;

/// Número de slots de vecindad (centro + 26 vecinos).
const SLOTS: usize = 27;
/// Celdas de un plano de sección (32×32).
const PLANE: usize = SEC * SEC;
/// Celdas de una cara fina 8×8.
const FINE_PLANE: usize = 8 * 8;
/// Microcubos por celda llena.
const CELL_MICRO: usize = 8 * 8 * 8;

/// Oclusión de una esquina según el convenio estándar: `side1 && side2` da cero.
///
/// `AO_OPEN = 3` (nada alrededor), `AO_OCCLUDED = 0` (dos lados y/o diagonal completos).
#[inline]
pub fn corner_ao(side1: bool, side2: bool, corner: bool) -> u8 {
    if side1 && side2 {
        AO_OCCLUDED
    } else {
        AO_OPEN - (side1 as u8 + side2 as u8 + corner as u8)
    }
}

/// Error de una entrada o de un quad construido por el llamante.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AoError {
    /// Desplazamiento fuera de `-1..=1` (o centro donde se espera un vecino).
    Offset([i8; 3]),
    /// Dirección de cara fuera de `0..6`.
    QuadDir { quad: usize, dir: u8 },
    /// Quad de tamaño cero.
    QuadSize { quad: usize },
    /// Origen o extensión fuera del dominio de la lista (celdas u octavos).
    QuadPlane {
        quad: usize,
        plane: [u16; 3],
        size: [u16; 2],
    },
    /// Valor de AO fuera de `0..=3`.
    QuadAo { quad: usize, ao: u8 },
    /// Valor de cielo fuera de `0..=15` al construir buffers iluminados.
    QuadSky { quad: usize, sky: u8 },
    /// Valor de luz de bloque fuera de `0..=15` al construir buffers iluminados.
    QuadBlock { quad: usize, block: u8 },
    /// El material no tiene capa en el `TileMap` para esa dirección.
    Layer {
        quad: usize,
        block: BlockId,
        dir: u8,
    },
}

impl std::fmt::Display for AoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Offset(offset) => write!(f, "desplazamiento de vecindad inválido: {offset:?}"),
            Self::QuadDir { quad, dir } => write!(f, "quad {quad}: dirección inválida {dir}"),
            Self::QuadSize { quad } => write!(f, "quad {quad}: tamaño cero"),
            Self::QuadPlane { quad, plane, size } => write!(
                f,
                "quad {quad}: plano {plane:?} tamaño {size:?} fuera del dominio local"
            ),
            Self::QuadAo { quad, ao } => write!(f, "quad {quad}: AO {ao} fuera de 0..=3"),
            Self::QuadSky { quad, sky } => write!(f, "quad {quad}: cielo {sky} fuera de 0..=15"),
            Self::QuadBlock { quad, block } => {
                write!(f, "quad {quad}: bloque {block} fuera de 0..=15")
            }
            Self::Layer { quad, block, dir } => {
                write!(f, "quad {quad}: bloque {block} sin capa para dir {dir}")
            }
        }
    }
}

impl std::error::Error for AoError {}

impl From<TextureLayerError> for AoError {
    fn from(error: TextureLayerError) -> Self {
        Self::Layer {
            quad: error.quad,
            block: error.block,
            dir: error.dir,
        }
    }
}

#[inline]
fn slot_index(offset: [i8; 3]) -> Option<usize> {
    let mut index = 0usize;
    for value in offset {
        if !(-1..=1).contains(&value) {
            return None;
        }
        index = index * 3 + (value + 1) as usize;
    }
    Some(index)
}

#[inline]
fn slot_offset(slot: usize) -> [i8; 3] {
    let z = (slot % 3) as i8 - 1;
    let y = ((slot / 3) % 3) as i8 - 1;
    let x = ((slot / 9) % 3) as i8 - 1;
    [x, y, z]
}

/// Halo aditivo para AO: 20 secciones diagonales y formas de los 27 slots.
///
/// Las seis caras se resuelven con el halo de `Padded` (la autoridad de la geometría);
/// las aristas y esquinas se resuelven con las secciones de este halo. Un vecino ausente
/// se trata como **aire**, igual que el halo legacy: es una política provisional para P3,
/// no una garantía de continuidad en un mundo con streaming activo.
#[derive(Default)]
pub struct AoHalo<'a> {
    sections: [[[Option<&'a Section>; 3]; 3]; 3],
    shapes: [[[Option<Arc<ShapeSection>>; 3]; 3]; 3],
}

impl<'a> AoHalo<'a> {
    /// Halo vacío: todas las aristas/esquinas ausentes (aire) y sin ediciones.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registra una arista o esquina. Las seis caras pertenecen exclusivamente a `Padded`.
    /// Rechaza centro, caras y componentes fuera de `-1..=1`; nunca ignora una sección.
    pub fn set_diagonal_section(
        &mut self,
        offset: [i8; 3],
        section: &'a Section,
    ) -> Result<(), AoError> {
        let slot = slot_index(offset).ok_or(AoError::Offset(offset))?;
        if offset.iter().filter(|&&value| value != 0).count() < 2 {
            return Err(AoError::Offset(offset));
        }
        let [x, y, z] = slot_offset(slot);
        self.sections[(x + 1) as usize][(y + 1) as usize][(z + 1) as usize] = Some(section);
        Ok(())
    }

    /// Registra el snapshot de formas de un slot (incluido el centro).
    pub fn set_shape(&mut self, offset: [i8; 3], shapes: Arc<ShapeSection>) -> Result<(), AoError> {
        let slot = slot_index(offset).ok_or(AoError::Offset(offset))?;
        let [x, y, z] = slot_offset(slot);
        self.shapes[(x + 1) as usize][(y + 1) as usize][(z + 1) as usize] = Some(shapes);
        Ok(())
    }

    /// ¿Algún slot tiene un snapshot de formas no vacío?
    fn has_shapes(&self) -> bool {
        self.shapes
            .iter()
            .flat_map(|layer| layer.iter())
            .flat_map(|row| row.iter())
            .any(|slot| slot.as_deref().is_some_and(|section| !section.is_empty()))
    }

    /// Número de diagonales (de las 20) sin sección registrada; no cuenta las caras de `Padded`.
    pub fn absent_diagonals(&self) -> usize {
        let mut absent = 0;
        for slot in 0..SLOTS {
            let [x, y, z] = slot_offset(slot);
            if [x, y, z].iter().filter(|&&value| value != 0).count() < 2 {
                continue;
            }
            if self.sections[(x + 1) as usize][(y + 1) as usize][(z + 1) as usize].is_none() {
                absent += 1;
            }
        }
        absent
    }

    #[inline]
    fn shape_at(&self, slot: usize, local: [u8; 3]) -> Option<&CellParts> {
        let [x, y, z] = slot_offset(slot);
        self.shapes[(x + 1) as usize][(y + 1) as usize][(z + 1) as usize]
            .as_deref()
            .and_then(|section| section.get(local))
    }

    #[inline]
    fn shape_section_at(&self, offset: [i8; 3]) -> Option<&ShapeSection> {
        let [x, y, z] = offset;
        self.shapes[(x + 1) as usize][(y + 1) as usize][(z + 1) as usize].as_deref()
    }

    #[inline]
    fn section_at(&self, offset: [i8; 3]) -> Option<&'a Section> {
        let [x, y, z] = offset;
        self.sections[(x + 1) as usize][(y + 1) as usize][(z + 1) as usize]
    }
}

/// Celda de la vecindad resuelta: cubo lleno de un material o piezas F6.
pub(crate) enum AoCell<'a> {
    Full(BlockId),
    Parts(&'a CellParts),
}

impl AoCell<'_> {
    #[inline]
    pub(crate) fn at(&self, micro: [u8; 3]) -> BlockId {
        match self {
            Self::Full(block) => *block,
            Self::Parts(parts) => parts.at(micro),
        }
    }

    /// Material de un cubo entero o aire (incluidos los borrados explícitos).
    /// Las piezas parciales o con varios materiales necesitan el recorrido fino.
    #[inline]
    pub(crate) fn uniform_material(&self) -> Option<BlockId> {
        match self {
            Self::Full(block) => Some(*block),
            Self::Parts(parts) => match parts.pieces() {
                [] => Some(AIR),
                [piece] if piece.bounds.size() == [16; 3] => Some(piece.block),
                _ => None,
            },
        }
    }

    /// Opaca para la política de luz: un cubo lleno sólido o una celda cuyas piezas tapan
    /// una cara entera (`CellParts::blocks_light`). Una pieza fina guarda su propia luz y un
    /// `CellParts` vacío (borrado) es aire.
    #[inline]
    pub(crate) fn is_light_opaque(&self) -> bool {
        match self {
            Self::Full(block) => *block != AIR,
            Self::Parts(parts) => parts.blocks_light(),
        }
    }

    /// ¿El microcubo es sólido? Para un cubo lleno, cualquier microcubo lo es.
    #[inline]
    pub(crate) fn solid_micro(&self, micro: [u8; 3]) -> bool {
        self.at(micro) != AIR
    }

    /// Rasteriza solo esta celda a la rejilla 8³. Se usa únicamente en celdas afectadas.
    pub(crate) fn raster(&self) -> [BlockId; CELL_MICRO] {
        match self {
            Self::Full(block) => [*block; CELL_MICRO],
            Self::Parts(parts) => {
                let mut values = [AIR; CELL_MICRO];
                for piece in parts.pieces() {
                    let lo = piece.bounds.min().map(|value| usize::from(value / 2));
                    let hi = piece.bounds.max().map(|value| usize::from(value / 2));
                    for y in lo[1]..hi[1] {
                        for z in lo[2]..hi[2] {
                            let base = (y * 8 + z) * 8;
                            values[base + lo[0]..base + hi[0]].fill(piece.block);
                        }
                    }
                }
                values
            }
        }
    }
}

/// Vista de ocupación de la vecindad para AO, sin rejilla fina global.
pub(crate) struct AoVolume<'p, 's> {
    padded: &'p Padded,
    halo: &'p AoHalo<'s>,
    has_shapes: bool,
}

impl<'p, 's> AoVolume<'p, 's> {
    /// Construye la vista de ocupación para la ruta AO/lit.
    pub(crate) fn new(padded: &'p Padded, halo: &'p AoHalo<'s>) -> Self {
        Self {
            padded,
            halo,
            has_shapes: halo.has_shapes(),
        }
    }

    /// Bloque base (sin mirar formas) de una celda en `-1..=32`.
    ///
    /// Las caras se leen de `Padded`; las aristas y esquinas, del halo aditivo. Un vecino
    /// ausente es aire. El material devuelto es el crudo (agua/plantas incluidos).
    fn base_block(&self, cell: [i32; 3]) -> BlockId {
        let mut outside = 0;
        let mut offset = [0i8; 3];
        let mut local = [0u8; 3];
        for axis in 0..3 {
            let value = cell[axis];
            if value < 0 {
                outside += 1;
                offset[axis] = -1;
                local[axis] = (value + SEC as i32) as u8;
            } else if value >= SEC as i32 {
                outside += 1;
                offset[axis] = 1;
                local[axis] = (value - SEC as i32) as u8;
            } else {
                local[axis] = value as u8;
            }
        }
        if outside <= 1 {
            // Centro y las seis caras: el halo de Padded es la fuente de verdad.
            return self.padded.at(cell[0], cell[1], cell[2]);
        }
        self.halo.section_at(offset).map_or(AIR, |section| {
            section.get(local[0] as usize, local[1] as usize, local[2] as usize)
        })
    }

    /// Las formas del snapshot abarcan la sección vecina completa, incluso
    /// cuando la boca de un túnel cae justo al otro lado de la capa de Padded.
    #[inline]
    pub(crate) fn parts_at(&self, cell: [i32; 3]) -> Option<&CellParts> {
        if !self.has_shapes {
            return None;
        }
        let mut slot = 0usize;
        let mut local = [0u8; 3];
        for axis in 0..3 {
            let value = cell[axis];
            let (index, remapped) = if value < 0 {
                (0usize, (value + SEC as i32) as u8)
            } else if value >= SEC as i32 {
                (2usize, (value - SEC as i32) as u8)
            } else {
                (1usize, value as u8)
            };
            slot = slot * 3 + index;
            local[axis] = remapped;
        }
        self.halo.shape_at(slot, local)
    }

    /// Celda con override de formas (si el snapshot del slot la contiene).
    pub(crate) fn cell(&self, cell: [i32; 3]) -> AoCell<'_> {
        if let Some(parts) = self.parts_at(cell) {
            return AoCell::Parts(parts);
        }
        let block = self.base_block(cell);
        AoCell::Full(if is_solid(block) { block } else { AIR })
    }

    /// ¿El microcubo (unidad 1/8, puede estar en `-1..=256`) es sólido para AO?
    ///
    /// Agua y plantas no ocluyen porque la celda llena ya los convierte en aire al resolver
    /// `is_solid`; las piezas F6 solo contienen materiales sólidos.
    #[inline]
    fn solid_micro(&self, pos: [i32; 3]) -> bool {
        let cell = [pos[0] >> 3, pos[1] >> 3, pos[2] >> 3];
        let micro = [(pos[0] & 7) as u8, (pos[1] & 7) as u8, (pos[2] & 7) as u8];
        self.cell(cell).solid_micro(micro)
    }

    /// Opacidad de la celda **para la política de luz** (no para caras).
    #[inline]
    pub(crate) fn cell_light_opaque(&self, cell: [i32; 3]) -> bool {
        self.cell(cell).is_light_opaque()
    }

    /// Las cuatro esquinas de AO de una cara unidad, en microcubos.
    ///
    /// `plane` es el plano de la cara en octavos: para una cara positiva ya incluye el
    /// desplazamiento de la normal; para una negativa es el plano mínimo. `size` está en
    /// microcubos (1 para cara fina, 8 para una cara de bloque).
    pub(crate) fn quad_ao(&self, dir: u8, plane: [i32; 3], size: [i32; 2]) -> [u8; 4] {
        // Sin ediciones, una cara de bloque solo necesita la ocupación de ocho celdas:
        // los microcubos y sus divisiones por 8 son innecesarios en el camino común.
        if !self.has_shapes && size == [8, 8] {
            return self.cell_quad_ao(dir, plane);
        }
        let normal = (dir / 2) as usize;
        let positive = dir.is_multiple_of(2);
        let outside = if positive {
            plane[normal]
        } else {
            plane[normal] - 1
        };
        let (u_axis, v_axis) = tangent_axes(dir);
        let mut result = [AO_OPEN; 4];
        for (corner, (du, dv)) in corner_pattern(dir).into_iter().enumerate() {
            let cu = plane[u_axis] + if du < 0 { 0 } else { size[0] - 1 };
            let cv = plane[v_axis] + if dv < 0 { 0 } else { size[1] - 1 };
            let mut side1 = plane;
            side1[normal] = outside;
            side1[u_axis] = cu + du;
            side1[v_axis] = cv;
            let mut side2 = plane;
            side2[normal] = outside;
            side2[u_axis] = cu;
            side2[v_axis] = cv + dv;
            let mut diagonal = plane;
            diagonal[normal] = outside;
            diagonal[u_axis] = cu + du;
            diagonal[v_axis] = cv + dv;
            result[corner] = corner_ao(
                self.solid_micro(side1),
                self.solid_micro(side2),
                self.solid_micro(diagonal),
            );
        }
        result
    }

    /// Camino rápido sin formas: ocho celdas oclusoras por cara de bloque.
    fn cell_quad_ao(&self, dir: u8, plane: [i32; 3]) -> [u8; 4] {
        let normal = (dir / 2) as usize;
        let positive = dir.is_multiple_of(2);
        let outside = if positive {
            plane[normal]
        } else {
            plane[normal] - 1
        };
        let (u_axis, v_axis) = tangent_axes(dir);
        let mut outside_cell = [plane[0] >> 3, plane[1] >> 3, plane[2] >> 3];
        outside_cell[normal] = outside >> 3;
        let mut occupied = [[false; 3]; 3];
        for du in -1..=1i32 {
            for dv in -1..=1i32 {
                if du == 0 && dv == 0 {
                    continue;
                }
                let mut cell = outside_cell;
                cell[u_axis] += du;
                cell[v_axis] += dv;
                occupied[(du + 1) as usize][(dv + 1) as usize] = is_solid(self.base_block(cell));
            }
        }
        let mut result = [AO_OPEN; 4];
        for (corner, (du, dv)) in corner_pattern(dir).into_iter().enumerate() {
            result[corner] = corner_ao(
                occupied[(du + 1) as usize][1],
                occupied[1][(dv + 1) as usize],
                occupied[(du + 1) as usize][(dv + 1) as usize],
            );
        }
        result
    }
}

/// Ejes (u, v) del plano de la cara. El eje normal es `dir / 2`.
#[inline]
pub(crate) fn tangent_axes(dir: u8) -> (usize, usize) {
    match dir / 2 {
        0 => (2, 1), // caras X: u = Z, v = Y
        1 => (0, 2), // caras Y: u = X, v = Z
        _ => (0, 1), // caras Z: u = X, v = Y
    }
}

/// Patrón de esquinas de la ruta fina F6 (horario visto desde fuera).
///
/// Los índices de esquina son los del builder: 0 = (min u, min v), 1 = siguiente en el
/// sentido del quad, etc. Se probó que el producto vectorial de las dos primeras aristas
/// apunta en contra de la normal en las seis caras.
#[inline]
pub(crate) fn corner_pattern(dir: u8) -> [(i32, i32); 4] {
    match dir {
        0 | 2 | 5 => [(-1, -1), (1, -1), (1, 1), (-1, 1)],
        _ => [(-1, -1), (-1, 1), (1, 1), (1, -1)],
    }
}

/// Una cara con AO por vértice. `plane` está en celdas (lista gruesa) u octavos (lista fina).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AoQuad {
    /// Gruesa: celda propietaria `0..32`; fina: plano físico en octavos `0..=256`.
    pub plane: [u16; 3],
    /// Extensión en el plano: celdas (gruesa) u octavos (fina).
    pub size: [u16; 2],
    pub dir: u8,
    pub block: BlockId,
    /// AO de las cuatro esquinas, en el orden de `corner_pattern`.
    pub ao: [u8; 4],
}

impl AoQuad {
    /// Área en celdas (gruesa) o en microcaras (fina).
    pub fn area(&self) -> u32 {
        u32::from(self.size[0]) * u32::from(self.size[1])
    }
}

/// Resultado del meshing aditivo con AO. No sustituye a `boxels::BoxelMesh`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AoMesh {
    /// Caras de celdas completas no refinadas.
    pub coarse: Vec<AoQuad>,
    /// Caras finas F6 (posiciones en octavos).
    pub fine: Vec<AoQuad>,
    /// Plantas del camino visual, con AO abierto (no son superficies sólidas).
    pub plants: Vec<Quad>,
}

impl AoMesh {
    /// Número de quads de todas las listas.
    pub fn quad_count(&self) -> usize {
        self.coarse.len() + self.fine.len() + self.plants.len()
    }
}

/// Vértice de CPU con los datos que P2 necesita más el AO calculado.
///
/// No es el vértice de GPU: la conversión a `LitVertex` la hace el llamante aportando
/// `sky`, `block` y `flags`. `pos` conserva el encoding legacy/F6 (octavos + marca en X
/// para las caras finas).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AoVertex {
    pub pos: [u16; 3],
    pub normal: u8,
    pub ao: u8,
    pub layer: u16,
}

const _: () = assert!(core::mem::size_of::<AoVertex>() == 10);

/// Buffers de CPU de la ruta AO, listos para convertirse a `LitVertex`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AoMeshBuffers {
    pub verts: Vec<AoVertex>,
    pub indices: Vec<u32>,
}

impl AoMeshBuffers {
    pub fn quad_count(&self) -> usize {
        self.indices.len() / 6
    }
    pub fn tris(&self) -> u32 {
        (self.indices.len() / 3) as u32
    }
    /// Bytes lógicos del staging de CPU (10 B por vértice), no un formato de GPU.
    pub fn vertex_bytes(&self) -> usize {
        self.verts.len() * std::mem::size_of::<AoVertex>()
    }
    pub fn index_bytes(&self) -> usize {
        self.indices.len() * std::mem::size_of::<u32>()
    }
}

impl AoMesh {
    /// Expande las caras a vértices con AO. El llamante aporta la luz al construir `LitVertex`.
    ///
    /// Valida direcciones, tamaños, planos y AO; un quad inválido devuelve error en vez de
    /// recortar o entrar en pánico. La diagonal de cada quad se elige de forma determinista:
    /// se une la pareja de esquinas más iluminada, de modo que una esquina oscura no se
    /// arrastre por la diagonal (el winding no cambia en ninguna de las dos variantes).
    pub fn build_buffers(&self, map: &TileMap) -> Result<AoMeshBuffers, AoError> {
        let mut out = AoMeshBuffers::default();
        let mut quad_index = 0usize;
        for quad in &self.coarse {
            push_solid(&mut out, quad, quad_index, false, map)?;
            quad_index += 1;
        }
        for quad in &self.fine {
            push_solid(&mut out, quad, quad_index, true, map)?;
            quad_index += 1;
        }
        let plants = foliage::build_buffers_vegetated(&self.plants, map).map_err(|error| {
            AoError::Layer {
                quad: quad_index + error.quad,
                block: error.block,
                dir: error.dir,
            }
        })?;
        let plant_base = out.verts.len() as u32;
        for vertex in plants.verts {
            out.verts.push(AoVertex {
                pos: vertex.0,
                normal: vertex.1,
                ao: AO_OPEN,
                layer: vertex.2,
            });
        }
        out.indices
            .extend(plants.indices.into_iter().map(|index| index + plant_base));
        Ok(out)
    }
}

fn push_solid(
    out: &mut AoMeshBuffers,
    quad: &AoQuad,
    quad_index: usize,
    fine: bool,
    map: &TileMap,
) -> Result<(), AoError> {
    validate_quad(quad, quad_index, fine)?;
    let layer = map.try_layer(quad.block, quad.dir).ok_or(AoError::Layer {
        quad: quad_index,
        block: quad.block,
        dir: quad.dir,
    })?;
    let corners = solid_corners(quad, fine);
    let base = out.verts.len() as u32;
    for (corner, ao) in corners.into_iter().zip(quad.ao) {
        out.verts.push(AoVertex {
            pos: corner,
            normal: quad.dir,
            ao,
            layer,
        });
    }
    if quad.ao[1] + quad.ao[3] > quad.ao[0] + quad.ao[2] {
        out.indices
            .extend_from_slice(&[base, base + 1, base + 3, base + 1, base + 2, base + 3]);
    } else {
        out.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Ok(())
}

fn validate_quad(quad: &AoQuad, index: usize, fine: bool) -> Result<(), AoError> {
    if quad.dir >= 6 {
        return Err(AoError::QuadDir {
            quad: index,
            dir: quad.dir,
        });
    }
    if quad.size[0] == 0 || quad.size[1] == 0 {
        return Err(AoError::QuadSize { quad: index });
    }
    if let Some(ao) = quad.ao.into_iter().find(|&value| value > AO_OPEN) {
        return Err(AoError::QuadAo { quad: index, ao });
    }
    let limit = if fine { 256u16 } else { 32u16 };
    let normal = (quad.dir / 2) as usize;
    let positive = quad.dir.is_multiple_of(2);
    let normal_limit = if fine {
        if positive {
            256u16
        } else {
            255u16
        }
    } else {
        31u16
    };
    let (u_axis, v_axis) = tangent_axes(quad.dir);
    let plane_ok = quad.plane[normal] <= normal_limit
        && quad.plane.iter().all(|&value| value <= limit)
        && u32::from(quad.plane[u_axis]) + u32::from(quad.size[0]) <= u32::from(limit)
        && u32::from(quad.plane[v_axis]) + u32::from(quad.size[1]) <= u32::from(limit);
    if !plane_ok {
        return Err(AoError::QuadPlane {
            quad: index,
            plane: quad.plane,
            size: quad.size,
        });
    }
    Ok(())
}

/// Posiciones de las cuatro esquinas en el encoding existente (celdas u octavos).
fn solid_corners(quad: &AoQuad, fine: bool) -> [[u16; 3]; 4] {
    let normal = (quad.dir / 2) as usize;
    let positive = quad.dir.is_multiple_of(2);
    let (u_axis, v_axis) = tangent_axes(quad.dir);
    let mut plane = quad.plane;
    if !fine && positive {
        plane[normal] += 1;
    }
    let [w, h] = quad.size;
    let mut corner = [[0u16; 3]; 4];
    for (index, (du, dv)) in corner_pattern(quad.dir).into_iter().enumerate() {
        let mut position = plane;
        position[u_axis] = if du < 0 {
            plane[u_axis]
        } else {
            plane[u_axis] + w
        };
        position[v_axis] = if dv < 0 {
            plane[v_axis]
        } else {
            plane[v_axis] + h
        };
        if fine {
            corner[index] = position;
            corner[index][0] |= POSITION_FLAG;
        } else {
            corner[index] = position;
        }
    }
    corner
}

/// Fusión greedy exacta para muestras enteras de AO.
///
/// Un rectángulo fusionado interpola sus cuatro esquinas. Para no perder ninguna muestra
/// entera, solo se fusiona:
///
/// * un rectángulo 2D de celdas con las cuatro esquinas iguales (AO constante), o
/// * una fila de celdas que comparten el mismo cuádruple y cuyo borde izquierdo coincide
///   con el derecho (constante en u; la interpolación en v queda en una sola celda), o
/// * una columna con la condición simétrica en v.
///
/// Cualquier otra celda se emite 1×1 con sus cuatro valores. `mask` se consume en el sitio
/// y el orden es estable. El AO de un quad fusionado puede no ser constante; se guardan las
/// cuatro esquinas del rectángulo, en el orden de `corner_pattern`.
fn merge_ao(
    mask: &mut [BlockId],
    ao: &[[u8; 4]],
    width: usize,
    height: usize,
    dir: u8,
    mut emit: impl FnMut(usize, usize, usize, usize, BlockId, [u8; 4]),
) {
    for v in 0..height {
        for u in 0..width {
            let index = v * width + u;
            let block = mask[index];
            if block == AIR {
                continue;
            }
            let values = ao[index];
            let uniform =
                values[0] == values[1] && values[1] == values[2] && values[2] == values[3];
            if uniform {
                let value = values[0];
                let mut w = 1;
                while u + w < width {
                    let next = index + w;
                    if mask[next] != block || !uniform_ao(ao[next], value) {
                        break;
                    }
                    w += 1;
                }
                let mut h = 1;
                'grow: while v + h < height {
                    let row = (v + h) * width + u;
                    for k in 0..w {
                        if mask[row + k] != block || !uniform_ao(ao[row + k], value) {
                            break 'grow;
                        }
                    }
                    h += 1;
                }
                for y in v..v + h {
                    let row = y * width + u;
                    mask[row..row + w].fill(AIR);
                }
                emit(u, v, w, h, block, [value; 4]);
                continue;
            }
            if horizontal_constant(values, dir) {
                let mut w = 1;
                while u + w < width {
                    let next = index + w;
                    if mask[next] != block || ao[next] != values {
                        break;
                    }
                    w += 1;
                }
                mask[index..index + w].fill(AIR);
                emit(u, v, w, 1, block, values);
                continue;
            }
            if vertical_constant(values, dir) {
                let mut h = 1;
                while v + h < height {
                    let next = (v + h) * width + u;
                    if mask[next] != block || ao[next] != values {
                        break;
                    }
                    h += 1;
                }
                for k in 0..h {
                    mask[(v + k) * width + u] = AIR;
                }
                emit(u, v, 1, h, block, values);
                continue;
            }
            mask[index] = AIR;
            emit(u, v, 1, 1, block, values);
        }
    }
}

#[inline]
fn uniform_ao(values: [u8; 4], value: u8) -> bool {
    values.iter().all(|&candidate| candidate == value)
}

/// ¿El borde izquierdo de la celda coincide con el derecho? (AO constante en u).
#[inline]
fn horizontal_constant(values: [u8; 4], dir: u8) -> bool {
    match dir {
        0 | 2 | 5 => values[0] == values[1] && values[3] == values[2],
        _ => values[0] == values[3] && values[1] == values[2],
    }
}

/// ¿El borde inferior de la celda coincide con el superior? (AO constante en v).
#[inline]
fn vertical_constant(values: [u8; 4], dir: u8) -> bool {
    match dir {
        0 | 2 | 5 => values[0] == values[3] && values[1] == values[2],
        _ => values[0] == values[1] && values[3] == values[2],
    }
}

/// Celdas afectadas por ediciones F6: centro y seis caras, igual que el mesher F6.
pub(crate) fn affected_cells(halo: &AoHalo<'_>) -> Vec<bool> {
    let mut affected = vec![false; SEC_VOLUME];
    let mut mark = |position: [i32; 3]| {
        if position
            .iter()
            .all(|&value| (0..SEC as i32).contains(&value))
        {
            let index = vx_core::idx(
                position[0] as usize,
                position[1] as usize,
                position[2] as usize,
            );
            affected[index] = true;
        }
    };
    for offset in center_and_faces() {
        let Some(snapshot) = halo.shape_section_at(offset) else {
            continue;
        };
        let [ox, oy, oz] = offset;
        for (position, _) in snapshot.cells() {
            let absolute = [
                i32::from(ox) * SEC as i32 + i32::from(position[0]),
                i32::from(oy) * SEC as i32 + i32::from(position[1]),
                i32::from(oz) * SEC as i32 + i32::from(position[2]),
            ];
            mark(absolute);
            for dir in 0..6 {
                let (dx, dy, dz) = dir_offset(dir);
                mark([absolute[0] + dx, absolute[1] + dy, absolute[2] + dz]);
            }
        }
    }
    affected
}

/// Centro seguido de −X,+X,−Y,+Y,−Z,+Z (mismo orden que el mesher F6).
fn center_and_faces() -> [[i8; 3]; 7] {
    [
        [0, 0, 0],
        [-1, 0, 0],
        [1, 0, 0],
        [0, -1, 0],
        [0, 1, 0],
        [0, 0, -1],
        [0, 0, 1],
    ]
}

/// Genera las plantas del camino visual sin volver a ejecutar el greedy completo.
///
/// Replica las dos fuentes que no dependen del recorrido de caras: plantas explícitas del
/// terreno y plantas que nacen sobre el borde superior. La decoración sobre hierba se
/// genera durante el recorrido grueso, donde ya se conoce la cara +Y visible.
pub(crate) fn push_plants(
    padded: &Padded,
    coord: [i32; 3],
    affected: &[bool],
    out: &mut Vec<Quad>,
) {
    let is_affected =
        |position: [usize; 3]| affected[vx_core::idx(position[0], position[1], position[2])];
    if padded.raw_data().contains(&vx_core::tex::foliage::BLOCK) {
        for y in 0..SEC {
            for z in 0..SEC {
                for x in 0..SEC {
                    if padded.at(x as i32, y as i32, z as i32) == vx_core::tex::foliage::BLOCK
                        && !is_affected([x, y, z])
                    {
                        foliage::plant(out, x, y, z);
                    }
                }
            }
        }
    }
    for z in 0..SEC {
        for x in 0..SEC {
            if vx_core::is_grass_top(padded.at(x as i32, -1, z as i32))
                && padded.at(x as i32, 0, z as i32) == AIR
                && foliage::selected(coord, x, 0, z)
                && !is_affected([x, 0, z])
            {
                foliage::plant(out, x, 0, z);
            }
        }
    }
}

/// Meshing aditivo con AO. No modifica ni sustituye a `mesh_boxels`/`mesh_greedy`.
///
/// `padded` es la misma entrada que usa el camino legacy (centro + seis caras). `halo`
/// añade aristas/esquinas y snapshots de formas. El resultado es determinista y no usa RNG.
pub fn mesh_ao(padded: &Padded, coord: [i32; 3], halo: &AoHalo<'_>) -> AoMesh {
    let affected = affected_cells(halo);
    let volume = AoVolume {
        padded,
        halo,
        has_shapes: halo.has_shapes(),
    };
    let mut out = AoMesh::default();
    mesh_coarse(&volume, &affected, coord, &mut out);
    if affected.iter().any(|&cell| cell) {
        mesh_fine(&volume, &affected, &mut out.fine);
    }
    push_plants(padded, coord, &affected, &mut out.plants);
    out
}

/// Rellena la máscara de caras visibles de un plano desde el `Padded` crudo.
///
/// Usa los mismos desplazamientos que el greedy legacy (`plane_walk`) y el predicado
/// `is_solid`: agua y plantas quedan libres y no se convierten en cubos oclusores. Es una
/// sola pasada contigua (o de paso constante) por fila, sin resolver coordenadas por celda.
pub(crate) fn fill_coarse_mask(
    data: &[BlockId],
    cur0: usize,
    nb0: usize,
    row_step: usize,
    col_step: usize,
    mask: &mut [BlockId; PLANE],
) -> bool {
    let mut any = false;
    for v in 0..SEC {
        let row = v * SEC;
        let current_base = cur0 + v * row_step;
        let neighbor_base = nb0 + v * row_step;
        if col_step == 1 {
            let current = &data[current_base..current_base + SEC];
            let neighbor = &data[neighbor_base..neighbor_base + SEC];
            for (index, (&cell, &next)) in current.iter().zip(neighbor).enumerate() {
                let solid = is_solid(cell) && !is_solid(next);
                mask[row + index] = if solid { cell } else { AIR };
                any |= solid;
            }
        } else {
            for u in 0..SEC {
                let cell = data[current_base + u * col_step];
                let next = data[neighbor_base + u * col_step];
                let solid = is_solid(cell) && !is_solid(next);
                mask[row + u] = if solid { cell } else { AIR };
                any |= solid;
            }
        }
    }
    any
}

fn mesh_coarse(volume: &AoVolume<'_, '_>, affected: &[bool], coord: [i32; 3], out: &mut AoMesh) {
    let data = volume.padded.raw_data();
    let mut mask = [AIR; PLANE];
    let mut ao = [[AO_OPEN; 4]; PLANE];
    for dir in 0..6u8 {
        let normal_face = if dir.is_multiple_of(2) { 8 } else { 0 };
        for n in 0..SEC {
            let (cur0, nb0, row_step, col_step) = crate::plane_walk(dir, n);
            if !fill_coarse_mask(data, cur0, nb0, row_step, col_step, &mut mask) {
                continue;
            }
            // La decoración de plantas se decide sobre las caras base visibles, también en
            // celdas refinadas; después se filtra por la celda de la planta, como el mesher F6.
            if dir == crate::DIR_POS_Y {
                for v in 0..SEC {
                    for u in 0..SEC {
                        let index = v * SEC + u;
                        if !vx_core::is_grass_top(mask[index]) {
                            continue;
                        }
                        let (x, y, z) = plane_to_xyz(dir, u, v, n);
                        if y + 1 >= SEC
                            || volume.padded.at(x as i32, y as i32 + 1, z as i32) != AIR
                            || !foliage::selected(coord, x, y + 1, z)
                            || affected[vx_core::idx(x, y + 1, z)]
                        {
                            continue;
                        }
                        foliage::plant(&mut out.plants, x, y + 1, z);
                    }
                }
            }
            let mut any = false;
            for v in 0..SEC {
                for u in 0..SEC {
                    let index = v * SEC + u;
                    if mask[index] == AIR {
                        continue;
                    }
                    let (x, y, z) = plane_to_xyz(dir, u, v, n);
                    if affected[vx_core::idx(x, y, z)] {
                        mask[index] = AIR;
                        continue;
                    }
                    let mut plane = [x as i32 * 8, y as i32 * 8, z as i32 * 8];
                    plane[dir as usize / 2] += normal_face;
                    ao[index] = volume.quad_ao(dir, plane, [8, 8]);
                    any = true;
                }
            }
            if !any {
                continue;
            }
            merge_ao(
                &mut mask,
                &ao,
                SEC,
                SEC,
                dir,
                |u, v, w, h, block, values| {
                    let (x, y, z) = plane_to_xyz(dir, u, v, n);
                    out.coarse.push(AoQuad {
                        plane: [x as u16, y as u16, z as u16],
                        size: [w as u16, h as u16],
                        dir,
                        block,
                        ao: values,
                    });
                },
            );
        }
    }
}

fn mesh_fine(volume: &AoVolume<'_, '_>, affected: &[bool], out: &mut Vec<AoQuad>) {
    let mut mask = [AIR; FINE_PLANE];
    let mut ao = [[AO_OPEN; 4]; FINE_PLANE];
    for y in 0..SEC {
        for z in 0..SEC {
            for x in 0..SEC {
                if !affected[vx_core::idx(x, y, z)] {
                    continue;
                }
                let cell = [x as i32, y as i32, z as i32];
                let cell_data = volume.cell(cell);
                let values = cell_data.raster();
                if values.iter().all(|&block| block == AIR) {
                    continue;
                }
                let full = values.iter().all(|&block| block != AIR);
                for dir in 0..6u8 {
                    let (dx, dy, dz) = dir_offset(dir);
                    let neighbor = volume.cell([cell[0] + dx, cell[1] + dy, cell[2] + dz]);
                    let first = if full && dir.is_multiple_of(2) { 7 } else { 0 };
                    let last = if full { first + 1 } else { 8 };
                    for n in first..last {
                        mask.fill(AIR);
                        let mut any = false;
                        for v in 0..8 {
                            for u in 0..8 {
                                let (cx, cy, cz) = plane_to_xyz(dir, u, v, n);
                                let block = values[(cy * 8 + cz) * 8 + cx];
                                if block == AIR {
                                    continue;
                                }
                                let nb = [cx as i32 + dx, cy as i32 + dy, cz as i32 + dz];
                                let next = if nb.iter().all(|&value| (0..8).contains(&value)) {
                                    values
                                        [(nb[1] as usize * 8 + nb[2] as usize) * 8 + nb[0] as usize]
                                } else {
                                    neighbor.at(nb.map(|value| value.rem_euclid(8) as u8))
                                };
                                if next != AIR {
                                    continue;
                                }
                                let index = v * 8 + u;
                                mask[index] = block;
                                let mut plane = [
                                    x as i32 * 8 + cx as i32,
                                    y as i32 * 8 + cy as i32,
                                    z as i32 * 8 + cz as i32,
                                ];
                                if dir.is_multiple_of(2) {
                                    plane[dir as usize / 2] += 1;
                                }
                                ao[index] = volume.quad_ao(dir, plane, [1, 1]);
                                any = true;
                            }
                        }
                        if !any {
                            continue;
                        }
                        merge_ao(&mut mask, &ao, 8, 8, dir, |u, v, w, h, block, values| {
                            let (cx, cy, cz) = plane_to_xyz(dir, u, v, n);
                            let mut plane = [
                                (x * 8 + cx) as u16,
                                (y * 8 + cy) as u16,
                                (z * 8 + cz) as u16,
                            ];
                            if dir.is_multiple_of(2) {
                                plane[dir as usize / 2] += 1;
                            }
                            out.push(AoQuad {
                                plane,
                                size: [w as u16, h as u16],
                                dir,
                                block,
                                ao: values,
                            });
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
