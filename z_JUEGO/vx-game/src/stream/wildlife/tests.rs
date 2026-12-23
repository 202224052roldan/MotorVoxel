use super::*;
use crate::stream::blocks::BlockCommand;
use crate::stream::profiles;
use crate::stream::simulation::{Simulation, SimulationCommand as Cmd};
use vx_core::sim::{tick, Phase, TickWorld};
use vx_core::{Section, AIR, GRASS, STONE, WATER};

const CONFIG: &str = include_str!("../../../../../entidades/perfiles.toml");

mod load;
mod regions;
mod walks;

#[test]
fn sobrevolar_a_veinte_y_treinta_y_dos_bloques_conserva_las_dos_especies() {
    use vx_core::gen::{generate_column_shaped, WorldKind::VerticalBiomes as CLASSIC};
    let seed = 20261027;
    for (x, y, z, hunter) in [(19560, 392, -6002, "wolf"), (19575, 391, -5299, "lynx")] {
        let [sx, sy, sz] = [x, y, z].map(|n: i32| n.div_euclid(32));
        let (sections, shapes) = generate_column_shaped(CLASSIC, sx, sz, seed);
        let i = (sy - CLASSIC.sy_min()) as usize;
        let ground = Cmd::Blocks(BlockCommand::Load {
            coord: [sx, sy, sz],
            base: Arc::new(sections[i].clone()),
            generated: shapes[i].clone(),
            player: None,
        });
        let mut expected = None;
        for height in [6, 20, 32, 64] {
            let mut wild = Wildlife::new(seed, &profiles::parse(CONFIG).unwrap());
            wild.population.world = Some(CLASSIC);
            let mut world = Simulation::new();
            tick(
                &mut world,
                0,
                &[
                    Cmd::Wildlife(Box::new(wild)),
                    Cmd::Observer([x * B, (y + height) * B, z * B]),
                ],
            );
            // Sin sección de suelo, ni siquiera se reserva la parcela.
            run(&mut world, 25);
            assert!(capture(&mut world).population.serials.is_empty());
            tick(&mut world, 26, std::slice::from_ref(&ground));
            run(&mut world, 11);
            let out = world.publish(37);
            if height == 64 {
                assert!(out.bodies.is_empty());
                continue;
            }
            assert!(
                out.behaviors
                    .iter()
                    .any(|c| c.profile.name == hunter && !c.sleeping),
                "{hunter} a {height} bloques"
            );
            assert!(out.behaviors.iter().any(|c| c.profile.name == "rabbit"));
            let ids: Vec<_> = out.bodies.iter().map(|(id, _)| *id).collect();
            assert_eq!(&ids, expected.get_or_insert_with(|| ids.clone()));
        }
    }
}

fn load(x: i32, base: Section) -> Cmd {
    Cmd::Blocks(BlockCommand::Load {
        coord: [x, 0, 0],
        base: Arc::new(base),
        generated: None,
        player: None,
    })
}

fn meadow() -> Section {
    Section::from_fn(|_, y, _| if y == 0 { GRASS } else { AIR })
}

fn state(source: &str) -> Wildlife {
    Wildlife::new(42, &profiles::parse(source).unwrap())
}

fn start(wild: Wildlife, terrain: Section) -> Simulation {
    let mut world = Simulation::new();
    tick(
        &mut world,
        0,
        &[
            Cmd::Wildlife(Box::new(wild)),
            load(0, terrain),
            Cmd::Observer([B, B, B]),
        ],
    );
    world
}

fn capture(world: &mut Simulation) -> Wildlife {
    let (reply, rx) = std::sync::mpsc::channel();
    world.run_phase(
        Phase::Inputs,
        0,
        &[Cmd::CaptureWildlife {
            reply,
            freeze: false,
        }],
    );
    rx.try_recv().unwrap()
}

fn run(world: &mut Simulation, count: u64) {
    for n in 1..=count {
        world.run_phase(Phase::Entities, n, &[]);
    }
}

