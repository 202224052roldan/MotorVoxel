//! Pruebas por la misma fase y autoridad de terreno que usa Clásico.
use super::{SimCommand, Simulation, SimulationCommand as Cmd};
use crate::stream::blocks::{BlockCommand, CellEdit};
use crate::stream::{profiles, BodyCommand};
use std::sync::Arc;
use vx_core::boxels::{BoxelEdits, CellParts, Shape};
use vx_core::sim::body::{Body, State, MICRO};
use vx_core::sim::{tick, Phase, TickWorld, FIXED_ONE as B};
use vx_core::{Section, AIR, STONE};

const CONFIG: &str = include_str!("../../../../../entidades/perfiles.toml");

fn load(base: Section) -> Cmd {
    Cmd::Blocks(BlockCommand::Load {
        coord: [0; 3],
        base: Arc::new(base),
        generated: None,
        player: None,
    })
}

fn wall(width: i32, count: u64, reverse: bool) -> Simulation {
    let profiles = profiles::parse(CONFIG).unwrap();
    let base = Section::from_fn(|x, y, z| {
        if y == 0 || (x == 12 && (z as i32 - 8).abs() <= width && y <= 3) {
            STONE
        } else {
            AIR
        }
    });
    let mut commands = vec![
        Cmd::EnableWater,
        load(base),
        Cmd::Observer([20 * B + 80, B, 8 * B + 80]),
    ];
    for i in 0..count {
        let id = if reverse { count - i } else { i + 1 };
        // El primer cuerpo va recto en X. Los demás empiezan ligeramente desalineados.
        let body = Body::new(
            [8 * B, B, 8 * B + ((id - 1) % 3) as i32 * 16],
            [160, B, 160],
        )
        .unwrap();
        commands.extend([
            Cmd::Body(BodyCommand::Spawn(id, body)),
            Cmd::Assign(id, profiles["companion"].clone()),
        ]);
    }
    let mut sim = Simulation::new();
    tick(&mut sim, 0, &commands);
    sim
}

#[test]
#[ignore = "medición local de la fase de entidades ante un muro compartido"]
fn coste_de_muro_compartido() {
    for count in [200, 256, 512, 1024] {
        let mut samples = Vec::new();
        let mut peak = Vec::new();
        for _ in 0..10 {
            let mut world = wall(2, count, false);
            for n in 1..=170 {
                let now = std::time::Instant::now();
                world.run_phase(Phase::Entities, n, &[]);
                let elapsed = now.elapsed().as_nanos();
                samples.push(elapsed);
                let stats = world.bodies.navigation.stats;
                if stats.searched > 0 {
                    assert_eq!(stats.searched, 1);
                    assert_eq!(stats.shared as u64, count - 1);
                    peak.push(elapsed);
                }
            }
            assert!(world
                .bodies
                .snapshot()
                .iter()
                .all(|(_, b)| b.position()[0] > 18 * B));
        }
        samples.sort_unstable();
        peak.sort_unstable();
        assert_eq!(peak.len(), 10);
        println!(
            "muro {count} · p50 {} ns · p95 {} ns · p99 {} ns · tick de búsqueda p50 {} ns",
            samples[850], samples[1615], samples[1683], peak[5]
        );
    }
}

