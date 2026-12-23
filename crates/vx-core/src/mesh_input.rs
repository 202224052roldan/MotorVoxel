//! Vista "con halo" de una sección para el mesher.
//!
//! El mesher necesita el borde de las 6 secciones vecinas para decidir si una cara
//! está oculta. En vez de pasar 7 secciones y resolver los bordes con condiciones en
//! el bucle caliente, se construye una copia de 34³ (39 KB) con el halo: el bucle
//! interior queda lineal y sin ramas.
//!
//! **Vista de materiales (F13-P5).** El halo guarda el id **con el estado enmascarado**:
//! el mesher decide opacidad, fusión greedy y capa de textura por material, así que todo lo
//! que necesita es 'material_id(b)'. Enmascarar en la descompresión cuesta un AND por
//! entrada de paleta y por celda de halo (no hay ninguna pasada extra), y hace que el
//! mesher siga sin saber que existe el estado: un mismo material con dos estados produce
//! las mismas caras que hoy. El estado completo sigue en la 'Section'.

use crate::{material_id, BlockId, Section, AIR, LUT_ENTRIES, SEC};

pub const PAD: usize = SEC + 2;
pub const PAD_VOLUME: usize = PAD * PAD * PAD;

/// Sección central + vecinos para construir el halo.
#[derive(Default)]
pub struct Neighbors<'a> {
    pub neg_x: Option<&'a Section>,
    pub pos_x: Option<&'a Section>,
    pub neg_y: Option<&'a Section>,
    pub pos_y: Option<&'a Section>,
    pub neg_z: Option<&'a Section>,
    pub pos_z: Option<&'a Section>,
}

/// Datos con halo: indexar con coordenadas -1..=32 gracias al desplazamiento +1.
pub struct Padded {
    data: Vec<BlockId>,
}

/// Tabla de 256 entradas «índice de paleta -> id de material». Son 512 B: cabe en L1 y
/// convierte la descompresión en una carga, sin comprobación de límites ni Option.
///
/// Las entradas ya llevan el estado enmascarado: el halo es una vista de materiales.
fn palette_lut(palette: &[BlockId]) -> [BlockId; LUT_ENTRIES] {
    let mut lut = [AIR; LUT_ENTRIES];
    for (i, &b) in palette.iter().enumerate().take(LUT_ENTRIES) {
        lut[i] = material_id(b);
    }
    lut
}

/// Tabla directa de la sección, o 'None' si su paleta tiene más de [LUT_ENTRIES] ids.
///
/// Con estado 0 una sección no pasa de 256 ids distintos (solo hay 256 materiales), así
/// que la tabla siempre existe en el mundo actual; el camino sin tabla es la red de
/// seguridad para secciones con muchos estados (F13-P5 §7.3) y es correcto, solo más lento.
fn lut_for(s: &Section) -> Option<[BlockId; LUT_ENTRIES]> {
    if s.palette_fits_lut() {
        Some(palette_lut(s.palette()))
    } else {
        None
    }
}

impl Section {
    /// Descodifica [`SEC`] bloques consecutivos (una fila `z` completa, `start` múltiplo
    /// de `SEC`) en `dst`, usando la tabla `lut` para resolver la paleta.
    ///
    /// El desplazamiento de bits es constante por elemento salvo en los anchos que no
    /// dividen a 64 (que este crate nunca genera): ahí se cae al camino general.
    pub(crate) fn decode_row_lut(
        &self,
        start: usize,
        dst: &mut [BlockId],
        lut: &[BlockId; LUT_ENTRIES],
    ) {
        let w = self.indices.width as usize;
        if w == 0 {
            dst.fill(lut[0]);
            return;
        }
        let words = &self.indices.words[..];
        let bit0 = start * w;
        if w == 1 {
            // 32 elementos son 32 bits: caben en una sola palabra (offset 0 o 32).
            let word = words[bit0 >> 6];
            let sh = (bit0 & 63) as u32;
            for (i, o) in dst.iter_mut().enumerate() {
                *o = lut[((word >> (sh + i as u32)) & 1) as usize];
            }
        } else if 64 % w == 0 && w <= 8 {
            // La fila empieza alineada a palabra y ocupa 32*w bits enteros: se lee
            // palabra a palabra, 64/w elementos por palabra, sin rama de cruce.
            let epw = 64 / w;
            let m = (1u64 << w) - 1;
            for (wi, trozo) in (bit0 >> 6..).zip(dst.chunks_mut(epw)) {
                let word = words[wi];
                for (k, o) in trozo.iter_mut().enumerate() {
                    *o = lut[((word >> (k * w)) & m) as usize];
                }
            }
        } else {
            // Camino general: anchos raros o paletas de más de 256 entradas.
            for (i, o) in dst.iter_mut().enumerate() {
                *o = material_id(self.get_linear(start + i));
            }
        }
    }