#[test]
fn habitat_exige_suelo_completo_hierba_suficiente_y_aire() {
    for surface in [STONE, vx_core::GRASS_DRY, GRASS, vx_core::GRASS_MEADOW] {
        let mut sim = start(
            state(CONFIG),
            Section::from_fn(|_, y, _| if y == 0 { surface } else { AIR }),
        );
        run(&mut sim, 30);
        let out = sim.publish(30);
        let ok = surface == GRASS || surface == vx_core::GRASS_MEADOW;
        assert_eq!((2..=4).contains(&out.rabbits.len()), ok);
        assert!(out
            .bodies
            .iter()
            .all(|(id, b)| *id >= WILD && b.feet()[1] == B));
    }
    for roof in [WATER, STONE] {
        let mut sim = start(
            state(CONFIG),
            Section::from_fn(|_, y, _| match y {
                0 => GRASS,
                1 => roof,
                _ => AIR,
            }),
        );
        run(&mut sim, 50);
        assert!(sim.publish(50).bodies.is_empty());
    }
    let mut sim = start(
        state(CONFIG),
        Section::from_fn(|x, y, z| if y == 0 && x == z { GRASS } else { AIR }),
    );
    run(&mut sim, 50);
    assert!(sim.publish(50).bodies.is_empty());
}

#[test]
fn reserva_se_consume_una_vez_y_rebrota_sin_editar_voxeles() {
    let mut sim = start(
        state(CONFIG),
        Section::from_fn(|x, y, z| match (x, y, z) {
            (16, 0, 16) => GRASS,
            (_, 0, _) => STONE,
            _ => AIR,
        }),
    );
    let hash = sim.publish(0).blocks.stats.hash;
    let profile = profiles::parse(CONFIG).unwrap()["rabbit"].clone();
    let mut orders = Vec::new();
    for id in [2, 1] {
        let body = rabbit_body([16 * B + B / 2, B, 16 * B + B / 2], false).unwrap();
        orders.extend([
            Cmd::Body(BodyCommand::Rabbit(id, body, 0, [1, 0])),
            Cmd::Assign(id, profile.clone()),
            Cmd::Body(BodyCommand::Hunger(id, 60)),
        ]);
    }
    tick(&mut sim, 1, &orders);
    // El tick de búsqueda precede a los veinte ticks de comer de la máquina de F10.3.
    let search = tick(&mut sim, 2, &[]);
    assert!(search.behaviors.iter().all(|s| s.hunger == 60));
    assert!(capture(&mut sim).food.empty.is_empty());
    run(&mut sim, 20);
    let out = sim.publish(22);
    assert_eq!(out.behaviors[0].hunger, 0);
    assert!(out.behaviors[1].hunger >= 60);
    assert_eq!(hash, out.blocks.stats.hash);
    let mut saved = capture(&mut sim);
    assert_eq!(saved.food.empty.len(), 1);
    let at = saved.food.empty[&[16, 1, 16]];
    assert_eq!(at, saved.now + pasture::REGROW);
    saved.food.restore(at - 1);
    assert_eq!(saved.food.empty.len(), 1);
    saved.food.restore(at);
    assert!(saved.food.empty.is_empty());
    run(&mut sim, pasture::REGROW + 21);
    assert!(sim.publish(1900).behaviors.iter().any(|s| s.hunger < 3));
}

