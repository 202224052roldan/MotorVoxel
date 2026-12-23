//! Interacciones entre grupos de una parcela. Solo se separan los individuos
//! para resolver una disputa por alimento, una captura o una camada.
use super::super::{pasture::REGROW, population::LAST_SERIAL, Life};
use super::{
    hash, phase, prefix, Animal, BTreeMap, Cell, Coord2, Population, Region, Reserve, B, SECOND,
};
use vx_core::sim::{behavior::distance_sq, schedule::Level};

// Paso trófico de cinco segundos. Redondeo estocástico reproducible en 16.16.
// K es local y se limita por el perfil y los sitios conocidos de la parcela.
const ONE: u64 = 1 << 16;
const GROWTH: u64 = 35 * ONE / 100;
const ENCOUNTER: u64 = 80 * ONE / 100;
const ATTRITION: u64 = 4 * ONE / 100;

fn quota(rate: u64, random: u64) -> usize {
    (rate / ONE) as usize + usize::from(random % ONE < rate % ONE)
}

struct Balance {
    grazers: usize,
    captures: usize,
    predators: usize,
    losses: usize,
}

fn balance(x: u64, y: u64, capacity: u64, draw: u64) -> Balance {
    let k = capacity.max(1);
    let births = GROWTH * x * k.saturating_sub(x) / k;
    let encounters = ENCOUNTER * x * y / k;
    let recruitment = encounters / 4;
    let mortality = ATTRITION * y;
    Balance {
        grazers: quota(births, draw >> 16),
        captures: quota(encounters, draw),
        predators: quota(recruitment.saturating_sub(mortality), draw >> 32),
        losses: quota(mortality.saturating_sub(recruitment), draw >> 48),
    }
}

impl Population {
    pub(super) fn evolve(
        &mut self,
        plot: Coord2,
        region: &mut Region,
        food: &mut Reserve,
        now: u64,
    ) {
        let dt = now - region.last;
        if dt == 0 {
            return;
        }
        // Las fracciones pendientes se liquidan al cambiar de nivel. Las decisiones
        // que consumen recursos solo se arbitran una vez por segundo y parcela.
        let decide = now % SECOND == phase(plot);
        region.last = now;
        let fields = self.remote.fields.get(&plot).map_or(&[][..], Vec::as_slice);
        let nearby = region.level == Level::L1;
        let second = now / SECOND;
        let trophic = second % 5 == 1;
        let refuge = !nearby && second % 300 == 1 && second >= 300 && !fields.is_empty();
        let multiple = region.len() > 1;
        let mut interaction = false;
        region.groups.retain_mut(|g| {
            let a = &mut g.first;
            a.life
                .advance(&a.profile, &mut a.hunger, &mut a.subsecond, dt as u32);
            if a.life.health == 0 {
                self.remote.special.remove(&a.id);
                return false;
            }
            if let Some(rules) = &a.profile.population {
                if a.life.age >= rules.maturity {
                    a.life.young = false;
                }
            }
            let hungry = if a.profile.hunt.is_some() {
                (nearby && a.hunger >= 10 || trophic) && !a.life.young
            } else {
                a.hunger >= 30
            };
            interaction |= hungry || (trophic && !a.life.young && a.life.cooldown == 0 && multiple);
            true
        });
        if nearby {
            region.steer(fields, food, dt as u32);
            for g in &region.groups {
                if let Some(source) = self.remote.special.get_mut(&g.first.id) {
                    source.0 = g.first.feet;
                }
            }
        }
        if !decide || (!interaction && !refuge) {
            return;
        }
        let mut animals: BTreeMap<_, _> = region.members().map(|a| (a.id, a)).collect();
        let mut grass = fields.iter().copied();
        for a in animals
            .values_mut()
            .filter(|a| a.profile.hunt.is_none() && a.hunger >= 30)
        {
            let Some(cell) = grass.find(|p| food.empty.get(p).is_none_or(|&t| t <= now)) else {
                break;
            };
            food.insert(cell, now + REGROW);
            a.hunger = 0;
        }

        let draw = hash(u64::from(self.seed) ^ prefix(plot) ^ (second / 5));
        let x = animals
            .values()
            .filter(|a| a.profile.hunt.is_none())
            .count();
        let capacity = animals
            .values()
            .filter(|a| a.profile.hunt.is_none())
            .filter_map(|a| a.profile.population.as_ref())
            .map(|r| r.limit)
            .max()
            .unwrap_or(1)
            .min(fields.len());
        let rates = balance(x as u64, (animals.len() - x) as u64, capacity as u64, draw);
        if nearby || trophic {
            let limit = if nearby {
                animals.len()
            } else {
                // Dejar una pareja de refugio si la parcela puede sostenerla.
                rates
                    .captures
                    .min(x.saturating_sub(if capacity >= 4 { 2 } else { 0 }))
            };
            let hunters: Vec<_> = animals
                .values()
                .filter(|a| a.profile.hunt.is_some() && !a.life.young && a.hunger >= 10)
                .map(|a| (std::cmp::Reverse(a.hunger), a.id, a.feet))
                .collect();
            let mut hunters = hunters;
            hunters.sort_unstable();
            for (_, hunter, feet) in hunters.into_iter().take(limit) {
                let prey = animals
                    .values()
                    .filter(|a| a.profile.hunt.is_none())
                    .map(|a| (distance_sq(a.feet, feet), a.id))
                    .filter(|(d, _)| !nearby || *d <= (B as u64).pow(2))
                    .min();
                if let Some((_, id)) = prey {
                    animals.remove(&id);
                    self.remote.special.remove(&id);
                    if let Some(a) = animals.get_mut(&hunter) {
                        a.hunger = 0;
                    }
                }
            }
            if !nearby {
                for _ in 0..rates.losses {
                    let Some(id) = animals
                        .values()
                        .filter(|a| a.profile.hunt.is_some() && a.hunger >= 30)
                        .max_by_key(|a| a.hunger)
                        .map(|a| a.id)
                    else {
                        break;
                    };
                    animals.remove(&id);
                    self.remote.special.remove(&id);
                }
            }
        }
        if let Some(serial) = self.serials.get_mut(&plot).filter(|_| trophic) {
            let available: Vec<_> = grass
                .filter(|p| food.empty.get(p).is_none_or(|&t| t <= now))
                .collect();
            if let Some(child) = offspring(&mut animals, plot, serial, &available, draw, &rates) {
                self.remote.index(&child);
                animals.insert(child.id, child);
            }
            if refuge {
                let native = self.remote.native.get(&plot).cloned().unwrap_or_default();
                // Primero los herbívoros. Un depredador solo puede inmigrar
                // si queda una base de presas suficiente para mantenerlo.
                for hunting in [false, true] {
                    for profile in native.iter().filter(|p| p.hunt.is_some() == hunting) {
                        let Some(r) = &profile.population else {
                            continue;
                        };
                        let same = animals
                            .values()
                            .filter(|a| a.profile.name == profile.name)
                            .count();
                        if same >= 4 || (!hunting && available.len() < r.min_food) {
                            continue;
                        }
                        let target = if hunting {
                            let prey = animals
                                .values()
                                .filter(|a| a.profile.hunt.is_none())
                                .count();
                            (prey / r.min_food).min(2)
                        } else {
                            4
                        };
                        for _ in same..target.min(r.limit).min(same + 2) {
                            let Some(a) = newcomer(
                                &animals,
                                plot,
                                serial,
                                &available,
                                draw,
                                profile.clone(),
                                false,
                            ) else {
                                break;
                            };
                            self.remote.index(&a);
                            animals.insert(a.id, a);
                        }
                    }
                }
            }
        }
        region.groups.clear();
        for a in animals.into_values() {
            region.add(a);
        }
    }
}

