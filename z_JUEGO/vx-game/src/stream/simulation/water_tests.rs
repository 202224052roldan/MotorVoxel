use super::*;
use std::sync::Arc;
use vx_core::sim::tick;
use vx_core::water::FluidProps;
use vx_core::{Section, AIR, STONE};

fn terrain() -> Arc<Section> {
    Arc::new(Section::from_fn(|_, y, _| if y == 0 { STONE } else { AIR }))
}

fn start() -> Vec<SimulationCommand> {
    vec![
        SimulationCommand::EnableWater,
        SimulationCommand::Water(SimCommand::Persistent),
        SimulationCommand::Water(SimCommand::SectionLoaded([0; 3], terrain())),
        SimulationCommand::Water(SimCommand::PourSource([8, 4, 8])),
    ]
}

#[test]
fn captura_y_restaura_antes_de_simular_y_continua_tick_por_tick() {
    let mut original = Simulation::new();
    tick(&mut original, 0, &start());
    // El frente sigue activo a los 4 ticks: con un paso por tick el agua se asienta enseguida.
    for n in 1..4 {
        tick(&mut original, n, &[]);
    }
    let snapshot = tick(
        &mut original,
        4,
        &[SimulationCommand::ExportWater { freeze: false }],
    )
    .water_save
    .unwrap();
    // 5 ticks de reloj (0..=4) desde el reinicio del contador.
    assert_eq!(
        snapshot.remainder,
        5u32.checked_rem(FluidProps::WATER.flow_period_ticks())
            .unwrap()
    );
    assert!(snapshot.sections.values().any(|s| !s.active().is_empty()));
    let mut restored = Simulation::new();
    restored.apply(&SimulationCommand::EnableWater);
    restored.apply(&SimulationCommand::Water(SimCommand::Persistent));
    restored.apply(&SimulationCommand::Water(SimCommand::RestoreClock(
        snapshot.remainder,
    )));
    for (coord, section) in snapshot.sections {
        restored.apply(&SimulationCommand::Water(SimCommand::Import(
            coord, section,
        )));
    }
    restored.apply(&SimulationCommand::Water(SimCommand::SectionLoaded(
        [0; 3],
        terrain(),
    )));
    assert_eq!(
        original.publish(4).water.unwrap().hash,
        restored.publish(0).water.unwrap().hash
    );
    for n in 5..100 {
        let a = tick(&mut original, n, &[]).water.unwrap();
        let b = tick(&mut restored, n, &[]).water.unwrap();
        assert_eq!(a.hash, b.hash, "tick {n}");
    }
}

#[test]
fn el_acuse_sobrevive_a_frames_fusionados_y_el_cierre_congela() {
    let mut world = Simulation::new();
    tick(&mut world, 0, &start());
    let mut frame = tick(
        &mut world,
        1,
        &[SimulationCommand::ExportWater { freeze: true }],
    );
    let saved = frame.water_save.as_ref().unwrap().clone();
    for n in 2..100 {
        SimulationOutput::coalesce(&mut frame, tick(&mut world, n, &[]));
    }
    let actual = frame.water_save.unwrap();
    assert_eq!(actual.sections, saved.sections);
    assert_eq!(actual.remainder, saved.remainder);
    assert_eq!(actual.tick, 1);
    assert_eq!(
        world.water.as_ref().unwrap().snapshot(99).sections,
        saved.sections
    );
}

#[test]
fn columna_descargada_con_frente_activo_permanece_congelada() {
    let mut world = Simulation::new();
    tick(&mut world, 0, &start());
    let before = tick(
        &mut world,
        1,
        &[
            SimulationCommand::Water(SimCommand::SectionUnloaded([0; 3])),
            SimulationCommand::ExportWater { freeze: false },
        ],
    )
    .water_save
    .unwrap();
    for n in 2..100 {
        tick(&mut world, n, &[]);
    }
    let after = tick(
        &mut world,
        100,
        &[SimulationCommand::ExportWater { freeze: false }],
    )
    .water_save
    .unwrap();
    assert_eq!(before.sections, after.sections);
    assert_eq!(before.remainder, after.remainder);
    let resumed = tick(
        &mut world,
        101,
        &[
            SimulationCommand::Water(SimCommand::SectionLoaded([0; 3], terrain())),
            SimulationCommand::ExportWater { freeze: false },
        ],
    )
    .water_save
    .unwrap();
    assert_eq!(
        resumed.remainder,
        (before.remainder + 1)
            .checked_rem(FluidProps::WATER.flow_period_ticks())
            .unwrap()
    );
}

#[test]
fn halo_sin_importar_no_sobrescribe_disco_y_cargar_vecina_reactiva_el_borde() {
    let mut world = Simulation::new();
    tick(
        &mut world,
        0,
        &[
            SimulationCommand::EnableWater,
            SimulationCommand::Water(SimCommand::Persistent),
            SimulationCommand::Water(SimCommand::SectionLoaded([0; 3], terrain())),
            SimulationCommand::Water(SimCommand::PourSource([31, 1, 8])),
            SimulationCommand::ExportWater { freeze: false },
        ],
    );
    let saved = world.water.as_ref().unwrap().snapshot(0);
    assert!(saved.sections.keys().all(|key| saved.owned.contains(key)));
    assert!(
        !saved.sections.contains_key(&[1, 0, 0]),
        "halo no es permiso de reemplazar disco ajeno"
    );
    for n in 1..100 {
        tick(&mut world, n, &[]);
    }
    tick(
        &mut world,
        100,
        &[
            SimulationCommand::Water(SimCommand::Import(
                [1, 0, 0],
                vx_core::save::WaterSection::default(),
            )),
            SimulationCommand::Water(SimCommand::SectionLoaded([1, 0, 0], terrain())),
        ],
    );
    for n in 101..130 {
        tick(&mut world, n, &[]);
    }
    let next = world.water.as_ref().unwrap().snapshot(130);
    assert!(next.sections[&[1, 0, 0]]
        .cells()
        .iter()
        .any(|&(index, value)| index == vx_core::idx(0, 1, 8) as u16 && value != 0));
}
