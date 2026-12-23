//! Una parcela por tick. La aparición solo examina la vecindad de la posición observada.
use super::{
    animal_body, location, Animal, Bodies, BodyCommand, Life, Pasture, Population, B, MAX_ACTIVE,
    WILD,
};
use crate::stream::profiles::Profile;
use std::sync::Arc;
use vx_core::sim::{behavior::distance_sq, body::State};
use vx_jobs::Coord2;

pub(super) const NEAR: u64 = vx_core::sim::schedule::L0_ENTER_BLOCKS as u64 * B as u64;
const REST: u64 = vx_core::sim::schedule::L0_LEAVE_BLOCKS as u64 * B as u64;
const SIDE: i32 = 5;
pub(super) const LAST_SERIAL: u32 = (1 << 24) - 1;

pub(super) fn hash(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

// Cada coordenada de parcela cabe en 19 bits (i32 / (256 * 32)). Los 24 bits
// inferiores nunca se reciclan. Cambiar el orden de carga no reasigna identidades.
pub(super) fn prefix([x, z]: Coord2) -> u64 {
    let axis = |v: i32| (i64::from(v) + (1 << 18)) as u64;
    WILD | (axis(x) << 43) | (axis(z) << 24)
}

pub(super) fn origin(id: u64) -> Coord2 {
    [43, 24].map(|shift| ((id >> shift) & 0x7ffff_u64) as i32 - (1 << 18))
}

/// El centro de origen se puede recuperar sin almacenar ni buscar la manada.
pub(super) fn center([x, z]: Coord2, random: u64) -> Coord2 {
    [
        x * 32 + 8 + (random & 15) as i32,
        z * 32 + 8 + ((random >> 4) & 15) as i32,
    ]
}

fn centered(cell: [i32; 3]) -> Option<[i32; 3]> {
    let [x, y, z] = cell;
    Some([
        x.checked_mul(B)?.checked_add(B / 2)?,
        y.checked_mul(B)?,
        z.checked_mul(B)?.checked_add(B / 2)?,
    ])
}

impl Population {
    pub(super) fn store(&mut self, record: Animal) {
        self.remote.index(&record);
        let old = self
            .sleeping
            .entry(location(record.feet))
            .or_default()
            .insert(record.id, record);
        self.resting += usize::from(old.is_none());
    }

    pub(super) fn visiting(player: [i32; 3], now: u64) -> Coord2 {
        let slot = (now % (SIDE * SIDE) as u64) as i32;
        let [x, z] = location(player);
        [x + slot % SIDE - SIDE / 2, z + slot / SIDE - SIDE / 2]
    }

    pub(super) fn update(
        &mut self,
        bodies: &mut Bodies,
        pasture: &Pasture<'_>,
        player: [i32; 3],
        now: u64,
    ) {
        let plot = Self::visiting(player, now);
        if plot.iter().any(|&v| !(-(1 << 18)..(1 << 18)).contains(&v)) {
            return;
        }
        // Los ID manuales preceden a todos los silvestres. En la partida
        // habitual no hay ninguno y basta consultar el tamaño del mapa.
        let manual = bodies.controllers.range(..WILD).count();
        let mut room = MAX_ACTIVE.saturating_sub(bodies.controllers.len() - manual);
        if room == 0 {
            return;
        }
        self.wake(plot, player, bodies, pasture, &mut room);
        if room == 0 || self.sleeping.contains_key(&plot) || self.remote.active.contains_key(&plot)
        {
            return;
        }
        if self.serials.contains_key(&plot) {
            self.breed(plot, bodies, pasture, room);
        } else {
            self.settle(plot, player, bodies, pasture, room);
        }
    }

    pub(super) fn retire(&mut self, bodies: &mut Bodies, pasture: &Pasture<'_>, player: [i32; 3]) {
        let mut remove = Vec::new();
        let mut grow = Vec::new();
        let mut surveyed = std::collections::BTreeSet::new();
        for (&id, c) in bodies.controllers.range(WILD..) {
            let Some(life) = c.status.life else { continue };
            let body = &bodies.active[&id];
            let profile = &c.status.profile;
            if life.health == 0 {
                remove.push(id);
            } else if distance_sq(body.feet(), player) > REST.pow(2)
                || matches!(body.state(), State::Waiting | State::Embedded)
            {
                if let Some(animal) = Animal::capture(bodies, id) {
                    let plot = location(animal.feet);
                    if surveyed.insert(plot) {
                        if let Some(field) = self.remote.fields.get_mut(&plot) {
                            // Un prado editado en L0 pierde sus raciones. Si falta
                            // la sección, se conserva la última observación válida.
                            field.retain(|&[x, y, z]| {
                                !pasture.blocks.is_loaded([x, y - 1, z])
                                    || !pasture.blocks.is_loaded([x, y, z])
                                    || pasture.surface([x, y, z]).is_some()
                            });
                        }
                    }
                    self.store(animal);
                }
                remove.push(id);
            } else if life.young
                && body.state() == State::Grounded
                && profile
                    .population
                    .as_ref()
                    .is_some_and(|r| life.age >= r.maturity)
            {
                grow.push(id);
            }
        }
        for id in remove {
            bodies.apply(BodyCommand::Remove(id));
        }
        for id in grow {
            // Una cría en un paso bajo aplaza el estirón hasta que quepa la caja adulta.
            let Some(body) = animal_body(
                bodies.active[&id].feet(),
                false,
                bodies.controllers[&id].status.profile.model,
            ) else {
                continue;
            };
            if bodies.fits(pasture, body) {
                bodies.active.insert(id, body);
                if let Some(c) = bodies.controllers.get_mut(&id) {
                    c.grow();
                }
                if let Some(rabbit) = bodies.rabbits.get_mut(&id) {
                    rabbit.set_juvenile(false);
                }
            }
        }
    }

    fn wake(
        &mut self,
        plot: Coord2,
        player: [i32; 3],
        bodies: &mut Bodies,
        pasture: &Pasture<'_>,
        room: &mut usize,
    ) {
        let Some(sleepers) = self.sleeping.get_mut(&plot) else {
            return;
        };
        let mut woken: Vec<(u64, vx_core::sim::body::Body)> = Vec::new();
        for (&id, a) in sleepers.iter() {
            if woken.len() >= (*room).min(8) {
                break;
            }
            if distance_sq(a.feet, player) > NEAR.pow(2) {
                continue;
            }
            if let Some(body) = animal_body(a.feet, a.life.young, a.profile.model) {
                if bodies.fits(pasture, body) {
                    woken.push((id, body));
                    continue;
                }
                // Si una edición ocupó el punto guardado, buscar el apoyo válido
                // más cercano de los ya conocidos. Sin sección se aplaza la vuelta.
                if !pasture.blocks.is_loaded(a.feet.map(|v| v.div_euclid(B))) {
                    continue;
                }
                let alternate = self
                    .remote
                    .fields
                    .get(&plot)
                    .into_iter()
                    .flatten()
                    .filter_map(|&cell| {
                        let feet = centered(cell)?;
                        if distance_sq(feet, player) > NEAR.pow(2)
                            || pasture.surface(cell).is_none()
                            || bodies
                                .active
                                .values()
                                .chain(woken.iter().map(|(_, b)| b))
                                .any(|b| distance_sq(b.feet(), feet) < (B as u64).pow(2))
                        {
                            return None;
                        }
                        let candidate = animal_body(feet, a.life.young, a.profile.model)?;
                        bodies.fits(pasture, candidate).then_some(candidate)
                    })
                    .min_by_key(|b| distance_sq(b.feet(), a.feet));
                if let Some(candidate) = alternate {
                    woken.push((id, candidate));
                }
            }
        }
        for (id, body) in woken {
            if let Some(mut a) = sleepers.remove(&id) {
                if a.feet != body.feet() {
                    a.velocity = [0; 3];
                }
                self.remote.special.remove(&id);
                self.resting -= 1;
                a.enter(bodies, self.seed, body);
                *room -= 1;
            }
        }
        if sleepers.is_empty() {
            self.sleeping.remove(&plot);
        }
    }

    fn settle(
        &mut self,
        plot: Coord2,
        player: [i32; 3],
        bodies: &mut Bodies,
        pasture: &Pasture<'_>,
        room: usize,
    ) {
        let random = hash(prefix(plot) ^ u64::from(self.seed));
        let [cx, cz] = center(plot, random);
        let py = player[1].div_euclid(B);
        let Some([x, _, z]) = centered([cx, py, cz]) else {
            return;
        };
        let horizontal = distance_sq([x, player[1], z], player);
        if horizontal > (44 * B as u64).pow(2) {
            return;
        }
        // Al volar, buscar hacia abajo hasta el borde de la esfera de activación.
        // Cada candidato se valida después con su propia distancia tridimensional.
        let reach = (NEAR.pow(2) - horizontal).isqrt() as i32;
        let low = player[1].saturating_sub(reach).div_euclid(B);
        let Some(cy) = pasture.highest_surface(cx, cz, low, py + 16) else {
            return;
        };
        let mut sites = Vec::with_capacity(25);
        for n in 0..25 {
            let index = (n * 7 + ((random >> 8) % 25) as i32) % 25;
            let x = cx + index % 5 - 2;
            let z = cz + index / 5 - 2;
            for y in [cy, cy + 1, cy - 1] {
                let Some(surface) = pasture.surface([x, y, z]) else {
                    continue;
                };
                if let Some(feet) = centered([x, y, z]) {
                    if distance_sq(feet, player) <= NEAR.pow(2) {
                        sites.push((feet, surface));
                    }
                }
                break;
            }
        }
        // Escoger entre perfiles compatibles en orden estable, con una rotación por semilla.
        let biome = self
            .world
            .map(|kind| vx_core::gen::biome::biome_at(kind, self.seed, cx, cy - 1, cz));
        let len = self.profiles.len();
        for i in 0..len {
            let profile = self.profiles[(((random >> 16) % len as u64) as usize + i) % len].clone();
            if profile.hunt.is_some() || profile.habitat.is_some_and(|b| Some(b) != biome) {
                continue;
            }
            let Some(r) = &profile.population else {
                continue;
            };
            let count =
                r.group_min + ((random >> 24) % (r.group_max - r.group_min + 1) as u64) as usize;
            let mut valid = sites.iter().filter(|(_, s)| r.surfaces.contains(s));
            if count > room || valid.clone().count() < r.min_food.max(count) {
                continue;
            }
            let existing = bodies
                .controllers
                .range(WILD..)
                .filter(|(id, c)| {
                    c.status.profile.name == profile.name
                        && location(bodies.active[id].feet()) == plot
                })
                .count();
            if existing + count > r.limit {
                continue;
            }
            // Solo posiciones observadas de hierba apta. La simulación lejana
            // comparte sus plazos de regeneración sin consultar ni retener vóxeles.
            self.remote.fields.insert(
                plot,
                valid
                    .clone()
                    .map(|(p, _)| p.map(|v| v.div_euclid(B)))
                    .collect(),
            );
            for &(feet, _) in valid.by_ref().take(count) {
                self.spawn(plot, bodies, &profile, feet, false);
            }
            // Los cazadores solo aparecen donde ya se ha establecido una población de presas.
            if count < room && random & 0x1000 != 0 {
                let hunter = self
                    .profiles
                    .iter()
                    .find(|p| p.hunt.is_some() && p.habitat == biome)
                    .cloned();
                if let Some(hunter) = hunter {
                    let Some(r) = &hunter.population else { return };
                    let wanted = (r.group_min
                        + (random >> 40) as usize % (r.group_max - r.group_min + 1))
                        .min(room - count)
                        .min(count.saturating_sub(1));
                    if count >= r.min_food && wanted >= r.group_min {
                        let mut added = 0;
                        for i in 0..16 {
                            let dx = [-1, 1, 0, 0][i % 4] * (6 + i as i32 / 4);
                            let dz = [0, 0, -1, 1][i % 4] * (6 + i as i32 / 4);
                            let Some(site) = (cy - 3..=cy + 3).rev().find_map(|y| {
                                let cell = [cx + dx, y, cz + dz];
                                let point = centered(cell)?;
                                (location(point) == plot
                                    && distance_sq(point, player) <= NEAR.pow(2)
                                    && pasture
                                        .surface(cell)
                                        .is_some_and(|s| r.surfaces.contains(&s))
                                    && self.world.is_some_and(|kind| {
                                        Some(vx_core::gen::biome::biome_at(
                                            kind,
                                            self.seed,
                                            cell[0],
                                            y - 1,
                                            cell[2],
                                        )) == biome
                                    }))
                                .then_some(point)
                            }) else {
                                continue;
                            };
                            if self.spawn(plot, bodies, &hunter, site, false) {
                                added += 1;
                            }
                            if added == wanted {
                                break;
                            }
                        }
                    }
                }
            }
            return;
        }
    }

    fn spawn(
        &mut self,
        plot: Coord2,
        bodies: &mut Bodies,
        profile: &Arc<Profile>,
        feet: [i32; 3],
        young: bool,
    ) -> bool {
        let Some(body) = animal_body(feet, young, profile.model) else {
            return false;
        };
        let Some(r) = &profile.population else {
            return false;
        };
        let serial = self.serials.entry(plot).or_default();
        if *serial == LAST_SERIAL {
            return false;
        }
        *serial += 1;
        let life = Life {
            age: if young { 0 } else { r.maturity },
            health: profile.species.health,
            young,
            cooldown: r.breeding_interval,
        };
        Animal {
            id: prefix(plot) | u64::from(*serial),
            life,
            profile: profile.clone(),
            hunger: if profile.hunt.is_some() && !young {
                12
            } else {
                0
            },
            subsecond: 0,
            feet,
            velocity: [0; 3],
        }
        .enter(bodies, self.seed, body);
        true
    }

    fn breed(&mut self, plot: Coord2, bodies: &mut Bodies, pasture: &Pasture<'_>, room: usize) {
        // Contar solo cuando hay algún adulto fértil. Una especie que alcanzó su cupo
        // no puede monopolizar la parcela e impedir las camadas de las demás.
        let mut candidates = Vec::new();
        let mut pairs = Vec::new();
        for (&id, c) in bodies.controllers.range(WILD..) {
            let Some(life) = c.status.life else { continue };
            if c.status.sleeping
                || life.young
                || life.cooldown > 0
                || life.health == 0
                || c.status.hunger >= 30
            {
                continue;
            }
            let body = &bodies.active[&id];
            if body.state() != State::Grounded
                || body.touched_water()
                || location(body.feet()) != plot
            {
                continue;
            }
            let name = c.status.profile.name.as_str();
            if pairs.iter().any(|&(_, _, _, kind)| kind == name) {
                continue;
            }
            if let Some(&(other, feet, _)) = candidates.iter().find(|&&(_, feet, kind)| {
                kind == name && distance_sq(feet, body.feet()) <= (8 * B as u64).pow(2)
            }) {
                pairs.push((other, id, feet, name));
            } else {
                candidates.push((id, body.feet(), name));
            }
        }
        if pairs.is_empty() {
            return;
        }
        let mut counts = std::collections::BTreeMap::new();
        let mut prey = 0;
        for (&id, c) in bodies.controllers.range(WILD..) {
            if location(bodies.active[&id].feet()) == plot {
                *counts
                    .entry(c.status.profile.name.as_str())
                    .or_insert(0usize) += 1;
                prey += usize::from(c.status.profile.hunt.is_none());
            }
        }
        let Some((a, b, feet, profile, count)) =
            pairs.into_iter().find_map(|(a, b, feet, name)| {
                let profile = &bodies.controllers[&a].status.profile;
                let r = profile.population.as_ref()?;
                let count = counts[name];
                (count < r.limit
                    && (profile.hunt.is_none() || prey >= r.min_food.saturating_mul(count + 1)))
                .then(|| (a, b, feet, profile.clone(), count))
            })
        else {
            return;
        };
        let Some(r) = &profile.population else { return };
        let random =
            hash(a ^ b.rotate_left(17) ^ u64::from(self.seed) ^ u64::from(self.serials[&plot]));
        let litter = (1 + (random % r.litter_max as u64) as usize)
            .min(room)
            .min(r.limit.saturating_sub(count));
        if litter == 0 {
            return;
        }
        let [x, y, z] = feet.map(|v| v.div_euclid(B));
        let mut sites = Vec::new();
        for dz in -2..=2 {
            for dx in -2..=2 {
                let cell = [x + dx, y, z + dz];
                let Some(pos) = centered(cell) else { continue };
                if location(pos) == plot
                    && pasture
                        .surface(cell)
                        .is_some_and(|s| r.surfaces.contains(&s))
                {
                    sites.push(pos);
                }
            }
        }
        if sites.len() < r.min_food.max(litter + 2) {
            return;
        }
        let mut born = 0;
        for pos in sites {
            if !bodies
                .active
                .values()
                .any(|other| distance_sq(pos, other.feet()) < (B as u64).pow(2))
                && self.spawn(plot, bodies, &profile, pos, true)
            {
                born += 1;
                if born == litter {
                    break;
                }
            }
        }
        if born > 0 {
            for id in [a, b] {
                if let Some(life) = bodies
                    .controllers
                    .get_mut(&id)
                    .and_then(|c| c.status.life.as_mut())
                {
                    life.cooldown = r.breeding_interval;
                }
            }
        }
    }
}