    /// Descodifica una fila al halo con la tabla directa **si la paleta cabe** y, si no,
    /// celda a celda (paletas de más de [LUT_ENTRIES] ids). Siempre enmascara el estado.
    pub(crate) fn decode_row_material(
        &self,
        start: usize,
        dst: &mut [BlockId],
        lut: Option<&[BlockId; LUT_ENTRIES]>,
    ) {
        match lut {
            Some(lut) => self.decode_row_lut(start, dst, lut),
            None => {
                for (i, o) in dst.iter_mut().enumerate() {
                    *o = material_id(self.get_linear(start + i));
                }
            }
        }
    }

    /// Descomprime la sección entera directamente al buffer con halo.
    ///
    /// Sustituye los 32768 `get()` del constructor de [`Padded`] (cada uno con su
    /// índice, su multiplicación y su comprobación de límites) por 1024 filas de 32
    /// bloques contiguos, que es justo el corte con el que se escribe el halo.
    pub(crate) fn decode_into_padded(&self, dst: &mut [BlockId]) {
        let lut = lut_for(self);
        for y in 0..SEC {
            for z in 0..SEC {
                let base = ((y + 1) * PAD + (z + 1)) * PAD + 1;
                let fila = &mut dst[base..base + SEC];
                self.decode_row_material((y << 10) | (z << 5), fila, lut.as_ref());
            }
        }
    }
}

impl Padded {
    pub fn new(center: &Section, n: &Neighbors<'_>) -> Self {
        let mut data = vec![AIR; PAD_VOLUME];
        // Centro: descompresión por filas contiguas (32768 bloques sin get() sueltos).
        center.decode_into_padded(&mut data);
        // Caras X: una columna del vecino. La columna no es contigua en su layout, así
        // que se lee celda a celda: son 1024 por cara, no 32768.
        if let Some(s) = n.neg_x {
            for y in 0..SEC {
                for z in 0..SEC {
                    data[Self::raw(0, y + 1, z + 1)] = material_id(s.get(SEC - 1, y, z));
                }
            }
        }
        if let Some(s) = n.pos_x {
            for y in 0..SEC {
                for z in 0..SEC {
                    data[Self::raw(SEC + 1, y + 1, z + 1)] = material_id(s.get(0, y, z));
                }
            }
        }
        // Caras Y: la fila (x) del vecino sí es contigua en su layout lineal, y en el
        // halo también: se descomprimen 32 bloques de golpe hacia su destino.
        if let Some(s) = n.neg_y {
            let lut = lut_for(s);
            for z in 0..SEC {
                let fila = &mut data[Self::raw(1, 0, z + 1)..][..SEC];
                s.decode_row_material(((SEC - 1) << 10) | (z << 5), fila, lut.as_ref());
            }
        }
        if let Some(s) = n.pos_y {
            let lut = lut_for(s);
            for z in 0..SEC {
                let fila = &mut data[Self::raw(1, SEC + 1, z + 1)..][..SEC];
                s.decode_row_material(z << 5, fila, lut.as_ref());
            }
        }
        // Caras Z: por cada y, la fila (x) con z = 0 o 31 es contigua en el vecino.
        if let Some(s) = n.neg_z {
            let lut = lut_for(s);
            for y in 0..SEC {
                let fila = &mut data[Self::raw(1, y + 1, 0)..][..SEC];
                s.decode_row_material((y << 10) | ((SEC - 1) << 5), fila, lut.as_ref());
            }
        }
        if let Some(s) = n.pos_z {
            let lut = lut_for(s);
            for y in 0..SEC {
                let fila = &mut data[Self::raw(1, y + 1, SEC + 1)..][..SEC];
                s.decode_row_material(y << 10, fila, lut.as_ref());
            }
        }
        Self { data }
    }

