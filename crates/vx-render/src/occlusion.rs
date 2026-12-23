//! Oclusión de las luces móviles contra la rejilla (ADR-007, fase O1): volumen de
//! transmisión alrededor de la cámara y recorrido DDA de **referencia en CPU**.
//!
//! El shader de O2 hará exactamente este recorrido; aquí vive la definición que prueban los
//! tests y contra la que se comparará la GPU. Este módulo no conoce bloques: recibe bytes de
//! coste ya calculados (`vx_core::sky::section_costs`) con el convenio de la luz de cielo:
//!
//! * `0`: aire, hierba alta o fuera del volumen (la luz pasa, como hoy).
//! * `1..15`: filtro; cada unidad multiplica la luz por [`FILTER_FACTOR`] (agua, hojas y
//!   piezas F6 finas valen 1).
//! * [`OPAQUE`] (15): corta la luz.
//!
//! ## Volumen toroidal
//!
//! [`VOLUME_SIZE`] celdas (128×64×128, 1 MiB, un byte por celda) alineadas a secciones de 32.
//! Una celda de mundo `p` vive en el texel `p mod VOLUME_SIZE`: al moverse la cámara solo se
//! reescriben las secciones que entran, y una sección nunca se parte entre dos bordes del
//! texel porque 32 divide el tamaño y el origen está alineado. Orden de bytes
//! `(z * 64 + y) * 128 + x`, el de las filas e imágenes de una textura 3D.
//!
//! Una sección que entra se borra a 0 hasta que llegan sus datos: una zona sin datos **no
//! ocluye** (el aspecto de hoy), nunca se oscurece por desconocimiento.
//!
//! ## Recorrido
//!
//! Amanatides–Woo de la celda del píxel a la celda de la luz. **Las dos celdas extremo no
//! cuentan**: la del píxel es la celda de aire de su cara (el shader desplaza el punto por la
//! normal) y la luz no se tapa a sí misma si está incrustada. Cuando el rayo cruza
//! exactamente una arista o una esquina, se consultan las celdas laterales y se aplica la
//! **más abierta**: dos bloques que se tocan por la arista sellan el paso; uno solo, no.
//! Tras [`MAX_STEPS`] celdas se deja de ocluir (se devuelve lo acumulado).

/// Celdas del volumen por eje (x, y, z).
pub const VOLUME_SIZE: [i32; 3] = [128, 64, 128];

/// Bytes del volumen completo.
pub const VOLUME_BYTES: usize = (VOLUME_SIZE[0] * VOLUME_SIZE[1] * VOLUME_SIZE[2]) as usize;

/// Lado de una sección en celdas.
pub const SECTION: i32 = 32;

/// Coste que corta la luz.
pub const OPAQUE: u8 = 15;

/// Luz que deja pasar cada unidad de filtro (agua, hojas, piezas finas).
pub const FILTER_FACTOR: f32 = 0.75;

/// Celdas máximas por recorrido. Cubre con margen el radio de los fixtures (≤ 12, ≤ 21
/// celdas); una luz más grande deja de ocluir pasado este tope.
pub const MAX_STEPS: u32 = 64;

/// Error de escritura en el volumen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OcclusionError {
    /// La sección o la celda no están dentro del volumen actual.
    Outside([i32; 3]),
    /// Los costes de una sección no tienen 32³ bytes.
    SectionBytes(usize),
    /// Coste mayor que [`OPAQUE`].
    Cost(u8),
}

impl std::fmt::Display for OcclusionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Outside(at) => write!(f, "{at:?} está fuera del volumen de oclusión"),
            Self::SectionBytes(len) => write!(f, "la sección debe tener 32768 costes: {len}"),
            Self::Cost(cost) => write!(f, "coste de transmisión fuera de 0..=15: {cost}"),
        }
    }
}

impl std::error::Error for OcclusionError {}

/// Caja de texels a subir a la GPU (mínimo y tamaño, en texels).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TexelBox {
    pub min: [u32; 3],
    pub size: [u32; 3],
}

impl TexelBox {
    /// ¿`inner` cabe entera dentro de esta caja?
    pub fn contains(self, inner: TexelBox) -> bool {
        (0..3).all(|a| {
            self.min[a] <= inner.min[a]
                && inner.min[a] + inner.size[a] <= self.min[a] + self.size[a]
        })
    }
}

/// Volumen de transmisión toroidal alrededor de la cámara.
#[derive(Clone, Debug)]
pub struct OcclusionVolume {
    /// Celda de mundo mínima cubierta (múltiplo de 32 en cada eje).
    origin: [i32; 3],
    cells: Vec<u8>,
    dirty: Vec<TexelBox>,
}

impl OcclusionVolume {
    /// Volumen vacío (todo 0) centrado en `center` (celda de mundo). Todo él queda pendiente
    /// de subir; las secciones a rellenar salen de [`Self::sections`].
    pub fn new(center: [i32; 3]) -> Self {
        Self {
            origin: origin_for(center),
            cells: vec![0; VOLUME_BYTES],
            dirty: vec![TexelBox {
                min: [0; 3],
                size: VOLUME_SIZE.map(|v| v as u32),
            }],
        }
    }

