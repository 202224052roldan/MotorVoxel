use super::*;
use crate::stream::behavior::Controller;
use crate::stream::blocks::{BlockAuthority, BlockCommand};
use crate::stream::farm::Farm;
use crate::stream::profiles::Profile;
use crate::stream::rabbits::Rabbit;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use vx_core::sim::behavior::Species;
use vx_core::sim::body::{Cell, Terrain};
use vx_core::tex::TileMap;
use vx_core::{Section, AIR, GRASS, STONE};
use vx_render::AnimalModel;

#[derive(Default)]
struct ReferenceHunting {
    states: BTreeMap<u64, Chase>,
}

fn ref_visible(body: &Body, player: [i32; 3]) -> bool {
    matches!(body.state(), State::Grounded | State::Airborne)
        && distance_sq(body.feet(), player) <= super::super::population::NEAR.pow(2)
}

impl ReferenceHunting {
    // Copia exacta de la implementación original como oráculo de equivalencia.
    fn update(&mut self, bodies: &mut Bodies, pasture: &Pasture<'_>, player: [i32; 3], now: u64) {
        let mut hunters = Vec::new();
        for (&id, c) in bodies.controllers.range_mut(WILD..) {
            c.status.action = Action::default();
            if let Some(style) = c.status.profile.hunt {
                let body = &bodies.active[&id];
                if ref_visible(body, player)
                    && c.status.life.is_some_and(|l| !l.young && l.health > 0)
                {
                    hunters.push((
                        id,
                        style,
                        body.feet(),
                        c.status.profile.species.detection_radius,
                        c.status.hunger,
                    ));
                }
            }
        }
        self.states
            .retain(|id, _| bodies.controllers.contains_key(id));
        if hunters.is_empty() {
            return;
        }
        let prey: Vec<_> = bodies
            .controllers
            .range(WILD..)
            .filter_map(|(&id, c)| {
                let b = &bodies.active[&id];
                (c.status.life.is_some_and(|l| l.health > 0)
                    && c.status.profile.hunt.is_none()
                    && ref_visible(b, player))
                .then(|| (id, b.feet()))
            })
            .collect();
        let mut reserved = BTreeSet::new();
        for &(id, style, pos, radius, _) in &hunters {
            let chase = self.states.entry(id).or_default();
            if let Some(target) = chase.prey {
                let duration = if style == Hunt::Ambush { 160 } else { 240 };
                if now.saturating_sub(chase.started) < duration
                    && prey
                        .iter()
                        .any(|&(p, q)| p == target && distance_sq(pos, q) <= (radius as u64).pow(2))
                    && reserved.insert(target)
                {
                    continue;
                }
                *chase = Chase {
                    next: now + REST,
                    ..Default::default()
                };
            }
        }
        for (id, style, pos, radius, hunger) in hunters {
            let chase = self.states.entry(id).or_default();
            let mut action = Action::default();
            if now < chase.next {
                action.resting = true;
                action.feeding = chase.fed && now + REST - 20 < chase.next;
            } else if hunger >= 10 {
                if chase.prey.is_none() && now.wrapping_add(id).is_multiple_of(5) {
                    let nearest = prey
                        .iter()
                        .filter(|(p, _)| !reserved.contains(p))
                        .map(|&(p, q)| (distance_sq(pos, q), p))
                        .filter(|(d, _)| *d <= (radius as u64).pow(2))
                        .min();
                    if let Some((_, p)) = nearest {
                        reserved.insert(p);
                        *chase = Chase {
                            prey: Some(p),
                            started: now,
                            ..Default::default()
                        };
                    }
                }
                if let Some(target) = chase.prey {
                    let goal = bodies.active[&target].feet();
                    let d = distance_sq(pos, goal);
                    let ambush = style == Hunt::Ambush;
                    let reach = if ambush { 3 * B / 4 } else { B };
                    if d <= (reach as u64).pow(2) && bodies.contact(pasture, pos, goal) {
                        action.strike = true;
                        bodies.apply(BodyCommand::Remove(target));
                        if let Some(c) = bodies.controllers.get_mut(&id) {
                            c.status.hunger = 0;
                        }
                        *chase = Chase {
                            fed: true,
                            next: now + REST,
                            ..Default::default()
                        };
                    } else {
                        action.target = Some(goal);
                        action.stalk = ambush && !chase.leapt && d > (3 * B as u64).pow(2);
                        if ambush
                            && !action.stalk
                            && !chase.leapt
                            && bodies.active[&id].state() == State::Grounded
                        {
                            action.pounce = true;
                            chase.leapt = true;
                        }
                        if !action.stalk && d <= (12 * B as u64).pow(2) {
                            if let Some(c) = bodies.controllers.get_mut(&target) {
                                c.status.action.danger = Some(pos);
                            }
                        }
                    }
                }
            }
            if let Some(c) = bodies.controllers.get_mut(&id) {
                c.status.action = action;
            }
        }
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range_usize(&mut self, upper: usize) -> usize {
        (self.next() % upper as u64) as usize
    }

    fn range_i32(&mut self, lo: i32, hi: i32) -> i32 {
        let span = u64::from(hi.abs_diff(lo)) + 1;
        (i64::from(lo) + (self.next() % span) as i64) as i32
    }
}

enum TestTerrain {
    Floor(i32),
    Air,
    Solid,
}

impl Terrain for TestTerrain {
    fn cell(&mut self, block: [i32; 3]) -> Option<Cell<'_>> {
        Some(match *self {
            Self::Floor(y) if block[1] < y => Cell::Solid,
            Self::Floor(_) | Self::Air => Cell::Air,
            Self::Solid => Cell::Solid,
        })
    }

