use super::*;
use std::sync::Arc;
use vx_core::save::WaterSection;
use vx_core::sim::tick;
use vx_core::water::WaterSaveCache;
use vx_core::{Section, AIR, STONE};

fn ground() -> Arc<Section> {
    Arc::new(Section::from_fn(|_, y, _| if y == 0 { STONE } else { AIR }))
}
fn start() -> Vec<SimulationCommand> {
    vec![
        SimulationCommand::EnableWater,
        SimulationCommand::Water(SimCommand::Persistent),
        SimulationCommand::Water(SimCommand::SectionLoaded([0; 3], ground())),
        SimulationCommand::Water(SimCommand::PourSource([31, 1, 8])),
    ]
}
fn capture(world: &mut Simulation, tick_index: u64) -> WaterSnapshot {
    tick(
        world,
        tick_index,
        &[SimulationCommand::CaptureWater { freeze: false }],
    )
    .water_save
    .unwrap()
}

#[test]
fn capturas_perdidas_y_acuses_atrasados_no_pierden_deltas() {
    let mut world = Simulation::new();
    tick(&mut world, 0, &start());
    // El agua fluye un paso por tick: se deja avanzar el frente unos ticks y la primera captura
    // lo congela, para que las capturas siguientes vean exactamente el mismo estado.
    for n in 1..4 {
        tick(&mut world, n, &[]);
    }
    let frozen_capture = |world: &mut Simulation, tick_index: u64| {
        tick(
            world,
            tick_index,
            &[SimulationCommand::CaptureWater { freeze: true }],
        )
        .water_save
        .unwrap()
    };
    let lost = frozen_capture(&mut world, 4);
    assert!(!lost.sections.is_empty());
    assert!(
        !lost.sections.contains_key(&[1, 0, 0]),
        "halo ajeno no se exporta"
    );
    // La primera se pierde; la segunda sigue conteniendo todas sus secciones.
    let rejected = frozen_capture(&mut world, 5);
    assert_eq!(lost.sections, rejected.sections);
    world.apply(&SimulationCommand::AcknowledgeWater(4));
    let retry = frozen_capture(&mut world, 6);
    assert_eq!(retry.sections, rejected.sections, "acuse antiguo ignorado");
    world.apply(&SimulationCommand::AcknowledgeWater(6));
    // Congelar evita que el siguiente paso de flujo cambie el frente durante la comprobación.
    let empty = tick(
        &mut world,
        7,
        &[SimulationCommand::CaptureWater { freeze: true }],
    )
    .water_save
    .unwrap();
    assert!(empty.sections.is_empty());
    assert!(empty.owned.is_empty(), "propiedad proporcional al delta");
}

#[test]
fn coalescencia_con_bajas_y_delta_posterior_conserva_ambos() {
    let mut world = Simulation::new();
    tick(&mut world, 0, &start());
    let first = capture(&mut world, 1);
    let mut merged = SimulationOutput {
        water_save: Some(first.clone()),
        ..Default::default()
    };
    world.apply(&SimulationCommand::AcknowledgeWater(first.tick));
    world.apply(&SimulationCommand::Water(SimCommand::Import(
        [0; 3],
        WaterSection::default(),
    )));
    world.apply(&SimulationCommand::Water(SimCommand::SectionLoaded(
        [1, 0, 0],
        ground(),
    )));
    world.apply(&SimulationCommand::Water(SimCommand::PourSource([
        40, 1, 8,
    ])));
    SimulationOutput::coalesce(
        &mut merged,
        tick(
            &mut world,
            2,
            &[SimulationCommand::CaptureWater { freeze: true }],
        ),
    );
    for n in 3..8 {
        SimulationOutput::coalesce(&mut merged, tick(&mut world, n, &[]));
    }
    let mut cache = WaterSaveCache::default();
    cache.apply_delta(merged.water_save.unwrap().sections);
    let full = world.water.as_ref().unwrap().snapshot(8).sections;
    assert_eq!(
        cache
            .sections()
            .map(|(k, v)| (k, v.clone()))
            .collect::<std::collections::BTreeMap<_, _>>(),
        full
    );
}

