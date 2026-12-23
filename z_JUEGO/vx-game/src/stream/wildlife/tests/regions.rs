use super::*;
use vx_core::sim::schedule::Level;

const HOME: [i32; 2] = [0, 0];

fn observer(distance: i32) -> [i32; 3] {
    [(16 + distance) * B, B, 16 * B]
}

fn remote(wild: Wildlife, distance: i32) -> Simulation {
    let mut sim = Simulation::new();
    tick(
        &mut sim,
        0,
        &[
            Cmd::Wildlife(Box::new(wild)),
            Cmd::Observer(observer(distance)),
        ],
    );
    sim
}

#[test]
fn niveles_f8_y_frecuencias_sin_terreno_ni_cuerpos() {
    let mut world = remote(hunt_population(&[("rabbit", 11), ("rabbit", 15)]), 100);
    run(&mut world, 19);
    for (distance, level, count) in [
        (100, Level::L1, 5),
        (140, Level::L1, 5),
        (145, Level::L2, 1),
        (135, Level::L2, 1),
        (128, Level::L1, 5),
        (512, Level::L2, 1),
        (544, Level::L2, 1),
    ] {
        tick(&mut world, 0, &[Cmd::Observer(observer(distance))]);
        run(&mut world, 19);
        // Al entrar en un nivel, solo transcurre una fracción hasta su primer turno
        // escalonado. Comprobar ese tramo y medir los intervalos completos a partir de ahí.
        let transition = capture(&mut world);
        let entered = &transition.population.remote.active[&HOME];
        assert_eq!(entered.level, level);
        assert!(transition.now - entered.last < u64::from(level.period()));
        run(&mut world, 20);
        let snapshot = capture(&mut world);
        let first = &snapshot.population.remote.active[&HOME];
        assert_eq!(first.level, level);
        let mut last = first.last;
        let mut calls = 0;
        for _ in 0..20 {
            run(&mut world, 1);
            let current = capture(&mut world);
            let r = &current.population.remote.active[&HOME];
            if r.last != last {
                assert_eq!(r.last - last, u64::from(level.period()));
                calls += 1;
                last = r.last;
            }
        }
        assert_eq!(calls, count);
        let out = world.publish(0);
        assert!(out.bodies.is_empty() && out.rabbits.is_empty() && out.behaviors.is_empty());
        if level == Level::L2 {
            assert_eq!(out.wildlife_levels.grouped, 2);
            assert_eq!(out.wildlife_levels.cohorts, 1);
        } else {
            assert_eq!(out.wildlife_levels.individuals, 2);
        }
    }
    tick(&mut world, 0, &[Cmd::Observer(observer(545))]);
    run(&mut world, 19);
    let resting = capture(&mut world);
    assert_eq!(resting.population.resting, 2);
    run(&mut world, 200);
    let after = capture(&mut world);
    for (&id, a) in &resting.population.sleeping[&HOME] {
        assert_eq!(after.population.sleeping[&HOME][&id].life, a.life);
    }
}

#[test]
fn dos_anclas_solapadas_avanzan_una_sola_vez_y_el_guardado_conserva_la_fase() {
    let config = CONFIG.replacen(
        "keep_simulation_active = false",
        "keep_simulation_active = true\nsimulation_radius = 64\nsimulation_budget = 2",
        1,
    );
    let mut wild = hunt_population(&[("rabbit", 11), ("rabbit", 15), ("rabbit", 18)]);
    let anchor = profiles::parse(&config).unwrap()["rabbit"].clone();
    let mut animals: Vec<_> = wild.population.sleeping[&HOME].values().cloned().collect();
    for a in &mut animals {
        a.profile = anchor.clone();
    }
    animals[2].feet[0] += 32 * B;
    let mut state0 = state(&config);
    state0.population.serials = std::mem::take(&mut wild.population.serials);
    for a in animals {
        state0.population.store(a);
    }
    let mut sim = remote(state0, 2000);
    run(&mut sim, 237);
    let saved = capture(&mut sim);
    let levels = saved.population.counts();
    assert_eq!((levels.anchored, levels.grouped, levels.cohorts), (2, 3, 3));
    for r in saved.population.remote.active.values() {
        for a in r.members() {
            assert_eq!(
                u64::from(a.life.age - 500) * 20 + u64::from(a.subsecond),
                r.last - 19
            );
        }
    }
    let mut loaded = state(&config);
    loaded.restore(&saved.encode()).unwrap();
    assert_eq!(loaded.encode(), saved.encode());
    let mut replay = remote(loaded, 2000);
    run(&mut sim, 543);
    run(&mut replay, 542);
    assert_eq!(capture(&mut sim).encode(), capture(&mut replay).encode());
    assert!(sim.publish(0).bodies.is_empty());
}

