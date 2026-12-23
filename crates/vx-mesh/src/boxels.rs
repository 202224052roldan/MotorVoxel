//! Meshing aditivo: conserva el pase grueso y refina solo ediciones y sus seis vecinos.
use super::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use vx_core::boxels::{is_solid, ShapeSection, POSITION_FLAG};

/// Centro seguido de -X,+X,-Y,+Y,-Z,+Z. Un snapshot ausente no tiene ediciones.
pub type ShapeSnapshots = [Option<Arc<ShapeSection>>; 7];

#[derive(Clone, Copy, Debug)]
pub struct FineQuad {
    /// Plano de la cara en octavos de bloque; no es la celda propietaria legacy.
    pub plane: [u16; 3],
    pub size: [u16; 2],
    pub dir: u8,
    pub block: BlockId,
}

#[derive(Default, Debug)]
pub struct BoxelMesh {
    pub coarse: Vec<Quad>,
    pub fine: Vec<FineQuad>,
}
impl BoxelMesh {
    /// Usa el mismo vértice de 8 B. Solo los vértices finos marcan el bit 15 de pos.x.
    pub fn build_buffers(
        &self,
        map: &vx_core::tex::TileMap,
    ) -> Result<TexturedMeshBuffers, TextureLayerError> {
        let mut out = foliage::build_buffers_vegetated(&self.coarse, map)?;
        for (index, q) in self.fine.iter().enumerate() {
            let layer = map.try_layer(q.block, q.dir).ok_or(TextureLayerError {
                quad: self.coarse.len() + index,
                block: q.block,
                dir: q.dir,
            })?;
            let base = out.verts.len() as u32;
            for mut pos in corners(q) {
                debug_assert!(pos.iter().all(|&v| v <= 256));
                pos[0] |= POSITION_FLAG;
                out.verts.push((pos, q.dir, layer));
            }
            out.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        Ok(out)
    }
}

fn corners(q: &FineQuad) -> [[u16; 3]; 4] {
    let [x, y, z] = q.plane;
    let [w, h] = q.size;
    let mut corners = match q.dir {
        DIR_POS_X => [[x, y, z], [x, y, z + w], [x, y + h, z + w], [x, y + h, z]],
        DIR_NEG_X => [[x, y, z], [x, y + h, z], [x, y + h, z + w], [x, y, z + w]],
        DIR_POS_Y => [[x, y, z], [x, y, z + h], [x + w, y, z + h], [x + w, y, z]],
        DIR_NEG_Y => [[x, y, z], [x + w, y, z], [x + w, y, z + h], [x, y, z + h]],
        DIR_POS_Z => [[x, y, z], [x + w, y, z], [x + w, y + h, z], [x, y + h, z]],
        _ => [[x, y, z], [x, y + h, z], [x + w, y + h, z], [x + w, y, z]],
    };
    // Winding horario coherente para las seis caras de la ruta nueva.
    if q.dir >= 2 {
        corners.swap(1, 3);
    }
    corners
}

fn rectangles(
    mask: &mut [BlockId],
    width: usize,
    height: usize,
    mut emit: impl FnMut(usize, usize, usize, usize, BlockId),
) {
    for v in 0..height {
        for u in 0..width {
            let block = mask[v * width + u];
            if block == AIR {
                continue;
            }
            let mut w = 1;
            while u + w < width && mask[v * width + u + w] == block {
                w += 1;
            }
            let mut h = 1;
            while v + h < height && (u..u + w).all(|x| mask[(v + h) * width + x] == block) {
                h += 1;
            }
            for y in v..v + h {
                mask[y * width + u..y * width + u + w].fill(AIR);
            }
            emit(u, v, w, h, block);
        }
    }
}

fn qcell(q: &Quad, u: usize, v: usize) -> [usize; 3] {
    let [x, y, z] = [q.x as usize, q.y as usize, q.z as usize];
    match q.dir {
        0 | 1 => [x, y + v, z + u],
        2 | 3 => [x + u, y, z + v],
        _ => [x + u, y + v, z],
    }
}

/// Contenido de una celda para el mesher. Los cubos completos y las piezas únicas (losas,
/// postes) son una caja y no se rasterizan; lo demás usa la rejilla efectiva 8³.
enum Content {
    Empty,
    Box {
        lo: [usize; 3],
        hi: [usize; 3],
        block: BlockId,
    },
    Grid(Rc<[BlockId; 512]>),
}
impl Content {
    fn at(&self, micro: [usize; 3]) -> BlockId {
        match self {
            Self::Empty => AIR,
            Self::Box { lo, hi, block } => {
                if (0..3).all(|i| lo[i] <= micro[i] && micro[i] < hi[i]) {
                    *block
                } else {
                    AIR
                }
            }
            Self::Grid(values) => values[(micro[1] * 8 + micro[2]) * 8 + micro[0]],
        }
    }
    fn fills_cell(&self) -> bool {
        matches!(self, Self::Box { lo, hi, .. } if *lo == [0; 3] && *hi == [8; 3])
    }
}

struct View<'a> {
    padded: &'a Padded,
    shapes: &'a ShapeSnapshots,
    /// Si es falso, todo se rasteriza (ruta de referencia para las pruebas).
    boxes: bool,
    /// Rejillas de celdas editadas, solo para consulta: nunca se itera.
    grids: RefCell<HashMap<[i32; 3], Rc<[BlockId; 512]>>>,
}
impl View<'_> {
    fn content(&self, original: [i32; 3]) -> Content {
        let mut pos = original;
        let mut slot = 0;
        for (axis, value) in pos.iter_mut().enumerate() {
            if *value < 0 {
                slot = 1 + axis * 2;
                *value += 32;
            } else if *value >= 32 {
                slot = 2 + axis * 2;
                *value -= 32;
            }
        }
        let local = pos.map(|p| p as u8);
        let Some(parts) = self.shapes[slot].as_deref().and_then(|s| s.get(local)) else {
            let b = self.padded.at(original[0], original[1], original[2]);
            if !is_solid(b) {
                return Content::Empty;
            }
            return if self.boxes {
                Content::Box {
                    lo: [0; 3],
                    hi: [8; 3],
                    block: b,
                }
            } else {
                Content::Grid(Rc::new([b; 512]))
            };
        };
        match parts.pieces() {
            [] => Content::Empty,
            [piece] if self.boxes => Content::Box {
                lo: piece.bounds.min().map(|v| usize::from(v / 2)),
                hi: piece.bounds.max().map(|v| usize::from(v / 2)),
                block: piece.block,
            },
            _ => Content::Grid(
                self.grids
                    .borrow_mut()
                    .entry(original)
                    .or_insert_with(|| Rc::new(parts.raster()))
                    .clone(),
            ),
        }
    }
}