#[test]
fn nacimiento_crecimiento_tope_y_vejez_sin_resembrar_al_recargar() {
    let config = CONFIG
        .replace("group_max = 4", "group_max = 2")
        .replace("limit = 12", "limit = 3")
        .replace("maturity = 180", "maturity = 2")
        .replace("breeding_interval = 240", "breeding_interval = 1")
        .replace("lifespan = 7200", "lifespan = 12");
    let mut sim = start(state(&config), meadow());
    run(&mut sim, 45);
    let group = sim.publish(45);
    assert_eq!(group.behaviors.len(), 3);
    let (id, child) = group.bodies[2];
    assert!(group.behaviors[2].life.unwrap().young);
    let child_radius = child.feet()[0] - child.position()[0];
    assert!(child_radius > 0);
    run(&mut sim, 70);
    let grown = sim.publish(115);
    assert_eq!(grown.bodies.len(), 3);
    assert_eq!(grown.bodies[2].0, id);
    assert!(!grown.behaviors[2].life.unwrap().young);
    let adult = grown.bodies[2].1;
    assert_eq!(child.feet(), adult.feet());
    assert!(adult.feet()[0] - adult.position()[0] > child_radius);
    run(&mut sim, 300);
    assert!(sim.publish(415).bodies.is_empty());
    let mut restored = state(&config);
    restored.restore(&capture(&mut sim).encode()).unwrap();
    let mut sim = start(restored, meadow());
    run(&mut sim, 40);
    assert!(sim.publish(40).bodies.is_empty());
}

#[test]
fn pasar_hambre_sin_alimento_reduce_vida_hasta_morir() {
    let mut sim = start(state(CONFIG), meadow());
    run(&mut sim, 24);
    let ids = sim.publish(24).bodies;
    assert!(!ids.is_empty());
    let mut orders = vec![load(
        0,
        Section::from_fn(|_, y, _| if y == 0 { STONE } else { AIR }),
    )];
    orders.extend(
        ids.iter()
            .map(|(id, _)| Cmd::Body(BodyCommand::Hunger(*id, 100))),
    );
    tick(&mut sim, 25, &orders);
    run(&mut sim, 25);
    assert!(sim
        .publish(50)
        .behaviors
        .iter()
        .all(|s| s.life.unwrap().health < 10));
    run(&mut sim, 220);
    assert!(sim.publish(270).bodies.is_empty());
}

#[test]
fn guardar_dormir_y_despertar_conserva_ids_salud_edad_y_reservas() {
    let mut sim = start(state(CONFIG), meadow());
    run(&mut sim, 690);
    let snapshot = capture(&mut sim);
    let text = snapshot.encode();
    assert!(!snapshot.food.empty.is_empty());
    let mut read = state(CONFIG);
    read.restore(&text).unwrap();
    assert_eq!(read.encode(), text);
    assert!(state(CONFIG).restore(&text[..text.len() - 3]).is_err());
    assert!(state(CONFIG)
        .restore(&text.replace("VXFAUNA1", "VXFAUNA2"))
        .is_err());
    let expected = sim.publish(690).bodies;
    assert!(!expected.is_empty());
    let mut next = start(read, meadow());
    run(&mut next, 28);
    assert_eq!(next.publish(28).bodies, expected);
    for n in 0..10 {
        tick(&mut next, n, &[Cmd::Observer([200 * B, B, B])]);
        run(&mut next, 25);
        assert!(next.publish(n).bodies.is_empty());
        tick(&mut next, n, &[Cmd::Observer([B, B, B])]);
        run(&mut next, 25);
        assert_eq!(next.publish(n).bodies, expected);
    }
}

#[test]
fn orden_de_carga_y_coordenadas_negativas_no_cambian_la_poblacion() {
    let run_world = |reverse: bool| {
        let mut sim = Simulation::new();
        let mut commands = vec![load(-1, meadow()), load(0, meadow())];
        if reverse {
            commands.reverse();
        }
        commands.extend([
            Cmd::Wildlife(Box::new(state(CONFIG))),
            Cmd::Observer([0, B, 0]),
        ]);
        tick(&mut sim, 0, &commands);
        run(&mut sim, 10_000);
        let saved = capture(&mut sim);
        assert_eq!(saved.population.serials.len(), 2);
        assert!(saved
            .population
            .sleeping
            .values()
            .all(|g| !g.is_empty() && g.len() <= 12));
        saved.encode()
    };
    assert_eq!(run_world(true), run_world(false));
}

#[test]
fn perfiles_rechazan_parametros_de_poblacion_incoherentes() {
    for (key, bad) in [
        ("limit = 12", "limit = 1"),
        ("lifespan = 7200", "lifespan = 10"),
        ("group_min = 2", "group_min = 7"),
        ("grass", "rock"),
        ("min_food = 8", "min_food = 30"),
    ] {
        assert!(profiles::parse(&CONFIG.replace(key, bad)).is_err());
    }
}