#[test]
fn paso_directo_desvio_local_y_muro_con_ruta_compartida() {
    for width in [-1, 0, 2] {
        let mut a = wall(width, 24, false);
        let mut b = wall(width, 24, true);
        let mut totals = [0; 3];
        let mut around = false;
        for n in 1..=170 {
            let result = tick(&mut a, n, &[]);
            assert_eq!(result.bodies, tick(&mut b, n, &[]).bodies);
            let stats = a.bodies.navigation.stats;
            assert_eq!(stats, b.bodies.navigation.stats);
            totals[0] += stats.local;
            totals[1] += stats.searched;
            totals[2] += stats.shared;
            for (_, body) in result.bodies {
                let [x, y, z] = body.position();
                assert_ne!(body.state(), State::Embedded);
                if width >= 0 && x < 13 * B && x + 160 > 12 * B {
                    assert!(z + 160 <= (8 - width) * B || z >= (9 + width) * B);
                    around = true;
                }
                if n == 170 {
                    assert!(x > 18 * B && y == B, "ancho {width}, {body:?}");
                }
            }
        }
        assert_eq!(around, width >= 0);
        match width {
            -1 => assert_eq!(totals, [0, 0, 0]),
            0 => assert_eq!(totals, [1, 0, 23]),
            _ => assert_eq!(totals, [0, 1, 23]),
        }
    }
}

#[test]
fn edicion_y_agua_descartan_la_ruta_antes_del_siguiente_paso() {
    for water in [false, true] {
        let mut sim = wall(2, 1, false);
        let n = (1..90)
            .find(|&n| {
                tick(&mut sim, n, &[]);
                sim.bodies.navigation.stats.searched == 1
            })
            .unwrap();
        let at = sim.bodies.snapshot()[0].1.position();
        // El rodeo empezaría moviéndose en Z. Al invalidarlo vuelve al intento en X.
        let cell = [12, 1, 5];
        let update = if water {
            Cmd::Water(SimCommand::PourSource(cell))
        } else {
            Cmd::Blocks(BlockCommand::Edit {
                sequence: 1,
                cells: vec![CellEdit {
                    cell: [12, 1, 8],
                    before: None,
                    after: Some(CellParts::default()),
                }],
            })
        };
        let after = tick(&mut sim, n + 1, &[update]).bodies[0].1;
        assert_eq!(after.position()[2], at[2], "agua {water}");
    }
}

#[test]
fn el_cuerpo_minimo_encuentra_el_giro_del_cincel_y_el_doble_no_cabe() {
    let mut holes = BoxelEdits::default();
    let shape = |size| Shape::rectangular(size).unwrap();
    holes
        .erase([16, 6, 6], &shape([16, 2, 2]), |_| Some(STONE))
        .unwrap();
    holes
        .place([24, 6, 6], &shape([2; 3]), STONE, |_| Some(STONE))
        .unwrap();
    holes
        .erase([22, 6, 8], &shape([6, 2, 2]), |_| Some(STONE))
        .unwrap();
    let cell = [1, 0, 0];
    let profiles = profiles::parse(CONFIG).unwrap();
    let mut sim = Simulation::new();
    let mut commands = vec![
        load(Section::from_fn(|x, _, _| if x == 1 { STONE } else { AIR })),
        Cmd::Blocks(BlockCommand::Edit {
            sequence: 1,
            cells: vec![CellEdit {
                cell,
                before: None,
                after: holes.cell(cell).cloned(),
            }],
        }),
        Cmd::Body(BodyCommand::Gravity(0)),
        Cmd::Observer([5 * B, 3 * MICRO, 3 * MICRO + MICRO / 2]),
    ];
    for id in [1, 2] {
        let side = MICRO * id as i32;
        let body = Body::new([B - side, 3 * MICRO, 3 * MICRO], [side; 3]).unwrap();
        commands.extend([
            Cmd::Body(BodyCommand::Spawn(id, body)),
            Cmd::Assign(id, profiles["companion"].clone()),
        ]);
    }
    tick(&mut sim, 0, &commands);
    let mut turn = false;
    for n in 1..=40 {
        let out = tick(&mut sim, n, &[]);
        let small = out.bodies[0].1;
        turn |= small.position()[2] == 4 * MICRO;
        assert!(out.bodies[1].1.position()[0] + 2 * MICRO <= B);
        assert_ne!(small.state(), State::Embedded);
        if n == 40 {
            assert!(turn && small.position()[0] >= 2 * B, "{small:?}");
        }
    }
}
