//! D-1: repetición de comandos, reconciliación y consumidores del delta.
use super::*;
use crate::stream::{
    p5_0_measure as measure,
    simulation::{Simulation, SimulationCommand},
};
use vx_core::boxels::ShapeSectionBuilder;
use vx_core::gen::WorldKind;
use vx_core::sim::{tick, Gravity, Phase, TickWorld};
use vx_core::{AIR, SAND, STONE, WOOD};

fn key(seed: u32) -> WorldKey {
    vx_core::world::WorldSpec::new(WorldKind::Plain, seed).key()
}
fn ground() -> Arc<Section> {
    Arc::new(Section::from_fn(|_, y, _| if y == 0 { STONE } else { AIR }))
}
fn generated() -> Arc<ShapeSection> {
    let mut b = ShapeSectionBuilder::default();
    b.place([8, 8, 8], [0; 3], [4, 16, 4], WOOD).unwrap();
    Arc::new(b.build().unwrap())
}
fn initialize(world: &mut Simulation, mirror: &mut BoxelEdits, model: &mut BlockMirror) {
    mirror.install_generated([0; 3], generated());
    let commands = [
        SimulationCommand::Blocks(BlockCommand::Bootstrap {
            edits: mirror.clone(),
            world: model.world,
        }),
        SimulationCommand::Blocks(BlockCommand::Load {
            coord: [0; 3],
            base: ground(),
            generated: Some(generated()),
            player: None,
        }),
        SimulationCommand::EnableWater,
        SimulationCommand::RefreshWater([0; 3]),
        SimulationCommand::Water(super::super::sim::SimCommand::PourSource([16, 8, 16])),
    ];
    let frame = tick(world, 0, &commands);
    model.reconcile(mirror, frame.blocks);
}
fn predict(
    mirror: &mut BoxelEdits,
    model: &mut BlockMirror,
    cell: Cell,
    value: Option<CellParts>,
) -> BlockCommand {
    let before = mirror.player_cell(cell).cloned();
    mirror.set_player_cell(cell, value.clone());
    model.predict(vec![CellEdit {
        cell,
        before,
        after: value,
    }])
}

#[derive(Clone)]
enum Recorded {
    Block(BlockCommand),
    Pour(Cell),
}
fn replay(seed: u32, exporter: &mut Streamer) -> Vec<(u64, u64, Vec<u8>)> {
    let mut world = Simulation::new();
    let mut mirror = BoxelEdits::default();
    let mut model = BlockMirror::new(key(seed));
    initialize(&mut world, &mut mirror, &mut model);
    let mut script = Vec::new();
    let mut rng = u64::from(seed) + 1;
    // Primero graba la sesión; las precondiciones se calculan con el mismo BoxelEdits del espejo.
    let mut recorder = mirror.clone();
    for step in 0..4 {
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let cell = if step == 0 {
            [8, 8, 8]
        } else {
            [
                (rng % 20 + 1) as i32,
                ((rng >> 8) % 8 + 1) as i32,
                ((rng >> 16) % 20 + 1) as i32,
            ]
        };
        let before = recorder.player_cell(cell).cloned();
        let value = match (seed + step) % 4 {
            0 => Some(CellParts::default()),
            1 => Some(
                CellParts::from_pieces(vec![vx_core::boxels::Piece {
                    bounds: vx_core::boxels::Cuboid::new([0; 3], [4, 16, 4]).unwrap(),
                    block: WOOD,
                }])
                .unwrap(),
            ),
            2 => None,
            _ => Some(CellParts::from_block(if step % 2 == 0 {
                WOOD
            } else {
                STONE
            })),
        };
        recorder.set_player_cell(cell, value.clone());
        let mut commands = vec![Recorded::Block(BlockCommand::Edit {
            sequence: u64::from(step) + 1,
            cells: vec![CellEdit {
                cell,
                before,
                after: recorder.player_cell(cell).cloned(),
            }],
        })];
        if step == 1 {
            commands.push(Recorded::Block(BlockCommand::Unload([0; 3])));
            commands.push(Recorded::Block(BlockCommand::Load {
                coord: [0; 3],
                base: ground(),
                generated: Some(generated()),
                player: None,
            }));
        }
        if step % 2 == 0 {
            commands.push(Recorded::Pour([16, 8, 16]));
        }
        script.push(commands);
    }
    let mut trace = Vec::new();
    for (index, recorded) in script.iter().enumerate() {
        let mut commands = Vec::new();
        for action in recorded {
            match action {
                Recorded::Block(BlockCommand::Edit { sequence, cells }) => {
                    for change in cells {
                        mirror.set_player_cell(change.cell, change.after.clone());
                    }
                    let command = model.predict(cells.clone());
                    assert!(matches!(&command,BlockCommand::Edit {sequence:n,..} if n==sequence));
                    commands.push(SimulationCommand::Blocks(command));
                }
                Recorded::Block(command) => {
                    if matches!(command, BlockCommand::Unload(_)) {
                        mirror.remove_generated([0; 3]);
                    }
                    if matches!(command, BlockCommand::Load { .. }) {
                        mirror.install_generated([0; 3], generated());
                    }
                    commands.push(SimulationCommand::Blocks(command.clone()));
                }
                Recorded::Pour(cell) => commands.push(SimulationCommand::Water(
                    super::super::sim::SimCommand::PourSource(*cell),
                )),
            }
        }
        let output = tick(&mut world, index as u64 + 1, &commands);
        let hash = output.blocks.stats.hash;
        let water = output.water.unwrap().hash;
        model.reconcile(&mut mirror, output.blocks);
        assert_eq!(model.divergences, 0, "semilla {seed}");
        let authority =
            EditLog::from_edits(&world.blocks.edits, key(seed), index as u64 + 1).encode();
        exporter.edits = mirror.clone();
        let local = exporter.export_edit_log(key(seed), index as u64 + 1);
        assert_eq!(
            hash,
            registry_fingerprint(&mirror).0,
            "huella incremental {seed}"
        );
        assert_eq!(local, authority, "registro/bytes, semilla {seed}");
        for cell in [[8, 8, 8], [16, 8, 16]] {
            assert_eq!(mirror.cell(cell), world.blocks.edits.cell(cell));
        }
        trace.push((hash, water, local));
    }
    trace
}
#[test]
fn d1_mil_sesiones_reproducen_hash_por_tick_y_registro_byte_a_byte() {
    let mut exporter = Streamer::new(1, WorldKind::Plain, 42, 1);
    for seed in 0..1000 {
        assert_eq!(
            replay(seed, &mut exporter),
            replay(seed, &mut exporter),
            "repetición {seed}"
        );
    }
}

