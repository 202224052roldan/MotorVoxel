//! Paseos de baja prioridad. Solo se intenta el tramo local de F10.4.
//! Ante un borde o un obstáculo se cambia de rumbo sin ocupar la cola de rutas.
use super::population::{center, hash, origin, prefix};
use super::{B, WILD};
use crate::stream::behavior::advance;
use vx_core::sim::behavior::{steer, Intent, Species};
use vx_core::sim::body::{Body, State, Terrain};
use vx_core::sim::TICK_HZ;

const DIRECTIONS: [[i32; 2]; 8] = [
    [1, 0],
    [1, 1],
    [0, 1],
    [-1, 1],
    [-1, 0],
    [-1, -1],
    [0, -1],
    [1, -1],
];

pub(in crate::stream) struct Roam {
    id: u64,
    seed: u32,
    goal: Option<[i32; 3]>,
    attempts: u8,
    pub(in crate::stream) sniffing: bool,
}

impl Roam {
    pub(in crate::stream) fn new(id: u64, seed: u32) -> Self {
        Self {
            id,
            seed,
            goal: None,
            attempts: 0,
            sniffing: false,
        }
    }

    pub(in crate::stream) fn clear(&mut self) {
        self.goal = None;
        self.attempts = 0;
    }

    fn destination(&self, [x, y, z]: [i32; 3], intent: Intent, tick: u64) -> [i32; 3] {
        let key = self.id ^ u64::from(self.seed);
        if intent == Intent::Patrol && self.id >= WILD && self.attempts == 0 {
            // Punto de reunión común por parcela natal. Cada miembro conserva
            // un puesto distinto, aunque se separase al perseguir una presa.
            let plot = origin(self.id);
            let pack = hash(prefix(plot) ^ u64::from(self.seed));
            let [cx, cz] = center(plot, pack);
            // Recorrer el anillo en orden evita repetir el punto dos veces seguidas.
            let phase = tick / (6 * u64::from(TICK_HZ));
            let [dx, dz] = DIRECTIONS[(((pack >> 8) + phase) & 7) as usize];
            let [sx, sz] = DIRECTIONS[(self.id & 7) as usize];
            return [
                (cx + dx * 4 + sx) * B + B / 2,
                y,
                (cz + dz * 4 + sz) * B + B / 2,
            ];
        }
        let choice = hash(key.wrapping_add(tick.rotate_left(32)));
        let [dx, dz] = DIRECTIONS[(choice & 7) as usize];
        let length = (2 + ((choice >> 8) & 3) as i32) * B;
        [
            x.saturating_add(dx * length),
            y,
            z.saturating_add(dz * length),
        ]
    }

    pub(in crate::stream) fn walk(
        &mut self,
        body: &mut Body,
        terrain: &mut impl Terrain,
        species: &Species,
        intent: Intent,
        tick: u64,
    ) {
        let feet = body.feet();
        // Escalonar el arranque de la camada. Un único destino por tramo y dos desvíos.
        if self.goal.is_none() && self.attempts < 3 && tick.wrapping_add(self.id).is_multiple_of(8)
        {
            self.goal = Some(self.destination(feet, intent, tick));
        }
        let speed = (species.speed / 3).min(5 * B / 2);
        let velocity = self
            .goal
            .map_or([0; 2], |goal| steer(feet, goal, speed, false));
        let before = *body;
        body.walk(velocity);
        advance(body, terrain, species.can_swim);
        if velocity == [0; 2] || before.state() != State::Grounded {
            return;
        }
        // Probar con el propio barrido exacto. Si se pierde el apoyo, solo se
        // anula el paseo de este tick. La gravedad y las ediciones se conservan.
        if body.state() != State::Grounded || (!before.touched_water() && body.touched_water()) {
            *body = before;
            body.walk([0; 2]);
            advance(body, terrain, species.can_swim);
        } else if body.feet() != feet {
            return;
        }
        self.goal = None;
        self.attempts += 1;
    }
}