    fn gravity_at(&self, _: [i32; 3]) -> u8 {
        0
    }
}

fn make_body(feet: [i32; 3], state: State) -> Body {
    let mut body = Body::new([feet[0] - 16, feet[1], feet[2] - 16], [32, 32, 32])
        .expect("caja de prueba válida");
    match state {
        State::Waiting => {}
        State::Grounded => {
            assert_eq!(feet[1].rem_euclid(B), 0, "Grounded requiere Y entero");
            body.step(&mut TestTerrain::Floor(feet[1].div_euclid(B)));
        }
        State::Airborne => body.step(&mut TestTerrain::Air),
        State::Embedded => body.step(&mut TestTerrain::Solid),
    }
    assert_eq!(body.state(), state);
    assert_eq!(body.feet(), feet);
    body
}

fn make_profile(name: &str, model: AnimalModel, hunt: Option<Hunt>, radius: i32) -> Arc<Profile> {
    Arc::new(Profile {
        name: name.to_owned(),
        model,
        hunt,
        habitat: None,
        species: Species {
            health: 20,
            speed: 4 * B,
            jump_height: B as u16,
            detection_radius: radius,
            flee_radius: 0,
            can_swim: true,
            keep_simulation_active: false,
        },
        behavior: None,
        population: None,
        simulation_radius: 64,
        simulation_budget: 8,
    })
}

fn make_blocks() -> BlockAuthority {
    let mut blocks = BlockAuthority::default();
    let tiles = TileMap::new();
    let section = Arc::new(Section::from_fn(|x, y, z| {
        if y == 0 {
            GRASS
        } else if y == 1 && matches!((x, z), (7, 7) | (14, 14) | (21, 21)) {
            STONE
        } else {
            AIR
        }
    }));
    for sz in -2..=2 {
        for sx in -2..=2 {
            blocks.apply(
                &BlockCommand::Load {
                    coord: [sx, 0, sz],
                    base: Arc::clone(&section),
                    generated: None,
                    player: None,
                },
                &tiles,
            );
        }
    }
    blocks
}

struct Spec {
    id: u64,
    profile: Arc<Profile>,
    feet: [i32; 3],
    state: State,
    hunger: u8,
    health: u16,
    young: bool,
    has_life: bool,
}

