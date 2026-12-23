//! F10.4. Solo se encolan los movimientos que la física local no resolvió.
//! La caché posee los caminos. Cada individuo conserva un índice independiente
//! y una referencia débil, de modo que invalidar el corredor alcanza a toda la manada.
mod search;

use super::{sweep, Body, Terrain, FIXED_ONE as B, HZ, MICRO};
use crate::sim::behavior::{distance_sq, steer, Intent, Species};
use std::collections::VecDeque;
use std::sync::{Arc, Weak};

type Point = [i32; 3];
const LIFETIME: u64 = 200;
const CACHE: usize = 64;
/// Máximo global por mundo y tick, incluso con miles de peticiones.
pub const MAX_SEARCHES: usize = 8;

/// Contadores de la última fase. No se usan tiempos de pared para tomar decisiones.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub searched: usize,
    pub expanded: usize,
    pub shared: usize,
    pub local: usize,
    pub waiting: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Mobility {
    size: Point,
    swim: bool,
    jump: u16,
    gravity: u8,
    speed: i32,
    apex: i32,
}

// Misma parábola discreta que Body::advance. El máximo se alcanza en el
// tick entero más próximo al instante en que se anula la velocidad vertical.
fn apex(height: u16, gravity: u8) -> i32 {
    if gravity == 0 {
        return 0;
    }
    let v = i64::from(Body::jump_impulse(i32::from(height)));
    let a = i64::from(gravity) * i64::from(B);
    let t = (v + a / 2) / a;
    ((2 * v - a * t) * t / i64::from(2 * HZ * HZ)) as i32
}

#[derive(Clone, Copy)]
struct Query {
    start: Point,
    goal: Point,
    target: Point,
    intent: Intent,
    agent: Mobility,
}

impl Query {
    // Todas las coordenadas del grafo se refieren a la esquina mínima del cuerpo.
    fn goal_min(self) -> Point {
        let [x, y, z] = self.goal;
        [
            x.saturating_sub(self.agent.size[0] / 2),
            y,
            z.saturating_sub(self.agent.size[2] / 2),
        ]
    }

    fn compatible(self, other: Self) -> bool {
        self.agent == other.agent
            && self.intent == other.intent
            && self.goal.map(|v| v.div_euclid(B)) == other.goal.map(|v| v.div_euclid(B))
    }
}

struct Corridor {
    query: Query,
    points: Vec<Point>,
    created: u64,
    // Caja conservadora en bloques, incluido el apoyo y el volumen barrido.
    low: Point,
    high: Point,
}

impl Corridor {
    fn new(query: Query, points: Vec<Point>, created: u64) -> Self {
        let mut low = query.start;
        let mut high = query.start;
        for p in &points {
            for i in 0..3 {
                low[i] = low[i].min(p[i]);
                high[i] = high[i].max(p[i]);
            }
        }
        let low = low.map(|p| p.div_euclid(B) - 1);
        let mut high = std::array::from_fn(|i| {
            high[i]
                .saturating_add(query.agent.size[i] - 1)
                .div_euclid(B)
                + 1
        });
        high[1] += query.agent.apex.div_euclid(B);
        Self {
            query,
            points,
            created,
            low,
            high,
        }
    }

    fn overlaps(&self, cell: Point, span: i32) -> bool {
        (0..3).all(|i| {
            (self.low[i].div_euclid(span)..=self.high[i].div_euclid(span)).contains(&cell[i])
        })
    }

    // Campo disperso de direcciones. Solo unirse a un tramo cercano y accesible.
    fn join(&self, terrain: &mut impl Terrain, q: Query) -> Option<usize> {
        if !self.query.compatible(q) {
            return None;
        }
        if self.query.start == q.start {
            return Some(0);
        }
        if !self.overlaps(q.start.map(|v| v.div_euclid(B)), 1) {
            return None;
        }
        self.points.iter().rposition(|&p| {
            // Un pequeño desfase lateral no obliga a planificar la misma vuelta.
            p[1] == q.start[1]
                && distance_sq(p, q.start) <= ((B + 2 * MICRO) as u64).pow(2)
                && q.agent.clear(terrain, q.start, p)
        })
    }
}

/// Cursor privado de un individuo sobre una ruta compartida.
pub struct Route {
    path: Weak<Corridor>,
    index: usize,
}

/// Una ruta sin salida espera brevemente para no recalcular cada tick.
pub enum Waypoint {
    Walk(Point),
    Wait,
    Direct,
}

