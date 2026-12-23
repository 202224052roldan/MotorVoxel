//! Meshing de secciones 32³.
//!
//! Tres implementaciones, a propósito, para poder medirlas y demostrar que son equivalentes:
//! * [`mesh_naive`]    — una cara por vóxel. Referencia de corrección (lenta, muchos quads).
//! * [`mesh_greedy`]   — greedy 2D por plano y dirección: fusiona caras coplanares del mismo material.
//! * [`mesh_binary`]   — igual que greedy, pero la visibilidad de caras se calcula con máscaras de
//!   bits (una operación por 32 vóxeles) en lugar de celda a celda.
//!
//! Invariante que verifican los tests: las tres producen **la misma superficie total** (suma de
//! áreas de quad = número de caras visibles). Si no, hay un bug de fusión.
#![forbid(unsafe_code)]

use vx_core::mesh_input::{Padded, PAD};
use vx_core::{is_opaque, BlockId, AIR, SEC, WATER};

pub mod ao;
pub mod boxels;
pub mod foliage;
pub mod horizon;
pub mod lit;
pub mod lod;
pub mod water;

/// Direcciones de cara. El orden importa: 0..3 son +X,-X,+Y y 3..6 son -Y,+Z,-Z.
pub const DIR_POS_X: u8 = 0;
pub const DIR_NEG_X: u8 = 1;
pub const DIR_POS_Y: u8 = 2;
pub const DIR_NEG_Y: u8 = 3;
pub const DIR_POS_Z: u8 = 4;
pub const DIR_NEG_Z: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quad {
    /// Origen dentro de la sección (0..32).
    pub x: u8,
    pub y: u8,
    pub z: u8,
    /// Extensión en el plano de la cara (1..32). Cada quad es un rectángulo.
    pub w: u8,
    pub h: u8,
    pub dir: u8,
    pub block: BlockId,
}

impl Quad {
    /// Superficie en unidades de cara (1 celda = 1).
    #[inline]
    pub fn area(&self) -> u32 {
        self.w as u32 * self.h as u32
    }

    /// Bytes que ocuparía en el buffer de vértices con el formato comprimido de 8 B/vértice
    /// y 6 índices de 16 bits por quad (4 vértices + 6 índices).
    #[inline]
    pub fn vertex_bytes(&self) -> usize {
        4 * 8 + 6 * 2
    }
}

/// Desplazamiento del vecino en cada dirección.
#[inline(always)]
fn dir_offset(dir: u8) -> (i32, i32, i32) {
    match dir {
        DIR_POS_X => (1, 0, 0),
        DIR_NEG_X => (-1, 0, 0),
        DIR_POS_Y => (0, 1, 0),
        DIR_NEG_Y => (0, -1, 0),
        DIR_POS_Z => (0, 0, 1),
        _ => (0, 0, -1),
    }
}

/// Mapea (u, v, n) del plano de la cara a coordenadas (x, y, z) de la sección.
/// `u` es el eje horizontal del plano, `v` el vertical y `n` el eje normal.
#[inline(always)]
fn plane_to_xyz(dir: u8, u: usize, v: usize, n: usize) -> (usize, usize, usize) {
    match dir {
        // caras X: plano (z, y) -> u=z, v=y, n=x
        DIR_POS_X | DIR_NEG_X => (n, v, u),
        // caras Y: plano (x, z) -> u=x, v=z, n=y
        DIR_POS_Y | DIR_NEG_Y => (u, n, v),
        // caras Z: plano (x, y) -> u=x, v=y, n=z
        _ => (u, v, n),
    }
}

/// Una cara es visible si la celda es opaca y el vecino en esa dirección no lo es.
#[inline(always)]
fn face_visible(p: &Padded, dir: u8, u: usize, v: usize, n: usize) -> Option<BlockId> {
    let (x, y, z) = plane_to_xyz(dir, u, v, n);
    let b = p.at(x as i32, y as i32, z as i32);
    if !is_opaque(b) {
        return None;
    }
    let (dx, dy, dz) = dir_offset(dir);
    let nb = p.at(x as i32 + dx, y as i32 + dy, z as i32 + dz);
    if is_opaque(nb) {
        None
    } else {
        Some(b)
    }
}

