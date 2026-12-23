//! A* local. Se reutilizan los buffers y solo se itera el heap con desempate total.
use super::{sweep, Mobility, Point, Query, Terrain, B, MICRO};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

pub(super) const LIMIT: usize = 400;
const HEADINGS: [(usize, i32); 4] = [(0, 1), (0, -1), (2, 1), (2, -1)];

impl Mobility {
    pub(super) fn clear(self, terrain: &mut impl Terrain, from: Point, to: Point) -> bool {
        let delta = std::array::from_fn(|i| to[i] - from[i]);
        let hit = sweep::cast(terrain, from, self.size, delta);
        hit.axis.is_none() && hit.stop.is_none() && (self.swim || !hit.water)
    }

    // Apoyo en el destino. El barrido incluye el primer contacto a un bloque de caída.
    fn land(self, terrain: &mut impl Terrain, mut next: Point) -> Option<Point> {
        if self.gravity == 0 {
            return Some(next);
        }
        let hit = sweep::cast(terrain, next, self.size, [0, -B - 1, 0]);
        if hit.stop.is_some() || (!self.swim && hit.water) {
            return None;
        }
        if hit.axis == Some(1) {
            next[1] = next[1].checked_add(hit.travel(-B - 1))?;
            Some(next)
        } else if self.swim && hit.water {
            Some(next)
        } else {
            None
        }
    }

    // El escalón es solo un candidato. Al ejecutarlo el cuerpo debe saltar con
    // su impulso real y bajo la gravedad local, incluido el barrido del techo.
    fn edge(
        self,
        terrain: &mut impl Terrain,
        from: Point,
        axis: usize,
        delta: i32,
    ) -> Option<Point> {
        let mut next = from;
        next[axis] = next[axis].checked_add(delta)?;
        if self.clear(terrain, from, next) {
            return self.land(terrain, next);
        }
        let rise = self.apex.min(B);
        if rise == 0 {
            return None;
        }
        let mut above = from;
        above[1] = from[1].checked_add(rise)?;
        next[1] = above[1];
        if !self.clear(terrain, from, above) || !self.clear(terrain, above, next) {
            return None;
        }
        let landing = self.land(terrain, next)?;
        (landing[1] > from[1]).then_some(landing)
    }
}

impl Query {
    fn stride(self) -> i32 {
        if self.agent.size[0].min(self.agent.size[2]) <= 2 * MICRO {
            MICRO
        } else {
            B
        }
    }

    // Un paso al lado y dos hacia delante bastan para un obstáculo aislado.
    pub(super) fn local(self, terrain: &mut impl Terrain) -> Option<Vec<Point>> {
        let goal = self.goal_min();
        let stride = self.stride();
        // Un giro de 1/8 puede exigir volver inmediatamente a la fila de entrada.
        if stride == MICRO {
            return None;
        }
        let forward = if self.start[0].abs_diff(goal[0]) >= self.start[2].abs_diff(goal[2]) {
            0
        } else {
            2
        };
        let side = 2 - forward;
        let sign = if goal[side] >= self.start[side] {
            1
        } else {
            -1
        };
        let delta = if goal[forward] >= self.start[forward] {
            stride
        } else {
            -stride
        };
        for direction in [sign, -sign] {
            let mut p = self.start;
            let mut points = [p; 3];
            let mut ok = true;
            for (i, (axis, d)) in [
                (side, direction * stride),
                (forward, delta),
                (forward, delta),
            ]
            .into_iter()
            .enumerate()
            {
                let mut step = p;
                step[axis] = p[axis].checked_add(d)?;
                if !self.agent.clear(terrain, p, step)
                    || self.agent.land(terrain, step) != Some(step)
                {
                    ok = false;
                    break;
                }
                p = step;
                points[i] = step;
            }
            if ok {
                return Some(points.to_vec());
            }
        }
        None
    }
}

#[derive(Default)]
pub(super) struct Search {
    // El mapa solo se consulta por clave. El orden de extracción lo fija la
    // prioridad (coste total, distancia restante, posición) en enteros.
    best: HashMap<Point, (u32, Point)>,
    open: BinaryHeap<Reverse<(u32, u32, Point)>>,
}

impl Search {
    pub(super) fn find(
        &mut self,
        terrain: &mut impl Terrain,
        q: Query,
        expanded: &mut usize,
    ) -> Vec<Point> {
        self.best.clear();
        self.open.clear();
        let goal = q.goal_min();
        let stride = q.stride();
        let distance = |p: Point| {
            let steps = |i: usize| {
                p[i].abs_diff(goal[i]).saturating_add(stride as u32 / 2) / (stride as u32)
            };
            steps(0) + steps(2)
        };
        let h = distance(q.start);
        self.best.insert(q.start, (0, q.start));
        self.open.push(Reverse((h, h, q.start)));
        let mut nearest = (h, q.start);
        for _ in 0..LIMIT {
            let Some(Reverse((cost, left, p))) = self.open.pop() else {
                break;
            };
            let g = cost - left;
            if self.best[&p].0 != g {
                continue;
            }
            *expanded += 1;
            if left < nearest.0 {
                nearest = (left, p)
            }
            if left == 0 {
                break;
            }
            for (axis, sign) in HEADINGS {
                let Some(next) = q.agent.edge(terrain, p, axis, sign * stride) else {
                    continue;
                };
                let d = g + 1 + u32::from(next[1] != p[1]);
                if self.best.get(&next).is_some_and(|&(v, _)| v <= d) {
                    continue;
                }
                self.best.insert(next, (d, p));
                let h = distance(next);
                self.open.push(Reverse((d + h, h, next)));
            }
        }
        // Para destinos muy lejanos solo se conserva progreso real. El tramo
        // siguiente vuelve a intentar la vía directa, sin solicitar más mundo.
        let mut p = nearest.1;
        let mut path = Vec::new();
        while p != q.start {
            path.push(p);
            p = self.best[&p].1;
        }
        path.reverse();
        path
    }
}