#[test]
fn recursos_agotamiento_regeneracion_y_camada_con_serie_propia() {
    let mut wild = hunt_population(&[("rabbit", 11), ("rabbit", 12)]);
    for a in wild
        .population
        .sleeping
        .get_mut(&HOME)
        .unwrap()
        .values_mut()
    {
        a.life.cooldown = 0;
        a.hunger = 32;
    }
    wild.population
        .remote
        .fields
        .insert(HOME, (2..=14).map(|x| [x, 1, 16]).collect());
    let mut world = remote(wild, 200);
    run(&mut world, 60);
    let saved = capture(&mut world);
    assert_eq!(saved.food.empty.len(), 2);
    assert_eq!(saved.population.serials[&HOME], 3);
    let region = &saved.population.remote.active[&HOME];
    assert_eq!(region.len(), 3);
    assert!(region
        .members()
        .any(|a| a.life.young && a.id == population::prefix(HOME) + 3));
    assert!(region.members().all(|a| a.hunger < 5));
    let mut replay = state(CONFIG);
    replay.restore(&saved.encode()).unwrap();
    let mut second = remote(replay, 200);
    run(&mut world, 1900);
    run(&mut second, 1899);
    let later = capture(&mut world);
    assert_eq!(later.encode(), capture(&mut second).encode());
    assert!(later.food.empty.values().all(|&until| until > later.now));
    assert_eq!(later.population.remote.active[&HOME].len(), 3);
}

#[test]
fn caza_lejana_y_muerte_por_inanicion_sin_fabricar_recursos() {
    for hunter in ["wolf", "lynx"] {
        let mut world = remote(hunt_population(&[("rabbit", 12), (hunter, 19)]), 200);
        run(&mut world, 1200);
        let pop = capture(&mut world).population;
        let r = &pop.remote.active[&HOME];
        assert_eq!(r.len(), 1);
        let predator = r.members().next().unwrap();
        assert_eq!(predator.profile.name, hunter);
        assert!(predator.hunger < 10);
    }
    let mut world = remote(hunt_population(&[("rabbit", 12)]), 200);
    run(&mut world, 2500);
    let pop = capture(&mut world).population;
    assert!(pop.remote.active.is_empty() && pop.sleeping.is_empty());
    assert_eq!(pop.serials[&HOME], 1);
}

#[test]
fn volver_espera_terreno_y_rechaza_roca_sin_perder_al_individuo() {
    let mut world = remote(hunt_population(&[("rabbit", 12)]), 200);
    run(&mut world, 70);
    tick(&mut world, 0, &[Cmd::Observer(observer(0))]);
    run(&mut world, 30);
    assert!(world.publish(0).bodies.is_empty());
    tick(&mut world, 0, &[load(0, Section::from_fn(|_, _, _| STONE))]);
    run(&mut world, 30);
    assert!(world.publish(0).bodies.is_empty());
    tick(&mut world, 0, &[load(0, meadow())]);
    run(&mut world, 30);
    assert_eq!(world.publish(0).bodies[0].0, population::prefix(HOME) + 1);
}

#[test]
fn diez_mil_materializaciones_conservan_las_identidades_y_el_estado() {
    let mut wild = hunt_population(&[("rabbit", 11), ("rabbit", 14), ("rabbit", 18)]);
    let original = wild.encode();
    let mut bodies = Bodies::default();
    let mut blocks = BlockAuthority::default();
    let Cmd::Blocks(command) = load(0, meadow()) else {
        unreachable!()
    };
    blocks.apply(&command, &Default::default());
    let farm = Farm::default();
    let pasture = Pasture {
        blocks: &blocks,
        water: None,
        farm: &farm,
        reserve: None,
        now: 12,
    };
    let p = &mut wild.population;
    // Mismo instante lógico para aislar las conversiones de los cambios vitales.
    for _ in 0..10_000 {
        p.update(&mut bodies, &pasture, observer(0), 12);
        assert_eq!(bodies.active.len(), 3);
        assert_eq!(p.resting, 0);
        p.retire(&mut bodies, &pasture, observer(200));
        p.relevel(&bodies, observer(200), &mut wild.food, 13);
        assert!(bodies.active.is_empty());
        assert_eq!(p.counts().grouped, 3);
        p.relevel(&bodies, observer(1000), &mut wild.food, 13);
        assert_eq!(p.resting, 3);
    }
    assert_eq!(wild.encode(), original);
}

#[test]
fn l1_persigue_y_huye_sin_cuerpos_ni_consultas_de_terreno() {
    let mut sim = remote(hunt_population(&[("rabbit", 12), ("wolf", 20)]), 100);
    run(&mut sim, 25);
    let pop = capture(&mut sim).population;
    let r = &pop.remote.active[&HOME];
    assert_eq!(r.len(), 2);
    for a in r.members() {
        let x = if a.profile.hunt.is_some() { 20 } else { 12 };
        assert!(a.feet[0] < x * B + B / 2);
    }
    assert!(sim.publish(0).bodies.is_empty());
}