// ---------------------------------------------------------------- naive

/// Una cara por vóxel visible. Referencia de corrección.
pub fn mesh_naive(p: &Padded) -> Vec<Quad> {
    let mut out = Vec::new();
    for dir in 0..6u8 {
        for n in 0..SEC {
            for v in 0..SEC {
                for u in 0..SEC {
                    if let Some(block) = face_visible(p, dir, u, v, n) {
                        let (x, y, z) = plane_to_xyz(dir, u, v, n);
                        out.push(Quad {
                            x: x as u8,
                            y: y as u8,
                            z: z as u8,
                            w: 1,
                            h: 1,
                            dir,
                            block,
                        });
                    }
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------- greedy

/// Celdas de un plano de sección (32×32).
const PLANE: usize = SEC * SEC;
/// Distancia entre dos filas consecutivas del buffer con halo (PAD * PAD).
const PAD2: usize = PAD * PAD;

/// Celda de máscara: id del bloque si la cara es visible, 0 si no.
///
/// Es la misma condición que face_visible, pero escrita como una selección sin
/// Option ni salto: así el bucle que rellena una fila entera se vectoriza.
#[inline(always)]
fn face_cell(cur: BlockId, nb: BlockId) -> BlockId {
    let opaco = cur != AIR && cur != WATER;
    let libre = nb == AIR || nb == WATER;
    if opaco && libre {
        cur
    } else {
        AIR
    }
}

/// Desplazamientos en el buffer con halo para recorrer el plano n de dir:
/// (primera celda, celda vecina en la normal, paso de fila v, paso de columna u).
///
/// El plano se recorre con dos pasos constantes, así que el bucle interior no necesita
/// plane_to_xyz (que se calculaba dos veces por celda: una en face_visible y otra al
/// emitir el quad).
#[inline(always)]
fn plane_walk(dir: u8, n: usize) -> (usize, usize, usize, usize) {
    match dir {
        // caras X: plano (u = z, v = y); la columna z avanza de 34 en 34
        DIR_POS_X => {
            let b = PAD2 + PAD + 1 + n;
            (b, b + 1, PAD2, PAD)
        }
        DIR_NEG_X => {
            let b = PAD2 + PAD + 1 + n;
            (b, b - 1, PAD2, PAD)
        }
        // caras Y: plano (u = x, v = z), con u contiguo
        DIR_POS_Y => {
            let b = (n + 1) * PAD2 + PAD + 1;
            (b, b + PAD2, PAD, 1)
        }
        DIR_NEG_Y => {
            let b = (n + 1) * PAD2 + PAD + 1;
            (b, b - PAD2, PAD, 1)
        }
        // caras Z: plano (u = x, v = y), con u contiguo
        DIR_POS_Z => {
            let b = PAD2 + (n + 1) * PAD + 1;
            (b, b + PAD, PAD2, 1)
        }
        _ => {
            let b = PAD2 + (n + 1) * PAD + 1;
            (b, b - PAD, PAD2, 1)
        }
    }
}

/// Rellena la máscara de un plano cuyo eje u es **contiguo** en memoria (caras Y y Z,
/// donde u = x): cada fila es un par de cortes de 32 bloques, sin índices calculados
/// celda a celda. Devuelve un bit por fila v: 1 si esa fila tiene alguna cara, para
/// saltarse las filas vacías al fusionar.
#[inline(always)]
fn fill_plane_contig(
    data: &[BlockId],
    cur0: usize,
    nb0: usize,
    row_step: usize,
    mask: &mut [BlockId; PLANE],
) -> u32 {
    let mut rows = 0u32;
    for v in 0..SEC {
        let c = cur0 + v * row_step;
        let n = nb0 + v * row_step;
        let cur = &data[c..c + SEC];
        let nb = &data[n..n + SEC];
        let mrow = &mut mask[v * SEC..v * SEC + SEC];
        let mut acc = 0u32;
        for ((o, &cb), &nbb) in mrow.iter_mut().zip(cur).zip(nb) {
            let x = face_cell(cb, nbb);
            *o = x;
            acc |= x as u32;
        }
        rows |= ((acc != 0) as u32) << v;
    }
    rows
}

/// Igual que fill_plane_contig, pero con el eje u recorriendo el buffer con paso
/// col_step (caras X, donde u = z: la columna z siguiente está 34 bloques más allá).
#[inline(always)]
fn fill_plane_strided(
    data: &[BlockId],
    cur0: usize,
    nb0: usize,
    row_step: usize,
    col_step: usize,
    mask: &mut [BlockId; PLANE],
) -> u32 {
    let mut rows = 0u32;
    for v in 0..SEC {
        let c = cur0 + v * row_step;
        let n = nb0 + v * row_step;
        let mrow = &mut mask[v * SEC..v * SEC + SEC];
        let mut acc = 0u32;
        for (u, o) in mrow.iter_mut().enumerate() {
            let x = face_cell(data[c + u * col_step], data[n + u * col_step]);
            *o = x;
            acc |= x as u32;
        }
        rows |= ((acc != 0) as u32) << v;
    }
    rows
}

/// Fusión greedy de una máscara de 32×32 de materiales (0 = sin cara) en rectángulos.
///
/// La máscara se **consume en el sitio** (las celdas usadas pasan a 0), así que
/// desaparecen el array consumed de 1024 bools que se inicializaba por plano y las dos
/// comprobaciones extra por celda: una celda consumida es una celda con 0, que ya no
/// puede coincidir con el material b (b != 0). rows trae un bit por fila con caras, de
/// modo que las filas vacías no se recorren.
fn merge_mask(mask: &mut [BlockId; PLANE], mut rows: u32, dir: u8, n: usize, out: &mut Vec<Quad>) {
    while rows != 0 {
        let v = rows.trailing_zeros() as usize;
        rows &= rows - 1;
        let base = v * SEC;
        let mut u = 0;
        while u < SEC {
            let b = mask[base + u];
            if b == 0 {
                u += 1;
                continue;
            }
            // extender en u: ancho del rectángulo
            let mut w = 1usize;
            while u + w < SEC && mask[base + u + w] == b {
                w += 1;
            }
            // la fila de arriba del rectángulo queda consumida
            mask[base + u..base + u + w].fill(0);
            // extender en v mientras la fila completa coincida
            let mut h = 1usize;
            'grow: while v + h < SEC {
                let r = (v + h) * SEC + u;
                for k in 0..w {
                    if mask[r + k] != b {
                        break 'grow;
                    }
                }
                mask[r..r + w].fill(0);
                h += 1;
            }
            let (x, y, z) = plane_to_xyz(dir, u, v, n);
            out.push(Quad {
                x: x as u8,
                y: y as u8,
                z: z as u8,
                w: w as u8,
                h: h as u8,
                dir,
                block: b,
            });
            u += w;
        }
    }
}

/// Greedy meshing clásico: por dirección y por plano, construye la máscara de caras
/// visibles y la fusiona en rectángulos.
///
/// El coste por plano es un recorrido de 1024 celdas con lecturas contiguas (o con paso
/// constante) más la fusión; la dirección se resuelve una sola vez por plano en
/// plane_walk, no por celda.
pub fn mesh_greedy(p: &Padded) -> Vec<Quad> {
    let data = p.raw_data();
    let mut out: Vec<Quad> = Vec::with_capacity(1024);
    let mut mask = [AIR; PLANE];

    for dir in 0..6u8 {
        for n in 0..SEC {
            let (cur0, nb0, row_step, col_step) = plane_walk(dir, n);
            let rows = if col_step == 1 {
                fill_plane_contig(data, cur0, nb0, row_step, &mut mask)
            } else {
                fill_plane_strided(data, cur0, nb0, row_step, col_step, &mut mask)
            };
            if rows == 0 {
                continue; // plano sin caras: ni fusión ni recorrido
            }
            merge_mask(&mut mask, rows, dir, n, &mut out);
        }
    }
    out
}

// ---------------------------------------------------------------- binary greedy

/// Solidez del cubo en tres arrays de 1024 palabras de 32 bits.
///
/// `wx[y * 32 + z]` lleva en el bit `x` la solidez de (x, y, z); `wy` y `wz` hacen lo
/// mismo a lo largo de Y y de Z. Con este convenio la fila `u` de cualquier plano es un
/// corte de 32 palabras contiguas y **la celda y su vecino en la normal caen en la misma
/// palabra**, así que la visibilidad de una cara es una comparación de dos bits.
fn solid_words(data: &[BlockId]) -> ([u32; PLANE], [u32; PLANE], [u32; PLANE]) {
    let mut wx = [0u32; PLANE];
    let mut wy = [0u32; PLANE];
    let mut wz = [0u32; PLANE];
    // Una sola pasada por las 1024 filas contiguas (y, z). Antes se daban tres pasadas
    // completas al cubo, con dos `p.at()` y una multiplicación por celda y eje.
    for y in 0..SEC {
        let by = 1u32 << y;
        for z in 0..SEC {
            let base = (y + 1) * PAD2 + (z + 1) * PAD + 1;
            let fila = &data[base..base + SEC];
            let bz = 1u32 << z;
            let wyf = &mut wy[z * SEC..z * SEC + SEC];
            let wzf = &mut wz[y * SEC..y * SEC + SEC];
            let mut w = 0u32;
            for x in 0..SEC {
                // 0 o todos los bits: así los tres OR son incondicionales y sin ramas.
                let s = (is_opaque(fila[x]) as u32).wrapping_neg();
                w |= (1u32 << x) & s;
                wzf[x] |= bz & s;
                wyf[x] |= by & s;
            }
            wx[y * SEC + z] = w;
        }
    }
    (wx, wy, wz)
}

/// Rellena la máscara de un plano interior a partir de las palabras de solidez: hay cara
/// visible donde el bit de la celda está puesto y el del vecino en la normal no.
/// Solo se lee el bloque (y solo se escribe la máscara) en las celdas visibles.
#[inline]
#[expect(
    clippy::too_many_arguments,
    reason = "Offsets, strides y bits describen el plano; se conserva la firma de esta ruta caliente."
)]
fn fill_plane_bits(
    data: &[BlockId],
    cur0: usize,
    row_step: usize,
    col_step: usize,
    words: &[u32; PLANE],
    bit: u32,
    nbit: u32,
    mask: &mut [BlockId; PLANE],
) -> u32 {
    let mut rows = 0u32;
    for v in 0..SEC {
        let wrow = &words[v * SEC..v * SEC + SEC];
        let mrow = &mut mask[v * SEC..v * SEC + SEC];
        let idb = cur0 + v * row_step;
        let mut acc = 0u32;
        if col_step == 1 {
            let ids = &data[idb..idb + SEC];
            for ((o, &w), &b) in mrow.iter_mut().zip(wrow).zip(ids) {
                if w & bit != 0 && w & nbit == 0 {
                    *o = b;
                    acc |= b as u32;
                }
            }
        } else {
            for (u, (o, &w)) in mrow.iter_mut().zip(wrow).enumerate() {
                if w & bit != 0 && w & nbit == 0 {
                    let b = data[idb + u * col_step];
                    *o = b;
                    acc |= b as u32;
                }
            }
        }
        rows |= ((acc != 0) as u32) << v;
    }
    rows
}

/// Igual que greedy, pero la visibilidad se resuelve con palabras de bits: el cubo se
/// descompone una vez en `solid_words` y cada plano se recorre comparando dos bits de la
/// misma palabra, sin cargar el bloque vecino.
///
/// Los 6 planos del borde (donde el vecino cae en el halo de la sección vecina) se
/// resuelven con el camino de greedy, que ya lee fuera del cubo.
pub fn mesh_binary(p: &Padded) -> Vec<Quad> {
    let data = p.raw_data();
    let mut out: Vec<Quad> = Vec::with_capacity(1024);
    let mut mask = [AIR; PLANE];
    let (wx, wy, wz) = solid_words(data);

    for dir in 0..6u8 {
        let words: &[u32; PLANE] = match dir {
            DIR_POS_X | DIR_NEG_X => &wx,
            DIR_POS_Y | DIR_NEG_Y => &wy,
            _ => &wz,
        };
        let positive = matches!(dir, DIR_POS_X | DIR_POS_Y | DIR_POS_Z);
        let borde = if positive { SEC - 1 } else { 0 };

        for n in 0..SEC {
            let (cur0, nb0, row_step, col_step) = plane_walk(dir, n);
            if n == borde {
                let rows = if col_step == 1 {
                    fill_plane_contig(data, cur0, nb0, row_step, &mut mask)
                } else {
                    fill_plane_strided(data, cur0, nb0, row_step, col_step, &mut mask)
                };
                if rows != 0 {
                    merge_mask(&mut mask, rows, dir, n, &mut out);
                }
                continue;
            }
            mask.fill(AIR);
            let bit = 1u32 << n;
            let nbit = if positive {
                1u32 << (n + 1)
            } else {
                1u32 << (n - 1)
            };
            let rows = fill_plane_bits(data, cur0, row_step, col_step, words, bit, nbit, &mut mask);
            if rows != 0 {
                merge_mask(&mut mask, rows, dir, n, &mut out);
            }
        }
    }
    out
}

/// Suma de áreas: invariante de corrección entre implementaciones.
pub fn total_area(quads: &[Quad]) -> u64 {
    quads.iter().map(|q| q.area() as u64).sum()
}

/// Bytes estimados de geometría con el formato comprimido.
pub fn geometry_bytes(quads: &[Quad]) -> usize {
    quads.iter().map(|q| q.vertex_bytes()).sum()
}

// ---------------------------------------------------------------- buffers para GPU

/// Vértices e índices listos para subir a la GPU, en la representación ingenua
/// (tuplas), para que este crate no dependa de `vx-render`.
#[derive(Default, Debug)]
pub struct MeshBuffers {
    /// (posición **local** a la sección 0..=32, normal, id de bloque)
    pub verts: Vec<([u16; 3], u8, u16)>,
    pub indices: Vec<u32>,
}

impl MeshBuffers {
    pub fn quad_count(&self) -> usize {
        self.indices.len() / 6
    }
    pub fn tris(&self) -> u32 {
        (self.indices.len() / 3) as u32
    }
}

/// Expande un quad en 4 vértices + 6 índices en coordenadas **locales a la sección** (0..=32).
///
/// Las posiciones son locales a propósito: el origen de la sección viaja en un uniform por
/// dibujo. Con coordenadas absolutas en u16, cualquier sección con x/y/z negativa (o el mundo
/// más allá de 65 535) se dibujaría a 65 536 bloques de distancia y desaparecería.
#[inline]
fn quad_corners(q: &Quad) -> ([[u16; 3]; 4], i32) {
    let (x, y, z) = (q.x as i32, q.y as i32, q.z as i32);
    let (w, h) = (q.w as i32, q.h as i32);
    let p = |a: i32, b: i32, c: i32| -> [u16; 3] { [a as u16, b as u16, c as u16] };
    match q.dir {
        DIR_POS_X => (
            [
                p(x + 1, y, z),
                p(x + 1, y, z + w),
                p(x + 1, y + h, z + w),
                p(x + 1, y + h, z),
            ],
            2,
        ),
        DIR_NEG_X => (
            [
                p(x, y, z),
                p(x, y + h, z),
                p(x, y + h, z + w),
                p(x, y, z + w),
            ],
            2,
        ),
        DIR_POS_Y => (
            [
                p(x, y + 1, z),
                p(x, y + 1, z + h),
                p(x + w, y + 1, z + h),
                p(x + w, y + 1, z),
            ],
            2,
        ),
        DIR_NEG_Y => (
            [
                p(x, y, z),
                p(x + w, y, z),
                p(x + w, y, z + h),
                p(x, y, z + h),
            ],
            2,
        ),
        DIR_POS_Z => (
            [
                p(x, y, z + 1),
                p(x + w, y, z + 1),
                p(x + w, y + h, z + 1),
                p(x, y + h, z + 1),
            ],
            2,
        ),
        _ => (
            [
                p(x, y, z),
                p(x, y + h, z),
                p(x + w, y + h, z),
                p(x + w, y, z),
            ],
            2,
        ),
    }
}

/// Añade los quads de una sección a los buffers (coordenadas locales a la sección).
pub fn build_buffers(quads: &[Quad], out: &mut MeshBuffers) {
    for q in quads {
        let (c, _) = quad_corners(q);
        let base = out.verts.len() as u32;
        for corner in c {
            out.verts.push((corner, q.dir, q.block));
        }
        out.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// Buffers de F4-P5: el tercer componente es una **capa**, nunca un BlockId.
/// Se distingue del formato anterior para evitar subir ids como índices del atlas.
#[derive(Default, Debug)]
pub struct TexturedMeshBuffers {
    /// (posición local a la sección, normal, capa de textura).
    pub verts: Vec<([u16; 3], u8, u16)>,
    pub indices: Vec<u32>,
}

/// Un quad no pertenece al catálogo o tiene una dirección inválida.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureLayerError {
    pub quad: usize,
    pub block: BlockId,
    pub dir: u8,
}

impl std::fmt::Display for TextureLayerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "quad {}: bloque {} / dirección {} sin capa de textura",
            self.quad, self.block, self.dir
        )
    }
}