#[test]
fn d1_fusion_conserva_todos_los_acuses_y_la_ultima_celda_incluida_baja() {
    let mut world = Simulation::new();
    let mut edits = BoxelEdits::default();
    let mut model = BlockMirror::new(key(42));
    initialize(&mut world, &mut edits, &mut model);
    let mut merged = PublishedBlocks::default();
    for (i, value) in [
        Some(CellParts::from_block(WOOD)),
        Some(CellParts::default()),
        None,
    ]
    .into_iter()
    .enumerate()
    {
        let command = predict(&mut edits, &mut model, [4, 4, 4], value);
        let output = tick(
            &mut world,
            i as u64 + 1,
            &[SimulationCommand::Blocks(command)],
        );
        PublishedBlocks::coalesce(&mut merged, output.blocks);
    }
    assert_eq!(merged.confirmations.len(), 3);
    assert_eq!(merged.cells.get(&[4, 4, 4]), Some(&None));
    model.reconcile(&mut edits, merged);
    assert!(model.pending.is_empty());
    assert_eq!(model.divergences, 0);
    assert_eq!(edits.player_cell([4, 4, 4]), None);
}
#[test]
fn d1_acuse_antiguo_no_pisa_prediccion_posterior_y_rechazo_la_corrige() {
    let mut world = Simulation::new();
    let mut edits = BoxelEdits::default();
    let mut model = BlockMirror::new(key(42));
    initialize(&mut world, &mut edits, &mut model);
    let first = predict(
        &mut edits,
        &mut model,
        [4, 4, 4],
        Some(CellParts::from_block(WOOD)),
    );
    let old = tick(&mut world, 1, &[SimulationCommand::Blocks(first)]);
    let second = predict(
        &mut edits,
        &mut model,
        [4, 4, 4],
        Some(CellParts::from_block(STONE)),
    );
    model.reconcile(&mut edits, old.blocks);
    assert_eq!(
        edits.player_cell([4, 4, 4]),
        Some(&CellParts::from_block(STONE))
    );
    let rejected = tick(
        &mut world,
        2,
        &[
            SimulationCommand::Blocks(BlockCommand::Unload([0; 3])),
            SimulationCommand::Blocks(second),
        ],
    );
    model.reconcile(&mut edits, rejected.blocks);
    assert_eq!(model.divergences, 1);
    assert_eq!(
        edits.player_cell([4, 4, 4]),
        Some(&CellParts::from_block(WOOD))
    );
}
#[test]
fn d1_el_agua_ve_la_edicion_en_inputs_antes_de_scheduled() {
    let mut world = Simulation::new();
    let mut edits = BoxelEdits::default();
    let mut model = BlockMirror::new(key(42));
    initialize(&mut world, &mut edits, &mut model);
    let command = predict(
        &mut edits,
        &mut model,
        [16, 8, 16],
        Some(CellParts::from_block(STONE)),
    );
    let output = tick(&mut world, 1, &[SimulationCommand::Blocks(command)]);
    let layer = output
        .water
        .unwrap()
        .dirty
        .into_iter()
        .find(|d| d.coord == [0; 3])
        .expect("capa publicada");
    assert_eq!(
        layer
            .cells
            .map_or(0, |cells| cells[8 * 1024 + 16 * 32 + 16]),
        0,
        "la fuente queda ahogada en este tick"
    );
}

