//! F10.5. La población silvestre pertenece a la simulación, al margen del generador y del dibujo.
mod anchors;
mod benchmark;
mod hunt;
pub(super) use hunt::Action;
mod pasture;
mod population;
mod regional;
mod roam;
pub(super) use roam::Roam;
mod storage;

use super::blocks::BlockAuthority;
use super::bodies::{Bodies, BodyCommand};
use super::farm::Farm;
use super::profiles::Hunt;
use super::profiles::{PopulationRules, Profile};
use super::rabbits::{coat_index, Rabbit};
use super::sim::SimWorld;
pub(super) use pasture::Pasture;
use pasture::Reserve;
use std::collections::BTreeMap;
use std::sync::Arc;
pub(super) use storage::Host;
use vx_core::sim::body::Body;
use vx_core::sim::FIXED_ONE as B;
use vx_jobs::Coord2;
use vx_render::AnimalModel;

#[cfg(test)]
mod tests;

/// El bit alto distingue individuos silvestres de los ID manuales de la consola.
pub(crate) const WILD: u64 = 1 << 63;
const MAX_ACTIVE: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Life {
    pub age: u32,
    pub health: u16,
    pub young: bool,
    cooldown: u32,
}

impl Life {
    /// El mismo reloj entero en cuerpos y cohortes. La fase se conserva al cambiar de nivel.
    pub(super) fn advance(&mut self, profile: &Profile, hunger: &mut u8, phase: &mut u32, dt: u32) {
        *phase += dt;
        while *phase >= vx_core::sim::TICK_HZ {
            *phase -= vx_core::sim::TICK_HZ;
            if profile.hunt.is_none() || self.age.is_multiple_of(8) {
                *hunger = hunger.saturating_add(1).min(100);
            }
            if let Some(rules) = &profile.population {
                self.second(rules, *hunger);
            }
        }
    }

    pub(super) fn second(&mut self, rules: &PopulationRules, hunger: u8) {
        self.age = self.age.saturating_add(1);
        self.cooldown = self.cooldown.saturating_sub(1);
        if hunger == 100 {
            self.health = self.health.saturating_sub(rules.starvation_damage);
        }
        if self.age >= rules.lifespan {
            self.health = 0;
        }
    }
}

#[derive(Clone)]
struct Animal {
    id: u64,
    profile: Arc<Profile>,
    feet: [i32; 3],
    velocity: [i32; 3],
    life: Life,
    hunger: u8,
    subsecond: u32,
}

fn location([x, _, z]: [i32; 3]) -> Coord2 {
    [x, z].map(|v| v.div_euclid(32 * B))
}

fn animal_body([x, y, z]: [i32; 3], young: bool, model: AnimalModel) -> Option<Body> {
    let size = super::rabbits::size(model, young);
    Body::new(
        [x.checked_sub(size[0] / 2)?, y, z.checked_sub(size[2] / 2)?],
        size,
    )
}

#[cfg(test)]
fn rabbit_body(feet: [i32; 3], young: bool) -> Option<Body> {
    animal_body(feet, young, AnimalModel::Rabbit)
}

impl Animal {
    fn capture(bodies: &Bodies, id: u64) -> Option<Self> {
        let controller = bodies.controllers.get(&id)?;
        let status = &controller.status;
        let body = bodies.active.get(&id)?;
        Some(Self {
            id,
            profile: status.profile.clone(),
            feet: body.feet(),
            velocity: body.velocity(),
            life: status.life?,
            hunger: status.hunger,
            subsecond: controller.age,
        })
    }