    /// Sección aislada (sin vecinos): útil para benchmarks y tests.
    pub fn isolated(center: &Section) -> Self {
        Self::new(center, &Neighbors::default())
    }

    /// 34 no es potencia de dos, así que se indexa con multiplicación (el compilador lo
    /// convierte en `imul` + `lea`, más barato que desperdiciar memoria con un cubo de 64³).
    #[inline(always)]
    fn raw(x: usize, y: usize, z: usize) -> usize {
        debug_assert!(x < PAD && y < PAD && z < PAD);
        (y * PAD + z) * PAD + x
    }

    /// Índice lineal del buffer crudo para coordenadas **con el halo ya sumado**
    /// (0..=33): (y * PAD + z) * PAD + x.
    #[inline(always)]
    pub fn raw_index(x: usize, y: usize, z: usize) -> usize {
        debug_assert!(x < PAD && y < PAD && z < PAD);
        (y * PAD + z) * PAD + x
    }

    /// Buffer crudo con halo, con x como eje contiguo (ver Padded::raw_index).
    ///
    /// Existe para que los meshers recorran el cubo por **cortes contiguos de 32 bloques**
    /// en vez de celda a celda con at(): cada at() paga dos multiplicaciones y su
    /// comprobación de límites, y además impide vectorizar el bucle interior. El mesher
    /// lo usa para construir de golpe la máscara de caras visibles de un plano entero.
    #[inline(always)]
    pub fn raw_data(&self) -> &[BlockId] {
        &self.data
    }

    /// Copia el halo sustituyendo un material por aire. Permite separar plantas
    /// del mallado sólido sin cambiar la opacidad ni las APIs de los contratos.
    ///
    /// Compara por **material**: cualquier estado del material indicado se sustituye.
    pub fn without_block(&self, block: BlockId) -> Self {
        let target = material_id(block);
        Self {
            data: self
                .data
                .iter()
                .map(|&b| if material_id(b) == target { AIR } else { b })
                .collect(),
        }
    }

    /// Lectura con coordenadas -1..=32.
    #[inline(always)]
    pub fn at(&self, x: i32, y: i32, z: i32) -> BlockId {
        let (x, y, z) = ((x + 1) as usize, (y + 1) as usize, (z + 1) as usize);
        self.data[Self::raw(x, y, z)]
    }

    pub fn bytes(&self) -> usize {
        self.data.len() * std::mem::size_of::<BlockId>()
    }
}

#[cfg(test)]
mod micro {
    //! Micro-banco manual (ignorado por defecto). No forma parte de la suite:
    //!   cargo test -p vx-core --release -- --ignored --nocapture
    //! Sirve para atribuir el coste de entrada del mesher (descompresión + halo) que
    //! un banco de mallado puro no mide (construye los `Padded` fuera del cronómetro).
    use super::*;
    use crate::gen::{generate_section, WorldKind};
    use crate::{bits_for, PackedIndices, SEC_MASK, SEC_VOLUME};
    use std::hint::black_box;
    use std::time::Instant;

    /// Lote fijo de 192 planos de sección (semilla y reparto reproducibles).
    fn coords_bench() -> Vec<(i32, i32, i32)> {
        (0..192)
            .map(|i| {
                let sx = i % 20;
                let sz = (i / 20) % 20;
                let sy = 1 + i % 3;
                (sx, sy, sz)
            })
            .collect()
    }

