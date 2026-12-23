//! F10.3. Ejecuta intenciones en la fase de entidades, después del agua y de las ediciones.
use super::profiles::{self, Catalog, Profile};
use super::simulation::SimulationCommand;
use super::wildlife::{Action, Life, Pasture, Roam};
use super::Streamer;
use std::sync::Arc;
use vx_core::sim::behavior::{distance_sq, steer, Intent, Mind, Senses};
use vx_core::sim::body::navigation::{Navigation, Route, Waypoint};
use vx_core::sim::body::{Body, State, Terrain};
use vx_core::sim::{FIXED_ONE as B, TICK_HZ};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug)]
pub(super) struct Status {
    pub id: u64,
    pub profile: Arc<Profile>,
    pub mind: Option<Mind>,
    pub hunger: u8,
    pub sleeping: bool,
    pub life: Option<Life>,
    pub action: Action,
}

impl Status {
    fn state(&self) -> &str {
        if self.action.feeding {
            return "comer";
        }
        if self.action.strike {
            return "capturar";
        }
        if self.action.danger.is_some() {
            return "huir";
        }
        if self.action.stalk {
            return "acechar";
        }
        if self.action.target.is_some() {
            return "perseguir";
        }
        match (&self.profile.behavior, self.mind) {
            (Some(b), Some(m)) if !self.sleeping => &b.states[m.state()],
            (Some(_), _) => "en pausa",
            _ => "sin IA",
        }
    }
}

pub(super) struct Controller {
    pub status: Status,
    pub(super) roam: Roam,
    pub(super) age: u32,
    pub(super) eating: u32,
    goal: Option<[i32; 3]>,
    motion: Motion,
}

#[derive(Default)]
struct Motion {
    blocked: [i32; 2],
    jumped: bool,
    pending: bool,
    route: Option<Route>,
}

impl Controller {
    pub fn new(id: u64, profile: Arc<Profile>) -> Self {
        let mind = profile.behavior.as_ref().map(|b| b.machine.start());
        Self {
            roam: Roam::new(id, 0),
            status: Status {
                id,
                profile,
                mind,
                hunger: 0,
                sleeping: false,
                life: None,
                action: Action::default(),
            },
            age: 0,
            eating: 0,
            goal: None,
            motion: Motion::default(),
        }
    }

    pub fn accept(&mut self, route: Route) {
        self.motion = Motion {
            route: Some(route),
            ..Motion::default()
        };
    }

    pub(super) fn grow(&mut self) {
        if let Some(life) = &mut self.status.life {
            life.young = false;
        }
        self.motion = Motion::default();
        self.goal = None;
        self.eating = 0;
    }

