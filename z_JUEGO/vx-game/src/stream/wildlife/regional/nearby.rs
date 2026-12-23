//! L1. Dirección horizontal aproximada dentro de la parcela. La posición
//! propuesta se valida contra terreno real al recuperar el cuerpo.
use super::{distance_sq, Animal, Cell, Region, Reserve, B, SECOND};
use vx_core::sim::behavior::steer;

impl Region {
    pub(super) fn steer(&mut self, fields: &[Cell], food: &Reserve, dt: u32) {
        // Un grupo de L1 contiene un individuo. Su índice es estable durante
        // las dos pasadas y evita buscar por ID cada orden de huida.
        let mut goals = Vec::new();
        for (hunter, g) in self.groups.iter().enumerate() {
            let a = &g.first;
            if a.profile.hunt.is_none() || a.hunger < 10 || a.life.young {
                continue;
            }
            let range = (a.profile.species.detection_radius as u64).pow(2);
            if goals.is_empty() {
                goals.resize(self.groups.len(), (false, None));
            }
            let prey = self
                .groups
                .iter()
                .map(|p| &p.first)
                .enumerate()
                .filter(|(i, p)| p.profile.hunt.is_none() && !goals[*i].0)
                .map(|(i, p)| (distance_sq(a.feet, p.feet), p.id, i))
                .filter(|(d, _, _)| *d <= range)
                .min();
            if let Some((d, _, i)) = prey {
                goals[hunter].1 = Some(self.groups[i].first.feet);
                goals[i] = (true, (d < (12 * B as u64).pow(2)).then_some(a.feet));
            }
        }
        for (i, g) in self.groups.iter_mut().enumerate() {
            let a = &mut g.first;
            if let Some(&(flee, Some(target))) = goals.get(i) {
                approach(a, target, flee, dt);
            } else if a.profile.hunt.is_none() && a.hunger >= 30 {
                let closest = fields
                    .iter()
                    .filter(|cell| !food.empty.contains_key(*cell))
                    .map(|&[x, y, z]| [x * B + B / 2, y * B, z * B + B / 2])
                    .min_by_key(|&p| distance_sq(a.feet, p));
                if let Some(target) = closest {
                    approach(a, target, false, dt);
                }
            }
        }
    }
}

fn approach(a: &mut Animal, target: Cell, flee: bool, dt: u32) {
    let speed = a.profile.species.speed;
    let movement = steer(a.feet, target, speed, flee);
    for (axis, velocity) in [0, 2].into_iter().zip(movement) {
        let p = a.feet[axis];
        let start = p.div_euclid(32 * B) * (32 * B);
        let delta = velocity * dt as i32 / SECOND as i32;
        let mut next = p.saturating_add(delta);
        if !flee && p.abs_diff(target[axis]) <= delta.unsigned_abs() {
            next = target[axis];
        }
        a.feet[axis] = next.clamp(start + B / 2, start + (32 * B - B / 2));
        a.velocity[axis] = 0;
    }
}
