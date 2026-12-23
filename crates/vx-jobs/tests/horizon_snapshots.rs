use std::collections::BTreeMap;
use std::thread;
use std::time::{Duration, Instant};

use vx_core::gen::WorldKind;
use vx_jobs::horizon::{HorizonBuilder, HorizonSnapshot};
use vx_jobs::{JobKind, JobResult, JobSystem};
use vx_mesh::horizon::{layout, HorizonConfig, Pass, Resolution};

const CONFIG: HorizonConfig = HorizonConfig {
    near: 128,
    inner: 0,
    outer: 768,
    resolution: Resolution::Laptop,
};

fn tick(jobs: &JobSystem, builder: &mut HorizonBuilder<'_>) -> Option<HorizonSnapshot> {
    while let Some(result) = jobs.try_recv() {
        assert!(!matches!(&result, JobResult::Failed { .. }));
        builder.accept(result);
    }
    builder.pump().cloned()
}

fn wait(
    jobs: &JobSystem,
    builder: &mut HorizonBuilder<'_>,
    before: Option<&HorizonSnapshot>,
) -> HorizonSnapshot {
    let timeout = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(snapshot) = tick(jobs, builder) {
            return snapshot;
        }
        assert!(Instant::now() < timeout, "el snapshot se quedó pendiente");
        assert_eq!(
            builder.snapshot().map(HorizonSnapshot::epoch),
            before.map(HorizonSnapshot::epoch),
        );
        if let Some(before) = before {
            assert!(builder
                .snapshot()
                .unwrap()
                .tiles()
                .zip(before.tiles())
                .all(|((ka, a), (kb, b))| ka == kb && std::ptr::eq(a, b)));
        }
        thread::sleep(Duration::from_millis(1));
    }
}

fn verify_layout(snapshot: &HorizonSnapshot, config: HorizonConfig) {
    let expected = layout(snapshot.center(), config, snapshot.pass()).unwrap();
    assert_eq!(expected.len(), snapshot.tiles().len());
    assert!(expected
        .iter()
        .zip(snapshot.tiles())
        .all(|(leaf, (key, mesh))| {
            key == leaf.key
                && mesh.raw().key() == key
                && mesh.edges() == leaf.edges
                && mesh.raw().resolution() == config.resolution
        }));
}

#[test]
fn bootstrap_and_movement_publish_complete_snapshots_and_reuse_tiles() {
    let jobs = JobSystem::new(6, WorldKind::VerticalScenic, 42);
    let mut builder = HorizonBuilder::new(&jobs);
    builder.request([60.0, 60.0], CONFIG).unwrap();
    let coarse = wait(&jobs, &mut builder, None);
    assert_eq!(coarse.pass(), Pass::Coarse);
    verify_layout(&coarse, CONFIG);

    let fine = wait(&jobs, &mut builder, Some(&coarse));
    assert_eq!(fine.pass(), Pass::Fine);
    assert_eq!(fine.epoch(), coarse.epoch());
    verify_layout(&fine, CONFIG);

    let submitted = jobs.submitted(JobKind::Horizon);
    builder.request([68.0, 68.0], CONFIG).unwrap();
    let moved = wait(&jobs, &mut builder, Some(&fine));
    assert_eq!(moved.pass(), Pass::Fine);
    assert_ne!(moved.epoch(), fine.epoch());
    verify_layout(&moved, CONFIG);

    let old: BTreeMap<_, _> = fine.tiles().collect();
    let mut new_tiles = 0;
    let mut mask_changes = 0;
    for (key, mesh) in moved.tiles() {
        if let Some(old_mesh) = old.get(&key) {
            assert_eq!(mesh.raw(), old_mesh.raw());
            if mesh.edges() == old_mesh.edges() {
                assert!(std::ptr::eq(mesh, *old_mesh));
            } else {
                mask_changes += 1;
                assert_eq!(*mesh, old_mesh.raw().stitch(mesh.edges()));
            }
        } else {
            new_tiles += 1;
        }
    }
    assert!(new_tiles > 0);
    assert!(mask_changes > 0);
    assert_eq!(moved.stats().generated, new_tiles);
    assert_eq!(
        jobs.submitted(JobKind::Horizon) - submitted,
        new_tiles as u64
    );
    assert_eq!(moved.stats().restitched, mask_changes);

    let serial = JobSystem::new(1, WorldKind::VerticalScenic, 42);
    let mut repeat = HorizonBuilder::new(&serial);
    repeat.request(moved.center(), CONFIG).unwrap();
    let coarse = wait(&serial, &mut repeat, None);
    let repeated = wait(&serial, &mut repeat, Some(&coarse));
    assert!(repeated.tiles().eq(moved.tiles()));
}