fn stream_fixture() -> (Streamer, measure::BackendMedida) {
    let mut s = Streamer::new_lit(2, WorldKind::Plain, measure::SEED, 2);
    // El contrato del delta necesita una sección cargada; no un mundo del banco release.
    s.loaded.insert([0, 1, 0], Arc::new(Section::uniform(AIR)));
    s.loaded_cols.insert([0, 0]);
    (s, measure::BackendMedida::nuevo())
}
#[test]
fn d1_prediccion_local_no_espera_tick_y_confirmacion_no_remalla() {
    let (mut s, _) = stream_fixture();
    let cell = measure::celda_aire(&s, [0, 1, 0], [16; 3]);
    let origin = measure::origen([0, 1, 0], cell);
    s.place_shape(origin, &measure::forma(), STONE).unwrap();
    assert!(s.edits.cell([cell[0], cell[1] + 32, cell[2]]).is_some());
    assert_eq!(s.blocks.pending.len(), 1);
    let before = s.mesh_revision([0, 1, 0]);
    for _ in 0..500 {
        s.sim_update();
        if s.blocks.pending.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(s.blocks.pending.is_empty());
    assert_eq!(s.blocks.divergences, 0);
    assert_eq!(
        s.mesh_revision([0, 1, 0]),
        before,
        "un acuse exacto no invalida la malla"
    );
    assert_eq!(s.blocks.stats.hash, registry_fingerprint(&s.edits).0);
    assert_eq!(s.blocks.stats.base_sections, s.loaded.len());
}
#[test]
fn d1_cambios_de_blocks_llegan_a_malla_luz_guardado_y_agua() {
    let (mut s, _) = stream_fixture();
    let mut world = Simulation::new();
    let mut commands = vec![
        SimulationCommand::Blocks(BlockCommand::Bootstrap {
            edits: s.edits.clone(),
            world: s.blocks.world,
        }),
        SimulationCommand::EnableWater,
    ];
    let mut coords: Vec<_> = s.loaded.keys().copied().collect();
    coords.sort_unstable();
    for coord in coords {
        commands.push(SimulationCommand::Blocks(BlockCommand::Load {
            coord,
            base: Arc::clone(&s.loaded[&coord]),
            generated: None,
            player: None,
        }));
    }
    tick(&mut world, 0, &commands);
    let local = measure::celda_aire(&s, [0, 1, 0], [16; 3]);
    let cell = [local[0], local[1] + 32, local[2]];
    let change = CellEdit {
        cell,
        before: None,
        after: Some(CellParts::from_block(STONE)),
    };
    let output = tick(
        &mut world,
        1,
        &[SimulationCommand::TickBlocks(vec![change])],
    );
    let water = output.water.unwrap();
    assert!(water.dirty.iter().any(|d| d.coord == [0, 1, 0]));
    let before = s.relight_stats().cells;
    s.apply_block_delta(output.blocks);
    assert!(s.pending_mesh.contains(&[0, 1, 0]));
    assert!(s.relight_stats().cells > before);
    assert!(s.edits.player_cell(cell).is_some());
    assert_eq!(s.blocks.divergences, 0);
    let log = s.export_edit_log(s.blocks.world, 1);
    assert_eq!(
        log,
        EditLog::from_edits(&world.blocks.edits, s.blocks.world, 1).encode()
    );
    assert_eq!(
        EditLog::from_edits(&s.confirmed_block_edits(None), s.blocks.world, 1).encode(),
        log
    );
}

#[test]
fn d1_rechazo_deshace_espejo_y_la_vista_de_guardado_nunca_contiene_la_prediccion() {
    let (mut s, _) = stream_fixture();
    let local = measure::celda_aire(&s, [0, 1, 0], [16; 3]);
    let cell = [local[0], local[1] + 32, local[2]];
    let before = s.edits.player_cell(cell).cloned();
    s.edits
        .set_player_cell(cell, Some(CellParts::from_block(STONE)));
    s.blocks.predict(vec![CellEdit {
        cell,
        before: before.clone(),
        after: Some(CellParts::from_block(STONE)),
    }]);
    assert_eq!(
        s.confirmed_block_edits(None).player_cell(cell),
        before.as_ref()
    );
    s.apply_block_delta(PublishedBlocks {
        confirmations: vec![Confirmation {
            sequence: 1,
            accepted: false,
            cells: vec![(cell, before.clone())].into(),
        }],
        cells: BTreeMap::from([(cell, before.clone())]),
        ..Default::default()
    });
    assert_eq!(s.edits.player_cell(cell), before.as_ref());
    assert_eq!(s.blocks.divergences, 1);
    assert!(s.pending_mesh.contains(&[0, 1, 0]));
    assert_eq!(
        s.export_edit_log(s.blocks.world, 0),
        EditLog::from_edits(&s.confirmed_block_edits(None), s.blocks.world, 0).encode()
    );
}

#[test]
#[ignore = "banco D-1 de Inputs, publicación, memoria y reposo; ejecutar en release"]
fn d1_coste_inputs_publicacion_memoria_y_reposo() {
    for count in [1usize, 100, 3000] {
        let mut inputs = Vec::new();
        let mut publish = Vec::new();
        let mut bytes = 0;
        for _ in 0..9 {
            let mut world = Simulation::new();
            tick(
                &mut world,
                0,
                &[
                    SimulationCommand::Blocks(BlockCommand::Bootstrap {
                        edits: BoxelEdits::default(),
                        world: key(42),
                    }),
                    SimulationCommand::Blocks(BlockCommand::Load {
                        coord: [0; 3],
                        base: ground(),
                        generated: None,
                        player: None,
                    }),
                ],
            );
            let mut cells: Vec<_> = (0..count)
                .map(|i| CellEdit {
                    cell: [
                        (i % 32) as i32,
                        (i / 1024 + 1) as i32,
                        ((i / 32) % 32) as i32,
                    ],
                    before: None,
                    after: Some(CellParts::from_block(STONE)),
                })
                .collect();
            cells.sort_by_key(|c| c.cell);
            let commands = [SimulationCommand::Blocks(BlockCommand::Edit {
                sequence: 1,
                cells,
            })];
            let start = Instant::now();
            world.run_phase(Phase::Inputs, 1, &commands);
            inputs.push(start.elapsed().as_secs_f64() * 1e3);
            let start = Instant::now();
            let frame = world.publish(1);
            publish.push(start.elapsed().as_secs_f64() * 1e3);
            bytes = frame.blocks.stats.registry_payload_bytes;
        }
        inputs.sort_by(f64::total_cmp);
        publish.sort_by(f64::total_cmp);
        println!("D1 {count} celdas: Inputs p50/p95 {:.3}/{:.3} ms; Publish {:.3}/{:.3} ms; registro {bytes} B",inputs[4],inputs[8],publish[4],publish[8]);
    }
    let mut world = Simulation::new();
    tick(
        &mut world,
        0,
        &[SimulationCommand::Blocks(BlockCommand::Bootstrap {
            edits: BoxelEdits::default(),
            world: key(42),
        })],
    );
    let (commands, _) = memory_case_data();
    let start = Instant::now();
    world.run_phase(Phase::Inputs, 1, &commands);
    let load_ms = start.elapsed().as_secs_f64() * 1e3;
    let stats = world.publish(1).blocks.stats;
    let start = Instant::now();
    for tick_index in 2..1002 {
        tick(&mut world, tick_index, &[]);
    }
    println!("D1 400 columnas/1200 secciones: carga {:.3} ms ({:.3} µs/sección), registro {} B, base compartida {} B (sin duplicar raster), índices lógicos {} B, raster propio {} B; reposo {:.3} µs/tick",load_ms,load_ms*1e3/1200.0,stats.registry_payload_bytes,stats.shared_base_bytes,stats.index_bytes,stats.raster_bytes,start.elapsed().as_secs_f64()*1e6/1000.0);
    let mut runner = vx_core::sim::SimRunner::spawn(world).unwrap();
    let mut ns = Vec::new();
    while ns.len() < 40 {
        let frame = runner
            .next_timeout(Duration::from_secs(2))
            .expect("tick en reposo");
        ns.push(frame.tick_ns as f64 / 1e3);
    }
    assert!(runner.shutdown());
    ns.sort_by(f64::total_cmp);
    println!(
        "D1 hilo real en reposo, 400 columnas: p50/p95 {:.3}/{:.3} µs/tick (40 ticks)",
        ns[20], ns[38]
    );
}

#[test]
fn d1_los_acuses_se_repiten_hasta_el_acuse_del_espejo() {
    let mut world = Simulation::new();
    let mut edits = BoxelEdits::default();
    let mut model = BlockMirror::new(key(42));
    initialize(&mut world, &mut edits, &mut model);
    let command = predict(
        &mut edits,
        &mut model,
        [4, 4, 4],
        Some(CellParts::from_block(STONE)),
    );
    let lost = tick(&mut world, 1, &[SimulationCommand::Blocks(command)]);
    assert_eq!(lost.blocks.confirmations.len(), 1);
    let repeated = tick(&mut world, 2, &[]);
    assert_eq!(repeated.blocks.confirmations.len(), 1);
    model.reconcile(&mut edits, repeated.blocks);
    assert_eq!(model.divergences, 0);
    assert!(model.pending.is_empty());
    let after = tick(
        &mut world,
        3,
        &[SimulationCommand::Blocks(BlockCommand::Acknowledge(1))],
    );
    assert!(after.blocks.confirmations.is_empty());
}

/// El mismo conjunto de 400 columnas del escenario P4.4: base generada compartida,
/// una edición en cada columna. La generación queda fuera del cronómetro de carga.
fn memory_case_data() -> (Vec<SimulationCommand>, BoxelEdits) {
    let mut commands = Vec::new();
    let mut mirror = BoxelEdits::default();
    for x in -10..10 {
        for z in -10..10 {
            mirror.install_cells([x, 1, z], vec![([8, 8, 8], CellParts::from_block(STONE))]);
            for (sy, section) in
                vx_core::gen::generate_column(WorldKind::Plain, x, z, measure::SEED)
                    .into_iter()
                    .enumerate()
            {
                let coord = [x, sy as i32, z];
                commands.push(SimulationCommand::Blocks(BlockCommand::Load {
                    coord,
                    base: Arc::new(section),
                    generated: None,
                    player: mirror.edited_section(coord),
                }));
            }
        }
    }
    (commands, mirror)
}
fn memory_resident(with_authority: bool) {
    use std::io::Write;
    let (commands, mirror) = memory_case_data();
    let mut runner = if with_authority {
        let mut world = Simulation::new();
        tick(
            &mut world,
            0,
            &[SimulationCommand::Blocks(BlockCommand::Bootstrap {
                edits: BoxelEdits::default(),
                world: key(measure::SEED),
            })],
        );
        world.run_phase(Phase::Inputs, 1, &commands);
        let stats = world.publish(1).blocks.stats;
        // La base original y la de vx-sim apuntan al mismo raster, no a una copia.
        for command in &commands {
            if let SimulationCommand::Blocks(BlockCommand::Load { coord, base, .. }) = command {
                assert!(Arc::ptr_eq(base, &world.blocks.base[coord]));
            }
        }
        println!(
            "D1_MEMORY_DATA registro={} base={} indices={} raster={}",
            stats.registry_payload_bytes,
            stats.shared_base_bytes,
            stats.index_bytes,
            stats.raster_bytes
        );
        Some(vx_core::sim::SimRunner::spawn(world).unwrap())
    } else {
        None
    };
    println!("D1_MEMORY_READY authority={with_authority}");
    std::io::stdout().flush().unwrap();
    std::thread::sleep(Duration::from_secs(2));
    std::hint::black_box((&commands, &mirror));
    if let Some(runner) = &mut runner {
        assert!(runner.shutdown());
    }
}
#[test]
#[ignore = "medición externa de RSS: 400 columnas, solo el espejo"]
fn d1_memory_main_only() {
    memory_resident(false);
}
#[test]
#[ignore = "medición externa de RSS: 400 columnas y vx-sim autoritativo"]
fn d1_memory_with_authority() {
    memory_resident(true);
}

#[test]
fn d1_validacion_atomica_de_base_fondo_material_y_secuencia() {
    let mut world = Simulation::new();
    let mut edits = BoxelEdits::with_floor(Some(0));
    let mut model = BlockMirror::new(key(42));
    initialize(&mut world, &mut edits, &mut model);
    let change = |cell, block| CellEdit {
        cell,
        before: None,
        after: Some(CellParts::from_block(block)),
    };
    let cases = vec![
        (1, vec![change([1, 1, 1], WOOD), change([64, 1, 1], STONE)]),
        (2, vec![change([1, 0, 1], WOOD)]),
        (3, vec![change([1, 1, 1], vx_core::block_id(250, 0))]),
        (5, vec![change([1, 1, 1], WOOD)]),
    ];
    for (sequence, cells) in cases {
        let output = tick(
            &mut world,
            sequence,
            &[SimulationCommand::Blocks(BlockCommand::Edit {
                sequence,
                cells,
            })],
        );
        assert!(!output.blocks.confirmations.last().unwrap().accepted);
        assert_eq!(
            world.blocks.edits.player_cell([1, 1, 1]),
            None,
            "el lote no se aplica parcialmente"
        );
    }
}

#[test]
fn d1_carga_y_recarga_conservan_huella_y_registro_sin_reimportar_predicciones() {
    let mut world = Simulation::new();
    for (index, coord) in [[0, 0, 0], [1, 0, 0], [0, 0, 0], [i32::MAX, 0, i32::MIN]]
        .into_iter()
        .enumerate()
    {
        let mut player = ShapeSectionBuilder::default();
        let material = if index == 2 { WOOD } else { STONE };
        player.place([4; 3], [0; 3], [16; 3], material).unwrap();
        let output = tick(
            &mut world,
            index as u64,
            &[SimulationCommand::Blocks(BlockCommand::Load {
                coord,
                base: ground(),
                generated: None,
                player: Some(player.build().unwrap()),
            })],
        );
        assert_eq!(
            (
                output.blocks.stats.hash,
                output.blocks.stats.registry_payload_bytes
            ),
            registry_fingerprint(&world.blocks.edits)
        );
    }
    assert_eq!(
        world.blocks.edits.player_cell([4; 3]),
        Some(&CellParts::from_block(STONE)),
        "una recarga no sustituye la autoridad por el espejo"
    );
}

/// Revisión de D-1: el streamer manda la carga de bloques y después la importación del
/// agua. La vecina que llega sin agua guardada tiene que reactivar el borde igual que con
/// el orden de P4.5 (`Import` antes de `SectionLoaded`).
#[test]
fn orden_real_de_carga_reactiva_el_borde_de_una_vecina_sin_agua_guardada() {
    use super::super::sim::SimCommand;
    let load = |coord: Coord3| {
        SimulationCommand::Blocks(BlockCommand::Load {
            coord,
            base: ground(),
            generated: None,
            player: None,
        })
    };
    let import = |coord: Coord3| {
        SimulationCommand::Water(SimCommand::Import(
            coord,
            vx_core::save::WaterSection::default(),
        ))
    };
    let mut world = Simulation::new();
    tick(
        &mut world,
        0,
        &[
            SimulationCommand::EnableWater,
            SimulationCommand::Water(SimCommand::Persistent),
            load([0; 3]),
            import([0; 3]),
            SimulationCommand::Water(SimCommand::PourSource([31, 1, 8])),
        ],
    );
    for n in 1..100 {
        tick(&mut world, n, &[]);
    }
    tick(&mut world, 100, &[load([1, 0, 0]), import([1, 0, 0])]);
    for n in 101..130 {
        tick(&mut world, n, &[]);
    }
    let next = tick(
        &mut world,
        130,
        &[SimulationCommand::ExportWater { freeze: false }],
    )
    .water_save
    .unwrap();
    assert!(
        next.sections.get(&[1, 0, 0]).is_some_and(|section| section
            .cells()
            .iter()
            .any(|&(index, value)| index == vx_core::idx(0, 1, 8) as u16 && value != 0)),
        "el agua no volvió a entrar en la vecina recién cargada"
    );
}

/// Revisión de D-1, segunda sesión: el agua guardada está asentada (sin frente) junto al
/// borde y la vecina llega sin agua guardada. Con el orden real del streamer (bloques y
/// después importación del agua) el borde tiene que despertar, como en P4.5.
#[test]
fn segunda_sesion_vecina_sin_agua_despierta_el_borde_asentado() {
    use super::super::sim::SimCommand;
    let load = |coord: Coord3| {
        SimulationCommand::Blocks(BlockCommand::Load {
            coord,
            base: ground(),
            generated: None,
            player: None,
        })
    };
    let source = vx_core::water::SOURCE | 7;
    let saved =
        vx_core::save::WaterSection::new(vec![(vx_core::idx(31, 1, 8) as u16, source)], Vec::new())
            .unwrap();
    let mut world = Simulation::new();
    tick(
        &mut world,
        0,
        &[
            SimulationCommand::EnableWater,
            SimulationCommand::Water(SimCommand::Persistent),
            load([0; 3]),
            SimulationCommand::Water(SimCommand::Import([0; 3], saved)),
        ],
    );
    for n in 1..20 {
        tick(&mut world, n, &[]);
    }
    tick(
        &mut world,
        20,
        &[
            load([1, 0, 0]),
            SimulationCommand::Water(SimCommand::Import(
                [1, 0, 0],
                vx_core::save::WaterSection::default(),
            )),
        ],
    );
    for n in 21..60 {
        tick(&mut world, n, &[]);
    }
    let next = tick(
        &mut world,
        60,
        &[SimulationCommand::ExportWater { freeze: false }],
    )
    .water_save
    .unwrap();
    assert!(
        next.sections.get(&[1, 0, 0]).is_some_and(|section| section
            .cells()
            .iter()
            .any(|&(index, value)| index == vx_core::idx(0, 1, 8) as u16 && value != 0)),
        "el borde asentado no despertó al cargar la vecina sin agua"
    );
}

/// Sección del jugador con una celda sólida en `[4; 3]` de la sección.
fn player_section(block: vx_core::BlockId) -> ShapeSection {
    let mut builder = ShapeSectionBuilder::default();
    builder.place([4; 3], [0; 3], [16; 3], block).unwrap();
    builder.build().unwrap()
}

fn bootstrap() -> SimulationCommand {
    SimulationCommand::Blocks(BlockCommand::Bootstrap {
        edits: BoxelEdits::default(),
        world: key(42),
    })
}

fn load_with_player(coord: Coord3, player: Option<ShapeSection>) -> SimulationCommand {
    SimulationCommand::Blocks(BlockCommand::Load {
        coord,
        base: ground(),
        generated: None,
        player,
    })
}

fn unload(coord: Coord3) -> SimulationCommand {
    SimulationCommand::Blocks(BlockCommand::Unload(coord))
}

/// D1b: el índice de secciones visitadas no crece sin fin, pero **no olvida lo cargado**. Al
/// descargarse una sección pasa a ser olvidable y se desaloja lo más antiguo (FIFO), contado en
/// `known_evictions`. Desalojar `known` no borra ediciones: solo olvida que sus celdas ya
/// estaban instaladas.
#[test]
fn d1b_el_tope_de_known_desaloja_lo_mas_antiguo_y_lo_cuenta() {
    const TOPE: usize = 8;
    let mut world = Simulation::new();
    world.blocks.known_limit = TOPE;
    tick(&mut world, 0, &[bootstrap()]);
    let commands: Vec<_> = (0..20)
        .map(|x| load_with_player([x, 0, 0], Some(player_section(STONE))))
        .collect();
    let loaded = tick(&mut world, 1, &commands);
    assert_eq!(
        world.blocks.known.len(),
        20,
        "con todas cargadas no se olvida ninguna aunque se pase del tope"
    );
    assert_eq!(loaded.blocks.stats.known_evictions, 0);

    // Al descargarlas pasan a ser olvidables y el tope sí se aplica.
    let unloads: Vec<_> = (0..20).map(|x| unload([x, 0, 0])).collect();
    let frame = tick(&mut world, 2, &unloads);
    assert_eq!(world.blocks.known.len(), TOPE, "el índice respeta el tope");
    assert_eq!(frame.blocks.stats.known_evictions, 12);
    let recorded: Vec<_> = world.blocks.known.iter().copied().collect();
    let expected: Vec<_> = (12..20).map(|x| [x, 0, 0]).collect();
    assert_eq!(
        recorded, expected,
        "FIFO determinista: se quedan las últimas recordadas"
    );
    assert_eq!(
        world.blocks.edits.edited_sections().len(),
        20,
        "desalojar `known` no borra ediciones"
    );
}

/// D1b: con **más secciones residentes que el tope** no se desaloja ninguna viva. A radio 8 el
/// mundo vertical mantiene ~10.400 secciones cargadas: con un tope fijo por debajo de eso, cada
/// carga olvidaría una vecina cargada y su recarga reinstalaría el espejo del jugador, que es
/// justo lo que D1b evita.
#[test]
fn d1b_con_mas_secciones_residentes_que_el_tope_no_se_desaloja_ninguna_viva() {
    const TOPE: usize = 4;
    let mut world = Simulation::new();
    world.blocks.known_limit = TOPE;
    tick(&mut world, 0, &[bootstrap()]);
    let commands: Vec<_> = (0..12)
        .map(|x| load_with_player([x, 0, 0], Some(player_section(STONE))))
        .collect();
    let stats = tick(&mut world, 1, &commands).blocks.stats;
    assert_eq!(world.blocks.known.len(), 12, "12 residentes, tope 4");
    assert_eq!(stats.known_evictions, 0, "no se olvida ninguna cargada");

    // Se descargan todas menos dos: el recorte cae sobre las descargadas, nunca sobre las vivas.
    let unloads: Vec<_> = (0..10).map(|x| unload([x, 0, 0])).collect();
    let after = tick(&mut world, 2, &unloads).blocks.stats;
    assert_eq!(
        world.blocks.known.len(),
        TOPE + 2,
        "2 residentes + 4 olvidables: el tope cuenta solo lo descargado"
    );
    assert_eq!(after.known_evictions, 6);
    for resident in [10, 11] {
        assert!(
            world.blocks.known.contains(&[resident, 0, 0]),
            "la sección cargada {resident} no puede olvidarse"
        );
    }
    // Las cuatro que se recuerdan son las últimas descargadas (FIFO entre iguales).
    for stale in 6..10 {
        assert!(
            world.blocks.known.contains(&[stale, 0, 0]),
            "la descargada {stale} debería seguir recordada"
        );
    }
}

/// D1b: el desalojo solo toca el índice, nunca el registro autoritativo, y el índice lógico
/// queda acotado por «residentes + tope»: con 20 cargadas y tope 8, al descargar 12 se olvidan
/// 4 y las 8 que siguen cargadas no se tocan.
#[test]
fn d1b_desalojar_no_cambia_huella_ni_payload_y_mantiene_el_indice_estable() {
    const TOPE: usize = 8;
    const RESIDENTES: i32 = 20;
    const DESCARGADAS: i32 = 12;
    let mut world = Simulation::new();
    world.blocks.known_limit = TOPE;
    tick(&mut world, 0, &[bootstrap()]);
    let edits: Vec<_> = (0..RESIDENTES)
        .map(|x| load_with_player([x, 0, 0], Some(player_section(STONE))))
        .collect();
    let cap = tick(&mut world, 1, &edits).blocks.stats;
    assert_eq!(world.blocks.known.len(), RESIDENTES as usize);
    let unloads: Vec<_> = (0..DESCARGADAS).map(|x| unload([x, 0, 0])).collect();
    let after = tick(&mut world, 2, &unloads).blocks.stats;
    let residentes = (RESIDENTES - DESCARGADAS) as usize;
    assert_eq!(after.known_evictions, 4, "12 descargadas con margen 8");
    assert_eq!(
        world.blocks.known.len(),
        TOPE + residentes,
        "residentes + tope"
    );
    for resident in DESCARGADAS..RESIDENTES {
        assert!(
            world.blocks.known.contains(&[resident, 0, 0]),
            "la sección cargada {resident} no puede olvidarse"
        );
    }
    assert_eq!(
        (after.hash, after.registry_payload_bytes),
        (cap.hash, cap.registry_payload_bytes),
        "desalojar no toca la huella ni el payload del registro"
    );
    // Índice lógico = base residente (coordenada + puntero) + known y su cola FIFO.
    let por_base = std::mem::size_of::<Coord3>() + std::mem::size_of::<std::sync::Arc<Section>>();
    assert_eq!(
        after.index_bytes,
        residentes * por_base + 2 * (TOPE + residentes) * std::mem::size_of::<Coord3>(),
        "el índice lógico queda en residentes + tope"
    );
    assert_eq!(after.base_sections, residentes);
}

/// D1b: recargar una sección desalojada reinstala las mismas celdas (idempotente): no se
/// duplican ediciones, no cambia el payload y la huella incremental sigue igual.
#[test]
fn d1b_recargar_una_seccion_desalojada_no_duplica_ediciones_ni_cambia_el_hash() {
    const TOPE: usize = 4;
    let mut world = Simulation::new();
    world.blocks.known_limit = TOPE;
    tick(&mut world, 0, &[bootstrap()]);
    let cell = [4, 4, 4];
    let mut first_commands = vec![load_with_player([0, 0, 0], Some(player_section(STONE)))];
    first_commands.extend((1..8).map(|x| load_with_player([x, 0, 0], None)));
    let filled = tick(&mut world, 1, &first_commands).blocks.stats;
    assert_eq!(
        world.blocks.edits.player_cell(cell),
        Some(&CellParts::from_block(STONE))
    );
    // Se descargan cinco: el margen de olvidables (4) se llena y [0, 0, 0] se olvida.
    let unloads: Vec<_> = (0..5).map(|x| unload([x, 0, 0])).collect();
    let evicted = tick(&mut world, 2, &unloads).blocks.stats;
    assert!(!world.blocks.known.contains(&[0, 0, 0]));
    assert_eq!(evicted.known_evictions, 1);
    assert_eq!(
        (evicted.hash, evicted.registry_payload_bytes),
        (filled.hash, filled.registry_payload_bytes),
        "desalojar no cambia la huella"
    );
    assert_eq!(
        world.blocks.edits.player_cell(cell),
        Some(&CellParts::from_block(STONE)),
        "desalojar no borra la edición"
    );
    // El espejo reenvía la misma sección al recargarla: reinstalar no puede duplicar nada.
    let reloaded = tick(
        &mut world,
        3,
        &[load_with_player([0, 0, 0], Some(player_section(STONE)))],
    )
    .blocks
    .stats;
    assert!(world.blocks.known.contains(&[0, 0, 0]));
    assert_eq!(
        reloaded.known_evictions, evicted.known_evictions,
        "volver a recordar no desaloja nada"
    );
    assert_eq!(
        (reloaded.hash, reloaded.registry_payload_bytes),
        (filled.hash, filled.registry_payload_bytes),
        "reinstalar las mismas celdas no cambia la huella"
    );
    let section = world
        .blocks
        .edits
        .edited_section([0, 0, 0])
        .expect("la sección recargada conserva su edición");
    assert_eq!(section.cells().count(), 1, "la recarga no duplica celdas");
    assert_eq!(world.blocks.edits.edited_sections().len(), 1);
}

/// D1b: guion fijo de cargas, descargas y recargas, con el mismo tope, para comparar dos
/// autoridades. Devuelve huella, contador, estado del índice y la huella recalculada.
fn known_script() -> (u64, u64, usize, Vec<Coord3>, usize, u64) {
    const TOPE: usize = 5;
    let mut world = Simulation::new();
    world.blocks.known_limit = TOPE;
    let mut stats = tick(&mut world, 0, &[bootstrap()]).blocks.stats;
    for (index, x) in (0..15).enumerate() {
        let player = (x % 3 == 0).then(|| player_section(STONE));
        stats = tick(
            &mut world,
            index as u64 + 1,
            &[load_with_player([x, 0, 0], player)],
        )
        .blocks
        .stats;
    }
    // Se descargan ocho: el margen de olvidables (5) se llena y se desaloja lo más antiguo.
    for (index, x) in (0..8).enumerate() {
        stats = tick(&mut world, 16 + index as u64, &[unload([x, 0, 0])])
            .blocks
            .stats;
    }
    // Y se recargan tres: dos siguen recordadas (no reinstalan) y una fue olvidada (reinstala).
    for (index, x) in [2, 7, 11].into_iter().enumerate() {
        stats = tick(
            &mut world,
            24 + index as u64,
            &[load_with_player([x, 0, 0], Some(player_section(STONE)))],
        )
        .blocks
        .stats;
    }
    (
        stats.hash,
        stats.known_evictions,
        world.blocks.known.len(),
        world.blocks.known.iter().copied().collect(),
        stats.index_bytes,
        registry_fingerprint(&world.blocks.edits).0,
    )
}

/// D1b: nada de HashMap ni de orden incidental. Dos autoridades con el mismo guion dan la
/// misma huella, el mismo contador y el mismo conjunto de secciones recordadas.
#[test]
fn d1b_dos_autoridades_con_el_mismo_guion_coinciden_en_hash_y_contador() {
    let first = known_script();
    let second = known_script();
    assert!(first.1 > 0, "el guion tiene que desalojar");
    assert_eq!(first, second, "mismo guion, mismo estado observable");
    assert_eq!(first.0, first.5, "la huella incremental sigue al registro");
}

/// D1b: la descarga no olvida la sección a propósito. Si lo hiciera, la recarga
/// reinstalaría el `player` del espejo (que puede llevar predicciones) y sustituiría la
/// autoridad. La cota la pone el tope, no el `Unload`.
#[test]
fn d1b_la_descarga_conserva_known_y_no_reinstala_el_espejo_al_recargar() {
    const TOPE: usize = 4;
    let mut world = Simulation::new();
    world.blocks.known_limit = TOPE;
    tick(&mut world, 0, &[bootstrap()]);
    let cell = [4, 4, 4];
    let loaded = tick(
        &mut world,
        1,
        &[load_with_player([0, 0, 0], Some(player_section(STONE)))],
    )
    .blocks
    .stats;
    tick(&mut world, 2, &[unload([0, 0, 0])]);
    assert!(
        world.blocks.known.contains(&[0, 0, 0]),
        "la descarga no olvida la sección: el tope es quien desaloja"
    );
    let reloaded = tick(
        &mut world,
        3,
        &[load_with_player([0, 0, 0], Some(player_section(WOOD)))],
    )
    .blocks
    .stats;
    assert_eq!(
        world.blocks.edits.player_cell(cell),
        Some(&CellParts::from_block(STONE)),
        "la recarga no sustituye la autoridad por el espejo"
    );
    assert_eq!(
        (reloaded.hash, reloaded.registry_payload_bytes),
        (loaded.hash, loaded.registry_payload_bytes)
    );
    assert_eq!(reloaded.known_evictions, 0);
}

/// D1b: con más residentes que el tope, descargar y recargar una sección **no** reinstala el
/// espejo mientras quepa en el margen de descargadas: la entrada sigue en `known` y el `Load`
/// no vuelve a instalar `player.cells`.
#[test]
fn d1b_con_mas_residentes_que_el_tope_recargar_no_reinstala_el_espejo() {
    const TOPE: usize = 4;
    let mut world = Simulation::new();
    world.blocks.known_limit = TOPE;
    tick(&mut world, 0, &[bootstrap()]);
    let cell = [4, 4, 4];
    let commands: Vec<_> = (0..12)
        .map(|x| {
            let player = (x == 0).then(|| player_section(STONE));
            load_with_player([x, 0, 0], player)
        })
        .collect();
    tick(&mut world, 1, &commands);
    assert_eq!(
        world.blocks.edits.player_cell(cell),
        Some(&CellParts::from_block(STONE))
    );
    // Una descarga cabe de sobra en el margen (4): no se olvida.
    let evicted = tick(&mut world, 2, &[unload([0, 0, 0])]).blocks.stats;
    assert_eq!(evicted.known_evictions, 0);
    assert!(world.blocks.known.contains(&[0, 0, 0]));
    // El espejo reenvía otra cosa al recargar: si reinstalara, la autoridad cambiaría.
    let reloaded = tick(
        &mut world,
        3,
        &[load_with_player([0, 0, 0], Some(player_section(WOOD)))],
    )
    .blocks
    .stats;
    assert_eq!(
        world.blocks.edits.player_cell(cell),
        Some(&CellParts::from_block(STONE)),
        "la recarga reinstaló el espejo: la entrada se había olvidado"
    );
    assert_eq!(reloaded.known_evictions, 0);
}

/// D1b: una descarga con una edición **en vuelo** no puede desalojar ninguna sección cargada.
/// La candidata en vuelo se salta y se reintenta en el siguiente recorte.
#[test]
fn d1b_una_descarga_en_vuelo_no_desaloja_ninguna_cargada() {
    const TOPE: usize = 1;
    let mut world = Simulation::new();
    world.blocks.known_limit = TOPE;
    tick(&mut world, 0, &[bootstrap()]);
    let commands: Vec<_> = (0..6).map(|x| load_with_player([x, 0, 0], None)).collect();
    tick(&mut world, 1, &commands);
    // Edición en [0, 0, 0] sin acusar: su sección queda en vuelo.
    let edit = SimulationCommand::Blocks(BlockCommand::Edit {
        sequence: 1,
        cells: vec![CellEdit {
            cell: [4, 4, 4],
            before: None,
            after: Some(CellParts::from_block(STONE)),
        }],
    });
    tick(&mut world, 2, &[edit]);
    // Dos descargas con tope 1: hay que olvidar una, y la de [0, 0, 0] está en vuelo.
    let evicted = tick(&mut world, 3, &[unload([0, 0, 0]), unload([1, 0, 0])])
        .blocks
        .stats;
    assert_eq!(evicted.known_evictions, 1);
    assert!(
        world.blocks.known.contains(&[0, 0, 0]),
        "la sección con una edición sin acusar no puede olvidarse"
    );
    assert!(!world.blocks.known.contains(&[1, 0, 0]));
    for resident in 2..6 {
        assert!(
            world.blocks.known.contains(&[resident, 0, 0]),
            "la sección cargada {resident} no puede olvidarse"
        );
    }
}

/// D1b: el número de secciones **descargadas** recordadas nunca supera el tope, descarga a
/// descarga. Es la propiedad que hace que el índice no crezca con la sesión.
#[test]
fn d1b_las_no_residentes_recordadas_nunca_superan_el_tope() {
    const TOPE: usize = 8;
    let mut world = Simulation::new();
    world.blocks.known_limit = TOPE;
    tick(&mut world, 0, &[bootstrap()]);
    let commands: Vec<_> = (0..20)
        .map(|x| load_with_player([x, 0, 0], Some(player_section(STONE))))
        .collect();
    tick(&mut world, 1, &commands);
    let stale = |world: &Simulation| {
        world
            .blocks
            .known
            .iter()
            .filter(|coord| !world.blocks.base.contains_key(*coord))
            .count()
    };
    assert_eq!(stale(&world), 0, "todas cargadas");
    for (index, x) in (0..20).enumerate() {
        tick(&mut world, 2 + index as u64, &[unload([x, 0, 0])]);
        assert!(
            stale(&world) <= TOPE,
            "tras descargar {x}: {} olvidables",
            stale(&world)
        );
    }
}

/// Revisión F8-P5.2 (punto 4, caso 2): la fusión de frames no puede resucitar un valor viejo
/// de la cascada sobre una edición posterior del jugador. Tick T: la cascada deja la celda en
/// aire (`older.sim_cells` la marca); tick T+1, sin que el principal haya drenado: el jugador
/// la edita a `WOOD` (`newer.cells`, sin marca de simulación). Tras `coalesce` + `reconcile`
/// el espejo tiene el valor del jugador, coincide con la autoridad y no hay divergencias.
#[test]
fn p52_coalesce_no_resucita_el_valor_viejo_de_la_cascada_sobre_la_edicion_del_jugador() {
    let mut world = Simulation::new();
    let mut edits = BoxelEdits::default();
    let mut model = BlockMirror::new(key(42));
    initialize(&mut world, &mut edits, &mut model);
    let cell = [4, 4, 4];
    // Tick T: la cascada vacía la celda. El espejo todavía no lo ha visto.
    assert!(world.blocks.set_block_from_simulation(cell, AIR));
    let older = tick(&mut world, 1, &[]);
    assert_eq!(older.blocks.cells.get(&cell), Some(&None));
    assert!(older.blocks.sim_cells.contains(&cell));
    // Tick T+1: el jugador edita la misma celda antes de que el principal drene.
    let command = predict(
        &mut edits,
        &mut model,
        cell,
        Some(CellParts::from_block(WOOD)),
    );
    let newer = tick(&mut world, 2, &[SimulationCommand::Blocks(command)]);
    assert_eq!(
        newer.blocks.cells.get(&cell),
        Some(&Some(CellParts::from_block(WOOD)))
    );
    assert!(!newer.blocks.sim_cells.contains(&cell));
    // El principal se atrasó: los dos frames se fusionan en uno.
    let mut merged = older.blocks;
    PublishedBlocks::coalesce(&mut merged, newer.blocks);
    assert_eq!(
        merged.cells.get(&cell),
        Some(&Some(CellParts::from_block(WOOD))),
        "gana la última escritura autoritativa"
    );
    assert!(
        !merged.sim_cells.contains(&cell),
        "la última escritura es del jugador"
    );
    model.reconcile(&mut edits, merged);
    assert_eq!(edits.player_cell(cell), Some(&CellParts::from_block(WOOD)));
    assert_eq!(
        edits.player_cell(cell),
        world.blocks.edits.player_cell(cell),
        "el espejo coincide con la autoridad"
    );
    assert_eq!(model.divergences, 0);
}

/// Revisión F8-P5.2 (punto 4, caso 1): en el mismo tick `Inputs` escribe la celda y
/// `Phase::Blocks` la vuelve a escribir desde la cascada. Gana la última escritura
/// autoritativa (la de la simulación) y `sim_cells` la marca.
#[test]
fn p52_en_el_mismo_tick_gana_la_ultima_escritura_y_sim_cells_la_marca() {
    let mut world = Simulation::new();
    let mut edits = BoxelEdits::default();
    let mut model = BlockMirror::new(key(42));
    initialize(&mut world, &mut edits, &mut model);
    let cell = [4, 4, 4];
    let command = predict(
        &mut edits,
        &mut model,
        cell,
        Some(CellParts::from_block(STONE)),
    );
    // Inputs: la edición del jugador entra en la autoridad.
    world.run_phase(Phase::Inputs, 1, &[SimulationCommand::Blocks(command)]);
    assert_eq!(
        world.blocks.edits.player_cell(cell),
        Some(&CellParts::from_block(STONE))
    );
    // Blocks: la cascada modifica la misma celda en el mismo tick.
    assert!(world.blocks.set_block_from_simulation(cell, WOOD));
    let frame = world.publish(1).blocks;
    assert_eq!(
        frame.cells.get(&cell),
        Some(&Some(CellParts::from_block(WOOD))),
        "gana la última escritura autoritativa, no la de Inputs"
    );
    assert!(
        frame.sim_cells.contains(&cell),
        "la última escritura es de la simulación"
    );
    let changes = model.reconcile(&mut edits, frame);
    assert_eq!(edits.player_cell(cell), Some(&CellParts::from_block(WOOD)));
    assert_eq!(
        edits.player_cell(cell),
        world.blocks.edits.player_cell(cell),
        "el espejo coincide con la autoridad"
    );
    assert_eq!(model.divergences, 0);
    // La confirmación del jugador en este delta manda sobre la marca de simulación: el
    // re-mallado va por el camino urgente (R3/A7).
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].1, ChangeOrigin::Player);
}