#[test]
fn mil_pasos_de_protocolo_importacion_descarga_y_captura_equivalen_a_referencia() {
    let mut world = Simulation::new();
    tick(&mut world, 0, &start());
    let mut cache = WaterSaveCache::default();
    let mut rng = 0x45b2026u64;
    for n in 1..=1000 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        let commands = match rng % 5 {
            0 => vec![SimulationCommand::Water(SimCommand::PourSource([
                1 + (rng % 29) as i32,
                1,
                8,
            ]))],
            1 => vec![SimulationCommand::Water(SimCommand::SectionUnloaded(
                [0; 3],
            ))],
            2 => vec![SimulationCommand::Water(SimCommand::SectionLoaded(
                [0; 3],
                ground(),
            ))],
            3 => vec![SimulationCommand::Water(SimCommand::Import(
                [0; 3],
                WaterSection::default(),
            ))],
            _ => vec![],
        };
        tick(&mut world, n * 2, &commands);
        let saved = capture(&mut world, n * 2 + 1);
        let mut candidate = WaterSaveCache::default();
        for (key, section) in cache.sections() {
            candidate.insert(key, section.clone());
        }
        candidate.apply_delta(saved.sections.clone());
        assert_eq!(
            candidate
                .sections()
                .map(|(k, v)| (k, v.clone()))
                .collect::<std::collections::BTreeMap<_, _>>(),
            world.water.as_ref().unwrap().snapshot(n * 2 + 1).sections
        );
        if n % 7 != 0 {
            cache.apply_delta(saved.sections);
            world.apply(&SimulationCommand::AcknowledgeWater(saved.tick));
        }
    }
}

#[test]
fn fusion_de_deltas_no_pierde_una_baja_ausente_en_el_delta_siguiente() {
    use std::collections::{BTreeMap, BTreeSet};
    let section = WaterSection::new(vec![(7, 23)], vec![]).unwrap();
    let mut cache = WaterSaveCache::default();
    cache.insert([0; 3], section.clone());
    let mut frame = SimulationOutput {
        water_save: Some(WaterSnapshot {
            sections: BTreeMap::from([([0; 3], WaterSection::default())]),
            owned: BTreeSet::from([[0; 3]]),
            tick: 1,
            remainder: 1,
        }),
        ..Default::default()
    };
    SimulationOutput::coalesce(
        &mut frame,
        SimulationOutput {
            water_save: Some(WaterSnapshot {
                sections: BTreeMap::from([([1, 0, 0], section.clone())]),
                owned: BTreeSet::from([[1, 0, 0]]),
                tick: 2,
                remainder: 2,
            }),
            ..Default::default()
        },
    );
    let merged = frame.water_save.unwrap();
    assert_eq!(merged.tick, 2);
    assert_eq!(merged.remainder, 2);
    cache.apply_delta(merged.sections);
    assert!(cache.get(&[0; 3]).is_none());
    assert_eq!(cache.get(&[1, 0, 0]), Some(&section));
}

