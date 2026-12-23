//! Barrido continuo de cajas. Todos los cálculos son relativos al origen del paso.
use super::{boxels, Cell, State, Terrain, FIXED_ONE, MICRO, UNITS};

// Fracciones de tick con denominador positivo. Las distancias son locales
// (cuerpo de hasta 16 bloques y avance máximo de 3), caben los productos en i32.
#[derive(Clone, Copy)]
struct Time(i32, i32);

impl Time {
    const END: Self = Self(1, 1);

    fn before(self, other: Self) -> bool {
        self.0 * other.1 < other.0 * self.1
    }
}

pub(super) struct Hit {
    time: Time,
    pub(super) axis: Option<usize>,
    pub(super) stop: Option<State>,
    pub(super) water: bool,
}

impl Hit {
    pub(super) fn travel(&self, delta: i32) -> i32 {
        delta * self.time.0 / self.time.1
    }
}

struct Sweep {
    size: [i32; 3],
    delta: [i32; 3],
    hit: Hit,
    water: Time,
}

#[derive(Clone, Copy)]
enum Material {
    Solid,
    Water,
    Unknown,
}

impl Sweep {
    // Intersección de los intervalos abiertos de solape en los tres ejes.
    // Un contacto tangente, incluso en el borde de un túnel, permite pasar.
    fn consider(&mut self, lo: [i32; 3], hi: [i32; 3], material: Material) {
        let mut enter = Time(0, 1);
        let mut exit = Time::END;
        let mut axis = None;
        for i in 0..3 {
            let v = self.delta[i];
            let gap = lo[i] - self.size[i];
            if v == 0 {
                if gap >= 0 || hi[i] <= 0 {
                    return;
                }
                continue;
            }
            let (near, far) = if v > 0 { (gap, hi[i]) } else { (-hi[i], -gap) };
            let start = Time(near, v.abs());
            if !start.before(enter) {
                enter = start;
                axis = Some(i);
            }
            let end = Time(far, v.abs());
            if end.before(exit) {
                exit = end;
            }
            if !enter.before(exit) {
                return;
            }
        }
        if matches!(material, Material::Water) {
            if enter.before(self.water) {
                self.water = enter;
            }
            return;
        }
        // Ante el mismo tiempo resolver primero el solape inicial y después
        // una pared conocida. Un dato ausente detrás de la pared no frena el tick.
        let stop = match material {
            Material::Unknown => Some(State::Waiting),
            _ if axis.is_none() => Some(State::Embedded),
            _ => None,
        };
        let priority =
            |axis: Option<usize>, stop: Option<State>| (axis.is_some(), stop.is_some(), axis);
        if enter.before(self.hit.time)
            || (!self.hit.time.before(enter)
                && priority(axis, stop) < priority(self.hit.axis, self.hit.stop))
        {
            self.hit = Hit {
                time: enter,
                axis,
                stop,
                water: false,
            };
        }
    }

    fn cell(&mut self, offset: [i32; 3], cell: Option<Cell<'_>>) {
        match cell {
            Some(Cell::Air) => {}
            Some(Cell::Pieces(pieces)) => {
                for piece in pieces.iter().filter(|p| boxels::is_solid(p.block)) {
                    let corner = |p: [u8; 3]| {
                        std::array::from_fn(|i| {
                            offset[i] + i32::from(p[i]) * (FIXED_ONE / i32::from(UNITS))
                        })
                    };
                    self.consider(
                        corner(piece.bounds.min()),
                        corner(piece.bounds.max()),
                        Material::Solid,
                    );
                }
            }
            Some(Cell::Mask(mask)) => {
                // Solo los bits del volumen barrido. Una fila contigua es una caja.
                let range = |i: usize| {
                    let a = self.delta[i].min(0) - offset[i];
                    let b = self.delta[i].max(0) + self.size[i] - offset[i];
                    (a.max(0) / MICRO)..((b.min(FIXED_ONE) + MICRO - 1) / MICRO)
                };
                let [x, y, z] = [0, 1, 2].map(range);
                let row = (1u64 << x.end) - (1u64 << x.start);
                for j in y {
                    for k in z.clone() {
                        let mut bits = (mask.0[j as usize] >> (k * 8)) & row;
                        while bits != 0 {
                            let first = bits.trailing_zeros();
                            let end = first + (bits >> first).trailing_ones();
                            let corner =
                                |p: [i32; 3]| std::array::from_fn(|i| offset[i] + p[i] * MICRO);
                            self.consider(
                                corner([first as i32, j, k]),
                                corner([end as i32, j + 1, k + 1]),
                                Material::Solid,
                            );
                            bits &= u64::MAX << end;
                        }
                    }
                }
            }
            other => {
                let material = match other {
                    None => Material::Unknown,
                    Some(Cell::Water) => Material::Water,
                    _ => Material::Solid,
                };
                self.consider(offset, offset.map(|v| v + FIXED_ONE), material);
            }
        }
    }
}

pub(super) fn cast(
    terrain: &mut impl Terrain,
    min: [i32; 3],
    size: [i32; 3],
    delta: [i32; 3],
) -> Hit {
    let mut sweep = Sweep {
        size,
        delta,
        water: Time::END,
        hit: Hit {
            time: Time::END,
            axis: None,
            stop: None,
            water: false,
        },
    };
    // Origen en bloques y desplazamiento local evitan desbordar al cruzar i32::MIN.
    let base = min.map(|v| v.div_euclid(FIXED_ONE));
    let local = min.map(|v| v.rem_euclid(FIXED_ONE));
    let [xs, ys, zs] = [0, 1, 2].map(|i| {
        let lo = local[i] + delta[i].min(0);
        let hi = local[i] + size[i] - 1 + delta[i].max(0);
        lo.div_euclid(FIXED_ONE)..=hi.div_euclid(FIXED_ONE)
    });
    for y in ys {
        for z in zs.clone() {
            for x in xs.clone() {
                let rel = [x, y, z];
                let block = std::array::from_fn(|i| base[i] + rel[i]);
                let offset = std::array::from_fn(|i| rel[i] * FIXED_ONE - local[i]);
                sweep.cell(offset, terrain.cell(block));
            }
        }
    }
    sweep.hit.water = sweep.water.0 == 0 || sweep.water.before(sweep.hit.time);
    sweep.hit
}