/// Revisión F8-P5.2 (punto 4, caso 3): una predicción viva del jugador no puede dejar `base`
/// obsoleto cuando la cascada cambia la misma celda. El espejo conserva la predicción, pero
/// `base` (y la vista de guardado) ya tienen el valor autoritativo; al rechazarse la
/// predicción el espejo vuelve a ese valor, no al de antes.
#[test]
fn p52_una_prediccion_pendiente_no_deja_obsoleto_el_base_ante_un_cambio_de_la_cascada() {
    let mut world = Simulation::new();
    let mut edits = BoxelEdits::default();
    let mut model = BlockMirror::new(key(42));
    initialize(&mut world, &mut edits, &mut model);
    let cell = [4, 4, 4];
    let command = predict(
        &mut edits,
        &mut model,
        cell,
        Some(CellParts::from_block(STONE)),
    );
    // Tick 1: la cascada cambia la celda mientras la predicción sigue en vuelo.
    assert!(world.blocks.set_block_from_simulation(cell, WOOD));
    let frame = world.publish(1).blocks;
    assert!(frame.sim_cells.contains(&cell));
    model.reconcile(&mut edits, frame);
    assert_eq!(
        edits.player_cell(cell),
        Some(&CellParts::from_block(STONE)),
        "la predicción viva manda en el espejo"
    );
    assert_eq!(
        model.base.get(&cell),
        Some(&Some(CellParts::from_block(WOOD))),
        "base se refresca con el valor autoritativo de la cascada"
    );
    assert_eq!(
        model.confirmed(&edits, None).player_cell(cell),
        Some(&CellParts::from_block(WOOD)),
        "la vista de guardado ve la autoridad, no la predicción"
    );
    // Tick 2: la autoridad rechaza la predicción (su `before` ya no coincide).
    let rejected = tick(&mut world, 2, &[SimulationCommand::Blocks(command)]);
    assert!(!rejected.blocks.confirmations[0].accepted);
    model.reconcile(&mut edits, rejected.blocks);
    assert_eq!(model.divergences, 1);
    assert_eq!(
        edits.player_cell(cell),
        Some(&CellParts::from_block(WOOD)),
        "el espejo vuelve al valor autoritativo, no al de antes de la predicción"
    );
    assert_eq!(
        edits.player_cell(cell),
        world.blocks.edits.player_cell(cell)
    );
}