    /// Celda de mundo mínima cubierta.
    pub fn origin(&self) -> [i32; 3] {
        self.origin
    }

    /// ¿La celda de mundo está dentro del volumen?
    pub fn contains(&self, cell: [i32; 3]) -> bool {
        (0..3).all(|a| (self.origin[a]..self.origin[a] + VOLUME_SIZE[a]).contains(&cell[a]))
    }

    /// Secciones que cubre el volumen, en orden estable (z, y, x).
    pub fn sections(&self) -> Vec<[i32; 3]> {
        sections_of(self.origin)
    }

    /// Recentra el volumen en `center`. Devuelve las secciones que **entran** (en orden
    /// estable), ya borradas a 0 y marcadas para subir; el llamante debe escribirlas.
    pub fn recenter(&mut self, center: [i32; 3]) -> Vec<[i32; 3]> {
        let origin = origin_for(center);
        if origin == self.origin {
            return Vec::new();
        }
        let old = self.origin;
        self.origin = origin;
        let entering: Vec<_> = sections_of(origin)
            .into_iter()
            .filter(|&sec| {
                !(0..3).all(|a| (old[a]..old[a] + VOLUME_SIZE[a]).contains(&(sec[a] * SECTION)))
            })
            .collect();
        for &sec in &entering {
            self.fill_section(sec, |_| &[]);
        }
        entering
    }

    /// Escribe los 32³ costes de una sección (orden `(z * 32 + y) * 32 + x`).
    pub fn write_section(&mut self, section: [i32; 3], costs: &[u8]) -> Result<(), OcclusionError> {
        if costs.len() != (SECTION * SECTION * SECTION) as usize {
            return Err(OcclusionError::SectionBytes(costs.len()));
        }
        if let Some(&cost) = costs.iter().find(|&&cost| cost > OPAQUE) {
            return Err(OcclusionError::Cost(cost));
        }
        if !self.contains(section.map(|v| v * SECTION)) {
            return Err(OcclusionError::Outside(section));
        }
        self.fill_section(section, |row| {
            &costs[row * SECTION as usize..(row + 1) * SECTION as usize]
        });
        Ok(())
    }

    /// Escribe una celda (ediciones del jugador).
    pub fn write_cell(&mut self, cell: [i32; 3], cost: u8) -> Result<(), OcclusionError> {
        if cost > OPAQUE {
            return Err(OcclusionError::Cost(cost));
        }
        if !self.contains(cell) {
            return Err(OcclusionError::Outside(cell));
        }
        let texel = texel_of(cell);
        self.cells[index(texel)] = cost;
        self.dirty.push(TexelBox {
            min: texel.map(|v| v as u32),
            size: [1; 3],
        });
        Ok(())
    }

    /// Coste de una celda de mundo; 0 fuera del volumen.
    pub fn cost_at(&self, cell: [i32; 3]) -> u8 {
        if self.contains(cell) {
            self.cells[index(texel_of(cell))]
        } else {
            0
        }
    }

    /// Bytes del volumen en orden de textura (`(z * 64 + y) * 128 + x`).
    pub fn bytes(&self) -> &[u8] {
        &self.cells
    }

    /// Cajas pendientes de subir, en orden estable, sin duplicados ni cajas contenidas en
    /// otra (la subida inicial del volumen entero absorbe las de sus secciones); las vacía.
    pub fn take_dirty(&mut self) -> Vec<TexelBox> {
        let mut dirty = std::mem::take(&mut self.dirty);
        dirty.sort_unstable();
        dirty.dedup();
        let kept: Vec<TexelBox> = dirty
            .iter()
            .filter(|&&inner| {
                !dirty
                    .iter()
                    .any(|&outer| outer != inner && outer.contains(inner))
            })
            .copied()
            .collect();
        kept
    }

    /// Bytes de una caja de texels, compactos en orden de textura (para la subida).
    pub fn box_bytes(&self, region: TexelBox) -> Vec<u8> {
        let [x0, y0, z0] = region.min.map(|v| v as usize);
        let [w, h, d] = region.size.map(|v| v as usize);
        let mut out = Vec::with_capacity(w * h * d);
        for z in z0..z0 + d {
            for y in y0..y0 + h {
                let start = index([x0, y, z]);
                out.extend_from_slice(&self.cells[start..start + w]);
            }
        }
        out
    }

    /// Luz que llega de `from` (píxel ya desplazado a su celda de aire) a `to` (centro de la
    /// luz), en 0..=1. Ver el recorrido en la documentación del módulo.
    pub fn transmittance(&self, from: [f32; 3], to: [f32; 3]) -> f32 {
        self.trace(from, to).0
    }