fn insert_into(bodies: &mut Bodies, spec: &Spec) {
    let body = make_body(spec.feet, spec.state);
    bodies.active.insert(spec.id, body);
    bodies
        .rabbits
        .insert(spec.id, Rabbit::new(spec.id, body, 0, [1, 0]));
    let mut controller = Controller::new(spec.id, Arc::clone(&spec.profile));
    controller.status.hunger = spec.hunger;
    if spec.has_life {
        controller.status.life = Some(super::super::Life {
            age: 500,
            health: spec.health,
            young: spec.young,
            cooldown: 0,
        });
    }
    bodies.controllers.insert(spec.id, controller);
}

#[derive(Debug, PartialEq, Eq)]
struct ActionKey {
    target: Option<[i32; 3]>,
    danger: Option<[i32; 3]>,
    stalk: bool,
    pounce: bool,
    strike: bool,
    feeding: bool,
    resting: bool,
}

fn action_key(a: Action) -> ActionKey {
    ActionKey {
        target: a.target,
        danger: a.danger,
        stalk: a.stalk,
        pounce: a.pounce,
        strike: a.strike,
        feeding: a.feeding,
        resting: a.resting,
    }
}

#[derive(Default)]
struct Harness {
    opt: Hunting,
    opt_bodies: Bodies,
    reference: ReferenceHunting,
    ref_bodies: Bodies,
}

impl Harness {
    fn insert(&mut self, spec: &Spec) {
        insert_into(&mut self.opt_bodies, spec);
        insert_into(&mut self.ref_bodies, spec);
    }

    fn insert_loose_body(&mut self, id: u64, feet: [i32; 3], state: State) {
        let body = make_body(feet, state);
        self.opt_bodies.active.insert(id, body);
        self.ref_bodies.active.insert(id, body);
    }

    fn move_entity(&mut self, id: u64, feet: [i32; 3], state: State) {
        let body = make_body(feet, state);
        self.opt_bodies.active.insert(id, body);
        self.ref_bodies.active.insert(id, body);
    }

    fn set_hunger(&mut self, id: u64, hunger: u8) {
        if let Some(c) = self.opt_bodies.controllers.get_mut(&id) {
            c.status.hunger = hunger;
        }
        if let Some(c) = self.ref_bodies.controllers.get_mut(&id) {
            c.status.hunger = hunger;
        }
    }

    fn set_action(&mut self, id: u64, action: Action) {
        if let Some(c) = self.opt_bodies.controllers.get_mut(&id) {
            c.status.action = action;
        }
        if let Some(c) = self.ref_bodies.controllers.get_mut(&id) {
            c.status.action = action;
        }
    }

    fn remove(&mut self, id: u64) {
        self.opt_bodies.apply(BodyCommand::Remove(id));
        self.ref_bodies.apply(BodyCommand::Remove(id));
    }

    fn step(
        &mut self,
        label: &str,
        blocks: &BlockAuthority,
        farm: &Farm,
        player: [i32; 3],
        now: u64,
    ) {
        let pasture = Pasture {
            blocks,
            water: None,
            farm,
            reserve: None,
            now,
        };
        self.opt.update(&mut self.opt_bodies, &pasture, player, now);
        self.reference
            .update(&mut self.ref_bodies, &pasture, player, now);
        self.assert_equivalent(label, now);
    }

