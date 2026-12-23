use super::*;
use crate::stream::blocks::BlockCommand;
use crate::stream::simulation::{Simulation, SimulationCommand as Cmd, SimulationOutput};
use crate::stream::BodyCommand as Order;
use vx_core::sim::{tick, Coalesce, Phase, TickWorld};
use vx_core::{Section, AIR, GRASS, STONE, WATER};

const CONFIG: &str = include_str!("../../../../../entidades/perfiles.toml");

fn terrain(base: Section) -> Cmd {
    Cmd::Blocks(BlockCommand::Load {
        coord: [0; 3],
        base: Arc::new(base),
        generated: None,
        player: None,
    })
}

fn meadow() -> Cmd {
    terrain(Section::from_fn(|_, y, _| if y == 0 { GRASS } else { AIR }))
}

fn spawn(id: u64) -> Cmd {
    let body = Body::new([14 * B, B, 16 * B], [160, B, 160]).unwrap();
    Cmd::Body(Order::Rabbit(id, body, 0, [1, 0]))
}

fn player(x: i32) -> Cmd {
    Cmd::Observer([x * B + 80, B, 16 * B + 80])
}

#[test]
fn dos_perfiles_y_un_conejo_manual_con_la_misma_fisica() {
    let catalog = profiles::parse(CONFIG).unwrap();
    let mut sim = Simulation::new();
    let mut commands = vec![meadow(), player(10)];
    for (id, profile) in [(1, "rabbit"), (2, "companion"), (3, "manual")] {
        commands.extend([spawn(id), Cmd::Assign(id, catalog[profile].clone())]);
    }
    tick(&mut sim, 0, &commands);
    let mut out = tick(&mut sim, 1, &[]);
    let states: Vec<_> = out.behaviors.iter().map(Status::state).collect();
    assert_eq!(states, ["huir", "seguir", "sin IA"]);
    assert_eq!(out.bodies[0].1.velocity()[0], 4 * B);
    assert_eq!(out.bodies[1].1.velocity()[0], -640);
    assert_eq!(out.bodies[2].1.velocity(), [0; 3]);
    assert!(out.behaviors[2].mind.is_none());
    assert_eq!(out.behaviors[1].profile.species.health, 16);
    let next = tick(
        &mut sim,
        2,
        &[
            Cmd::Body(Order::Remove(1)),
            spawn(2),
            Cmd::Body(Order::Walk(3, [B, 0])),
        ],
    );
    SimulationOutput::coalesce(&mut out, next);
    assert!(out.behaviors.is_empty());
    assert_eq!(out.bodies[1].1.velocity()[0], B);
}

#[test]
fn un_mod_puede_compartir_reglas_y_cambiar_solo_sus_atributos() {
    let source = CONFIG.replacen("behavior = \"companion\"", "behavior = \"herbivore\"", 1);
    let catalog = profiles::parse(&source).unwrap();
    let (a, b) = (&catalog["rabbit"], &catalog["companion"]);
    assert!(Arc::ptr_eq(
        a.behavior.as_ref().unwrap(),
        b.behavior.as_ref().unwrap()
    ));
    let mut world = Simulation::new();
    tick(
        &mut world,
        0,
        &[
            meadow(),
            spawn(1),
            spawn(2),
            Cmd::Assign(1, a.clone()),
            Cmd::Assign(2, b.clone()),
            player(10),
        ],
    );
    let near = tick(&mut world, 1, &[]);
    assert_eq!(near.behaviors[0].state(), "huir");
    assert_eq!(near.behaviors[1].state(), "descansar");
    let closer = tick(&mut world, 2, &[player(13)]);
    assert_eq!(closer.bodies[0].1.velocity()[0], 4 * B);
    assert_eq!(closer.bodies[1].1.velocity()[0], 640);
}

#[test]
fn busca_pasto_come_y_vuelve_al_reposo_y_el_peligro_interrumpe() {
    let catalog = profiles::parse(CONFIG).unwrap();
    for interrupt in [false, true] {
        let mut sim = Simulation::new();
        let floor = terrain(Section::from_fn(|x, y, _| match (x, y) {
            (16, 0) => GRASS,
            (_, 0) => STONE,
            _ => AIR,
        }));
        tick(
            &mut sim,
            0,
            &[
                floor,
                player(1),
                spawn(1),
                Cmd::Assign(1, catalog["rabbit"].clone()),
                Cmd::Body(Order::Hunger(1, 70)),
            ],
        );
        let mut eating = 0;
        for n in 1..=60 {
            let out = tick(&mut sim, n, &[]);
            let status = &out.behaviors[0];
            if status.state() == "comer" {
                eating += 1;
                assert_eq!(out.bodies[0].1.feet()[0] / B, 16);
                if interrupt && eating == 10 {
                    let frame = tick(&mut sim, n + 1, &[player(14)]);
                    assert_eq!(frame.behaviors[0].state(), "huir");
                    assert!(frame.behaviors[0].hunger >= 70);
                    break;
                }
                if eating < 20 {
                    assert!(status.hunger >= 70);
                }
            }
            if n == 60 {
                assert_eq!(status.state(), "descansar");
                assert!(status.hunger < 3);
            }
        }
        assert_eq!(eating, if interrupt { 10 } else { 20 });
    }
}

