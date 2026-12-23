//! Escena de control sin ventana. La huella se calcula fuera del intervalo cronometrado.
use super::*;
use crate::stream::simulation::SimulationOutput;
use vx_core::sim::body::navigation::MAX_SEARCHES;

fn digest(out: &SimulationOutput, mut hash: u64) -> u64 {
    let mut push = |v: u64| hash = (hash ^ v).wrapping_mul(0x100000001b3);
    for ((id, b), s) in out.bodies.iter().zip(&out.behaviors) {
        assert_eq!(*id, s.id);
        push(*id);
        push(b.state() as u64);
        for v in b.position().into_iter().chain(b.velocity()) {
            push(v as u64);
        }
        push(u64::from(b.touched_water()));
        push(u64::from(b.swimming()));
        push(u64::from(s.hunger));
        push(s.mind.unwrap().state() as u64);
        let life = s.life.unwrap();
        push(u64::from(life.health));
        push(u64::from(life.age));
        push(u64::from(s.sleeping));
        let a = s.action;
        for flag in [a.stalk, a.pounce, a.strike, a.feeding, a.resting] {
            push(u64::from(flag));
        }
        for point in [a.target, a.danger] {
            push(u64::from(point.is_some()));
            for v in point.into_iter().flatten() {
                push(v as u64);
            }
        }
    }
    push(out.wildlife_levels.paths as u64);
    push(out.wildlife_levels.waiting as u64);
    hash
}

fn simulate(count: usize, ticks: u64, reverse: bool) -> u64 {
    let mut wild = state(CONFIG);
    wild.trial = Some(Box::new(
        benchmark::Trial::new(count, &profiles::parse(CONFIG).unwrap()).unwrap(),
    ));
    let mut world = Simulation::new();
    let mut loads = Vec::new();
    for x in -1..=1 {
        for z in -1..=1 {
            let base = Section::from_fn(|i, y, k| match y {
                0 => GRASS,
                1..=2 if x == 0 && z == 0 && i == 16 && k % 8 > 1 => STONE,
                _ => AIR,
            });
            loads.push(Cmd::Blocks(BlockCommand::Load {
                coord: [x, 0, z],
                base: Arc::new(base),
                generated: None,
                player: None,
            }));
        }
    }
    if reverse {
        loads.reverse();
    }
    loads.extend([
        Cmd::Observer([16 * B, 25 * B, 16 * B]),
        Cmd::Wildlife(Box::new(wild)),
    ]);
    tick(&mut world, 0, &loads);
    let mut hash = 0xcbf29ce484222325;
    let mut captures = 0;
    let mut peak = 0;
    let mut queue = 0;
    let mut times = Vec::new();
    for n in 1..=ticks {
        let start = std::time::Instant::now();
        let out = tick(&mut world, n, &[]);
        let ns = start.elapsed().as_nanos();
        if n > ticks / 5 {
            times.push(ns);
        }
        assert_eq!(out.bodies.len(), count);
        assert_eq!(out.behaviors.len(), count);
        assert!(out.wildlife_levels.paths <= MAX_SEARCHES);
        captures += out.behaviors.iter().filter(|s| s.action.strike).count();
        peak = peak.max(out.wildlife_levels.paths);
        queue = queue.max(out.wildlife_levels.waiting);
        hash = digest(&out, hash);
    }
    assert!(captures > 0);
    times.sort_unstable();
    let [median, p95, p99] = [50, 95, 99].map(|p| times[p * times.len() / 100]);
    println!("mixta {count} hash {hash:016x} capturas {captures} rutas {peak} cola {queue} ns {median} {p95} {p99}");
    hash
}

#[test]
fn una_reserva_rompe_empates_por_id_y_sobrevive_un_cuerpo_sin_ia() {
    let mut wild = hunt_population(&[("rabbit", 18), ("rabbit", 14), ("wolf", 16)]);
    let mut bodies = Bodies::default();
    let mut sim = Simulation::new();
    tick(&mut sim, 0, &[load(0, meadow())]);
    let pasture = Pasture {
        blocks: &sim.blocks,
        water: None,
        farm: &Default::default(),
        now: 0,
        reserve: None,
    };
    let plot = [0, 0];
    let first = population::prefix(plot) + 1;
    let hunter = first + 2;
    for (_, a) in wild.population.sleeping.remove(&plot).unwrap() {
        let body = animal_body(a.feet, false, a.profile.model).unwrap();
        let placed = bodies.placed(&pasture, body).unwrap();
        a.enter(&mut bodies, 42, placed);
    }
    let p = bodies.active[&first].feet();
    bodies.active.insert(first - 1, bodies.active[&first]);
    for now in 1..=10 {
        wild.hunters
            .update(&mut bodies, &pasture, [16 * B, B, 16 * B], now);
        if now >= 5 {
            assert_eq!(bodies.controllers[&hunter].status.action.target, Some(p));
        }
    }
}

#[test]
fn cadena_trofica_repetible_con_carga_invertida() {
    assert_eq!(simulate(200, 100, false), simulate(200, 100, true));
}

#[test]
#[ignore = "F10.8 en release, tick completo con persecución y obstáculos"]
fn coste_de_fauna_mixta() {
    for n in [200, 256, 512, 1024] {
        assert_eq!(simulate(n, 500, false), simulate(n, 500, true));
    }
}