fn offspring(
    group: &mut BTreeMap<u64, Animal>,
    plot: Coord2,
    serial: &mut u32,
    grass: &[Cell],
    draw: u64,
    rates: &Balance,
) -> Option<Animal> {
    if *serial >= LAST_SERIAL || group.is_empty() {
        return None;
    }
    let ready = |a: &&Animal| !a.life.young && a.life.cooldown == 0 && a.hunger < 30;
    let (profile, parents) = group.values().find_map(|a| {
        let p = &a.profile;
        let same = group.values().filter(|v| v.profile.name == p.name).count();
        if same >= p.population.as_ref()?.limit {
            return None;
        }
        let rate = if p.hunt.is_some() {
            rates.predators
        } else {
            rates.grazers
        };
        if rate == 0 || !ready(&a) {
            return None;
        }
        group
            .range(a.id.checked_add(1)?..)
            .map(|(_, b)| b)
            .filter(ready)
            .find(|b| b.profile.name == p.name)
            .map(|b| (p.clone(), [a.id, b.id]))
    })?;
    let r = profile.population.as_ref()?;
    let same = group
        .values()
        .filter(|v| v.profile.name == profile.name)
        .count();
    if profile.hunt.is_some()
        && group.values().filter(|v| v.profile.hunt.is_none()).count() < r.min_food * (same + 1)
    {
        return None;
    }
    if profile.hunt.is_none() && grass.len() < r.min_food {
        return None;
    }
    let child = newcomer(group, plot, serial, grass, draw, profile.clone(), true)?;
    for id in parents {
        group.get_mut(&id)?.life.cooldown = r.breeding_interval;
    }
    Some(child)
}

fn newcomer(
    group: &BTreeMap<u64, Animal>,
    plot: Coord2,
    serial: &mut u32,
    grass: &[Cell],
    draw: u64,
    profile: std::sync::Arc<super::super::Profile>,
    young: bool,
) -> Option<Animal> {
    if *serial >= LAST_SERIAL {
        return None;
    }
    let r = profile.population.as_ref()?;
    let mut free = 0;
    let mut site = None;
    for &p in grass {
        if group.values().any(|a| a.feet.map(|v| v.div_euclid(B)) == p) {
            continue;
        }
        free += 1;
        if site.is_none() || hash(draw ^ free as u64).is_multiple_of(free as u64) {
            site = Some(p);
        }
    }
    let [x, y, z] = site?;
    let feet = [
        x.checked_mul(B)?.checked_add(B / 2)?,
        y.checked_mul(B)?,
        z.checked_mul(B)?.checked_add(B / 2)?,
    ];
    *serial += 1;
    Some(Animal {
        id: prefix(plot) | u64::from(*serial),
        life: Life {
            age: if young { 0 } else { r.maturity },
            health: profile.species.health,
            young,
            cooldown: r.breeding_interval,
        },
        profile,
        feet,
        velocity: [0; 3],
        hunger: 0,
        subsecond: 0,
    })
}