    pub fn step(
        &mut self,
        body: &mut Body,
        terrain: &mut impl Terrain,
        pasture: &mut Pasture<'_>,
        player: Option<[i32; 3]>,
        tick: u64,
        navigation: &mut Navigation,
    ) {
        let Status {
            id,
            profile,
            mind,
            hunger,
            sleeping,
            life,
            action,
        } = &mut self.status;
        let species = &profile.species;
        self.roam.sniffing = false;
        if life.is_none() && mind.is_none() {
            advance(body, terrain, species.can_swim);
            return;
        }
        let feet = body.feet();
        let distance = player.map(|p| distance_sq(feet, p));
        // El cuerpo silvestre permanece en L0 hasta la salida con histéresis.
        let active_radius = if life.is_some() {
            u64::from(vx_core::sim::schedule::L0_LEAVE_BLOCKS) * B as u64
        } else {
            species.detection_radius.max(48 * B) as u64
        };
        *sleeping = matches!(body.state(), State::Waiting | State::Embedded)
            || (!species.keep_simulation_active
                && distance.is_none_or(|d| d > active_radius.pow(2)));
        if *sleeping {
            body.walk([0, 0]);
            self.roam.clear();
            self.goal = None;
            self.eating = 0;
            self.motion = Motion::default();
            advance(body, terrain, species.can_swim);
            return;
        }
        if let Some(life) = life {
            life.advance(profile, hunger, &mut self.age, 1);
        } else if self.age + 1 == TICK_HZ {
            self.age = 0;
            *hunger = hunger.saturating_add(1).min(100);
        } else {
            self.age += 1;
        }
        let (Some(brain), Some(mind)) = (&profile.behavior, mind) else {
            advance(body, terrain, species.can_swim);
            return;
        };
        let grounded = body.state() == State::Grounded;
        let graze = || grounded && pasture.available(feet);
        let food = brain.machine.observes_food(mind).then(graze);
        let senses = Senses {
            player_distance_sq: distance,
            food_here: food.unwrap_or(false),
            in_water: body.touched_water(),
        };
        let intent = if action.danger.is_some() {
            Intent::Flee
        } else if action.target.is_some() {
            Intent::Follow
        } else if action.strike || action.resting {
            *mind = brain.machine.start();
            Intent::Idle
        } else {
            brain.machine.decide(mind, species, senses, *hunger)
        };
        if action.pounce {
            body.jump(species.jump_height.min((B / 2) as u16));
        }
        let food_here =
            matches!(intent, Intent::MoveTo | Intent::Eat) && food.unwrap_or_else(graze);
        if intent != Intent::MoveTo {
            self.goal = None;
        }
        if intent != Intent::Eat {
            self.eating = 0;
        }
        if matches!(intent, Intent::Wander | Intent::Patrol) {
            self.motion = Motion::default();
            self.roam.walk(body, terrain, species, intent, tick);
            return;
        }
        self.roam.clear();
        self.roam.sniffing = intent == Intent::Sniff && grounded;
        let target = match intent {
            Intent::Flee => action.danger.or(player),
            Intent::Follow if action.target.is_some() => action.target,
            Intent::Follow => player.filter(|_| {
                senses.sees_player(species)
                    && distance.is_some_and(|d| d > (3 * B as u64 / 2).pow(2))
            }),
            Intent::MoveTo if !food_here => {
                // Repartir las consultas de suelo entre ticks. El recorrido directo se valida
                // cada paso por la misma física que usa una orden de consola.
                if tick.wrapping_add(*id) % 10 == 0 && body.state() == State::Grounded {
                    let radius = species.detection_radius;
                    self.goal = nearest_grass(pasture, feet, radius).or_else(|| {
                        // Solo la fauna con raciones agotables amplía la búsqueda. Conserva
                        // el destino lejano hasta acercarse o perder la ración.
                        life.as_ref()?;
                        self.goal.filter(|&p| pasture.available(p)).or_else(|| {
                            let round = tick.wrapping_add(*id) / 10;
                            distant_grass(pasture, feet, radius, round)
                        })
                    });
                }
                self.goal
            }
            Intent::Eat if food_here => {
                self.eating += 1;
                if self.eating == TICK_HZ {
                    pasture.consume(feet);
                    *hunger = 0;
                    self.eating = 0;
                }
                None
            }
            _ => {
                self.eating = 0;
                None
            }
        };
        let motion = &mut self.motion;
        let Some(target) = target else {
            *motion = Motion::default();
            // Al reposar sobre suelo, descartar la fracción de paso anterior.
            // El siguiente paseo arranca igual antes y después de guardar.
            if body.state() == State::Grounded {
                body.set_velocity([0; 3]);
            } else {
                body.walk([0; 2]);
            }
            advance(body, terrain, species.can_swim);
            return;
        };
        let waypoint = motion
            .route
            .as_mut()
            .map_or(Waypoint::Direct, |r| r.next(body, intent, target));
        let speed = if action.stalk {
            species.speed / 4
        } else {
            species.speed
        };
        let mut walk = match waypoint {
            Waypoint::Walk(p) => steer(feet, p, speed, false),
            Waypoint::Wait => [0; 2],
            Waypoint::Direct => {
                motion.route = None;
                steer(feet, target, speed, intent == Intent::Flee)
            }
        };
        // En diagonal la caja se desliza por la pared. Basta que siga intentando
        // avanzar contra la cara que detuvo uno de los dos ejes.
        if (0..2).any(|i| motion.blocked[i] * walk[i] > 0) {
            let gravity = terrain.gravity_at(body.position());
            if body.state() == State::Grounded || body.swimming() || gravity == 0 {
                if !motion.jumped && gravity != 0 && body.jump(species.jump_height) {
                    motion.jumped = true;
                } else if !body.swimming() || body.velocity()[1] == 0 {
                    motion.pending = true;
                }
            }
        } else if body.state() == State::Grounded || body.swimming() {
            motion.jumped = false;
        }
        if motion.pending {
            walk = [0; 2];
        }
        body.walk(walk);
        let before = *body;
        advance(body, terrain, species.can_swim);
        // Si la caja iba a entrar en agua, repetir solo la componente vertical.
        if !species.can_swim && !before.touched_water() && body.touched_water() && walk != [0; 2] {
            *body = before;
            body.walk([0; 2]);
            body.step(terrain);
            motion.pending = true;
        }
        if motion.pending {
            motion.route = None;
            if !matches!(body.state(), State::Waiting | State::Embedded) {
                navigation.request(
                    *id,
                    body,
                    species,
                    intent,
                    target,
                    terrain.gravity_at(body.position()),
                );
            }
            return;
        }
        let [vx, _, vz] = body.velocity();
        motion.blocked = std::array::from_fn(|i| {
            if [vx, vz][i] == 0 {
                walk[i].signum()
            } else {
                0
            }
        });
    }
}

