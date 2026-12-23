//! F10.1 en la misma fase de entidades que usa el ejecutable, sin ventana.
use super::*;
use crate::stream::blocks::{BlockCommand, CellEdit};
use crate::stream::BodyCommand;
use std::sync::Arc;
use vx_core::boxels::{self, BoxelEdits, CellParts, Shape, ShapeSectionBuilder};
use vx_core::gen::{self, WorldKind};
use vx_core::sim::body::{State, MICRO};
use vx_core::sim::tick;
use vx_core::{Section, AIR, STONE, WATER};

fn load(coord: [i32; 3], base: Section) -> SimulationCommand {
    SimulationCommand::Blocks(BlockCommand::Load {
        coord,
        base: Arc::new(base),
        generated: None,
        player: None,
    })
}
fn spawn(id: u64, min: [i32; 3]) -> SimulationCommand {
    SimulationCommand::Body(BodyCommand::Spawn(id, Body::new(min, [MICRO; 3]).unwrap()))
}
fn empty() -> Section {
    Section::from_fn(|_, _, _| AIR)
}

#[test]
fn clasico_aterriza_en_el_terreno_real_y_salta() {
    let kind = WorldKind::VerticalBiomes;
    let column = gen::generate_column(kind, 0, 0, 42);
    let top = (kind.sy_min() * 32..(kind.sy_max() + 1) * 32)
        .rev()
        .find(|&y| {
            let s = &column[(y.div_euclid(32) - kind.sy_min()) as usize];
            boxels::is_solid(s.get(8, y.rem_euclid(32) as usize, 8))
        })
        .unwrap();
    let mut commands: Vec<_> = column
        .into_iter()
        .enumerate()
        .map(|(i, s)| load([0, kind.sy_min() + i as i32, 0], s))
        .collect();
    let floor = (top + 1) * FIXED_ONE;
    commands.push(spawn(
        42,
        [8 * FIXED_ONE, floor + 2 * FIXED_ONE, 8 * FIXED_ONE],
    ));
    let mut world = Simulation::new();
    tick(&mut world, 0, &commands);
    for n in 1..15 {
        tick(&mut world, n, &[]);
    }
    let body = tick(&mut world, 15, &[]).bodies[0].1;
    assert_eq!(body.state(), State::Grounded);
    assert_eq!(body.position()[1], floor);
    let leap = SimulationCommand::Body(BodyCommand::Jump(42, 256));
    assert!(tick(&mut world, 16, &[leap]).bodies[0].1.position()[1] > floor);
}

#[test]
fn edicion_en_el_mismo_tick_invalida_el_tapon_y_descargar_detiene_el_cuerpo() {
    let mut w = Simulation::new();
    let mut shapes = BoxelEdits::default();
    let stone = |_| Some(STONE);
    let tiny = Shape::rectangular([2; 3]).unwrap();
    shapes
        .erase([16, 6, 6], &Shape::rectangular([16, 2, 2]).unwrap(), stone)
        .unwrap();
    // Un hueco adicional mantiene las dos formas en el camino de máscara.
    shapes.erase([18, 2, 2], &tiny, stone).unwrap();
    let pos = [1, 0, 0];
    let open = shapes.cell(pos).unwrap().clone();
    shapes.place([24, 6, 6], &tiny, STONE, stone).unwrap();
    let sealed = shapes.cell(pos).unwrap().clone();
    assert!(sealed.pieces().len() > 4 && open.pieces().len() > 4);
    let edit = |sequence, before, after| {
        SimulationCommand::Blocks(BlockCommand::Edit {
            sequence,
            cells: vec![CellEdit {
                cell: pos,
                before,
                after: Some(after),
            }],
        })
    };
    let walk = || SimulationCommand::Body(BodyCommand::Walk(2, [20 * FIXED_ONE, 0]));
    let mut frame = tick(
        &mut w,
        0,
        &[
            load([0; 3], empty()),
            edit(1, None, sealed.clone()),
            SimulationCommand::Body(BodyCommand::Gravity(0)),
            spawn(2, [7 * MICRO, 3 * MICRO, 3 * MICRO]),
            walk(),
        ],
    );
    assert_eq!(frame.bodies[0].1.position()[0], 11 * MICRO);
    let next = tick(&mut w, 1, &[edit(2, Some(sealed), open), walk()]);
    assert_eq!(next.bodies[0].1.position()[0], 19 * MICRO);
    let unloaded = tick(
        &mut w,
        2,
        &[SimulationCommand::Blocks(BlockCommand::Unload([0; 3]))],
    );
    assert_eq!(unloaded.bodies[0].1.state(), State::Waiting);
    assert_eq!(unloaded.bodies[0].1.position(), next.bodies[0].1.position());
    SimulationOutput::coalesce(
        &mut frame,
        tick(
            &mut w,
            3,
            &[SimulationCommand::Body(BodyCommand::Remove(2))],
        ),
    );
    assert!(frame.bodies.is_empty());
}

