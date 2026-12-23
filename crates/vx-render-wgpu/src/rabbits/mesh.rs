//! Piezas rígidas de los animales en unidades de 1/32 de bloque. Mira hacia −Z.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    joint: u16,
    ambient: u16,
}

#[derive(Default)]
pub(super) struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u16>,
}

/// Regiones especiales de los depredadores. Los índices 0 a 15 siguen siendo
/// celdas completas, también en el atlas independiente del conejo.
pub(super) const FACE: u8 = 16;
pub(super) const NOSE: u8 = 17;
pub(super) const MOUTH: u8 = 18;

impl Mesh {
    // Orden de las caras del atlas: frente, dorso, ambos costados, arriba, abajo.
    pub(super) fn cuboid(&mut self, joint: u16, center: [f32; 3], size: [f32; 3], faces: [u8; 6]) {
        for (face, tile) in faces.into_iter().enumerate() {
            let (axis, sign, horizontal, vertical) = [
                (2, -1., 0, 1),
                (2, 1., 0, 1),
                (0, 1., 2, 1),
                (0, -1., 2, 1),
                (1, 1., 0, 2),
                (1, -1., 0, 2),
            ][face];
            // La trufa y el interior de la mandíbula comparten la celda 13.
            let (x, y, width, height) = match tile {
                FACE => (0., 0., 2., 2.),
                NOSE => (1., 3., 1., 0.5),
                MOUTH => (1., 3.5, 1., 0.5),
                _ => (f32::from(tile % 4), f32::from(tile / 4), 1., 1.),
            };
            let mut normal = [0.; 3];
            normal[axis] = sign;
            let start = self.vertices.len() as u16;
            for [u, v] in [[0., 0.], [1., 0.], [1., 1.], [0., 1.]] {
                let mut position = center;
                position[axis] += sign * size[axis] * 0.5;
                position[horizontal] += (u - 0.5) * size[horizontal];
                position[vertical] -= (v - 0.5) * size[vertical];
                let uv = [(x + u * width) * 0.25, (y + v * height) * 0.25];
                self.vertices.push(Vertex {
                    position,
                    normal,
                    uv,
                    joint,
                    ambient: u16::MAX,
                });
            }
            let winding = if matches!(face, 0 | 2 | 4) {
                [0, 1, 2, 0, 2, 3]
            } else {
                [0, 2, 1, 0, 3, 2]
            };
            self.indices.extend(winding.map(|i| start + i));
        }
    }

    /// Inclinación en los planos YZ y XY alrededor del centro de la pieza.
    /// Se hornea en la malla para que la animación siga usando la misma articulación.
    pub(super) fn angled(
        &mut self,
        joint: u16,
        center: [f32; 3],
        size: [f32; 3],
        faces: [u8; 6],
        degrees: [f32; 2],
    ) {
        let first = self.vertices.len();
        self.cuboid(joint, center, size, faces);
        let [(sp, cp), (sr, cr)] = degrees.map(|a| a.to_radians().sin_cos());
        let rotate = |[x, y, z]: [f32; 3]| {
            let up = cp * y - sp * z;
            [cr * x - sr * up, sr * x + cr * up, sp * y + cp * z]
        };
        for v in &mut self.vertices[first..] {
            let pos = rotate(std::array::from_fn(|i| v.position[i] - center[i]));
            v.position = std::array::from_fn(|i| pos[i] + center[i]);
            v.normal = rotate(v.normal);
        }
    }

    /// La punta más estrecha y desplazada hacia fuera da perfil triangular a la oreja.
    pub(super) fn ear(
        &mut self,
        joint: u16,
        center: [f32; 3],
        size: [f32; 3],
        faces: [u8; 6],
        tip_width: f32,
    ) {
        let first = self.vertices.len();
        self.cuboid(joint, center, size, faces);
        let offset = center[0].signum() * (size[0] - tip_width) * 0.40;
        let shift = |side: f32| offset + side * (tip_width - size[0]) * 0.5;
        for v in &mut self.vertices[first..] {
            if v.position[1] > center[1] {
                v.position[0] += shift((v.position[0] - center[0]).signum());
            }
            let side = v.normal[0];
            if side != 0. {
                let slope = shift(side) / size[1];
                let x = side / (1. + slope * slope).sqrt();
                v.normal = [x, -slope * x, 0.];
            }
        }
    }

