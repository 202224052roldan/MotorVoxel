//! F10.7. El registro se mueve entre cuerpos, grupos lógicos y reposo.
//! Ninguna de las funciones de avance recibe una autoridad de bloques.
use super::{
    anchors, location,
    pasture::Cell,
    population::{hash, prefix, NEAR},
    Animal, Bodies, Population, Reserve, B,
};
use std::collections::{BTreeMap, BTreeSet};
use vx_core::sim::{
    behavior::distance_sq,
    schedule::{Level, L2_ENTER_BLOCKS},
    TICK_HZ,
};
use vx_jobs::Coord2;

mod ecology;
mod nearby;
const SECOND: u64 = TICK_HZ as u64;
type Source = ([i32; 3], u32, usize);

#[derive(Clone, Default)]
pub(super) struct Remote {
    // Especies observadas en el hábitat. El último ejemplar puede morir antes
    // del siguiente pulso de inmigración. Guardar el perfil evita perder la especie.
    pub(super) native: BTreeMap<Coord2, Vec<std::sync::Arc<super::Profile>>>,
    pub(super) active: BTreeMap<Coord2, Region>,
    pub(super) fields: BTreeMap<Coord2, Vec<Cell>>,
    pub(super) special: BTreeMap<u64, Source>,
    due: [BTreeSet<Coord2>; TICK_HZ as usize],
    anchored: usize,
}

#[derive(Clone)]
pub(super) struct Region {
    pub(super) level: Level,
    pub(super) last: u64,
    groups: Vec<Cohort>,
}

// Las identidades y sus posiciones nunca se promedian. Solo los animales con
// el mismo reloj y estado vital comparten el cálculo. Un ancla siempre va sola.
#[derive(Clone)]
struct Cohort {
    first: Animal,
    rest: Vec<(u64, [i32; 3], [i32; 3])>,
}

impl Region {
    pub(super) fn new(level: Level, last: u64) -> Self {
        Self {
            level,
            last,
            groups: Vec::new(),
        }
    }

    pub(super) fn add(&mut self, a: Animal) {
        if self.level == Level::L2 && !a.profile.species.keep_simulation_active {
            if let Some(group) = self.groups.iter_mut().find(|g| {
                let b = &g.first;
                a.profile.name == b.profile.name
                    && a.life == b.life
                    && a.hunger == b.hunger
                    && a.subsecond == b.subsecond
            }) {
                group.rest.push((a.id, a.feet, a.velocity));
                return;
            }
        }
        self.groups.push(Cohort {
            first: a,
            rest: Vec::new(),
        });
    }

    pub(super) fn members(&self) -> impl Iterator<Item = Animal> + '_ {
        self.groups.iter().flat_map(|g| {
            std::iter::once(g.first.clone()).chain(g.rest.iter().map(|&(id, feet, velocity)| {
                Animal {
                    id,
                    feet,
                    velocity,
                    ..g.first.clone()
                }
            }))
        })
    }

    pub(super) fn len(&self) -> usize {
        self.groups.iter().map(|g| g.rest.len() + 1).sum()
    }
}

fn phase(plot: Coord2) -> u64 {
    hash(prefix(plot)) % SECOND
}

impl Remote {
    pub(super) fn index(&mut self, a: &Animal) {
        if a.profile.species.keep_simulation_active {
            self.special.insert(
                a.id,
                (
                    a.feet,
                    a.profile.simulation_radius,
                    a.profile.simulation_budget,
                ),
            );
        }
    }

    fn schedule(&mut self, plot: Coord2, level: Level, enable: bool) {
        let period = u64::from(level.period());
        if period == 0 {
            return;
        }
        for i in (phase(plot) % period..SECOND).step_by(period as usize) {
            let queue = &mut self.due[i as usize];
            if enable {
                queue.insert(plot);
            } else {
                queue.remove(&plot);
            }
        }
    }

    pub(super) fn insert(&mut self, plot: Coord2, region: Region) {
        self.schedule(plot, region.level, true);
        self.active.insert(plot, region);
    }

    fn selection(
        &self,
        bodies: &Bodies,
        sleeping: &BTreeMap<Coord2, BTreeMap<u64, Animal>>,
    ) -> BTreeSet<Coord2> {
        let local = bodies.controllers.iter().filter_map(|(&id, c)| {
            let p = &c.status.profile;
            p.species.keep_simulation_active.then(|| {
                (
                    id,
                    bodies.active[&id].feet(),
                    p.simulation_radius,
                    p.simulation_budget,
                )
            })
        });
        let far = self
            .special
            .iter()
            .map(|(&id, &(feet, radius, budget))| (id, feet, radius, budget));
        let mut sources: Vec<_> = local.take(16).chain(far.take(16)).collect();
        sources.sort_unstable_by_key(|s| s.0);
        sources.truncate(16);
        anchors::select(sources, |plot| {
            sleeping.contains_key(&plot) || self.active.contains_key(&plot)
        })
    }
}