#[test]
fn claves_invalidas_se_descartan_con_acuse_y_no_bloquean_bloques_de_otra_region() {
    use vx_render::{
        BackendInfo, Camera, FrameStats, MeshVertex, RenderBackend, RenderError, SectionKey,
    };
    struct Null;
    impl RenderBackend for Null {
        fn info(&self) -> &BackendInfo {
            panic!("sin GPU")
        }
        fn size(&self) -> (u32, u32) {
            (1, 1)
        }
        fn resize(&mut self, _: u32, _: u32) {}
        fn upload_section(
            &mut self,
            _: SectionKey,
            _: &[MeshVertex],
            _: &[u32],
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn remove_section(&mut self, _: SectionKey) {}
        fn resident_sections(&self) -> usize {
            0
        }
        fn set_camera(&mut self, _: Camera) {}
        fn render(&mut self, _: f32) -> Result<FrameStats, RenderError> {
            Ok(FrameStats::default())
        }
        fn enable_water(&mut self) -> Result<(), RenderError> {
            Ok(())
        }
    }
    use vx_core::boxels::Shape;
    use vx_core::gen::WorldKind;
    use vx_core::save::store::RegionStore;
    use vx_core::world::WorldSpec;
    let path = std::env::temp_dir().join(format!("p78-invalid-water-{}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    let world = WorldSpec::new(WorldKind::Plain, 42).key();
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    streamer.enable_saving(&path, world).unwrap();
    streamer.enable_water(&mut Null).unwrap();
    assert!(streamer.water_enabled());
    streamer
        .loaded
        .insert([17, 0, 0], Arc::new(Section::uniform(AIR)));
    streamer
        .place_shape(
            [17 * 32 * 16, 2 * 16, 0],
            &Shape::rectangular([16; 3]).unwrap(),
            STONE,
        )
        .unwrap();
    let host = streamer.ensure_sim().unwrap();
    assert!(host.send(SimulationCommand::EnableWater));
    assert!(host.send(SimulationCommand::Water(SimCommand::Persistent)));
    assert!(
        host.send(SimulationCommand::Water(SimCommand::SectionLoaded(
            [0; 3],
            Arc::new(Section::from_fn(|x, y, z| if [x, y, z] == [8, 1, 8] {
                AIR
            } else {
                STONE
            }))
        )))
    );
    assert!(host.send(SimulationCommand::Water(SimCommand::PourSource([8, 1, 8]))));
    assert!(host.send(SimulationCommand::CaptureWater { freeze: true }));
    let receive = |streamer: &mut Streamer| loop {
        let frame = streamer
            .sim
            .as_mut()
            .unwrap()
            .runner
            .next_timeout(std::time::Duration::from_secs(5))
            .expect("captura del hilo real");
        if let Some(snapshot) = frame.payload.water_save {
            break snapshot;
        }
    };
    let mut mixed = receive(&mut streamer);
    assert!(mixed.sections.contains_key(&[0; 3]));
    let cell = WaterSection::new(vec![(7, 23)], vec![]).unwrap();
    mixed.sections.insert([90, 0, 90], cell.clone()); // Sin propiedad.
    mixed.sections.insert([0, 3, 0], cell); // Propiedad válida, altura fuera del mundo.
    mixed.owned.insert([0, 3, 0]);
    streamer.save_accept_water(mixed.clone());
    streamer.save_accept_water(mixed); // Repetir el lote tampoco bloquea el guardado.
    assert!(streamer.save_error().is_some(), "el descarte se informa");
    assert!(streamer
        .sim
        .as_mut()
        .unwrap()
        .send(SimulationCommand::CaptureWater { freeze: true }));
    let next = receive(&mut streamer);
    assert!(
        next.sections.is_empty(),
        "el acuse descarta el lote pendiente del productor"
    );
    streamer.save_accept_water(next);
    streamer.finish_saving().unwrap();
    let store = RegionStore::open(&path, world).unwrap();
    let water = store.read_region([0, 0]).unwrap().0;
    let saved = water.column([0, 0]).unwrap().water();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[&0].cells(), &[(vx_core::idx(8, 1, 8) as u16, 23)]);
    let blocks = store.read_region([1, 0]).unwrap().0;
    assert_eq!(
        blocks.cell_count(),
        1,
        "la edición de bloque llegó a otra región"
    );
    assert!(blocks.section([17, 0, 0]).is_some());
    assert!(
        !store.region_path([5, 5]).exists(),
        "el halo ajeno no crea una región"
    );
    drop(store);
    drop(streamer);
    std::fs::remove_dir_all(path).unwrap();
}
