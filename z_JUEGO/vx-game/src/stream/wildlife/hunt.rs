//! Elige una intención por animal. F10.4 sigue siendo la única cola de navegación.
use super::{Bodies, BodyCommand, Hunt, Pasture, B, WILD};
use std::cmp::Ordering;
use std::collections::btree_map;
use vx_core::sim::{
    behavior::distance_sq,
    body::{Body, State},
};

#[cfg(test)]
mod tests;

/// Pausa mínima tras intentar una captura, según la especificación de F10.
const REST: u64 = 60;
const NEAR_SQ: u64 = super::population::NEAR.pow(2);
/// Lados de celda de la rejilla XZ: 4 bloques (denso) y 8 bloques (disperso).
const FINE_SHIFT: u32 = 10;
const COARSE_SHIFT: u32 = 11;
const GRID_MIN_PREY: usize = 48;

const _: () = assert!(B == 256);

#[derive(Default, Clone, Copy, Debug)]
pub(in crate::stream) struct Action {
    pub target: Option<[i32; 3]>,
    pub danger: Option<[i32; 3]>,
    pub stalk: bool,
    pub pounce: bool,
    pub strike: bool,
    pub feeding: bool,
    pub resting: bool,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct Chase {
    prey: Option<u64>,
    started: u64,
    next: u64,
    fed: bool,
    leapt: bool,
}

#[derive(Clone, Copy)]
struct ChaseEntry {
    id: u64,
    chase: Chase,
}

#[derive(Clone, Copy)]
struct Hunter {
    id: u64,
    style: Hunt,
    pos: [i32; 3],
    radius: i32,
    hunger: u8,
    grounded: bool,
    state_idx: Option<usize>,
    chase: Chase,
    target_idx: Option<usize>,
}

#[derive(Clone, Copy)]
struct Prey {
    id: u64,
    pos: [i32; 3],
}

#[derive(Clone, Copy)]
struct OpenPrey {
    id: u64,
    pos: [i32; 3],
    prey_idx: usize,
    taken: bool,
}

#[derive(Clone, Copy)]
struct Candidate {
    dist_sq: u64,
    id: u64,
    prey_idx: usize,
    slot: usize,
    cell: usize,
}

/// Rejilla plana XZ reutilizable sobre la caja de las presas libres del tick.
#[derive(Default)]
struct PreyGrid {
    origin: [i32; 2],
    max: [i32; 2],
    shift: u32,
    width: usize,
    height: usize,
    starts: Vec<usize>,
    ends: Vec<usize>,
    live: Vec<usize>,
    items: Vec<OpenPrey>,
    total_live: usize,
}

impl PreyGrid {
    #[inline]
    fn cell_of(&self, pos: [i32; 3]) -> usize {
        let cx = (pos[0].abs_diff(self.origin[0]) >> self.shift) as usize;
        let cz = (pos[2].abs_diff(self.origin[1]) >> self.shift) as usize;
        cz * self.width + cx
    }