    /// Aproxima la sombra de contacto en reposo con las cajas envolventes de las piezas.
    /// Se evalúa al crear la malla compartida. Las articulaciones conservan el sombreado.
    pub(super) fn shade_contacts(&mut self) {
        const VERTICES: usize = 6 * 4;
        const RADIUS: f32 = 3.25;
        let boxes: Vec<_> = self
            .vertices
            .chunks_exact(VERTICES)
            .map(|part| {
                let mut low = [f32::INFINITY; 3];
                let mut high = [f32::NEG_INFINITY; 3];
                for v in part {
                    for i in 0..3 {
                        low[i] = low[i].min(v.position[i]);
                        high[i] = high[i].max(v.position[i]);
                    }
                }
                (low, high)
            })
            .collect();
        for (index, v) in self.vertices.iter_mut().enumerate() {
            let mut shade = 0.0_f32;
            for (other, (lo, hi)) in boxes.iter().enumerate() {
                if other == index / VERTICES {
                    continue;
                }
                let mut distance = 0.;
                let mut overhang = 0.;
                for i in 0..3 {
                    let x = v.position[i];
                    let n = v.normal[i];
                    distance += (x - x.clamp(lo[i], hi[i])).powi(2);
                    let edge = if n > 0. { hi[i] } else { lo[i] };
                    overhang += n * (edge - x);
                }
                if overhang > 0. && distance < RADIUS * RADIUS {
                    let nearby = 1. - distance / (RADIUS * RADIUS);
                    shade = shade.max(nearby * (overhang / RADIUS).min(1.));
                }
            }
            v.ambient = ((1. - 0.42 * shade) * f32::from(u16::MAX)).round() as u16;
        }
    }

    pub fn new() -> Self {
        let mut m = Self::default();
        // Lomo, pecho, cabeza, hocico y cola.
        m.cuboid(0, [0., 9., 1.], [10., 8., 14.], [3, 3, 5, 5, 3, 10]);
        m.cuboid(0, [0., 10.2, -4.5], [8., 8., 5.], [4, 3, 5, 5, 3, 10]);
        m.cuboid(1, [0., 16., -6.], [8., 8., 8.], [0, 3, 1, 1, 2, 10]);
        m.cuboid(1, [0., 13.8, -10.7], [4., 3., 2.], [11, 12, 12, 12, 12, 12]);
        m.cuboid(6, [0., 7., 9.], [4., 4., 3.], [13; 6]);
        for side in [-1., 1.] {
            let ear = if side < 0. { 2 } else { 3 };
            m.cuboid(
                ear,
                [side * 2.4, 24.65, -3.],
                [3., 10.7, 1.6],
                [6, 7, 7, 7, 7, 7],
            );
            // Antebrazo y pie delantero. Los pies comparten el pivote de su pata.
            m.cuboid(
                4,
                [side * 2.6, 4.3, -4.9],
                [2.6, 7., 2.8],
                [3, 14, 3, 3, 3, 14],
            );
            m.cuboid(
                4,
                [side * 2.6, 1., -5.8],
                [2.9, 2., 3.5],
                [15, 14, 8, 8, 15, 14],
            );
            // Muslo ancho y corvejón plegado detrás del pie largo.
            m.cuboid(
                5,
                [side * 5., 6.3, 4.5],
                [3.9, 6.3, 7.],
                [9, 14, 9, 9, 3, 14],
            );
            m.cuboid(5, [side * 5., 2.7, 5.5], [2.6, 3.8, 3.], [14; 6]);
            m.cuboid(
                5,
                [side * 5., 1., 2.8],
                [3.2, 2., 8.5],
                [15, 14, 8, 8, 3, 14],
            );
        }
        m
    }
}