    fn assert_equivalent(&self, label: &str, now: u64) {
        assert_eq!(
            self.opt_bodies.active, self.ref_bodies.active,
            "{label} tick {now}"
        );
        let opt_rabbits: Vec<u64> = self.opt_bodies.rabbits.keys().copied().collect();
        let ref_rabbits: Vec<u64> = self.ref_bodies.rabbits.keys().copied().collect();
        assert_eq!(opt_rabbits, ref_rabbits, "{label} tick {now}");

        let opt_ctrl: Vec<(u64, u8, ActionKey)> = self
            .opt_bodies
            .controllers
            .iter()
            .map(|(&id, c)| (id, c.status.hunger, action_key(c.status.action)))
            .collect();
        let ref_ctrl: Vec<(u64, u8, ActionKey)> = self
            .ref_bodies
            .controllers
            .iter()
            .map(|(&id, c)| (id, c.status.hunger, action_key(c.status.action)))
            .collect();
        assert_eq!(opt_ctrl, ref_ctrl, "{label} tick {now}");

        assert!(
            self.opt.states.windows(2).all(|w| w[0].id < w[1].id),
            "{label} tick {now}: states sin orden estricto"
        );
        assert!(
            self.opt
                .states
                .iter()
                .all(|e| self.opt_bodies.controllers.contains_key(&e.id)),
            "{label} tick {now}: state huérfano"
        );
        let mut ids: BTreeSet<u64> = self.reference.states.keys().copied().collect();
        ids.extend(self.opt.states.iter().map(|e| e.id));
        for id in ids {
            let got = self
                .opt
                .states
                .binary_search_by_key(&id, |e| e.id)
                .map_or_else(|_| Chase::default(), |idx| self.opt.states[idx].chase);
            let want = self.reference.states.get(&id).copied().unwrap_or_default();
            assert_eq!(got, want, "{label} tick {now} id {id}");
        }
    }
}

fn scan_id(index: u64) -> u64 {
    let offset = (5 - (WILD % 5)) % 5;
    WILD + offset + index * 5
}

fn basic_spec(id: u64, profile: &Arc<Profile>, feet: [i32; 3], state: State, hunger: u8) -> Spec {
    Spec {
        id,
        profile: Arc::clone(profile),
        feet,
        state,
        hunger,
        health: 20,
        young: false,
        has_life: true,
    }
}

#[test]
fn equivalencia_exacta_en_escenas_pequenas_y_grandes() {
    let blocks = make_blocks();
    let farm = Farm::default();
    let rabbit = make_profile("rabbit", AnimalModel::Rabbit, None, 12 * B);
    let wolf = make_profile("wolf", AnimalModel::Wolf, Some(Hunt::Pursuit), 22 * B);
    let lynx = make_profile("lynx", AnimalModel::Lynx, Some(Hunt::Ambush), 18 * B);
    let cases = [
        (0_usize, 0_usize, 512_i32),
        (1, 1, 512),
        (2, 1, 512),
        (16, 4, 2_048),
        (48, 0, 4_096),
        (200, 40, 8_192),
        (200, 100, 4_096),
        (256, 64, 12_288),
        (512, 128, 10_240),
        (1_024, 256, 12_288),
        (1_024, 512, 4_096),
        (1_024, 0, 8_192),
        (1_024, 1_024, 8_192),
    ];

    for (case_idx, &(total, hunter_count, span)) in cases.iter().enumerate() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ ((case_idx as u64 + 1) * 0x0100_0000_01b3));
        let mut harness = Harness::default();
        let label = format!("caso {case_idx} ({total}/{hunter_count}/{span})");

        // Entidades manuales (< WILD) que no deben modificarse.
        let manual = basic_spec(7, &rabbit, [0, B, 0], State::Grounded, 25);
        harness.insert(&manual);
        harness.set_action(
            7,
            Action {
                resting: true,
                ..Default::default()
            },
        );
        // Cuerpos activos sin controlador dentro del rango silvestre.
        harness.insert_loose_body(WILD + 1, [0, B, 0], State::Grounded);
        harness.insert_loose_body(WILD + 50_000, [B, B, B], State::Airborne);

        let mut next_id = WILD + 10;
        let mut live_ids = Vec::with_capacity(total);
        for i in 0..total {
            next_id += 1 + (rng.next() % 7);
            let is_hunter = i < hunter_count;
            let profile = if !is_hunter {
                Arc::clone(&rabbit)
            } else if i.is_multiple_of(2) {
                Arc::clone(&wolf)
            } else {
                Arc::clone(&lynx)
            };
            let state = match rng.range_usize(16) {
                0 => State::Waiting,
                1 => State::Embedded,
                2..=6 => State::Airborne,
                _ => State::Grounded,
            };
            let y = if state == State::Grounded {
                B * rng.range_i32(1, 2)
            } else {
                B + rng.range_i32(0, 512)
            };
            let feet = [rng.range_i32(-span, span), y, rng.range_i32(-span, span)];
            let spec = Spec {
                id: next_id,
                profile,
                feet,
                state,
                hunger: rng.range_usize(30) as u8,
                health: if rng.range_usize(20) == 0 { 0 } else { 20 },
                young: rng.range_usize(12) == 0,
                has_life: rng.range_usize(25) != 0,
            };
            harness.insert(&spec);
            if rng.range_usize(4) == 0 {
                harness.set_action(
                    next_id,
                    Action {
                        danger: Some([10, B, 10]),
                        ..Default::default()
                    },
                );
            }
            live_ids.push(next_id);
        }

        let mut player = [0, B, 0];
        for tick in 0..12_u64 {
            harness.step(&label, &blocks, &farm, player, tick);
            assert!(harness.opt_bodies.controllers[&7].status.action.resting);
            if tick == 6 {
                harness.opt = harness.opt.clone();
            }
            if !live_ids.is_empty() {
                let edits = live_ids.len().min(32);
                for _ in 0..edits {
                    let id = live_ids[rng.range_usize(live_ids.len())];
                    if !harness.opt_bodies.controllers.contains_key(&id) {
                        continue;
                    }
                    let state = if rng.range_usize(4) == 0 {
                        State::Airborne
                    } else {
                        State::Grounded
                    };
                    let y = if state == State::Grounded {
                        B
                    } else {
                        B + rng.range_i32(0, 384)
                    };
                    let feet = [rng.range_i32(-span, span), y, rng.range_i32(-span, span)];
                    harness.move_entity(id, feet, state);
                    harness.set_hunger(id, rng.range_usize(25) as u8);
                }
                if tick == 3 || tick == 8 {
                    let drop_id = live_ids.swap_remove(rng.range_usize(live_ids.len()));
                    harness.remove(drop_id);
                    next_id += 11;
                    let added = basic_spec(
                        next_id,
                        if tick == 3 { &wolf } else { &rabbit },
                        [rng.range_i32(-span, span), B, rng.range_i32(-span, span)],
                        State::Grounded,
                        20,
                    );
                    harness.insert(&added);
                    live_ids.push(next_id);
                }
            }
            player = [
                rng.range_i32(-1_024, 1_024),
                B,
                rng.range_i32(-1_024, 1_024),
            ];
        }
    }
}