#[test]
fn no_come_sobre_piedra_y_el_ancla_logica_no_carga_terreno() {
    for active in [false, true] {
        let config = CONFIG.replacen(
            "keep_simulation_active = false",
            &format!("keep_simulation_active = {active}"),
            1,
        );
        let catalog = profiles::parse(&config).unwrap();
        let mut sim = Simulation::new();
        let floor = terrain(Section::from_fn(|_, y, _| if y == 0 { STONE } else { AIR }));
        tick(
            &mut sim,
            0,
            &[
                floor,
                player(100),
                spawn(1),
                Cmd::Assign(1, catalog["rabbit"].clone()),
                Cmd::Body(Order::Hunger(1, 50)),
            ],
        );
        let mut out = tick(&mut sim, 1, &[]);
        for n in 2..=40 {
            out = tick(&mut sim, n, &[]);
        }
        assert_eq!(out.behaviors[0].sleeping, !active);
        assert_eq!(out.behaviors[0].hunger, if active { 52 } else { 50 });
        assert_eq!(out.bodies[0].1.position()[0], 14 * B);
        let unload = Cmd::Blocks(BlockCommand::Unload([0; 3]));
        let missing = tick(&mut sim, 41, &[unload]);
        assert_eq!(missing.bodies[0].1.state(), State::Waiting);
        assert!(missing.rabbits.is_empty());
        let next = tick(&mut sim, 42, &[]);
        assert!(next.behaviors[0].sleeping);
        assert_eq!(next.bodies[0].1.position(), out.bodies[0].1.position());
    }
}

#[test]
fn salto_de_perfil_y_agua_se_resuelven_en_la_fisica() {
    let profiles = profiles::parse(CONFIG).unwrap();
    for (profile, obstacle) in [("rabbit", STONE), ("rabbit", WATER), ("companion", WATER)] {
        let mut sim = Simulation::new();
        let section = terrain(Section::from_fn(|x, y, _| {
            if y == 0 {
                STONE
            } else if x == 15 && y == 1 {
                obstacle
            } else {
                AIR
            }
        }));
        let target = if profile == "rabbit" {
            player(10)
        } else {
            player(18)
        };
        tick(
            &mut sim,
            0,
            &[
                section,
                target,
                spawn(1),
                Cmd::Assign(1, profiles[profile].clone()),
            ],
        );
        let mut max_y = B;
        let mut wet = false;
        for n in 1..=15 {
            let body = tick(&mut sim, n, &[]).bodies[0].1;
            max_y = max_y.max(body.position()[1]);
            wet |= body.touched_water();
        }
        if obstacle == STONE {
            assert!((B + 180..=B + 192).contains(&max_y));
        } else {
            assert_eq!(wet, profile == "companion");
            if profile == "rabbit" {
                assert_eq!(max_y, B, "no debe rebotar en el agua");
            }
        }
    }
}

#[test]
fn el_gris_salta_un_escalon_de_frente_y_en_diagonal_con_el_jugador_lejos() {
    let catalog = profiles::parse(CONFIG).unwrap();
    for z in [16, 24] {
        let mut sim = Simulation::new();
        let step = terrain(Section::from_fn(|x, y, _| {
            if y == 0 || (x >= 16 && y == 1) {
                STONE
            } else {
                AIR
            }
        }));
        tick(
            &mut sim,
            0,
            &[
                step,
                spawn(2),
                Cmd::Assign(2, catalog["companion"].clone()),
                Cmd::Observer([26 * B + 80, 2 * B, z * B + 80]),
            ],
        );
        let mut jumps = 0;
        let mut on_ground = true;
        for n in 1..=45 {
            let body = tick(&mut sim, n, &[]).bodies[0].1;
            if on_ground && body.velocity()[1] > 0 {
                jumps += 1;
            }
            on_ground = body.state() == State::Grounded;
            if n == 45 {
                assert!(
                    body.feet()[0] > 17 * B,
                    "atascado con destino z={z}: {body:?}"
                );
                assert_eq!(body.feet()[1], 2 * B);
                assert!(on_ground);
            }
        }
        assert_eq!(jumps, 1);
    }
}