impl Population {
    pub(super) fn counts(&self) -> super::Counts {
        let mut result = super::Counts {
            resting: self.resting,
            anchored: self.remote.anchored,
            ..Default::default()
        };
        for r in self.remote.active.values() {
            if r.level == Level::L1 {
                result.individuals += r.len();
            } else {
                result.cohorts += r.groups.len();
                result.grouped += r.len();
            }
        }
        result
    }

    // Vaciar el tiempo pendiente antes de transferir la propiedad de los ID.
    fn unpack(&mut self, plot: Coord2, food: &mut Reserve, until: u64) {
        let Some(mut region) = self.remote.active.remove(&plot) else {
            return;
        };
        self.remote.schedule(plot, region.level, false);
        self.evolve(plot, &mut region, food, until);
        for a in region.members() {
            self.store(a);
        }
    }

    pub(super) fn recall(&mut self, player: Cell, food: &mut Reserve, now: u64) {
        let plot = Self::visiting(player, now);
        let Some(level) = self.remote.active.get(&plot).and_then(|r| {
            r.members()
                .any(|a| distance_sq(a.feet, player) <= NEAR.pow(2))
                .then_some(r.level)
        }) else {
            return;
        };
        self.transfer(plot, level, player, food, now);
    }

    pub(super) fn relevel(&mut self, bodies: &Bodies, player: Cell, food: &mut Reserve, now: u64) {
        let selected = self.remote.selection(bodies, &self.sleeping);
        self.remote.anchored = selected.len();
        if self.remote.active.is_empty() && self.sleeping.is_empty() {
            return;
        }
        let mut plots: BTreeSet<_> = selected
            .iter()
            .copied()
            .filter(|p| self.sleeping.contains_key(p))
            .collect();
        plots.extend(self.remote.active.keys().copied());
        // El coste de explorar un mundo grande no depende del total de durmientes.
        let [x, z] = location(player);
        let reach = L2_ENTER_BLOCKS as i32 / 32 + 1;
        if !self.sleeping.is_empty() {
            for px in x - reach..=x + reach {
                plots.extend(
                    self.sleeping
                        .range([px, z - reach]..=[px, z + reach])
                        .map(|(&p, _)| p),
                );
            }
        }
        for plot in plots {
            let current = self.remote.active.get(&plot).map_or(Level::L3, |r| r.level);
            let [px, pz] = plot.map(|v| v * (32 * B) + 16 * B);
            let distance = distance_sq([px, player[1], pz], player);
            let mut level = Level::next(current, Some(i128::from(distance))).max(Level::L1);
            if selected.contains(&plot) {
                level = level.min(Level::L2);
            }
            if level == current && !self.sleeping.contains_key(&plot) {
                continue;
            }
            self.transfer(plot, level, player, food, now);
        }
    }

    fn transfer(&mut self, plot: Coord2, level: Level, player: Cell, food: &mut Reserve, now: u64) {
        self.unpack(plot, food, now - 1);
        if level == Level::L3 {
            return;
        }
        let Some(mut group) = self.sleeping.remove(&plot) else {
            return;
        };
        let mut region = Region::new(level, now - 1);
        group.retain(|_, a| {
            if distance_sq(a.feet, player) <= NEAR.pow(2) {
                return true;
            }
            if level == Level::L2 && self.remote.fields.contains_key(&plot) {
                let native = self.remote.native.entry(plot).or_default();
                if let Err(i) =
                    native.binary_search_by_key(&a.profile.name.as_str(), |p| p.name.as_str())
                {
                    native.insert(i, a.profile.clone());
                }
            }
            region.add(a.clone());
            false
        });
        if !group.is_empty() {
            self.sleeping.insert(plot, group);
        }
        if !region.groups.is_empty() {
            self.resting -= region.len();
            self.remote.insert(plot, region);
        }
    }

    pub(super) fn advance_regions(&mut self, food: &mut Reserve, now: u64) {
        let slot = (now % SECOND) as usize;
        let mut due = std::mem::take(&mut self.remote.due[slot]);
        due.retain(|&plot| {
            let Some(mut region) = self.remote.active.remove(&plot) else {
                return false;
            };
            self.evolve(plot, &mut region, food, now);
            if region.groups.is_empty() {
                self.remote.schedule(plot, region.level, false);
                return false;
            }
            self.remote.active.insert(plot, region);
            true
        });
        self.remote.due[slot] = due;
    }
}
