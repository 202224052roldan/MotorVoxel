//! Oráculo de preparación y mediciones aisladas del escaneo de candidatos.
use super::BackendFalso;
use crate::stream::{Coord3, Streamer, COLUMN_HEIGHT};
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;
use vx_core::gen::WorldKind;
use vx_core::{Section, STONE};

fn reference_ready(streamer: &Streamer, coord: Coord3) -> bool {
    streamer.neighbors_of(coord).is_some()
}

#[test]
fn readiness_conserva_todas_las_combinaciones_de_vecinos() {
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 10);
    let section = Arc::new(Section::uniform(STONE));
    let offsets = [
        [-1, 0, 0],
        [1, 0, 0],
        [0, -1, 0],
        [0, 1, 0],
        [0, 0, -1],
        [0, 0, 1],
    ];
    let coords = [
        [0, 0, 0],
        [-17, 1, -29],
        [29, 2, 41],
        [2_000_000, -3, -2_000_000],
        [i32::MAX - 1, i32::MIN + 1, i32::MAX - 1],
    ];
    for coord in coords {
        for center_exists in [false, true] {
            for mask in 0u8..64 {
                streamer.loaded.clear();
                if center_exists {
                    streamer.loaded.insert(coord, section.clone());
                }
                for (bit, offset) in offsets.iter().enumerate() {
                    if mask & (1 << bit) != 0 {
                        let neighbor = std::array::from_fn(|axis| coord[axis] + offset[axis]);
                        streamer.loaded.insert(neighbor, section.clone());
                    }
                }
                let count = Arc::strong_count(&section);
                let expected = center_exists && mask & 0b11_0011 == 0b11_0011;
                assert_eq!(reference_ready(&streamer, coord), expected);
                assert_eq!(
                    streamer.is_mesh_ready(coord),
                    expected,
                    "coord {coord:?}, centro {center_exists}, vecinos {mask:06b}"
                );
                assert_eq!(
                    Arc::strong_count(&section),
                    count,
                    "no debe retener referencias"
                );
            }
        }
    }
}

#[test]
fn readiness_conserva_el_comportamiento_en_los_limites_de_coordenadas() {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    for axis in 0..3 {
        for edge in [i32::MIN, i32::MAX] {
            let mut coord = [0, 1, 0];
            coord[axis] = edge;
            for center_exists in [false, true] {
                streamer.loaded.clear();
                if center_exists {
                    streamer
                        .loaded
                        .insert(coord, Arc::new(Section::uniform(STONE)));
                }
                let reference =
                    catch_unwind(AssertUnwindSafe(|| reference_ready(&streamer, coord)));
                let actual = catch_unwind(AssertUnwindSafe(|| streamer.is_mesh_ready(coord)));
                match (reference, actual) {
                    (Ok(a), Ok(b)) => assert_eq!(a, b),
                    (Err(_), Err(_)) => (),
                    _ => panic!("cambió el comportamiento de desbordamiento: {coord:?}, centro {center_exists}"),
                }
            }
        }
    }
}

fn benchmark_streamer() -> (Streamer, BackendFalso, Vec<Coord3>) {
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 10);
    let mut candidates = Vec::new();
    for z in -8..=8 {
        for x in -8..=8 {
            streamer.versions.insert([x, z], 1);
            for y in 0..COLUMN_HEIGHT {
                let coord = [x, y, z];
                streamer
                    .loaded
                    .insert(coord, Arc::new(Section::uniform(STONE)));
                streamer.pending_mesh.insert(coord);
                candidates.push(coord);
            }
        }
    }
    let mut backend = BackendFalso::nuevo();
    streamer.update(&mut backend, [0.0; 3], 0, 0);
    (streamer, backend, candidates)
}

#[test]
fn readiness_conserva_candidatos_orden_y_estado_del_streamer() {
    let (mut streamer, mut backend, candidates) = benchmark_streamer();
    let expected: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|&c| reference_ready(&streamer, c))
        .collect();
    let actual: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|&c| streamer.is_mesh_ready(c))
        .collect();
    assert_eq!(actual, expected, "mismos candidatos en el mismo orden");
    assert_eq!(actual.len(), 15 * 15 * COLUMN_HEIGHT as usize);
    let original_pending = streamer.pending_mesh.clone();
    let original_versions = streamer.versions.clone();
    for _ in 0..3 {
        streamer.update(&mut backend, [0.0; 3], 0, 0);
    }
    assert_eq!(streamer.pending_mesh, original_pending);
    assert_eq!(streamer.versions, original_versions);
    assert_eq!(streamer.loaded.len(), 17 * 17 * COLUMN_HEIGHT as usize);
    assert_eq!(streamer.stats.sections, streamer.loaded.len());
    assert_eq!(streamer.stats.pending, original_pending.len());
    assert_eq!(streamer.stats.jobs_done, 0);
    assert_eq!(streamer.jobs.inflight(), 0);
    assert_eq!((backend.subidas, backend.descargas), (0, 0));
}

#[test]
#[ignore = "medición manual en release; workers inactivos, un proceso a la vez"]
fn benchmark_readiness() {
    type Predicate = fn(&Streamer, Coord3) -> bool;
    let (streamer, _, candidates) = benchmark_streamer();
    let measure = |predicate: Predicate| {
        let predicate = black_box(predicate);
        let started = Instant::now();
        let mut ready = 0usize;
        for _ in 0..100 {
            for &coord in &candidates {
                ready += predicate(black_box(&streamer), black_box(coord)) as usize;
            }
        }
        black_box(ready);
        started.elapsed().as_secs_f64() * 1_000_000.0 / 100.0
    };
    for _ in 0..3 {
        measure(reference_ready);
        measure(Streamer::is_mesh_ready);
    }
    let mut old = Vec::new();
    let mut current = Vec::new();
    for round in 0..11 {
        if round % 2 == 0 {
            old.push(measure(reference_ready));
            current.push(measure(Streamer::is_mesh_ready));
        } else {
            current.push(measure(Streamer::is_mesh_ready));
            old.push(measure(reference_ready));
        }
    }
    old.sort_by(f64::total_cmp);
    current.sort_by(f64::total_cmp);
    println!("[readiness] candidatos={} us/escaneo referencia mediana={:.3} min={:.3} max={:.3}; actual mediana={:.3} min={:.3} max={:.3}", candidates.len(), old[5], old[0], old[10], current[5], current[0], current[10]);
}

#[test]
#[ignore = "medición manual en release; update con presupuestos cero y pool inactivo"]
fn benchmark_idle_update() {
    let (mut streamer, mut backend, candidates) = benchmark_streamer();
    let mut measure = || {
        let started = Instant::now();
        for _ in 0..100 {
            streamer.update(black_box(&mut backend), black_box([0.0; 3]), 0, 0);
        }
        black_box(streamer.stats());
        started.elapsed().as_secs_f64() * 1_000_000.0 / 100.0
    };
    for _ in 0..3 {
        measure();
    }
    let mut times: Vec<_> = (0..11).map(|_| measure()).collect();
    times.sort_by(f64::total_cmp);
    println!("[idle-update] candidatos={} us/update mediana={:.3} min={:.3} max={:.3}; dispatch=0 results=0; 3 calentamientos + 11x100", candidates.len(), times[5], times[0], times[10]);
}