    fn try_build(
        &mut self,
        prey: &[Prey],
        reserved: &[bool],
        unreserved: usize,
        searchers: usize,
    ) -> bool {
        if searchers < 2 || unreserved < GRID_MIN_PREY {
            return false;
        }
        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;
        let mut min_z = i32::MAX;
        let mut max_z = i32::MIN;
        for (item, &taken) in prey.iter().zip(reserved) {
            if taken {
                continue;
            }
            min_x = min_x.min(item.pos[0]);
            max_x = max_x.max(item.pos[0]);
            min_z = min_z.min(item.pos[2]);
            max_z = max_z.max(item.pos[2]);
        }
        let span_x = max_x.abs_diff(min_x) as usize;
        let span_z = max_z.abs_diff(min_z) as usize;
        let fine_w = (span_x >> FINE_SHIFT) + 1;
        let fine_h = (span_z >> FINE_SHIFT) + 1;
        let (shift, width, height) = if fine_w.saturating_mul(fine_h) <= unreserved {
            (FINE_SHIFT, fine_w, fine_h)
        } else {
            let coarse_w = (span_x >> COARSE_SHIFT) + 1;
            let coarse_h = (span_z >> COARSE_SHIFT) + 1;
            (COARSE_SHIFT, coarse_w, coarse_h)
        };
        let cell_count = width.saturating_mul(height);
        if searchers.saturating_mul(unreserved)
            < cell_count.saturating_add(unreserved).saturating_mul(3)
        {
            return false;
        }
        self.origin = [min_x, min_z];
        self.max = [max_x, max_z];
        self.shift = shift;
        self.width = width;
        self.height = height;
        self.total_live = unreserved;
        self.live.clear();
        self.live.resize(cell_count, 0);
        for (item, &taken) in prey.iter().zip(reserved) {
            if !taken {
                let cell = self.cell_of(item.pos);
                self.live[cell] += 1;
            }
        }
        self.starts.clear();
        self.starts.reserve(cell_count);
        self.ends.clear();
        self.ends.reserve(cell_count);
        let mut offset = 0;
        for &count in &self.live {
            self.starts.push(offset);
            self.ends.push(offset);
            offset += count;
        }
        self.items.resize(
            unreserved,
            OpenPrey {
                id: 0,
                pos: [0; 3],
                prey_idx: 0,
                taken: true,
            },
        );
        // `prey` llega ordenado por `id`; cada celda conserva ese orden ascendente.
        for (prey_idx, (item, &taken)) in prey.iter().zip(reserved).enumerate() {
            if !taken {
                let cell = self.cell_of(item.pos);
                let slot = self.ends[cell];
                self.ends[cell] = slot + 1;
                self.items[slot] = OpenPrey {
                    id: item.id,
                    pos: item.pos,
                    prey_idx,
                    taken: false,
                };
            }
        }
        true
    }

    fn take_nearest(&mut self, pos: [i32; 3], radius_sq: u64) -> Option<usize> {
        if self.total_live == 0 {
            return None;
        }
        let gx = axis_gap(pos[0], self.origin[0], self.max[0]);
        let gz = axis_gap(pos[2], self.origin[1], self.max[1]);
        if sq(gx).saturating_add(sq(gz)) > radius_sq {
            return None;
        }
        let width = self.width;
        let height = self.height;
        let shift = self.shift;
        let size = 1_u64 << shift;
        let hx = clamp_cell(pos[0], self.origin[0], width, shift);
        let hz = clamp_cell(pos[2], self.origin[1], height, shift);
        let max_ring = hx.max(width - 1 - hx).max(hz.max(height - 1 - hz));
        let mut best = None;
        self.scan_cell(hx, hz, pos, radius_sq, &mut best);
        for ring in 1..=max_ring {
            // Desigualdad estricta: un empate en el borde del anillo puede traer un `id` menor.
            let min_gap = ((ring - 1) as u64) * size + 1;
            if sq(min_gap) > best.map_or(radius_sq, |c| c.dist_sq) {
                break;
            }
            let x_lo = hx.saturating_sub(ring);
            let x_hi = (hx + ring).min(width - 1);
            for cz in [
                hz.checked_sub(ring),
                (hz + ring < height).then_some(hz + ring),
            ]
            .into_iter()
            .flatten()
            {
                let limit_sq = best.map_or(radius_sq, |c| c.dist_sq);
                if sq(cell_axis_gap(pos[2], self.origin[1], cz, shift)) <= limit_sq {
                    for cx in x_lo..=x_hi {
                        self.scan_cell(cx, cz, pos, radius_sq, &mut best);
                    }
                }
            }
            let z_mid_lo = hz.saturating_sub(ring - 1);
            let z_mid_hi = (hz + ring - 1).min(height - 1);
            for cx in [
                hx.checked_sub(ring),
                (hx + ring < width).then_some(hx + ring),
            ]
            .into_iter()
            .flatten()
            {
                let limit_sq = best.map_or(radius_sq, |c| c.dist_sq);
                if sq(cell_axis_gap(pos[0], self.origin[0], cx, shift)) <= limit_sq {
                    for cz in z_mid_lo..=z_mid_hi {
                        self.scan_cell(cx, cz, pos, radius_sq, &mut best);
                    }
                }
            }
        }
        let chosen = best?;
        self.items[chosen.slot].taken = true;
        self.live[chosen.cell] -= 1;
        self.total_live -= 1;
        Some(chosen.prey_idx)
    }