pub(super) fn advance(body: &mut Body, terrain: &mut impl Terrain, swims: bool) {
    if swims {
        body.step_swimmer(terrain);
    } else {
        body.step(terrain);
    }
}

// Una franja por consulta cubre la periferia sin recorrer un disco de 25 × 25.
// A lo sumo 25 candidatos adicionales. El ciclo completo dura como máximo 12,5 s.
fn distant_grass(
    pasture: &Pasture<'_>,
    feet: [i32; 3],
    radius: i32,
    round: u64,
) -> Option<[i32; 3]> {
    let range = (radius / B).min(12);
    if range <= 4 {
        return None;
    }
    let [x, y, z] = feet.map(|v| v.div_euclid(B));
    let dz = (round % (2 * range + 1) as u64) as i32 - range;
    let center = |v: i32| v.checked_mul(B)?.checked_add(B / 2);
    let cz = center(z + dz)?;
    (-range..=range)
        .filter_map(|dx| {
            if dx.abs() <= 4 && dz.abs() <= 4 {
                return None;
            }
            let p = [center(x + dx)?, y * B, cz];
            let d = distance_sq(feet, p);
            (d <= (radius as u64).pow(2) && pasture.available(p)).then_some((d, p))
        })
        .min()
        .map(|(_, p)| p)
}

fn nearest_grass(pasture: &Pasture<'_>, feet: [i32; 3], radius: i32) -> Option<[i32; 3]> {
    let [x, y, z] = feet.map(|v| v.div_euclid(B));
    let mut best: Option<(u64, [i32; 3])> = None;
    let range = (radius / B).min(4);
    // Buscar desde los pies hacia fuera. En empates se conserva el orden
    // original (z, x). El borde del siguiente anillo queda al menos a
    // (anillo + 1/2) bloques incluso con los pies en un extremo de la celda.
    for ring in 0..=range {
        for dz in -ring..=ring {
            for dx in -ring..=ring {
                if dz.abs() != ring && dx.abs() != ring {
                    continue;
                }
                let center = |v: i32| v.checked_mul(B)?.checked_add(B / 2);
                let (Some(cx), Some(cz)) = (center(x + dx), center(z + dz)) else {
                    continue;
                };
                let candidate = [cx, y * B, cz];
                let dist = distance_sq(feet, candidate);
                if dist > (radius as u64).pow(2)
                    || best.is_some_and(|(d, [bx, _, bz])| (dist, cz, cx) >= (d, bz, bx))
                {
                    continue;
                }
                if pasture.available(candidate) {
                    best = Some((dist, candidate));
                }
            }
        }
        if best.is_some_and(|(d, _)| d < ((ring * B + B / 2) as u64).pow(2)) {
            break;
        }
    }
    best.map(|(_, p)| p)
}

#[test]
fn pasto_por_anillos_conserva_el_desempate_incluso_en_bordes() {
    use crate::stream::blocks::BlockCommand;
    use crate::stream::simulation::{Simulation, SimulationCommand};
    use vx_core::sim::tick;
    let mut sim = Simulation::new();
    let section = vx_core::Section::from_fn(|x, y, z| {
        if y == 0 && (x + z * 3) % 7 == 0 {
            vx_core::GRASS
        } else {
            vx_core::AIR
        }
    });
    tick(
        &mut sim,
        0,
        &[SimulationCommand::Blocks(BlockCommand::Load {
            coord: [-1, 0, -1],
            base: Arc::new(section),
            generated: None,
            player: None,
        })],
    );
    let pasture = Pasture {
        blocks: &sim.blocks,
        water: None,
        farm: &Default::default(),
        now: 0,
        reserve: None,
    };
    for x in [-17 * B, -17 * B + 1, -16 * B - 1, -16 * B + B / 2] {
        for z in -20..-12 {
            let feet = [x, B, z * B];
            for radius in [B, 2 * B, 4 * B] {
                let mut candidates = Vec::new();
                for k in -24..=-8 {
                    for i in -21..=-12 {
                        let point = [i * B + B / 2, B, k * B + B / 2];
                        let dist = distance_sq(feet, point);
                        if dist <= (radius as u64).pow(2) && pasture.available(point) {
                            candidates.push((dist, point));
                        }
                    }
                }
                let expected = candidates
                    .into_iter()
                    .min_by_key(|(d, _)| *d)
                    .map(|(_, p)| p);
                assert_eq!(nearest_grass(&pasture, feet, radius), expected);
            }
        }
    }
}