/// Conjunto de celdas 32³ en 4 KB, sin asignar memoria dinámica. El orden de bits es
/// `(y * 32 + z) * 32 + x`, el mismo de los recorridos y,z,x.
struct CellSet([u64; SEC * SEC * SEC / 64]);
impl CellSet {
    fn bit([x, y, z]: [usize; 3]) -> usize {
        (y * SEC + z) * SEC + x
    }
    fn insert(&mut self, cell: [usize; 3]) {
        let bit = Self::bit(cell);
        self.0[bit / 64] |= 1 << (bit % 64);
    }
    fn contains(&self, cell: [usize; 3]) -> bool {
        let bit = Self::bit(cell);
        (self.0[bit / 64] >> (bit % 64)) & 1 != 0
    }
    fn is_empty(&self) -> bool {
        self.0.iter().all(|&w| w == 0)
    }
    /// En orden y,z,x ascendente.
    fn iter(&self) -> impl Iterator<Item = [usize; 3]> + '_ {
        self.0.iter().enumerate().flat_map(|(word, &bits)| {
            let mut rest = bits;
            std::iter::from_fn(move || {
                if rest == 0 {
                    return None;
                }
                let bit = word * 64 + rest.trailing_zeros() as usize;
                rest &= rest - 1;
                Some([bit % SEC, bit / (SEC * SEC), bit / SEC % SEC])
            })
        })
    }
}