#[test]
fn un_cultivo_agua_o_cincel_excluyen_el_pasto() {
    use crate::stream::{blocks::CellEdit, sim::SimCommand};
    use vx_core::boxels::{BoxelEdits, Shape};
    let mut sim = start(state(CONFIG), meadow());
    let mut parts = BoxelEdits::default();
    parts
        .erase([16, 14, 16], &Shape::rectangular([2; 3]).unwrap(), |_| {
            Some(GRASS)
        })
        .unwrap();
    let mut commands = vec![
        Cmd::EnableWater,
        load(0, meadow()),
        Cmd::Plant {
            cell: [2, 1, 1],
            species: vx_core::sim::plants::Species::Wheat,
        },
        Cmd::Water(SimCommand::PourSource([3, 1, 1])),
        Cmd::Blocks(BlockCommand::Edit {
            sequence: 1,
            cells: vec![CellEdit {
                cell: [1, 0, 1],
                before: None,
                after: parts.cell([1, 0, 1]).cloned(),
            }],
        }),
    ];
    for id in 1..=3 {
        let body = rabbit_body([id * B + B / 2, B, B + B / 2], false).unwrap();
        let profile = profiles::parse(CONFIG).unwrap()["rabbit"].clone();
        commands.extend([
            Cmd::Body(BodyCommand::Rabbit(id as u64, body, 0, [1, 0])),
            Cmd::Assign(id as u64, profile),
            Cmd::Body(BodyCommand::Hunger(id as u64, 60)),
        ]);
    }
    commands.push(Cmd::Observer([25 * B, B, 20 * B]));
    tick(&mut sim, 1, &commands);
    run(&mut sim, 22);
    assert!(sim
        .publish(23)
        .behaviors
        .iter()
        .filter(|c| c.id < WILD)
        .all(|s| s.hunger >= 60));
    assert!(capture(&mut sim).food.empty.is_empty());
}

