//! F10.3. Las reglas solo eligen una intención. La ejecución y las consultas del mundo
//! pertenecen al motor. Un programa se comparte entre perfiles y no cambia durante el tick.
use super::FIXED_ONE;

/// Valores en unidades fijas de 1/256 de bloque y segundos. Sin dependencia del generador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Species {
    pub health: u16,
    pub speed: i32,
    pub jump_height: u16,
    pub detection_radius: i32,
    pub flee_radius: i32,
    pub can_swim: bool,
    pub keep_simulation_active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    Idle,
    /// Paseo individual y patrulla de grupo, sin objetivo de caza.
    Wander,
    Patrol,
    /// Inspeccionar el suelo sin consumir alimento.
    Sniff,
    MoveTo,
    Eat,
    Flee,
    Follow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    Danger,
    Safe,
    PlayerVisible,
    PlayerLost,
    Hungry(u8),
    Fed,
    FoodHere,
    FoodGone,
    InWater,
    Elapsed(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transition {
    /// Ausente significa desde cualquier estado. Las reglas globales tienen prioridad.
    pub from: Option<usize>,
    pub when: Condition,
    pub to: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Senses {
    pub player_distance_sq: Option<u64>,
    pub food_here: bool,
    pub in_water: bool,
}

impl Senses {
    pub fn sees_player(self, profile: &Species) -> bool {
        self.player_distance_sq
            .is_some_and(|d| d < square(profile.detection_radius))
    }
}

fn square(radius: i32) -> u64 {
    i64::from(radius).pow(2) as u64
}

/// Las coordenadas extremas pueden estar separadas por más de i32::MAX.
pub fn distance_sq(a: [i32; 3], b: [i32; 3]) -> u64 {
    a.into_iter().zip(b).fold(0u64, |d, (x, y)| {
        d.saturating_add(u64::from(x.abs_diff(y)).pow(2))
    })
}

#[derive(Debug)]
pub struct Machine {
    initial: usize,
    states: Vec<State>,
}

#[derive(Debug)]
struct State {
    action: Intent,
    rules: Vec<(Condition, usize)>,
    observes_food: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mind {
    state: usize,
    age: u32,
}

impl Machine {
    /// Comprueba todos los destinos al cargar. El orden se conserva dentro de cada prioridad.
    pub fn new(initial: usize, actions: Vec<Intent>, mut rules: Vec<Transition>) -> Option<Self> {
        if initial >= actions.len()
            || rules
                .iter()
                .any(|r| r.to >= actions.len() || r.from.is_some_and(|s| s >= actions.len()))
        {
            return None;
        }
        rules.sort_by_key(|r| r.from.is_some());
        // Cada estado comparte con todos sus individuos una lista ya filtrada y ordenada.
        let states = actions
            .into_iter()
            .enumerate()
            .map(|(index, action)| {
                let rules: Vec<_> = rules
                    .iter()
                    .filter(|r| r.from.is_none_or(|s| s == index))
                    .map(|r| (r.when, r.to))
                    .collect();
                let observes_food = rules
                    .iter()
                    .any(|(when, _)| matches!(when, Condition::FoodHere | Condition::FoodGone));
                State {
                    action,
                    rules,
                    observes_food,
                }
            })
            .collect();
        Some(Self { initial, states })
    }

    /// El adaptador solo necesita consultar el pasto si una regla de este estado lo lee.
    pub fn observes_food(&self, mind: &Mind) -> bool {
        self.states
            .get(mind.state)
            .unwrap_or(&self.states[self.initial])
            .observes_food
    }

    pub fn start(&self) -> Mind {
        Mind {
            state: self.initial,
            age: 0,
        }
    }

    /// Una transición por tick como máximo, incluso si el grafo tiene ciclos.
    pub fn decide(&self, mind: &mut Mind, species: &Species, senses: Senses, hunger: u8) -> Intent {
        if mind.state >= self.states.len() {
            *mind = self.start();
        }
        for &(when, to) in &self.states[mind.state].rules {
            let matches = match when {
                Condition::Danger => senses
                    .player_distance_sq
                    .is_some_and(|d| d <= square(species.flee_radius)),
                Condition::Safe | Condition::PlayerLost => !senses.sees_player(species),
                Condition::PlayerVisible => senses.sees_player(species),
                Condition::Hungry(level) => hunger >= level,
                Condition::Fed => hunger == 0,
                Condition::FoodHere => senses.food_here,
                Condition::FoodGone => !senses.food_here,
                Condition::InWater => senses.in_water,
                Condition::Elapsed(ticks) => mind.age >= ticks,
            };
            if matches {
                if mind.state != to {
                    mind.state = to;
                    mind.age = 0;
                }
                break;
            }
        }
        mind.age = mind.age.saturating_add(1);
        self.states[mind.state].action
    }
}

impl Mind {
    pub fn state(&self) -> usize {
        self.state
    }
}

/// Velocidad horizontal hacia el objetivo. El último paso se acorta para no rebasarlo.
pub fn steer(from: [i32; 3], to: [i32; 3], speed: i32, flee: bool) -> [i32; 2] {
    let [dx, dz] = [0, 2].map(|i| i64::from(to[i]) - i64::from(from[i]));
    let speed = i64::from(speed.clamp(0, 60 * FIXED_ONE));
    let d2 = u128::from(dx.unsigned_abs().pow(2)) + u128::from(dz.unsigned_abs().pow(2));
    if d2 == 0 {
        return if flee { [speed as i32, 0] } else { [0, 0] };
    }
    let root = match u64::try_from(d2) {
        Ok(small) => u128::from(small.isqrt()),
        Err(_) => d2.isqrt(),
    };
    let length = (root + u128::from(root * root != d2)) as i64;
    let speed = if flee {
        -speed
    } else {
        speed.min(length * i64::from(super::TICK_HZ))
    };
    [dx, dz].map(|delta| (delta * speed / length) as i32)
}