    /// El halo tiene que ser exactamente la sección central + los bordes de los
    /// vecinos: si la descompresión por filas se equivoca, el mesher produce caras
    /// distintas (lo caza el contrato de vx-mesh, pero aquí se ve el dato crudo).
    #[test]
    fn padded_coincide_con_la_seccion_y_el_halo() {
        for kind in [WorldKind::Plain, WorldKind::Caves, WorldKind::City] {
            for (sx, sy, sz) in [(0, 1, 0), (3, 2, 4), (7, 3, 9)] {
                let sec = generate_section(kind, sx, sy, sz, 20261027);
                let px = generate_section(kind, sx + 1, sy, sz, 20261027);
                let nx = generate_section(kind, sx - 1, sy, sz, 20261027);
                let py = generate_section(kind, sx, sy + 1, sz, 20261027);
                let ny = generate_section(kind, sx, sy - 1, sz, 20261027);
                let pz = generate_section(kind, sx, sy, sz + 1, 20261027);
                let nz = generate_section(kind, sx, sy, sz - 1, 20261027);
                let p = Padded::new(
                    &sec,
                    &Neighbors {
                        neg_x: Some(&nx),
                        pos_x: Some(&px),
                        neg_y: Some(&ny),
                        pos_y: Some(&py),
                        neg_z: Some(&nz),
                        pos_z: Some(&pz),
                    },
                );
                for y in 0..SEC {
                    for z in 0..SEC {
                        for x in 0..SEC {
                            let (xi, yi, zi) = (x as i32, y as i32, z as i32);
                            assert_eq!(
                                p.at(xi, yi, zi),
                                sec.get(x, y, z),
                                "{kind:?} centro ({x},{y},{z})"
                            );
                        }
                    }
                }
                // Las seis caras del halo, con los vecinos de verdad.
                for a in 0..SEC {
                    for b in 0..SEC {
                        let (ai, bi) = (a as i32, b as i32);
                        assert_eq!(p.at(-1, ai, bi), nx.get(SEC - 1, a, b), "{kind:?} -X");
                        assert_eq!(p.at(SEC as i32, ai, bi), px.get(0, a, b), "{kind:?} +X");
                        assert_eq!(p.at(ai, -1, bi), ny.get(a, SEC - 1, b), "{kind:?} -Y");
                        assert_eq!(p.at(ai, SEC as i32, bi), py.get(a, 0, b), "{kind:?} +Y");
                        assert_eq!(p.at(ai, bi, -1), nz.get(a, b, SEC - 1), "{kind:?} -Z");
                        assert_eq!(p.at(ai, bi, SEC as i32), pz.get(a, b, 0), "{kind:?} +Z");
                    }
                }
                // Sin vecinos, todo el halo es aire.
                let q = Padded::isolated(&sec);
                for a in 0..SEC {
                    for b in 0..SEC {
                        let (ai, bi) = (a as i32, b as i32);
                        assert_eq!(q.at(-1, ai, bi), AIR);
                        assert_eq!(q.at(SEC as i32, ai, bi), AIR);
                        assert_eq!(q.at(ai, -1, bi), AIR);
                        assert_eq!(q.at(ai, SEC as i32, bi), AIR);
                        assert_eq!(q.at(ai, bi, -1), AIR);
                        assert_eq!(q.at(ai, bi, SEC as i32), AIR);
                    }
                }
            }
        }
    }

    /// Versión **anterior** de from_raw, copiada aquí para comparar en el mismo
    /// proceso y con la misma temperatura de caché (A/B intercalado).
    fn from_raw_legacy(raw: &[BlockId]) -> Section {
        let mut palette: Vec<BlockId> = Vec::with_capacity(8);
        for &b in raw {
            if !palette.contains(&b) {
                palette.push(b);
                if palette.len() > 256 {
                    break;
                }
            }
        }
        let width = bits_for(palette.len());
        let mut indices = PackedIndices::new(width, SEC_VOLUME);
        if width > 0 {
            for (i, &b) in raw.iter().enumerate() {
                let pi = palette.iter().position(|&p| p == b).unwrap_or(0) as u32;
                indices.set(i, pi);
            }
        }
        Section { palette, indices }
    }