#[test]
fn checkpoint_y_cierre_real_conservan_los_mismos_individuos() {
    use crate::stream::Streamer;
    use std::time::{Duration, Instant};
    use vx_core::gen::WorldKind;
    let dir = std::env::temp_dir().join(format!(
        "vx-fauna-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let mut expected = Vec::new();
    for pass in 0..2 {
        let mut s = Streamer::new_lit(1, WorldKind::VerticalBiomes, 42, 1);
        s.enable_saving(&dir, s.world_key()).unwrap();
        s.loaded.insert([0, 0, 0], Arc::new(meadow()));
        s.loaded_cols.insert([0, 0]);
        s.enable_wildlife(Some(&dir)).unwrap();
        s.behavior_player([1., 1., 1.]);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            s.sim_update();
            let ids: Vec<_> = s
                .sim
                .as_ref()
                .unwrap()
                .bodies
                .iter()
                .map(|(id, _)| *id)
                .collect();
            if !ids.is_empty() {
                if pass == 0 {
                    expected = ids;
                } else {
                    assert_eq!(expected, ids);
                }
                break;
            }
            assert!(Instant::now() < deadline, "La fauna no se publicó");
            std::thread::sleep(Duration::from_millis(5));
        }
        s.checkpoint_save(1);
        s.finish_saving().unwrap();
        let file = std::fs::read_to_string(dir.join("fauna.v1")).unwrap();
        let mut saved = state(CONFIG);
        saved.restore(&file).unwrap();
        assert_eq!(saved.population.sleeping[&[0, 0]].len(), expected.len());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "medición de población activa en release"]
fn coste_de_poblacion() {
    for count in [200, 256] {
        let mut initial = state(CONFIG);
        let profile = initial
            .population
            .profiles
            .iter()
            .find(|p| p.name == "rabbit")
            .unwrap()
            .clone();
        initial.population.serials.insert([0, 0], count);
        for i in 0..count {
            let x = 8 + (i as i32 % 16);
            let z = 8 + (i as i32 / 16);
            initial.population.store(Animal {
                id: population::prefix([0, 0]) | u64::from(i + 1),
                profile: profile.clone(),
                feet: [x * B + B / 2, B, z * B + B / 2],
                velocity: [0; 3],
                life: Life {
                    age: 180,
                    health: 10,
                    young: false,
                    cooldown: 1,
                },
                hunger: (i % 30) as u8,
                subsecond: i % 20,
            });
        }
        let mut world = start(initial, meadow());
        run(&mut world, 820);
        let mut samples = Vec::new();
        for n in 821..=2820 {
            let t = std::time::Instant::now();
            world.run_phase(Phase::Entities, n, &[]);
            samples.push(t.elapsed().as_nanos());
        }
        let out = world.publish(2820);
        assert_eq!(out.bodies.len(), count as usize);
        samples.sort_unstable();
        println!(
            "fauna {count} · p50 {} ns · p95 {} ns · p99 {} ns",
            samples[1000], samples[1900], samples[1980]
        );
    }
}

fn hunt_scene(names: &[(&str, i32)]) -> Simulation {
    start(hunt_population(names), meadow())
}

fn hunt_population(names: &[(&str, i32)]) -> Wildlife {
    let mut wild = state(CONFIG);
    let catalog = profiles::parse(CONFIG).unwrap();
    wild.population.serials.insert([0, 0], names.len() as u32);
    for (i, &(name, x)) in names.iter().enumerate() {
        let profile = catalog[name].clone();
        wild.population.store(Animal {
            id: population::prefix([0, 0]) | (i + 1) as u64,
            feet: [x * B + B / 2, B, 16 * B + B / 2],
            velocity: [0; 3],
            life: Life {
                age: 500,
                health: profile.species.health,
                young: false,
                cooldown: 200,
            },
            profile,
            hunger: 12,
            subsecond: 0,
        });
    }
    wild
}

#[test]
fn una_colonia_llena_de_conejos_permite_una_camada_de_lobos() {
    let mut animals: Vec<_> = (6..18).map(|x| ("rabbit", x)).collect();
    animals.extend([("wolf", 22), ("wolf", 24)]);
    let mut wild = hunt_population(&animals);
    for a in wild
        .population
        .sleeping
        .values_mut()
        .flat_map(|group| group.values_mut())
    {
        a.life.cooldown = 0;
        a.hunger = 0;
    }
    let mut sim = start(wild, meadow());
    run(&mut sim, 70);
    let out = sim.publish(70);
    assert_eq!(out.behaviors.len(), 15);
    assert!(out
        .behaviors
        .iter()
        .any(|s| s.profile.name == "wolf" && s.life.is_some_and(|l| l.young)));
    let saved = capture(&mut sim).encode();
    let mut restored = state(CONFIG);
    restored.restore(&saved).unwrap();
    assert_eq!(restored.encode(), saved);
}

#[test]
fn lobo_persigue_lince_acecha_y_salta_y_ambos_capturan() {
    for name in ["wolf", "lynx"] {
        let mut sim = hunt_scene(&[("rabbit", 12), (name, 5)]);
        let mut stalk = false;
        let mut leap = false;
        let mut flee = false;
        let mut strikes = 0;
        let mut fed = false;
        for n in 1..=165 {
            let out = tick(&mut sim, n, &[]);
            for c in out.behaviors {
                let a = c.action;
                stalk |= a.stalk;
                leap |= a.pounce;
                flee |= a.danger.is_some();
                strikes += u32::from(a.strike);
                fed |= a.feeding && c.hunger == 0;
            }
        }
        assert_eq!(stalk, name == "lynx", "{name}");
        assert_eq!(leap, name == "lynx", "{name}");
        assert!(flee, "{name}");
        assert_eq!(strikes, 1, "{name}");
        assert!(fed, "{name}");
        assert_eq!(sim.publish(165).bodies.len(), 1);
    }
}

#[test]
fn dos_cazadores_no_duplican_el_objetivo_ni_la_captura() {
    let mut sim = hunt_scene(&[("rabbit", 12), ("wolf", 7), ("lynx", 18)]);
    let mut strikes = 0;
    for n in 1..=165 {
        let out = tick(&mut sim, n, &[]);
        assert!(
            out.behaviors
                .iter()
                .filter(|c| c.action.target.is_some())
                .count()
                <= 1
        );
        strikes += out.behaviors.iter().filter(|c| c.action.strike).count();
    }
    assert_eq!(strikes, 1);
    assert_eq!(sim.publish(165).bodies.len(), 2);
}

#[test]
fn en_clasico_el_bosque_tiene_lobos_y_la_taiga_linces() {
    use vx_core::gen::{generate_column_shaped, WorldKind::VerticalBiomes as CLASSIC};
    for (x, y, z, name) in [(19560, 393, -6002, "wolf"), (19575, 392, -5299, "lynx")] {
        let seed = 20261027;
        let mut wild = Wildlife::new(seed, &profiles::parse(CONFIG).unwrap());
        wild.population.world = Some(CLASSIC);
        let [sx, sy, sz] = [x, y, z].map(|n: i32| n.div_euclid(32));
        let (sections, shapes) = generate_column_shaped(CLASSIC, sx, sz, seed);
        let i = (sy - CLASSIC.sy_min()) as usize;
        let mut world = Simulation::new();
        tick(
            &mut world,
            0,
            &[
                Cmd::Wildlife(Box::new(wild)),
                Cmd::Blocks(BlockCommand::Load {
                    coord: [sx, sy, sz],
                    base: Arc::new(sections[i].clone()),
                    generated: shapes[i].clone(),
                    player: None,
                }),
                Cmd::Observer([x * B, (y + 4) * B, z * B]),
            ],
        );
        run(&mut world, 12);
        let out = world.publish(12);
        let hunters: Vec<_> = out
            .behaviors
            .iter()
            .filter(|c| c.profile.hunt.is_some())
            .collect();
        assert!(!hunters.is_empty(), "{name}");
        assert!(hunters.iter().all(|c| c.profile.name == name));
        assert!(out.behaviors.len() > hunters.len() * 2);
    }
}

#[test]
fn el_contacto_exige_terreno_confirmado_y_no_atraviesa_un_tabique_de_cincel() {
    use vx_core::boxels::{Cuboid, Piece};
    use vx_core::sim::body::{clear_contact, Cell, Terrain};
    struct Wall(Option<Vec<Piece>>);
    impl Terrain for Wall {
        fn cell(&mut self, _: [i32; 3]) -> Option<Cell<'_>> {
            self.0.as_deref().map(Cell::Pieces)
        }
    }
    let a = [B / 4, B / 2, B / 2];
    let b = [3 * B / 4, B / 2, B / 2];
    let mut wall = Wall(Some(vec![Piece {
        bounds: Cuboid::new([8, 0, 0], [2, 16, 16]).unwrap(),
        block: STONE,
    }]));
    assert!(!clear_contact(&mut wall, a, b));
    assert!(!clear_contact(&mut Wall(None), a, b));
    assert!(clear_contact(&mut Wall(Some(vec![])), a, b));
}

#[test]
fn al_agotar_el_prado_cercano_el_conejo_busca_otra_franja_sin_pedir_terreno() {
    let mut wild = hunt_population(&[("rabbit", 14)]);
    let rabbit = wild
        .population
        .sleeping
        .get_mut(&[0, 0])
        .unwrap()
        .values_mut()
        .next()
        .unwrap();
    rabbit.hunger = 60;
    for x in 10..=18 {
        for z in 12..=20 {
            wild.food.insert([x, 1, z], pasture::REGROW);
        }
    }
    let mut sim = start(wild, meadow());
    run(&mut sim, 360);
    let out = sim.publish(360);
    assert_eq!(out.behaviors.len(), 1);
    assert!(out.behaviors[0].hunger < 30);
    assert_eq!(out.behaviors[0].life.unwrap().health, 10);
}