/// Malla gruesa sin recortar de una sección, validada por el contenido del halo.
/// Repetir ediciones sobre una misma sección no vuelve a ejecutar el greedy completo.
struct CoarseEntry {
    coord: [i32; 3],
    fingerprint: [u64; 2],
    quads: Arc<[Quad]>,
}
const COARSE_CACHE_SLOTS: usize = 16;
static COARSE_CACHE: Mutex<Vec<CoarseEntry>> = Mutex::new(Vec::new());

fn fingerprint(data: &[BlockId]) -> [u64; 2] {
    let mut a = 0x9E37_79B9_7F4A_7C15 ^ data.len() as u64;
    let mut b = 0xC2B2_AE3D_27D4_EB4F_u64;
    let mut mix = |word: u64| {
        a = (a.rotate_left(23) ^ word).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        b = (b ^ word)
            .wrapping_mul(0xFF51_AFD7_ED55_8CCD)
            .rotate_left(31);
    };
    let mut chunks = data.chunks_exact(4);
    for c in &mut chunks {
        mix(u64::from(c[0])
            | u64::from(c[1]) << 16
            | u64::from(c[2]) << 32
            | u64::from(c[3]) << 48);
    }
    for &rest in chunks.remainder() {
        mix(u64::from(rest));
    }
    [a, b]
}

fn coarse_quads(p: &Padded, coord: [i32; 3]) -> Arc<[Quad]> {
    let fingerprint = fingerprint(p.raw_data());
    if let Ok(mut cache) = COARSE_CACHE.lock() {
        if let Some(at) = cache
            .iter()
            .position(|e| e.coord == coord && e.fingerprint == fingerprint)
        {
            let entry = cache.remove(at);
            let quads = entry.quads.clone();
            cache.push(entry);
            return quads;
        }
    }
    let quads: Arc<[Quad]> = foliage::mesh_vegetated(p, coord).into();
    if let Ok(mut cache) = COARSE_CACHE.lock() {
        cache.retain(|e| e.coord != coord);
        if cache.len() >= COARSE_CACHE_SLOTS {
            cache.remove(0);
        }
        cache.push(CoarseEntry {
            coord,
            fingerprint,
            quads: quads.clone(),
        });
    }
    quads
}

/// Ejes (normal, u, v) de las caras de cada dirección, como en `plane_to_xyz`.
fn face_axes(dir: u8) -> (usize, usize, usize) {
    match dir / 2 {
        0 => (0, 2, 1),
        1 => (1, 0, 2),
        _ => (2, 0, 1),
    }
}

/// Une caras finas coplanares contiguas del mismo material, también entre celdas.
/// Primero a lo largo de u y luego de v; la salida queda ordenada y es estable.
fn merge_fine(quads: &mut Vec<FineQuad>) {
    if quads.len() < 2 {
        return;
    }
    for along_v in [false, true] {
        quads.sort_unstable_by_key(|q| {
            let (a, u, v) = face_axes(q.dir);
            let (along, other) = if along_v { (v, u) } else { (u, v) };
            (
                q.dir,
                q.plane[a],
                q.block,
                q.plane[other],
                q.size[usize::from(!along_v)],
                q.plane[along],
            )
        });
        let mut merged: Vec<FineQuad> = Vec::with_capacity(quads.len());
        for q in quads.drain(..) {
            let (a, u, v) = face_axes(q.dir);
            let (along, other) = if along_v { (v, u) } else { (u, v) };
            let (size_along, size_other) = if along_v { (1, 0) } else { (0, 1) };
            if let Some(last) = merged.last_mut() {
                if last.dir == q.dir
                    && last.block == q.block
                    && last.plane[a] == q.plane[a]
                    && last.plane[other] == q.plane[other]
                    && last.size[size_other] == q.size[size_other]
                    && last.plane[along] + last.size[size_along] == q.plane[along]
                {
                    last.size[size_along] += q.size[size_along];
                    continue;
                }
            }
            merged.push(q);
        }
        *quads = merged;
    }
}