#[test]
fn el_gris_flota_sin_rebotar_y_sale_del_rio() {
    let profiles = profiles::parse(CONFIG).unwrap();
    let mut sim = Simulation::new();
    let river = terrain(Section::from_fn(|x, y, _| match (x, y) {
        (_, 0) => STONE,
        (13..=20, 1..=3) => WATER,
        (_, 1..=3) => STONE,
        _ => AIR,
    }));
    let body = Body::new([10 * B, 4 * B, 16 * B], [160, B, 160]).unwrap();
    tick(
        &mut sim,
        0,
        &[
            river,
            Cmd::Body(Order::Rabbit(2, body, 1, [1, 0])),
            Cmd::Assign(2, profiles["companion"].clone()),
            Cmd::Observer([19 * B + 80, 4 * B, 16 * B + 80]),
        ],
    );
    let surface = 3 * B + 7 * B / 8;
    for n in 1..=110 {
        let body = tick(&mut sim, n, &[]).bodies[0].1;
        if n >= 42 {
            assert!(body.touched_water());
            assert_eq!(body.feet()[1], surface - 9 * B / 32, "tick {n}");
            assert_eq!(body.velocity()[1], 0);
            if n == 42 {
                assert!(body.velocity()[0] > 0);
            }
            if n >= 75 {
                assert_eq!(body.velocity()[0], 0);
            }
        }
    }
    tick(
        &mut sim,
        111,
        &[Cmd::Observer([25 * B + 80, 4 * B, 16 * B + 80])],
    );
    for n in 112..=170 {
        let body = tick(&mut sim, n, &[]).bodies[0].1;
        if n == 170 {
            assert!(body.feet()[0] > 22 * B);
            assert_eq!(body.feet()[1], 4 * B);
            assert_eq!(body.state(), State::Grounded);
            assert!(!body.touched_water());
        }
    }
}

fn herd(count: u64, reverse: bool) -> Simulation {
    let catalog = profiles::parse(CONFIG).unwrap();
    let mut sim = Simulation::new();
    let mut commands = vec![meadow(), player(16)];
    for n in 0..count {
        let id = if reverse { count - 1 - n } else { n };
        let pos = [
            (id % 32) as i32 * 192 + 4 * B,
            B,
            (id / 32) as i32 * 192 + 4 * B,
        ];
        let body = Body::new(pos, [160, B, 160]).unwrap();
        let profile = if id % 2 == 0 { "rabbit" } else { "companion" };
        commands.extend([
            Cmd::Body(Order::Rabbit(id, body, 0, [1, 0])),
            Cmd::Assign(id, catalog[profile].clone()),
        ]);
    }
    tick(&mut sim, 0, &commands);
    sim
}

#[test]
fn perfiles_y_poses_repetibles_con_256_ids_en_orden_inverso() {
    let (mut a, mut b) = (herd(256, false), herd(256, true));
    for n in 1..=80 {
        let commands = [player(12 + ((n / 10) % 8) as i32)];
        let left = tick(&mut a, n, &commands);
        let right = tick(&mut b, n, &commands);
        assert_eq!(left.bodies, right.bodies);
        assert_eq!(left.rabbits, right.rabbits);
        assert_eq!(left.behaviors.len(), 256);
        for (x, y) in left.behaviors.iter().zip(&right.behaviors) {
            assert_eq!(
                (x.id, x.mind, x.hunger, x.sleeping),
                (y.id, y.mind, y.hunger, y.sleeping)
            );
        }
    }
}

#[test]
#[ignore = "medición local en release de la fase de entidades con dos perfiles"]
fn coste_de_conejos_con_perfiles() {
    for count in [0, 200, 256, 512, 1024] {
        let mut world = herd(count, false);
        let mut ns = Vec::with_capacity(2000);
        for n in 1..=2000 {
            if n % 20 == 1 {
                world.run_phase(
                    Phase::Inputs,
                    n,
                    &[player(if n % 40 == 1 { 14 } else { 18 })],
                );
            }
            let start = std::time::Instant::now();
            world.run_phase(Phase::Entities, n, &[]);
            ns.push(start.elapsed().as_nanos());
        }
        let output = world.publish(2000);
        assert_eq!(output.behaviors.len() as u64, count);
        assert_eq!(output.rabbits.len() as u64, count);
        ns.sort_unstable();
        println!(
            "conejos {count} · p50 {} ns · p95 {} ns · p99 {} ns",
            ns[1000], ns[1900], ns[1980]
        );
    }
}