#[test]
fn suelo_modificado_reubica_solo_en_una_superficie_valida() {
    let mut wild = hunt_population(&[("rabbit", 12)]);
    wild.population
        .remote
        .fields
        .insert(HOME, vec![[10, 1, 16], [13, 1, 16]]);
    let mut world = remote(wild, 200);
    run(&mut world, 60);
    let floor = Section::from_fn(|x, y, z| {
        if y == 0 {
            GRASS
        } else if x == 12 && z == 16 && y == 1 {
            STONE
        } else {
            AIR
        }
    });
    // Aislar la reubicación de la huida. Ambos observadores están en la misma parcela.
    tick(
        &mut world,
        0,
        &[load(0, floor), Cmd::Observer(observer(14))],
    );
    run(&mut world, 25);
    let out = world.publish(0);
    assert_eq!(out.bodies.len(), 1);
    assert_eq!(out.bodies[0].1.feet(), [13 * B + B / 2, B, 16 * B + B / 2]);
    tick(&mut world, 0, &[Cmd::Observer(observer(0))]);
    run(&mut world, 25);
    let moved = world.publish(0);
    assert_eq!(out.bodies[0].0, moved.bodies[0].0);
    assert_ne!(out.bodies[0].1.feet(), moved.bodies[0].1.feet());
}

#[test]
fn diez_mil_ticks_con_recarga_entre_niveles_reproducen_el_mismo_estado() {
    let mut wild = hunt_population(&[("rabbit", 11), ("rabbit", 14), ("rabbit", 18), ("lynx", 26)]);
    wild.population
        .remote
        .fields
        .insert(HOME, (3..28).map(|x| [x, 1, 16]).collect());
    let mut sim = remote(wild, 200);
    run(&mut sim, 61);
    let snapshot = capture(&mut sim).encode();
    let mut restored = state(CONFIG);
    restored.restore(&snapshot).unwrap();
    let mut replay = Simulation::new();
    for n in 0..10_000 {
        let d = [200, 100, 600, 500, 117, 135, 155][(n / 157) % 7];
        let player = Cmd::Observer(observer(d));
        tick(&mut sim, n as u64, std::slice::from_ref(&player));
        if n == 0 {
            tick(
                &mut replay,
                0,
                &[Cmd::Wildlife(Box::new(restored.clone())), player],
            );
        } else {
            tick(&mut replay, n as u64, &[player]);
        }
        if n % 157 == 0 || n == 9999 {
            assert_eq!(capture(&mut sim).encode(), capture(&mut replay).encode());
        }
    }
}

#[test]
#[ignore = "medición del planificador sin carga de terreno en release"]
fn coste_de_cohortes() {
    let mut wild = state(CONFIG);
    let one = hunt_population(&[("rabbit", 16)]);
    let template = one.population.sleeping[&HOME].values().next().unwrap();
    let n = 256;
    for z in -8..8 {
        for x in -8..8 {
            let plot = [x, z];
            wild.population.serials.insert(plot, 8);
            wild.population.remote.fields.insert(
                plot,
                (3..28).map(|i| [x * 32 + i, 1, z * 32 + 16]).collect(),
            );
            for i in 0..8 {
                let mut a = template.clone();
                a.id = population::prefix(plot) + i as u64 + 1;
                a.feet = [(x * 32 + 8 + i) * B + B / 2, B, (z * 32 + 16) * B + B / 2];
                wild.population.store(a);
            }
        }
    }
    let mut sim = remote(wild, 0);
    run(&mut sim, 100);
    let mut times = Vec::new();
    for i in 0..4000 {
        let t = std::time::Instant::now();
        sim.run_phase(Phase::Entities, i, &[]);
        times.push(t.elapsed().as_nanos());
    }
    times.sort_unstable();
    let out = sim.publish(4100);
    let counts = out.wildlife_levels;
    assert!(out.bodies.is_empty() && out.rabbits.is_empty());
    assert!(counts.grouped > 1000 && counts.individuals > 0);
    println!("{} parcelas, inicio {} individuos, final {counts:?}, p50 {} ns, p95 {} ns, p99 {} ns, máximo {} ns",n,n*8,times[2000],times[3800],times[3960],times[3999]);
}

#[test]
#[ignore = "ensayo regional de un día de simulación sin terreno, en release"]
fn un_dia_de_ecosistema_regional() {
    for species in ["wolf", "lynx"] {
        let mut initial = hunt_population(&[
            ("rabbit", 8),
            ("rabbit", 10),
            ("rabbit", 13),
            ("rabbit", 16),
            (species, 22),
        ]);
        initial
            .population
            .remote
            .fields
            .insert(HOME, (2..27).map(|i| [i, 1, 16]).collect());
        let mut sim = remote(initial, 200);
        for h in 1..=24 {
            run(&mut sim, 3600 * 20);
            let pop = capture(&mut sim).population;
            let counts = pop
                .remote
                .active
                .get(&HOME)
                .map(|r| {
                    let hunters = r.members().filter(|a| a.profile.hunt.is_some()).count();
                    (r.len() - hunters, hunters)
                })
                .unwrap_or_default();
            println!(
                "hora {h} · {species} · {} conejos y {} depredadores",
                counts.0, counts.1
            );
            assert!((1..=12).contains(&counts.0));
            assert!((1..=3).contains(&counts.1));
        }
    }
}