/// Revisión F8-P5.2 (ronda 2): la cascada tiene que poder **vaciar y mover** terreno del
/// `base` generado, no solo overrides del jugador.
///
/// `set_player_cell(cell, None)` retira el override y deja ver el terreno `base`. Si la arena
/// estaba en `base` (una playa generada, sin edición previa), vaciar la celda con `None` no
/// hacía nada: `block_at` seguía devolviendo `SAND` y el `Move` copiaba la arena al destino
/// sin quitarla del origen (duplicación infinita). `set_block_from_simulation` guarda aire
/// explícito sobre terreno sólido y retira el override sobre aire.
#[test]
fn p52_la_gravedad_vacia_y_mueve_arena_del_terreno_base_sin_duplicarla() {
    let mut world = Simulation::new();
    // Terreno generado: piedra en y = 0, una celda de arena en [4, 5, 4] y aire en el resto.
    let base = Arc::new(Section::from_fn(|x, y, z| {
        if y == 0 {
            STONE
        } else if x == 4 && y == 5 && z == 4 {
            SAND
        } else {
            AIR
        }
    }));
    tick(
        &mut world,
        0,
        &[SimulationCommand::Blocks(BlockCommand::Load {
            coord: [0; 3],
            base,
            generated: None,
            player: None,
        })],
    );
    assert_eq!(
        world.blocks.block_at([4, 5, 4]),
        Some(SAND),
        "la arena está en el terreno generado"
    );
    assert_eq!(
        world.blocks.edits.player_cell([4, 5, 4]),
        None,
        "sin edición previa"
    );

    world.install_rules(vec![Box::new(Gravity)]);
    world.seed_updates(&[[4, 5, 4]], 0);
    for tick_index in 1..=20 {
        tick(&mut world, tick_index, &[]);
        if world.blocks.block_at([4, 1, 4]) == Some(SAND) {
            break;
        }
    }

    // El origen queda en aire **explícito**: el terreno de debajo es sólido, así que retirar el
    // override no basta (volvería a verse la arena).
    assert_eq!(
        world.blocks.block_at([4, 5, 4]),
        Some(AIR),
        "el origen se vació"
    );
    assert_eq!(
        world.blocks.edits.player_cell([4, 5, 4]),
        Some(&CellParts::default()),
        "aire explícito sobre terreno sólido"
    );
    // La arena llega al suelo y no se duplica.
    assert_eq!(world.blocks.block_at([4, 1, 4]), Some(SAND), "la arena cae");
    assert_eq!(
        world.blocks.edits.player_cell([4, 1, 4]),
        Some(&CellParts::from_block(SAND))
    );
    // Las celdas intermedias, donde el terreno ya era aire, no dejan override.
    for y in 2..=4 {
        assert_eq!(
            world.blocks.edits.player_cell([4, y, 4]),
            None,
            "la celda intermedia {y} no deja override"
        );
    }
}

