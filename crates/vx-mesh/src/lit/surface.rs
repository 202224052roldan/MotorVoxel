//! Sombreado de los restos de una cara de bloque. El cincel recorta los dos
//! triángulos originales sin acortar el degradado hasta el primer microcubo.

use super::{ao, LitMesh, LitQuad};

/// La pieza que está delante solo ocluye donde toca el plano exterior.
/// Los obstáculos de otras celdas ya están en las cuatro muestras de la cara.
pub(super) fn contact(neighbor: &ao::AoCell<'_>, dir: u8, micro: [u8; 3]) -> [u8; 4] {
    let (u, v) = ao::tangent_axes(dir);
    let solid = |du: i32, dv: i32| {
        let mut p = micro;
        p[u] = p[u].wrapping_add_signed(du as i8);
        p[v] = p[v].wrapping_add_signed(dv as i8);
        p[u] < 8 && p[v] < 8 && neighbor.solid_micro(p)
    };
    ao::corner_pattern(dir).map(|(du, dv)| ao::corner_ao(solid(du, 0), solid(0, dv), solid(du, dv)))
}

pub(super) struct Surface {
    pub ao: [u8; 4],
    pub sky: [u8; 4],
    pub block: [u8; 4],
}

impl Surface {
    pub fn emit(&self, mesh: &mut LitMesh, quad: LitQuad) {
        let (u, v) = ao::tangent_axes(quad.dir);
        let flipped = self.ao[1] + self.ao[3] > self.ao[0] + self.ao[2];
        let [w, h] = quad.size;
        let x = quad.plane[u] % 8;
        let y = quad.plane[v] % 8;
        // Al reflejar U la diagonal de ambos casos es x = y.
        let x = if flipped { 8 - x - w } else { x };
        let mut emit = |a: u16, b: u16, width: u16, height: u16| {
            if width == 0 || height == 0 {
                return;
            }
            let mut part = quad;
            let left = if flipped { 8 - a - width } else { a };
            part.plane[u] = (quad.plane[u] & !7) + left;
            part.plane[v] = (quad.plane[v] & !7) + b;
            part.size = [width, height];
            self.shade(mesh, part, flipped);
        };
        let lo = x.max(y);
        let hi = (x + w).min(y + h);
        let planar = |q: &[u8; 4]| q[0] + q[2] == q[1] + q[3];
        if lo >= hi || (planar(&self.ao) && planar(&self.sky) && planar(&self.block)) {
            emit(x, y, w, h);
            return;
        }
        // Solo si el recorte cruza el pliegue, se aísla el cuadrado que
        // contiene la diagonal original. El resto son como máximo dos tiras.
        emit(lo, lo, hi - lo, hi - lo);
        emit(x, y, lo - x, h);
        emit(hi, y, x + w - hi, h);
        emit(lo, y, hi - lo, lo - y);
        emit(lo, hi, hi - lo, y + h - hi);
    }

    fn shade(&self, mesh: &mut LitMesh, mut quad: LitQuad, flipped: bool) {
        let (u, v) = ao::tangent_axes(quad.dir);
        let mut fractions = [0; 4];
        for (i, (du, dv)) in ao::corner_pattern(quad.dir).into_iter().enumerate() {
            let x = quad.plane[u] % 8 + if du > 0 { quad.size[0] } else { 0 };
            let y = quad.plane[v] % 8 + if dv > 0 { quad.size[1] } else { 0 };
            // Pesos baricéntricos exactos en octavos, en el orden de solid_corners.
            let (a, b) = if matches!(quad.dir, 0 | 2 | 5) {
                (x, y)
            } else {
                (y, x)
            };
            let a = if flipped { 8 - a } else { a };
            let mut weights = [
                8 - a.max(b),
                a.saturating_sub(b),
                a.min(b),
                b.saturating_sub(a),
            ];
            if flipped {
                weights.swap(0, 1);
                weights.swap(2, 3);
            }
            let sample = |values: [u8; 4]| -> u16 {
                weights
                    .iter()
                    .zip(values)
                    .map(|(w, value)| w * u16::from(value))
                    .sum()
            };
            let sky = sample(self.sky);
            let block = sample(self.block);
            let ao = sample(self.ao).min(u16::from(quad.ao[i]) * 8);
            quad.sky[i] = (sky / 8) as u8;
            quad.block[i] = (block / 8) as u8;
            quad.ao[i] = (ao / 8) as u8;
            fractions[i] = (sky & 7) | ((block & 7) << 3) | ((ao & 7) << 6);
        }
        if fractions != [0; 4] {
            mesh.fine_fractions.resize(mesh.fine.len(), [0; 4]);
            mesh.fine_fractions.push(fractions);
        }
        mesh.fine.push(quad);
    }
}