/// La UI conserva los perfiles compilados de esta sesión. No se lee disco durante el tick.
#[derive(Default)]
pub(super) struct BehaviorHost {
    catalog: Option<Catalog>,
    pub reports: Vec<Status>,
    last_player: Option<([i32; 3], u64)>,
}

impl Streamer {
    pub(crate) fn wildlife_enabled(&self) -> bool {
        self.sim.as_ref().is_some_and(|h| h.wildlife.enabled)
    }

    pub(crate) fn wildlife_summary(&self) -> String {
        let Some(host) = self.sim.as_ref().filter(|h| h.wildlife.enabled) else {
            return "Fauna silvestre desactivada".into();
        };
        let mut total = 0;
        let mut young = 0;
        let mut species = std::collections::BTreeMap::new();
        for s in &host.behavior.reports {
            if let Some(life) = s.life {
                total += 1;
                young += usize::from(life.young);
                let label = match s.profile.name.as_str() {
                    "rabbit" => "conejo",
                    "wolf" => "lobo",
                    "lynx" => "lince",
                    custom => custom,
                };
                species.entry(label).or_insert((0usize, s.id)).0 += 1;
            }
        }
        let levels = host.wildlife.levels;
        let mut summary = format!("{total} silvestres cerca · {young} crías");
        use std::fmt::Write;
        for (name, (count, id)) in species {
            let _ = write!(summary, " · {name} ×{count} (ID {id})");
        }
        let _ = write!(
            summary,
            " · L1 {} · L2 {} en {} cohortes · L3 {} · {} parcelas ancladas",
            levels.individuals, levels.grouped, levels.cohorts, levels.resting, levels.anchored
        );
        summary
    }

    pub(crate) fn assign_profile(&mut self, id: u64, name: &str) -> Result<(), String> {
        let host = self.ensure_sim()?;
        if host.behavior.catalog.is_none() {
            host.behavior.catalog = Some(profiles::load()?);
        }
        let profile = host
            .behavior
            .catalog
            .as_ref()
            .and_then(|c| c.get(name))
            .ok_or_else(|| format!("Perfil desconocido {name}"))?
            .clone();
        if !host.send(SimulationCommand::Assign(id, profile)) {
            return Err("Simulación no disponible".into());
        }
        Ok(())
    }

    pub(crate) fn behavior_player(&mut self, position: [f64; 3]) {
        let Some(host) = &mut self.sim else { return };
        if !host.wildlife.enabled && !host.behavior.reports.iter().any(|s| s.mind.is_some()) {
            return;
        }
        let tick = host.last_tick();
        let p = position.map(|v| (v * f64::from(B)).round() as i32);
        if host
            .behavior
            .last_player
            .is_some_and(|(prev, at)| prev == p || at == tick)
        {
            return;
        }
        if host.send(SimulationCommand::Observer(p)) {
            host.behavior.last_player = Some((p, tick));
        }
    }

    pub(crate) fn describe_behavior(&self, id: u64) -> Option<String> {
        let reports = &self.sim.as_ref()?.behavior.reports;
        let status = &reports[reports.binary_search_by_key(&id, |s| s.id).ok()?];
        if let Some(life) = status.life {
            return Some(format!(
                "{} · {} · {} · {} s · vida {}/{} · hambre {}/100",
                status.profile.name,
                status.state(),
                if life.young { "cría" } else { "adulto" },
                life.age,
                life.health,
                status.profile.species.health,
                status.hunger
            ));
        }
        Some(format!(
            "{} · {} · vida máx. {} · hambre {}/100",
            status.profile.name,
            status.state(),
            status.profile.species.health,
            status.hunger
        ))
    }
}