#[test]
fn new_epoch_rejects_the_previous_batch() {
    let jobs = JobSystem::new(2, WorldKind::VerticalScenic, 42);
    let mut builder = HorizonBuilder::new(&jobs);
    builder.request([0.0; 2], CONFIG).unwrap();
    assert!(builder.pump().is_none());
    let submitted = jobs.inflight();
    assert!(submitted > 0);
    let next_center = [-9001.0, 8002.0];
    builder.request(next_center, CONFIG).unwrap();

    // Cada resultado de la primera época se entrega incluso si alcanzó a terminar.
    let timeout = Instant::now() + Duration::from_secs(10);
    let mut old_epoch = None;
    while jobs.inflight() != 0 {
        if let Some(result) = jobs.try_recv() {
            let JobResult::HorizonMeshed { epoch, .. } = &result else {
                panic!("resultado inesperado");
            };
            assert_eq!(old_epoch.get_or_insert(*epoch), epoch);
            builder.accept(result);
        }
        assert!(Instant::now() < timeout, "no se drenó la época cancelada");
    }
    assert!(builder.snapshot().is_none());
    let coarse = wait(&jobs, &mut builder, None);
    assert_eq!(coarse.pass(), Pass::Coarse);
    assert_ne!(Some(coarse.epoch()), old_epoch);
    assert_eq!(coarse.center(), next_center);
    verify_layout(&coarse, CONFIG);
    assert_eq!(coarse.stats().generated, coarse.tiles().len());
    let fine = wait(&jobs, &mut builder, Some(&coarse));
    verify_layout(&fine, CONFIG);
}

#[test]
fn cancelled_refinement_can_retry_the_same_view() {
    let jobs = JobSystem::new(2, WorldKind::VerticalScenic, 42);
    let mut builder = HorizonBuilder::new(&jobs);
    builder.request([0.0; 2], CONFIG).unwrap();
    let coarse = wait(&jobs, &mut builder, None);
    assert!(builder.pump().is_none());
    builder.cancel();
    builder.request(coarse.center(), CONFIG).unwrap();
    let fine = wait(&jobs, &mut builder, Some(&coarse));
    assert_eq!(fine.pass(), Pass::Fine);
    assert_ne!(fine.epoch(), coarse.epoch());
}

#[test]
fn horizon_builder_propagates_hydro_layer_deterministically() {
    use std::sync::Arc;
    use vx_core::gen::{ChannelStub, HydroLayer};

    let seed = 20_261_027;
    let center = [0.0, 416.0];
    let stub = Arc::new(ChannelStub::new(seed)) as Arc<dyn HydroLayer>;

    let run = |workers: usize, hydro: Option<Arc<dyn HydroLayer>>| {
        let jobs = JobSystem::with_hydro(workers, WorldKind::VerticalBiomes, seed, hydro);
        let mut builder = HorizonBuilder::new(&jobs);
        builder.request(center, CONFIG).unwrap();
        let coarse = wait(&jobs, &mut builder, None);
        wait(&jobs, &mut builder, Some(&coarse))
    };

    let hydro_2t = run(2, Some(Arc::clone(&stub)));
    let hydro_1t = run(1, Some(stub));
    let plain = run(1, None);

    assert!(hydro_2t.tiles().eq(hydro_1t.tiles()));
    assert!(!hydro_2t.tiles().eq(plain.tiles()));

    let elevated = hydro_2t
        .tiles()
        .flat_map(|(_, mesh)| mesh.surface_vertices_with_water_weight(384))
        .filter(|&(v, w)| v.biome == 20 && w == 2 && v.height_twice > 384 * 2)
        .count();
    assert!(
        elevated > 0,
        "el horizonte debe emitir vértices de río elevado con weight=2"
    );
}