/// Añade un rectángulo `[u, v, w, h]` de la capa `n` de una celda, en octavos de sección.
fn push_face(
    out: &mut Vec<FineQuad>,
    cell: [usize; 3],
    dir: u8,
    block: BlockId,
    [u, v, w, h]: [usize; 4],
    n: usize,
) {
    let (cx, cy, cz) = plane_to_xyz(dir, u, v, n);
    let mut plane = [
        (cell[0] * 8 + cx) as u16,
        (cell[1] * 8 + cy) as u16,
        (cell[2] * 8 + cz) as u16,
    ];
    if dir.is_multiple_of(2) {
        plane[dir as usize / 2] += 1;
    }
    out.push(FineQuad {
        plane,
        size: [w as u16, h as u16],
        dir,
        block,
    });
}

/// Caras de una celda formada por una sola caja: una cara por dirección, recortada solo
/// donde el vecino la tapa. Sin rasterizar ni recorrer los 8 planos.
fn box_faces(
    out: &mut Vec<FineQuad>,
    view: &View<'_>,
    cell: [usize; 3],
    (lo, hi, block): ([usize; 3], [usize; 3], BlockId),
) {
    for dir in 0..6u8 {
        let (axis, ua, va) = face_axes(dir);
        let positive = dir.is_multiple_of(2);
        let n = if positive { hi[axis] - 1 } else { lo[axis] };
        let (u0, v0) = (lo[ua], lo[va]);
        let (w, h) = (hi[ua] - u0, hi[va] - v0);
        let on_border = if positive {
            hi[axis] == 8
        } else {
            lo[axis] == 0
        };
        if !on_border {
            push_face(out, cell, dir, block, [u0, v0, w, h], n);
            continue;
        }
        let (dx, dy, dz) = dir_offset(dir);
        let neighbor = view.content([
            cell[0] as i32 + dx,
            cell[1] as i32 + dy,
            cell[2] as i32 + dz,
        ]);
        match neighbor {
            Content::Empty => push_face(out, cell, dir, block, [u0, v0, w, h], n),
            _ if neighbor.fills_cell() => {}
            _ => {
                let layer = if positive { 0 } else { 7 };
                let mut mask = [AIR; 64];
                for v in 0..h {
                    for u in 0..w {
                        let mut micro = [0; 3];
                        micro[axis] = layer;
                        micro[ua] = u0 + u;
                        micro[va] = v0 + v;
                        if neighbor.at(micro) == AIR {
                            mask[v * w + u] = block;
                        }
                    }
                }
                rectangles(&mut mask[..w * h], w, h, |u, v, rw, rh, b| {
                    push_face(out, cell, dir, b, [u0 + u, v0 + v, rw, rh], n);
                });
            }
        }
    }
}

/// Caras de una celda con varias piezas: recorre los 8 planos de cada dirección.
fn grid_faces(out: &mut Vec<FineQuad>, view: &View<'_>, cell: [usize; 3], values: &[BlockId; 512]) {
    for dir in 0..6u8 {
        let (dx, dy, dz) = dir_offset(dir);
        let neighbor = view.content([
            cell[0] as i32 + dx,
            cell[1] as i32 + dy,
            cell[2] as i32 + dz,
        ]);
        for n in 0..8 {
            let mut mask = [AIR; 64];
            for v in 0..8 {
                for u in 0..8 {
                    let (cx, cy, cz) = plane_to_xyz(dir, u, v, n);
                    let block = values[(cy * 8 + cz) * 8 + cx];
                    if block == AIR {
                        continue;
                    }
                    let nb = [cx as i32 + dx, cy as i32 + dy, cz as i32 + dz];
                    let next = if nb.iter().all(|&v| (0..8).contains(&v)) {
                        values[(nb[1] as usize * 8 + nb[2] as usize) * 8 + nb[0] as usize]
                    } else {
                        neighbor.at(nb.map(|v| v.rem_euclid(8) as usize))
                    };
                    if next == AIR {
                        mask[v * 8 + u] = block;
                    }
                }
            }
            rectangles(&mut mask, 8, 8, |u, v, w, h, block| {
                push_face(out, cell, dir, block, [u, v, w, h], n);
            });
        }
    }
}