#[test]
fn empates_de_distancia_y_orden_de_id_en_rejilla_y_lineal() {
    let blocks = BlockAuthority::default();
    let farm = Farm::default();
    let rabbit = make_profile("rabbit", AnimalModel::Rabbit, None, 12 * B);
    let wolf = make_profile("wolf", AnimalModel::Wolf, Some(Hunt::Pursuit), 22 * B);
    let zero_r = make_profile("wolf_zero", AnimalModel::Wolf, Some(Hunt::Pursuit), 0);
    let wide_r = make_profile("wolf_wide", AnimalModel::Wolf, Some(Hunt::Pursuit), 512 * B);
    let short_r = make_profile("wolf_short", AnimalModel::Wolf, Some(Hunt::Pursuit), 4_000);

    // Escena pequeña: permanece en recorrido lineal sin construir rejilla.
    {
        let mut h = Harness::default();
        for i in 0..20_u64 {
            let feet = if i < 4 {
                [1_024, B, 1_024]
            } else if i < 8 {
                let pts = [
                    [0, B, 1_024],
                    [2_048, B, 1_024],
                    [1_024, B, 0],
                    [1_024, B, 2_048],
                ];
                pts[(i - 4) as usize]
            } else {
                [(i as i32) * 128, B, 1_024]
            };
            h.insert(&basic_spec(
                WILD + 1_000 + i,
                &rabbit,
                feet,
                State::Grounded,
                0,
            ));
        }
        for k in 0..6_u64 {
            h.insert(&basic_spec(
                scan_id(k),
                &wolf,
                [1_024, B, 1_024],
                State::Grounded,
                20,
            ));
        }
        h.step("pequena_empates", &blocks, &farm, [1_024, B, 1_024], 0);
        assert_eq!(h.opt.grid.width, 0);
    }

    // Rejilla fina (4 bloques) con empates en borde de celda, distancia 0, radio 0 y radio amplio.
    {
        let mut h = Harness::default();
        let ties = [
            (WILD + 500, [2_048, B, 1_024]),
            (WILD + 501, [1_024, B, 2_048]),
            (WILD + 502, [0, B, 1_024]),
            (WILD + 503, [1_024, B, 0]),
            (WILD + 504, [1_024, B + 1_024, 1_024]),
            (WILD + 505, [1_024, B - 1_024, 1_024]),
            (WILD + 600, [1_024, B, 1_024]),
            (WILD + 605, [1_024, B, 1_024]),
            (WILD + 610, [1_024, B, 1_024]),
            (WILD + 615, [1_024, B, 1_024]),
            (WILD + 700, [15 * B, B, 15 * B]),
            (WILD + 701, [0, B, 0]),
        ];
        for (id, feet) in ties {
            let state = if feet[1].rem_euclid(B) == 0 {
                State::Grounded
            } else {
                State::Airborne
            };
            h.insert(&basic_spec(id, &rabbit, feet, state, 0));
        }
        for i in 0..68_u64 {
            let x = ((i % 16) as i32) * B;
            let z = ((i / 16) as i32) * (3 * B);
            h.insert(&basic_spec(
                WILD + 10_000 + i,
                &rabbit,
                [x, B, z],
                State::Grounded,
                0,
            ));
        }
        let hunters = [
            (&zero_r, [1_024, B, 1_024]),
            (&zero_r, [1_025, B, 1_024]),
            (&wolf, [1_024, B, 1_024]),
            (&wolf, [1_024, B, 1_024]),
            (&wolf, [1_024, B, 1_024]),
            (&wolf, [1_024, B, 1_024]),
            (&wide_r, [-2_000, B, 1_024]),
            (&wide_r, [16 * B + 2_000, B, 1_024]),
            (&wide_r, [1_024, B, -2_000]),
            (&wide_r, [1_024, B, 16 * B + 2_000]),
            (&short_r, [-5_000, B, -5_000]),
        ];
        for (k, (prof, feet)) in hunters.into_iter().enumerate() {
            h.insert(&basic_spec(
                scan_id(k as u64),
                prof,
                feet,
                State::Grounded,
                20,
            ));
        }
        h.step("rejilla_fina", &blocks, &farm, [2_048, B, 2_048], 0);
        assert_eq!(h.opt.grid.shift, FINE_SHIFT);
        assert_eq!(h.opt.grid.width, 4);
        assert_eq!(h.opt.grid.height, 4);
        // Radio 0 a distancia 1 no debe capturar objetivo.
        assert!(h.opt_bodies.controllers[&scan_id(1)]
            .status
            .action
            .target
            .is_none());
        // Fuera de la caja AABB por encima del radio no debe capturar objetivo.
        assert!(h.opt_bodies.controllers[&scan_id(10)]
            .status
            .action
            .target
            .is_none());
    }

    // Rejilla gruesa (8 bloques) dispersa en 64 × 64 con empates en bordes de celda.
    {
        let mut h = Harness::default();
        let corners = [
            [-32 * B, B, -32 * B],
            [32 * B, B, 32 * B],
            [2_048, B, 0],
            [-2_048, B, 0],
            [0, B, 2_048],
            [0, B, -2_048],
            [2_048, B, 2_048],
            [-2_048, B, -2_048],
        ];
        for (i, feet) in corners.into_iter().enumerate() {
            h.insert(&basic_spec(
                WILD + 1_000 + i as u64,
                &rabbit,
                feet,
                State::Grounded,
                0,
            ));
        }
        for i in 0..112_u64 {
            let x = -30 * B + ((i % 14) as i32) * (4 * B);
            let z = -30 * B + ((i / 14) as i32) * (8 * B);
            h.insert(&basic_spec(
                WILD + 2_000 + i,
                &rabbit,
                [x, B, z],
                State::Grounded,
                0,
            ));
        }
        for k in 0..10_u64 {
            let x = -20 * B + (k as i32) * (4 * B);
            h.insert(&basic_spec(
                scan_id(k),
                &wolf,
                [x, B, 0],
                State::Grounded,
                20,
            ));
        }
        h.step("rejilla_gruesa", &blocks, &farm, [0, B, 0], 0);
        assert_eq!(h.opt.grid.shift, COARSE_SHIFT);
        assert_eq!(h.opt.grid.width, 9);
        assert_eq!(h.opt.grid.height, 9);
    }

    // Franjas degeneradas de anchura 1 y altura 1.
    for horizontal in [false, true] {
        let mut h = Harness::default();
        for i in 0..64_u64 {
            let coord = (i as i32) * 128;
            let feet = if horizontal {
                [coord, B, 0]
            } else {
                [0, B, coord]
            };
            h.insert(&basic_spec(
                WILD + 1_000 + i,
                &rabbit,
                feet,
                State::Grounded,
                0,
            ));
        }
        for k in 0..10_u64 {
            let coord = (k as i32) * 800;
            let feet = if horizontal {
                [coord, B, 256]
            } else {
                [256, B, coord]
            };
            h.insert(&basic_spec(scan_id(k), &wolf, feet, State::Grounded, 20));
        }
        h.step("franja_1d", &blocks, &farm, [4_000, B, 0], 0);
        if horizontal {
            assert_eq!(h.opt.grid.height, 1);
            assert_eq!(h.opt.grid.width, 8);
        } else {
            assert_eq!(h.opt.grid.width, 1);
            assert_eq!(h.opt.grid.height, 8);
        }
    }
}