    fn enter(self, bodies: &mut Bodies, seed: u32, mut body: Body) {
        body.set_velocity(self.velocity);
        let facing = match self.id % 4 {
            0 => [1, 0],
            1 => [0, 1],
            2 => [-1, 0],
            _ => [0, -1],
        };
        let layers = if self.profile.model == AnimalModel::Rabbit {
            3
        } else {
            4
        };
        let mut rabbit = Rabbit::new(self.id, body, coat_index(seed, self.id, layers), facing);
        rabbit.model = self.profile.model;
        rabbit.set_juvenile(self.life.young);
        bodies.rabbits.insert(self.id, rabbit);
        bodies.active.insert(self.id, body);
        let mut controller = super::behavior::Controller::new(self.id, self.profile);
        controller.roam = Roam::new(self.id, seed);
        controller.status.hunger = self.hunger;
        controller.status.life = Some(self.life);
        controller.age = self.subsecond;
        bodies.controllers.insert(self.id, controller);
    }
}

#[derive(Clone, Default)]
struct Population {
    seed: u32,
    world: Option<vx_core::gen::WorldKind>,
    profiles: Vec<Arc<Profile>>,
    // Un contador por parcela explorada. Una parcela vacía no se repuebla al recargarla.
    serials: BTreeMap<Coord2, u32>,
    sleeping: BTreeMap<Coord2, BTreeMap<u64, Animal>>,
    resting: usize,
    remote: regional::Remote,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Counts {
    pub paths: usize,
    pub waiting: usize,
    pub individuals: usize,
    pub grouped: usize,
    pub cohorts: usize,
    pub resting: usize,
    pub anchored: usize,
}

#[derive(Clone, Default)]
pub(super) struct Wildlife {
    pub levels: Counts,
    population: Population,
    food: Reserve,
    now: u64,
    frozen: bool,
    hunters: hunt::Hunting,
    trial: Option<Box<benchmark::Trial>>,
}

impl Wildlife {
    pub(super) fn enabled(&self) -> bool {
        !self.population.profiles.is_empty()
    }

    pub(super) fn step(
        &mut self,
        bodies: &mut Bodies,
        blocks: &BlockAuthority,
        water: Option<&SimWorld>,
        farm: &Farm,
        tick: u64,
    ) {
        if self.frozen {
            return;
        }
        let enabled = self.enabled();
        if enabled {
            self.now = self.now.saturating_add(1);
            self.food.restore(self.now);
            if let Some(player) = bodies.player {
                if self
                    .now
                    .is_multiple_of(vx_core::sim::schedule::RELEVEL_PERIOD)
                {
                    let local = Pasture {
                        blocks,
                        water,
                        farm,
                        now: self.now,
                        reserve: None,
                    };
                    self.population.retire(bodies, &local, player);
                    self.population
                        .relevel(bodies, player, &mut self.food, self.now);
                }
                self.population.recall(player, &mut self.food, self.now);
            }
            self.population.advance_regions(&mut self.food, self.now);
        }
        let mut pasture = Pasture {
            blocks,
            water,
            farm,
            now: self.now,
            reserve: enabled.then_some(&mut self.food),
        };
        if enabled {
            if let Some(player) = bodies.player {
                if self.trial.is_none() {
                    self.population.update(bodies, &pasture, player, self.now);
                }
                self.hunters.update(bodies, &pasture, player, self.now);
                if let Some(trial) = &mut self.trial {
                    trial.fill(bodies, &pasture, player, &mut self.population);
                }
            }
        }
        bodies.step(&mut pasture, tick);
        if enabled
            && (self.now == 1
                || self
                    .now
                    .is_multiple_of(vx_core::sim::schedule::RELEVEL_PERIOD))
        {
            self.levels = self.population.counts();
        }
        let nav = bodies.navigation.stats;
        self.levels.paths = nav.local + nav.searched;
        self.levels.waiting = nav.waiting;
    }

    fn snapshot(&self, bodies: &Bodies) -> Self {
        let mut save = self.clone();
        for &id in bodies.controllers.range(WILD..).map(|(id, _)| id) {
            if let Some(record) = Animal::capture(bodies, id) {
                save.population.store(record);
            }
        }
        save
    }
}