pub fn mesh_boxels(p: &Padded, coord: [i32; 3], shapes: &ShapeSnapshots) -> BoxelMesh {
    mesh_boxels_with(p, coord, shapes, true)
}

fn mesh_boxels_with(
    p: &Padded,
    coord: [i32; 3],
    shapes: &ShapeSnapshots,
    boxes: bool,
) -> BoxelMesh {
    let legacy = || BoxelMesh {
        coarse: foliage::mesh_vegetated(p, coord),
        fine: Vec::new(),
    };
    if shapes
        .iter()
        .all(|s| s.as_deref().is_none_or(ShapeSection::is_empty))
    {
        return legacy();
    }
    let mut affected = CellSet([0; SEC * SEC * SEC / 64]);
    for (slot, shapes) in shapes.iter().enumerate() {
        let Some(shapes) = shapes else {
            continue;
        };
        let offset = if slot == 0 {
            (0, 0, 0)
        } else {
            let (x, y, z) = dir_offset((slot - 1) as u8 ^ 1);
            (x * 32, y * 32, z * 32)
        };
        let mut mark = |pos: [i32; 3]| {
            if pos.iter().all(|&v| (0..32).contains(&v)) {
                affected.insert(pos.map(|v| v as usize));
            }
        };
        // Slots son -X,+X,...; dir_offset enumera +X,-X,... .
        for (pos, _) in shapes.cells() {
            let pos = [
                i32::from(pos[0]) + offset.0,
                i32::from(pos[1]) + offset.1,
                i32::from(pos[2]) + offset.2,
            ];
            mark(pos);
            for dir in 0..6 {
                let (x, y, z) = dir_offset(dir);
                mark([pos[0] + x, pos[1] + y, pos[2] + z]);
            }
        }
    }
    if affected.is_empty() {
        return legacy();
    }
    let coarse = coarse_quads(p, coord);
    let mut out = BoxelMesh::default();
    let mut mask = Vec::new();
    // Quitar únicamente caras de celdas refinadas. El resto conserva el greedy grueso.
    for q in coarse.iter().copied() {
        if q.dir >= 6 {
            if !affected.contains([q.x as usize, q.y as usize, q.z as usize]) {
                out.coarse.push(q);
            }
            continue;
        }
        let w = q.w as usize;
        let h = q.h as usize;
        if !(0..h).any(|v| (0..w).any(|u| affected.contains(qcell(&q, u, v)))) {
            out.coarse.push(q);
            continue;
        }
        mask.clear();
        mask.resize(w * h, AIR);
        for v in 0..h {
            for u in 0..w {
                if !affected.contains(qcell(&q, u, v)) {
                    mask[v * w + u] = q.block;
                }
            }
        }
        rectangles(&mut mask, w, h, |u, v, w, h, block| {
            let [x, y, z] = qcell(&q, u, v);
            out.coarse.push(Quad {
                x: x as u8,
                y: y as u8,
                z: z as u8,
                w: w as u8,
                h: h as u8,
                dir: q.dir,
                block,
            });
        });
    }
    let view = View {
        padded: p,
        shapes,
        boxes,
        grids: RefCell::default(),
    };
    for cell in affected.iter() {
        match view.content(cell.map(|v| v as i32)) {
            Content::Empty => {}
            Content::Box { lo, hi, block } => {
                box_faces(&mut out.fine, &view, cell, (lo, hi, block))
            }
            Content::Grid(values) => grid_faces(&mut out.fine, &view, cell, &values),
        }
    }
    merge_fine(&mut out.fine);
    out
}

#[cfg(test)]
mod tests;