#[test]
fn coordenadas_extremas_y_ciclo_de_captura_y_descanso() {
    let farm = Farm::default();
    let rabbit = make_profile("rabbit", AnimalModel::Rabbit, None, 12 * B);
    let wolf = make_profile("wolf", AnimalModel::Wolf, Some(Hunt::Pursuit), 22 * B);
    let lynx = make_profile("lynx", AnimalModel::Lynx, Some(Hunt::Ambush), 18 * B);

    // Coordenadas cercanas a i32::MIN y i32::MAX sin desbordamientos.
    {
        let empty = BlockAuthority::default();
        let mut h = Harness::default();
        let player = [i32::MIN + 4_096, B, i32::MAX - 4_096];
        for i in 0..64_u64 {
            let d = (i as i32) * 120;
            let feet = [i32::MIN + 128 + d, B + (d & 63), i32::MAX - 128 - d];
            h.insert(&basic_spec(
                WILD + 1_000 + i,
                &rabbit,
                feet,
                State::Airborne,
                0,
            ));
        }
        for k in 0..10_u64 {
            let d = (k as i32) * 700;
            let feet = [i32::MIN + 128 + d, B, i32::MAX - 128 - d];
            let prof = if k.is_multiple_of(2) { &wolf } else { &lynx };
            h.insert(&basic_spec(scan_id(k), prof, feet, State::Grounded, 20));
        }
        for tick in 0..6_u64 {
            h.step("extremos", &empty, &farm, player, tick);
        }
        assert!(h.opt.grid.width > 0);
    }

    // Ciclo completo de acecho, salto, muro, captura, descanso, hambre baja e invisibilidad.
    let blocks = make_blocks();
    let mut h = Harness::default();
    let player = [10 * B, B, 10 * B];
    let lynx_id = scan_id(0);
    let wolf_a = scan_id(1);
    let wolf_b = scan_id(2);
    let prey_lynx = WILD + 500;
    let prey_wolf = WILD + 501;

    h.insert(&basic_spec(
        lynx_id,
        &lynx,
        [2 * B, B, 10 * B],
        State::Grounded,
        20,
    ));
    h.insert(&basic_spec(
        prey_lynx,
        &rabbit,
        [6 * B, B, 10 * B],
        State::Grounded,
        0,
    ));
    h.insert(&basic_spec(
        wolf_a,
        &wolf,
        [15 * B, B, 10 * B],
        State::Grounded,
        20,
    ));
    h.insert(&basic_spec(
        wolf_b,
        &wolf,
        [16 * B, B, 10 * B],
        State::Grounded,
        20,
    ));
    h.insert(&basic_spec(
        prey_wolf,
        &rabbit,
        [19 * B, B, 10 * B],
        State::Grounded,
        0,
    ));

    // Tick 0: lince acecha (4 bloques > 3), lobo A reserva su presa.
    h.step("ciclo", &blocks, &farm, player, 0);
    assert!(h.opt_bodies.controllers[&lynx_id].status.action.stalk);
    assert!(h.opt_bodies.controllers[&prey_lynx]
        .status
        .action
        .danger
        .is_none());

    // Lince en el aire a 2 bloques: deja de acechar pero no salta.
    h.move_entity(lynx_id, [4 * B, B + 16, 10 * B], State::Airborne);
    // Lobo A pierde hambre en mitad de la persecución: conserva la reserva sin actuar.
    h.set_hunger(wolf_a, 5);
    h.step("ciclo", &blocks, &farm, player, 1);
    let la = h.opt_bodies.controllers[&lynx_id].status.action;
    assert!(!la.stalk && !la.pounce);
    assert!(h.opt_bodies.controllers[&prey_lynx]
        .status
        .action
        .danger
        .is_some());

    // Lince aterriza y salta; después se aleja y ya no vuelve a acechar.
    h.move_entity(lynx_id, [4 * B, B, 10 * B], State::Grounded);
    h.step("ciclo", &blocks, &farm, player, 2);
    assert!(h.opt_bodies.controllers[&lynx_id].status.action.pounce);
    h.move_entity(lynx_id, [B, B, 10 * B], State::Grounded);
    h.step("ciclo", &blocks, &farm, player, 3);
    assert!(!h.opt_bodies.controllers[&lynx_id].status.action.stalk);

    // Captura bloqueada por el pilar de piedra en (7, 1, 7).
    h.move_entity(lynx_id, [7 * B - 24, B, 7 * B + 128], State::Grounded);
    h.move_entity(prey_lynx, [7 * B + 24, B, 7 * B + 128], State::Grounded);
    h.step("ciclo", &blocks, &farm, player, 4);
    assert!(!h.opt_bodies.controllers[&lynx_id].status.action.strike);
    assert!(h.opt_bodies.controllers.contains_key(&prey_lynx));

    // Captura despejada: elimina la presa, reinicia hambre y entra en descanso con alimentación.
    h.move_entity(lynx_id, [10 * B, B, 12 * B], State::Grounded);
    h.move_entity(prey_lynx, [10 * B + 100, B, 12 * B], State::Grounded);
    h.step("ciclo", &blocks, &farm, player, 5);
    assert!(h.opt_bodies.controllers[&lynx_id].status.action.strike);
    assert_eq!(h.opt_bodies.controllers[&lynx_id].status.hunger, 0);
    assert!(!h.opt_bodies.controllers.contains_key(&prey_lynx));

    // Descanso de 60 ticks (feeding solo en los primeros 20) y caducidad del lobo a los 240.
    h.set_hunger(wolf_a, 20);
    for tick in 6..=260_u64 {
        if tick == 100 {
            // Lobo A pasa a invisible: conserva su estado mientras siga en controllers.
            h.move_entity(wolf_a, [15 * B, B, 10 * B], State::Waiting);
        } else if tick == 105 {
            h.move_entity(wolf_a, [15 * B, B, 10 * B], State::Grounded);
        } else if tick == 250 {
            h.remove(wolf_a);
        }
        h.step("ciclo", &blocks, &farm, player, tick);
    }

    // Sin presas ni cazadores hambrientos: expect_prey cae a false tras la transición.
    h.remove(prey_wolf);
    h.set_hunger(wolf_b, 0);
    h.step("ciclo", &blocks, &farm, player, 261);
    h.step("ciclo", &blocks, &farm, player, 262);
    assert!(!h.opt.expect_prey);
}