    fn scan_cell(
        &mut self,
        cx: usize,
        cz: usize,
        pos: [i32; 3],
        radius_sq: u64,
        best: &mut Option<Candidate>,
    ) {
        let cell = cz * self.width + cx;
        if self.live[cell] == 0 {
            return;
        }
        let limit_sq = best.map_or(radius_sq, |c| c.dist_sq);
        let dx = cell_axis_gap(pos[0], self.origin[0], cx, self.shift);
        let dz = cell_axis_gap(pos[2], self.origin[1], cz, self.shift);
        if sq(dx).saturating_add(sq(dz)) > limit_sq {
            return;
        }
        let mut start = self.starts[cell];
        let mut end = self.ends[cell];
        while start < end && self.items[start].taken {
            start += 1;
        }
        while end > start && self.items[end - 1].taken {
            end -= 1;
        }
        self.starts[cell] = start;
        self.ends[cell] = end;
        for (offset, &item) in self.items[start..end].iter().enumerate() {
            if item.taken {
                continue;
            }
            let dist_sq = distance_sq(pos, item.pos);
            if dist_sq <= radius_sq && best.is_none_or(|c| (dist_sq, item.id) < (c.dist_sq, c.id)) {
                *best = Some(Candidate {
                    dist_sq,
                    id: item.id,
                    prey_idx: item.prey_idx,
                    slot: start + offset,
                    cell,
                });
                // La celda reúne toda presa en esa `(x, z)` y está ordenada por `id`.
                if dist_sq == 0 {
                    break;
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Hunting {
    // Estados ordenados por `id` ascendente; los valores por defecto se omiten.
    states: Vec<ChaseEntry>,
    hunters: Vec<Hunter>,
    prey: Vec<Prey>,
    reserved: Vec<bool>,
    grid: PreyGrid,
    expect_prey: bool,
}

impl Clone for Hunting {
    fn clone(&self) -> Self {
        // Los búferes temporales se reconstruyen por tick y no forman parte de la instantánea.
        Self {
            states: self.states.clone(),
            ..Self::default()
        }
    }
}

#[inline]
fn sq(value: u64) -> u64 {
    value.saturating_mul(value)
}

#[inline]
fn visible_feet(body: &Body, player: [i32; 3]) -> Option<[i32; 3]> {
    if !matches!(body.state(), State::Grounded | State::Airborne) {
        return None;
    }
    let feet = body.feet();
    (distance_sq(feet, player) <= NEAR_SQ).then_some(feet)
}

#[inline]
fn take_body<'a>(active: &mut btree_map::Range<'a, u64, Body>, id: u64) -> &'a Body {
    for (&body_id, body) in active {
        match body_id.cmp(&id) {
            Ordering::Less => {}
            Ordering::Equal => return body,
            Ordering::Greater => break,
        }
    }
    panic!("falta el cuerpo activo para el controlador {id}");
}

#[inline]
fn axis_gap(value: i32, lo: i32, hi: i32) -> u64 {
    if value < lo {
        u64::from(lo.abs_diff(value))
    } else if value > hi {
        u64::from(value.abs_diff(hi))
    } else {
        0
    }
}

#[inline]
fn clamp_cell(value: i32, origin: i32, len: usize, shift: u32) -> usize {
    if value <= origin {
        0
    } else {
        ((value.abs_diff(origin) >> shift) as usize).min(len - 1)
    }
}

#[inline]
fn cell_axis_gap(value: i32, origin: i32, cell: usize, shift: u32) -> u64 {
    let size = 1_i64 << shift;
    let lo = i64::from(origin) + (cell as i64) * size;
    let hi = lo + size - 1;
    let pos = i64::from(value);
    if pos < lo {
        (lo - pos) as u64
    } else if pos > hi {
        (pos - hi) as u64
    } else {
        0
    }
}

fn collect_visible_prey(bodies: &Bodies, player: [i32; 3], prey: &mut Vec<Prey>) {
    let mut active = bodies.active.range(WILD..);
    for (&id, c) in bodies.controllers.range(WILD..) {
        if c.status.profile.hunt.is_none() && c.status.life.is_some_and(|l| l.health > 0) {
            let body = take_body(&mut active, id);
            if let Some(pos) = visible_feet(body, player) {
                prey.push(Prey { id, pos });
            }
        }
    }
}

fn nearest_linear(
    prey: &[Prey],
    reserved: &[bool],
    pos: [i32; 3],
    radius_sq: u64,
) -> Option<usize> {
    let mut best: Option<(u64, usize)> = None;
    for (idx, (item, &taken)) in prey.iter().zip(reserved).enumerate() {
        if taken {
            continue;
        }
        let dist_sq = distance_sq(pos, item.pos);
        if dist_sq <= radius_sq && best.is_none_or(|(best_d, _)| dist_sq < best_d) {
            best = Some((dist_sq, idx));
            if dist_sq == 0 {
                break;
            }
        }
    }
    best.map(|(_, idx)| idx)
}

impl Hunting {
    pub(super) fn update(
        &mut self,
        bodies: &mut Bodies,
        pasture: &Pasture<'_>,
        player: [i32; 3],
        now: u64,
    ) {
        let collect_prey = self.expect_prey;
        let Self {
            states,
            hunters,
            prey,
            reserved,
            grid,
            expect_prey,
        } = self;
        hunters.clear();
        prey.clear();

        let mut state_read = 0;
        let mut state_write = 0;
        let mut has_active_chase = false;
        let mut searchers = 0_usize;
        let mut active = collect_prey.then(|| bodies.active.range(WILD..));

        for (&id, c) in bodies.controllers.range_mut(WILD..) {
            c.status.action = Action::default();
            while state_read < states.len() && states[state_read].id < id {
                state_read += 1;
            }
            let state_idx = if state_read < states.len() && states[state_read].id == id {
                let idx = state_write;
                if state_write != state_read {
                    states[state_write] = states[state_read];
                }
                state_read += 1;
                state_write += 1;
                Some(idx)
            } else {
                None
            };
            if let Some(style) = c.status.profile.hunt {
                if !c.status.life.is_some_and(|l| !l.young && l.health > 0) {
                    continue;
                }
                let chase = state_idx.map_or_else(Chase::default, |idx| states[idx].chase);
                let hunger = c.status.hunger;
                if chase.prey.is_none()
                    && now >= chase.next
                    && (hunger < 10 || !now.wrapping_add(id).is_multiple_of(5))
                {
                    continue;
                }
                let body = match active.as_mut() {
                    Some(iter) => take_body(iter, id),
                    None => &bodies.active[&id],
                };
                let Some(pos) = visible_feet(body, player) else {
                    continue;
                };
                if chase.prey.is_some() {
                    has_active_chase = true;
                } else if now < chase.next {
                    c.status.action = Action {
                        resting: true,
                        feeding: chase.fed && now + REST - 20 < chase.next,
                        ..Default::default()
                    };
                    continue;
                } else {
                    searchers += 1;
                }
                hunters.push(Hunter {
                    id,
                    style,
                    pos,
                    radius: c.status.profile.species.detection_radius,
                    hunger,
                    grounded: body.state() == State::Grounded,
                    state_idx,
                    chase,
                    target_idx: None,
                });
            } else if c.status.life.is_some_and(|l| l.health > 0) {
                if let Some(iter) = active.as_mut() {
                    let body = take_body(iter, id);
                    if let Some(pos) = visible_feet(body, player) {
                        prey.push(Prey { id, pos });
                    }
                }
            }
        }
        states.truncate(state_write);
        *expect_prey = !hunters.is_empty();
        if hunters.is_empty() {
            return;
        }
        if !collect_prey {
            collect_visible_prey(bodies, player, prey);
        }

        reserved.clear();
        reserved.resize(prey.len(), false);
        let mut reserved_count = 0_usize;
        if has_active_chase {
            // Mantener las asignaciones válidas antes de conceder otras, incluso si cambia la presa más cercana.
            for hunter in hunters.iter_mut() {
                let Some(target) = hunter.chase.prey else {
                    continue;
                };
                let duration = if hunter.style == Hunt::Ambush {
                    160
                } else {
                    240
                };
                if now.saturating_sub(hunter.chase.started) < duration {
                    if let Ok(idx) = prey.binary_search_by_key(&target, |p| p.id) {
                        let radius_sq = (hunter.radius as u64).pow(2);
                        if distance_sq(hunter.pos, prey[idx].pos) <= radius_sq && !reserved[idx] {
                            reserved[idx] = true;
                            reserved_count += 1;
                            hunter.target_idx = Some(idx);
                            continue;
                        }
                    }
                }
                hunter.chase = Chase {
                    next: now + REST,
                    ..Default::default()
                };
            }
        }

        let mut unreserved = prey.len() - reserved_count;
        let use_grid = grid.try_build(prey, reserved, unreserved, searchers);
        let mut inserted = false;
        for hunter in hunters.iter_mut() {
            let mut action = Action::default();
            let mut has_action = false;
            if now < hunter.chase.next {
                action.resting = true;
                action.feeding = hunter.chase.fed && now + REST - 20 < hunter.chase.next;
                has_action = true;
            } else if hunter.hunger >= 10 {
                // Una pasada de selección cada cinco ticks, distribuida por identificador.
                if hunter.chase.prey.is_none()
                    && now.wrapping_add(hunter.id).is_multiple_of(5)
                    && unreserved > 0
                {
                    let radius_sq = (hunter.radius as u64).pow(2);
                    let picked = if use_grid {
                        grid.take_nearest(hunter.pos, radius_sq)
                    } else {
                        nearest_linear(prey, reserved, hunter.pos, radius_sq)
                    };
                    if let Some(idx) = picked {
                        if !use_grid {
                            reserved[idx] = true;
                        }
                        unreserved -= 1;
                        hunter.target_idx = Some(idx);
                        hunter.chase = Chase {
                            prey: Some(prey[idx].id),
                            started: now,
                            ..Default::default()
                        };
                    }
                }
                if let Some(idx) = hunter.target_idx {
                    let target = prey[idx].id;
                    let goal = prey[idx].pos;
                    let d = distance_sq(hunter.pos, goal);
                    let ambush = hunter.style == Hunt::Ambush;
                    let reach = if ambush { 3 * B / 4 } else { B };
                    if d <= (reach as u64).pow(2) && bodies.contact(pasture, hunter.pos, goal) {
                        action.strike = true;
                        bodies.apply(BodyCommand::Remove(target));
                        hunter.chase = Chase {
                            fed: true,
                            next: now + REST,
                            ..Default::default()
                        };
                    } else {
                        action.target = Some(goal);
                        action.stalk = ambush && !hunter.chase.leapt && d > (3 * B as u64).pow(2);
                        if ambush && !action.stalk && !hunter.chase.leapt && hunter.grounded {
                            action.pounce = true;
                            hunter.chase.leapt = true;
                        }
                        if !action.stalk && d <= (12 * B as u64).pow(2) {
                            if let Some(c) = bodies.controllers.get_mut(&target) {
                                c.status.action.danger = Some(hunter.pos);
                            }
                        }
                    }
                    has_action = true;
                }
            }
            if has_action {
                if let Some(c) = bodies.controllers.get_mut(&hunter.id) {
                    if action.strike {
                        c.status.hunger = 0;
                    }
                    c.status.action = action;
                }
            }
            if let Some(idx) = hunter.state_idx {
                states[idx].chase = hunter.chase;
            } else if hunter.chase != Chase::default() {
                states.push(ChaseEntry {
                    id: hunter.id,
                    chase: hunter.chase,
                });
                inserted = true;
            }
        }
        if inserted {
            states.sort_unstable_by_key(|entry| entry.id);
        }
    }
}