impl Route {
    /// Devuelve un destino para el controlador, nunca escribe la posición.
    pub fn next(&mut self, body: &Body, intent: Intent, target: Point) -> Waypoint {
        let Some(path) = self.path.upgrade() else {
            return Waypoint::Direct;
        };
        if path.query.intent != intent
            || (intent == Intent::MoveTo && path.query.target != target)
            || distance_sq(path.query.target, target) > (B as u64 * 2).pow(2)
        {
            return Waypoint::Direct;
        }
        if path.points.is_empty() {
            return Waypoint::Wait;
        }
        let pos = body.position();
        while let Some(&[x, y, z]) = path.points.get(self.index) {
            if x != pos[0] || z != pos[2] {
                return Waypoint::Walk([
                    x.saturating_add(body.size[0] / 2),
                    y,
                    z.saturating_add(body.size[2] / 2),
                ]);
            }
            self.index += 1;
        }
        Waypoint::Direct
    }
}

/// Una cola por simulación. Solo reserva memoria al encontrar obstáculos.
#[derive(Default)]
pub struct Navigation {
    queue: Vec<(u8, u64, Query)>,
    routes: VecDeque<Arc<Corridor>>,
    scratch: search::Search,
    pub stats: Stats,
}

impl Navigation {
    pub fn begin(&mut self, tick: u64) {
        self.stats = Stats::default();
        self.routes.retain(|p| {
            tick.wrapping_sub(p.created) < if p.points.is_empty() { 10 } else { LIFETIME }
        });
    }

    pub fn clear(&mut self) {
        self.routes.clear();
        self.queue.clear();
    }

    pub fn invalidate(&mut self, cells: &[Point]) {
        if !cells.is_empty() {
            self.routes
                .retain(|p| !cells.iter().any(|&cell| p.overlaps(cell, 1)));
        }
    }

    pub fn section_changed(&mut self, section: Point) {
        self.routes.retain(|p| !p.overlaps(section, 32));
    }

    /// Un animal que huye pide un destino en la dirección opuesta al peligro.
    fn destination(body: &Body, intent: Intent, target: Point) -> Point {
        if intent != Intent::Flee {
            return target;
        }
        let [x, y, z] = body.feet();
        let [dx, dz] = steer(body.feet(), target, 5 * B, true);
        [x.saturating_add(dx), y, z.saturating_add(dz)]
    }

    pub fn request(
        &mut self,
        id: u64,
        body: &Body,
        species: &Species,
        intent: Intent,
        target: Point,
        gravity: u8,
    ) {
        let agent = Mobility {
            size: body.size,
            swim: species.can_swim,
            jump: species.jump_height,
            gravity,
            speed: species.speed,
            apex: apex(species.jump_height, gravity),
        };
        let goal = Self::destination(body, intent, target);
        let urgency = match intent {
            Intent::Flee => 0,
            Intent::Follow => 1,
            _ => 2,
        };
        self.queue.push((
            urgency,
            id,
            Query {
                start: body.position(),
                goal,
                target,
                intent,
                agent,
            },
        ));
    }

    /// Los que no reciban respuesta vuelven a pedirla si la intención sigue vigente.
    /// Así no quedan órdenes fantasma al morir, pausar o cambiar de objetivo.
    pub fn resolve(
        &mut self,
        terrain: &mut impl Terrain,
        tick: u64,
        mut deliver: impl FnMut(u64, Route),
    ) {
        self.queue
            .sort_unstable_by_key(|&(priority, id, _)| (priority, id));
        for (_, id, q) in self.queue.drain(..) {
            if let Some((path, index)) = self
                .routes
                .iter()
                .rev()
                .find_map(|p| p.join(terrain, q).map(|i| (p, i)))
            {
                self.stats.shared += 1;
                deliver(
                    id,
                    Route {
                        path: Arc::downgrade(path),
                        index,
                    },
                );
                continue;
            }
            if self.stats.searched + self.stats.local >= MAX_SEARCHES
                || self.stats.expanded >= search::LIMIT
            {
                self.stats.waiting += 1;
                continue;
            }
            let points = if let Some(points) = q.local(terrain) {
                self.stats.local += 1;
                points
            } else {
                self.stats.searched += 1;
                self.scratch.find(terrain, q, &mut self.stats.expanded)
            };
            let path = Arc::new(Corridor::new(q, points, tick));
            deliver(
                id,
                Route {
                    path: Arc::downgrade(&path),
                    index: 0,
                },
            );
            if self.routes.len() == CACHE {
                self.routes.pop_front();
            }
            self.routes.push_back(path);
        }
    }
}