    /// Como [`Self::transmittance`], y además cuántas celdas se leyeron (para el banco).
    pub fn trace(&self, from: [f32; 3], to: [f32; 3]) -> (f32, u32) {
        if from.iter().chain(&to).any(|v| !v.is_finite()) {
            return (1.0, 0);
        }
        let mut cell = from.map(|v| v.floor() as i32);
        let end = to.map(|v| v.floor() as i32);
        let mut step = [0i32; 3];
        let mut t_max = [f32::INFINITY; 3];
        let mut t_delta = [f32::INFINITY; 3];
        for a in 0..3 {
            let dir = to[a] - from[a];
            if dir > 0.0 {
                step[a] = 1;
                t_delta[a] = 1.0 / dir;
                t_max[a] = (cell[a] as f32 + 1.0 - from[a]) / dir;
            } else if dir < 0.0 {
                step[a] = -1;
                t_delta[a] = -1.0 / dir;
                t_max[a] = (from[a] - cell[a] as f32) / -dir;
            }
        }
        let mut light = 1.0f32;
        let mut reads = 0u32;
        for _ in 0..MAX_STEPS {
            if cell == end {
                break;
            }
            let t = t_max[0].min(t_max[1]).min(t_max[2]);
            if t > 1.0 {
                // Error de redondeo al final del segmento: ya no hay más celdas.
                break;
            }
            let mut tied = [0usize; 3];
            let mut count = 0;
            for (a, &axis_t) in t_max.iter().enumerate() {
                if axis_t - t <= TIE_EPS {
                    tied[count] = a;
                    count += 1;
                }
            }
            let tied = &tied[..count];
            if count > 1 {
                // El rayo cruza una arista o una esquina: manda la celda lateral más abierta.
                let mut open = OPAQUE;
                for mask in 1..(1u32 << count) - 1 {
                    let mut side = cell;
                    for (bit, &a) in tied.iter().enumerate() {
                        if mask & (1 << bit) != 0 {
                            side[a] += step[a];
                        }
                    }
                    open = open.min(self.cost_at(side));
                    reads += 1;
                }
                light *= attenuation(open);
                if light == 0.0 {
                    return (0.0, reads);
                }
            }
            for &a in tied {
                cell[a] += step[a];
                t_max[a] += t_delta[a];
            }
            if cell == end {
                break;
            }
            reads += 1;
            light *= attenuation(self.cost_at(cell));
            if light == 0.0 {
                return (0.0, reads);
            }
        }
        (light, reads)
    }

    /// Escribe una sección fila a fila (32 bytes por fila `(z, y)`) y la marca para subir.
    fn fill_section<'a>(&mut self, section: [i32; 3], mut row: impl FnMut(usize) -> &'a [u8]) {
        const ZEROS: [u8; SECTION as usize] = [0; SECTION as usize];
        let base = texel_of(section.map(|v| v * SECTION));
        for z in 0..SECTION as usize {
            for y in 0..SECTION as usize {
                let start = index([base[0], base[1] + y, base[2] + z]);
                let src = row(z * SECTION as usize + y);
                let src = if src.is_empty() { &ZEROS[..] } else { src };
                self.cells[start..start + SECTION as usize].copy_from_slice(src);
            }
        }
        self.dirty.push(TexelBox {
            min: base.map(|v| v as u32),
            size: [SECTION as u32; 3],
        });
    }
}

/// Margen para decidir que el rayo cruza dos planos a la vez (arista o esquina).
const TIE_EPS: f32 = 1.0e-6;

#[inline]
fn attenuation(cost: u8) -> f32 {
    match cost {
        0 => 1.0,
        OPAQUE.. => 0.0,
        filter => FILTER_FACTOR.powi(i32::from(filter)),
    }
}

/// Origen alineado a secciones que deja `center` a 48–79 celdas de los bordes en x/z y a
/// 16–47 en y.
fn origin_for(center: [i32; 3]) -> [i32; 3] {
    std::array::from_fn(|a| {
        (center[a] - VOLUME_SIZE[a] / 2 + SECTION / 2).div_euclid(SECTION) * SECTION
    })
}

fn sections_of(origin: [i32; 3]) -> Vec<[i32; 3]> {
    let first = origin.map(|v| v.div_euclid(SECTION));
    let count = VOLUME_SIZE.map(|v| v / SECTION);
    let mut out = Vec::with_capacity((count[0] * count[1] * count[2]) as usize);
    for z in 0..count[2] {
        for y in 0..count[1] {
            for x in 0..count[0] {
                out.push([first[0] + x, first[1] + y, first[2] + z]);
            }
        }
    }
    out
}

#[inline]
fn texel_of(cell: [i32; 3]) -> [usize; 3] {
    std::array::from_fn(|a| cell[a].rem_euclid(VOLUME_SIZE[a]) as usize)
}

#[inline]
fn index([x, y, z]: [usize; 3]) -> usize {
    (z * VOLUME_SIZE[1] as usize + y) * VOLUME_SIZE[0] as usize + x
}

#[cfg(test)]
mod tests;