    /// Versión anterior del centro de Padded::new (solo el cubo, sin halo).
    fn centro_legacy(center: &Section) -> Vec<BlockId> {
        let mut data = vec![AIR; PAD_VOLUME];
        for y in 0..SEC {
            for z in 0..SEC {
                for x in 0..SEC {
                    data[(y + 1) * PAD * PAD + (z + 1) * PAD + x + 1] = center.get(x, y, z);
                }
            }
        }
        data
    }

    fn centro_nuevo(center: &Section) -> Vec<BlockId> {
        let mut data = vec![AIR; PAD_VOLUME];
        center.decode_into_padded(&mut data);
        data
    }

    #[test]
    #[ignore = "micro-banco manual"]
    fn micro_bench_entrada_mesher() {
        let coords = coords_bench();
        for kind in [WorldKind::Plain, WorldKind::Caves, WorldKind::City] {
            let secs: Vec<Section> = coords
                .iter()
                .map(|&(sx, sy, sz)| generate_section(kind, sx, sy, sz, 20261027))
                .collect();
            // Buffers crudos equivalentes (lo que from_raw recibe dentro de from_fn).
            let raws: Vec<Vec<BlockId>> = secs
                .iter()
                .map(|s| {
                    (0..SEC_VOLUME)
                        .map(|i| s.get(i & SEC_MASK, i >> 10, (i >> 5) & SEC_MASK))
                        .collect()
                })
                .collect();
            let mut hist = [0usize; 9];
            for s in &secs {
                hist[s.palette().len().min(8)] += 1;
            }

            // A/B intercalado: el mínimo de 4 rondas de 1 pasada absorbed el ruido.
            let mut viejo_raw = f64::INFINITY;
            let mut nuevo_raw = f64::INFINITY;
            let mut viejo_pad = f64::INFINITY;
            let mut nuevo_pad = f64::INFINITY;
            let mut get_ms = f64::INFINITY;
            for _ in 0..4 {
                let t = Instant::now();
                for raw in &raws {
                    black_box(from_raw_legacy(black_box(raw)));
                }
                viejo_raw = viejo_raw.min(t.elapsed().as_secs_f64() * 1000.0 / secs.len() as f64);

                let t = Instant::now();
                for raw in &raws {
                    black_box(Section::from_raw(black_box(raw)));
                }
                nuevo_raw = nuevo_raw.min(t.elapsed().as_secs_f64() * 1000.0 / secs.len() as f64);

                let t = Instant::now();
                for s in &secs {
                    black_box(centro_legacy(black_box(s)));
                }
                viejo_pad = viejo_pad.min(t.elapsed().as_secs_f64() * 1000.0 / secs.len() as f64);

                let t = Instant::now();
                for s in &secs {
                    black_box(centro_nuevo(black_box(s)));
                }
                nuevo_pad = nuevo_pad.min(t.elapsed().as_secs_f64() * 1000.0 / secs.len() as f64);

                let t = Instant::now();
                for s in &secs {
                    let mut acc = 0u32;
                    for y in 0..SEC {
                        for z in 0..SEC {
                            for x in 0..SEC {
                                acc += s.get(x, y, z) as u32;
                            }
                        }
                    }
                    black_box(acc);
                }
                get_ms = get_ms.min(t.elapsed().as_secs_f64() * 1000.0 / secs.len() as f64);
            }

            println!(
                "  {kind:?}: from_raw {:.1} -> {:.1} us ({:.2}x) | centro Padded {:.1} -> {:.1} us ({:.2}x) | canario 32768 get {:.1} us | paleta {}",
                viejo_raw * 1000.0,
                nuevo_raw * 1000.0,
                viejo_raw / nuevo_raw,
                viejo_pad * 1000.0,
                nuevo_pad * 1000.0,
                viejo_pad / nuevo_pad,
                get_ms * 1000.0,
                hist.iter()
                    .enumerate()
                    .filter(|&(_, &n)| n > 0)
                    .map(|(i, &n)| format!("{i}b:{n}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
    }
}