/// Celda de la pieza parcial (losa o rama) que la arena no debe atravesar.
const PIEZA: [i32; 3] = [4, 4, 4];
/// Celda de la arena, justo encima de `PIEZA`.
const ARENA_SOBRE_PIEZA: [i32; 3] = [4, 5, 4];

/// Terreno con piedra en `y = 0`, aire en `y = 4` y una celda de arena en `ARENA_SOBRE_PIEZA`.
fn arena_sobre_base() -> Arc<Section> {
    Arc::new(Section::from_fn(|x, y, z| {
        if y == 0 {
            STONE
        } else if x == 4 && y == 5 && z == 4 {
            SAND
        } else {
            AIR
        }
    }))
}

/// Losa del jugador: media celda de piedra en `PIEZA`, flotando sobre el aire base.
fn losa_del_jugador() -> ShapeSection {
    let mut builder = ShapeSectionBuilder::default();
    builder
        .place([4, 4, 4], [0, 0, 0], [16, 8, 16], STONE)
        .unwrap();
    builder.build().unwrap()
}

/// Rama generada en `PIEZA`, como las del generador de árboles.
fn rama_generada() -> Arc<ShapeSection> {
    let mut builder = ShapeSectionBuilder::default();
    builder
        .place([4, 4, 4], [0, 6, 6], [16, 4, 4], WOOD)
        .unwrap();
    Arc::new(builder.build().unwrap())
}