impl std::error::Error for TextureLayerError {}

/// Expande los quads y hornea la capa por cara una sola vez en CPU.
///
/// Conserva posiciones, normales, winding y orden de `build_buffers`, cuya API
/// anterior sigue devolviendo BlockId para los consumidores y contratos existentes.
/// No devuelve buffers parciales si algún material o dirección es inválido.
pub fn build_buffers_textured(
    quads: &[Quad],
    tilemap: &vx_core::tex::TileMap,
) -> Result<TexturedMeshBuffers, TextureLayerError> {
    let mut out = TexturedMeshBuffers {
        verts: Vec::with_capacity(quads.len() * 4),
        indices: Vec::with_capacity(quads.len() * 6),
    };
    for (quad, q) in quads.iter().enumerate() {
        let layer = tilemap.try_layer(q.block, q.dir).ok_or(TextureLayerError {
            quad,
            block: q.block,
            dir: q.dir,
        })?;
        let (corners, _) = quad_corners(q);
        let base = out.verts.len() as u32;
        for corner in corners {
            out.verts.push((corner, q.dir, layer));
        }
        out.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Ok(out)
}

#[cfg(test)]
mod textured_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use vx_core::gen::{generate_section, WorldKind};
    use vx_core::{Section, STONE};

    fn padded_of(kind: WorldKind, sx: i32, sy: i32, sz: i32) -> Padded {
        let s = generate_section(kind, sx, sy, sz, 1234);
        Padded::isolated(&s)
    }

    #[test]
    fn empty_section_has_no_faces() {
        let s = Section::uniform(0);
        let p = Padded::isolated(&s);
        assert_eq!(mesh_naive(&p).len(), 0);
        assert_eq!(mesh_greedy(&p).len(), 0);
        assert_eq!(mesh_binary(&p).len(), 0);
    }

    #[test]
    fn full_section_has_6_faces_from_inside() {
        // Una sección llena rodeada de aire: solo las 6 caras exteriores... pero el halo es aire,
        // así que cada una de las 6 caras de la sección es visible (6 quads de 32x32).
        let s = Section::uniform(STONE);
        let p = Padded::isolated(&s);
        let q = mesh_greedy(&p);
        assert_eq!(q.len(), 6, "esperaba 6 quads, hay {}", q.len());
        assert_eq!(total_area(&q), 6 * 32 * 32);
    }

    #[test]
    fn same_total_area_in_all_meshers() {
        for kind in [WorldKind::Plain, WorldKind::Caves, WorldKind::City] {
            for sy in [1, 2] {
                let p = padded_of(kind, 0, sy, 0);
                let a = total_area(&mesh_naive(&p));
                let b = total_area(&mesh_greedy(&p));
                let c = total_area(&mesh_binary(&p));
                assert_eq!(a, b, "{kind:?} sy={sy}: naive={a} greedy={b}");
                assert_eq!(a, c, "{kind:?} sy={sy}: naive={a} binary={c}");
            }
        }
    }

    #[test]
    fn greedy_never_has_more_quads_than_naive() {
        for kind in [WorldKind::Plain, WorldKind::Caves, WorldKind::City] {
            let p = padded_of(kind, 0, 2, 0);
            let n = mesh_naive(&p).len();
            let g = mesh_greedy(&p).len();
            assert!(g <= n, "{kind:?}: greedy {g} > naive {n}");
        }
    }
}