#[test]
fn formas_generadas_agua_base_agua_f9_y_aire_editado() {
    let mut world = Simulation::new();
    let mut shapes = ShapeSectionBuilder::default();
    shapes.place([1, 1, 1], [0; 3], [2, 16, 16], STONE).unwrap();
    let base = Section::from_fn(|x, y, z| {
        if (x == 2 || x == 4) && y == 1 && z == 1 {
            WATER
        } else {
            AIR
        }
    });
    let bodies = tick(
        &mut world,
        0,
        &[
            SimulationCommand::EnableWater,
            SimulationCommand::Blocks(BlockCommand::Load {
                coord: [0; 3],
                base: Arc::new(base),
                generated: shapes.build().map(Arc::new),
                player: None,
            }),
            SimulationCommand::Blocks(BlockCommand::Edit {
                sequence: 1,
                cells: vec![CellEdit {
                    cell: [4, 1, 1],
                    before: None,
                    after: Some(CellParts::default()),
                }],
            }),
            SimulationCommand::Water(SimCommand::PourSource([3, 1, 1])),
            SimulationCommand::Body(BodyCommand::Gravity(0)),
            spawn(1, [256; 3]),
            spawn(2, [288, 256, 256]),
            spawn(3, [512, 256, 256]),
            spawn(4, [768, 256, 256]),
            spawn(5, [1024, 256, 256]),
        ],
    )
    .bodies;
    assert_eq!(bodies[0].1.state(), State::Embedded);
    assert_eq!(bodies[1].1.state(), State::Airborne);
    assert!(bodies[2].1.touched_water());
    assert!(bodies[3].1.touched_water());
    assert!(!bodies[4].1.touched_water());
}

#[test]
fn orden_estable_y_repetible_con_256_cuerpos() {
    let run = |ids: Vec<u64>| {
        let mut world = Simulation::new();
        let mut cmds = vec![load(
            [0; 3],
            Section::from_fn(|_, y, _| if y == 0 { STONE } else { AIR }),
        )];
        for id in ids {
            cmds.push(spawn(
                id,
                [id as i32 * MICRO, 512 + (id % 16) as i32 * MICRO, 0],
            ));
        }
        let mut frames = vec![tick(&mut world, 0, &cmds).bodies];
        for n in 1..30 {
            frames.push(tick(&mut world, n, &[]).bodies);
        }
        frames
    };
    let first = run((0..256).collect());
    assert_eq!(first, run((0..256).rev().collect()));
    assert_eq!(first[29].len(), 256);
    assert!(first[29]
        .iter()
        .enumerate()
        .all(|(i, (id, b))| *id == i as u64 && b.state() == State::Grounded));
}

#[test]
fn gravedad_persistente_y_publicacion_del_hilo() {
    let dir = std::env::temp_dir().join(format!("vx-f101-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let make = || Streamer::new(1, WorldKind::VerticalBiomes, 42, 1);
    make().set_entity_gravity(Some(&dir), 0).unwrap();
    let mut streamer = make();
    streamer.restore_entity_gravity(&dir).unwrap();
    streamer.loaded.insert([0; 3], Arc::new(empty()));
    streamer.send_block_load([0; 3]);
    streamer
        .send_body(BodyCommand::Spawn(
            8,
            Body::new([512; 3], [MICRO; 3]).unwrap(),
        ))
        .unwrap();
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        streamer.sim_update();
        if let Some(b) = streamer.body(8) {
            assert_eq!(b.position(), [512; 3]);
            assert_eq!(b.state(), State::Airborne);
            break;
        }
        assert!(
            std::time::Instant::now() < limit,
            "sin publicación de la entidad"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    std::fs::remove_file(dir.join("gravedad-entidades.txt")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
#[ignore = "medición local de la fase Entities en release"]
fn coste_de_cuerpos_activos() {
    use std::hint::black_box;
    use std::time::Instant;
    const STEPS: u64 = 2_000;
    for count in [0, 200, 256, 512, 1024] {
        let mut world = Simulation::new();
        let mut commands = vec![load(
            [0; 3],
            Section::from_fn(|_, y, _| if y == 0 { STONE } else { AIR }),
        )];
        for id in 0..count {
            let min = [(id % 16 + 4) * FIXED_ONE, FIXED_ONE, (id / 16 + 1) * 96];
            commands.push(spawn(id as u64, min));
        }
        tick(&mut world, 0, &commands);
        let mut samples = Vec::with_capacity(STEPS as usize);
        for n in 1..=STEPS {
            // Ida y vuelta de 2 bloques, sin contar la entrega de órdenes.
            if (n - 1) % 10 == 0 {
                let speed = if (n - 1) % 20 == 0 { 4 } else { -4 };
                for id in 0..count {
                    world.apply(&SimulationCommand::Body(BodyCommand::Walk(
                        id as u64,
                        [speed * FIXED_ONE, 0],
                    )));
                }
            }
            let start = Instant::now();
            world.run_phase(Phase::Entities, n, &[]);
            samples.push(start.elapsed().as_nanos());
        }
        samples.sort_unstable();
        let result = black_box(world.bodies.snapshot());
        assert_eq!(result.len(), count as usize);
        assert!(result.iter().all(|(_, b)| b.state() == State::Grounded));
        println!(
            "cuerpos {count} · p50 {} ns · p95 {} ns · p99 {} ns",
            samples[samples.len() / 2],
            samples[samples.len() * 95 / 100],
            samples[samples.len() * 99 / 100]
        );
    }
}