fn cargar_columna(
    world: &mut Simulation,
    generated: Option<Arc<ShapeSection>>,
    player: Option<ShapeSection>,
) {
    tick(
        world,
        0,
        &[SimulationCommand::Blocks(BlockCommand::Load {
            coord: [0; 3],
            base: arena_sobre_base(),
            generated,
            player,
        })],
    );
}

/// Revisión F8-P5.2 (ronda 3): una pieza fina del jugador en el aire no puede verse como aire.
/// La arena cae sobre ella: la losa queda intacta y la arena no se mueve ni se duplica.
#[test]
fn p52_la_arena_no_atraviesa_una_losa_del_jugador_en_el_aire() {
    let mut world = Simulation::new();
    cargar_columna(&mut world, None, Some(losa_del_jugador()));
    let losa = world.blocks.edits.cell(PIEZA).cloned();
    assert!(losa.as_ref().is_some_and(|p| !p.pieces().is_empty()));
    assert!(world.blocks.is_partial(PIEZA));
    assert_eq!(
        world.blocks.block_at(PIEZA),
        Some(AIR),
        "la vista de bloque ve el terreno base: por eso hace falta la guarda"
    );

    world.install_rules(vec![Box::new(Gravity)]);
    world.seed_updates(&[ARENA_SOBRE_PIEZA], 0);
    for index in 1..=10u64 {
        tick(&mut world, index, &[]);
    }

    assert_eq!(
        world.blocks.edits.cell(PIEZA).cloned(),
        losa,
        "la losa sigue intacta"
    );
    assert_eq!(
        world.blocks.block_at(ARENA_SOBRE_PIEZA),
        Some(SAND),
        "la arena no se ha movido"
    );
    assert_eq!(world.blocks.edits.player_cell(ARENA_SOBRE_PIEZA), None);
    assert_eq!(
        world.blocks.block_at([4, 3, 4]),
        Some(AIR),
        "no hay arena debajo"
    );
    assert_eq!(world.blocks.edits.player_cell([4, 3, 4]), None);
}

/// Igual que el anterior, pero la pieza fina es una rama **generada** y no una edición.
#[test]
fn p52_la_arena_no_atraviesa_una_rama_generada() {
    let mut world = Simulation::new();
    cargar_columna(&mut world, Some(rama_generada()), None);
    let rama = world.blocks.edits.cell(PIEZA).cloned();
    assert!(world.blocks.edits.has_generated(PIEZA));
    assert!(world.blocks.is_partial(PIEZA));

    world.install_rules(vec![Box::new(Gravity)]);
    world.seed_updates(&[ARENA_SOBRE_PIEZA], 0);
    for index in 1..=10u64 {
        tick(&mut world, index, &[]);
    }

    assert_eq!(
        world.blocks.edits.cell(PIEZA).cloned(),
        rama,
        "la rama sigue intacta"
    );
    assert_eq!(
        world.blocks.edits.player_cell(PIEZA),
        None,
        "sin edición sobre la rama"
    );
    assert_eq!(world.blocks.block_at(ARENA_SOBRE_PIEZA), Some(SAND));
    assert_eq!(world.blocks.edits.player_cell(ARENA_SOBRE_PIEZA), None);
    assert_eq!(world.blocks.block_at([4, 3, 4]), Some(AIR));
}

/// Un bloque no sólido (agua) no se convierte en aire en silencio: `Set` devuelve `false`.
/// El aire sigue siendo válido: es como se vacía una celda.
#[test]
fn p52_set_de_un_bloque_no_solido_no_escribe_aire_en_silencio() {
    let mut world = Simulation::new();
    cargar_columna(&mut world, None, None);
    assert!(!vx_core::boxels::is_solid(vx_core::WATER));
    let huella = world.blocks.publish(1).stats.hash;

    assert!(!world
        .blocks
        .set_block_from_simulation([2, 3, 2], vx_core::WATER));
    assert_eq!(world.blocks.block_at([2, 3, 2]), Some(AIR));
    assert_eq!(world.blocks.edits.player_cell([2, 3, 2]), None);
    assert!(!world
        .blocks
        .set_block_from_simulation(ARENA_SOBRE_PIEZA, vx_core::WATER));
    assert_eq!(world.blocks.block_at(ARENA_SOBRE_PIEZA), Some(SAND));
    assert_eq!(world.blocks.publish(2).stats.hash, huella);

    assert!(world
        .blocks
        .set_block_from_simulation(ARENA_SOBRE_PIEZA, AIR));
    assert_eq!(world.blocks.block_at(ARENA_SOBRE_PIEZA), Some(AIR));
}

/// `set_block_from_simulation` sobre una celda parcial devuelve `false` y no cambia nada,
/// ni con un sólido ni con aire.
#[test]
fn p52_set_sobre_una_celda_parcial_no_escribe_y_no_cambia_la_huella() {
    let mut world = Simulation::new();
    cargar_columna(&mut world, None, Some(losa_del_jugador()));
    let antes = world.blocks.edits.cell(PIEZA).cloned();
    let huella = world.blocks.publish(1).stats.hash;

    assert!(!world.blocks.set_block_from_simulation(PIEZA, STONE));
    assert!(!world.blocks.set_block_from_simulation(PIEZA, AIR));

    assert_eq!(world.blocks.edits.cell(PIEZA).cloned(), antes);
    assert_eq!(world.blocks.publish(2).stats.hash, huella);
}
