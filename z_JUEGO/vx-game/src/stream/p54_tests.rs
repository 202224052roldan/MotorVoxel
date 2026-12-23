//! Invariantes del planificador común con entradas de edición, luz y agua.
use super::p54_image::{publish, settle, world};
use super::p5_0_measure as measure;
use super::*;

fn clear_queue(s: &mut Streamer) {
    assert!(s.mesh_inflight.is_empty());
    s.pending_mesh.clear();
    s.mesh_ready.clear();
    s.mesh_waiting.clear();
    s.probe.remesh_log.borrow_mut().clear();
}

#[test]
fn p54_edit_light_water_share_one_budget_and_never_duplicate() {
    let (mut s, mut backend) = world();
    s.probe.remesh_log.borrow_mut().clear();
    let mut water = vx_core::water::WaterSim::new();
    water.place_source(
        &sim::SectionTerrain {
            sections: &s.loaded,
        },
        16,
        75,
        16,
    );
    publish(&mut s, &mut water);
    let cell = measure::celda_aire(&s, [0, 1, 0], [16; 3]);
    s.place_shape(
        measure::origen([0, 1, 0], cell),
        &measure::forma(),
        vx_core::ROCK,
    )
    .expect("edición");
    s.mark_meshes_using_light([0, 1, 0]);
    s.settle_test_frames(&mut backend, 2);
    let log = s.probe.remesh_log.borrow();
    assert!(!log.is_empty());
    let mut seen = BTreeSet::new();
    let mut counts = BTreeMap::<u64, usize>::new();
    for &(frame, coord, _) in log.iter() {
        assert!(
            seen.insert((frame, coord)),
            "doble despacho {frame} {coord:?}"
        );
        *counts.entry(frame).or_default() += 1;
    }
    assert!(counts.values().all(|&count| count <= 2));
    assert_eq!(s.mesh_stats().duplicates, 0);
}

impl Streamer {
    fn settle_test_frames(&mut self, backend: &mut p54_image::ImageBackend, limit: usize) {
        for _ in 0..160 {
            self.update(backend, measure::camara(1), limit, 48);
            assert!(self.mesh_stats().dispatched <= limit);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[test]
fn p54_player_precedes_far_terrain_and_water() {
    let (mut s, mut backend) = world();
    clear_queue(&mut s);
    let edit = [1, 1, 0];
    let far = [3, 1, 0];
    s.note_mesh_edit(edit);
    s.queue_mesh(edit);
    s.queue_mesh(far);
    let mut water = vx_core::water::WaterSim::new();
    water.place_source(
        &sim::SectionTerrain {
            sections: &s.loaded,
        },
        16,
        75,
        16,
    );
    publish(&mut s, &mut water);
    s.update(&mut backend, measure::camara(1), 1, 0);
    assert_eq!(s.probe.remesh_log.borrow()[0].1, edit);
    assert_eq!(s.probe.remesh_log.borrow()[0].2, 0);
    assert_eq!(s.mesh_stats().dispatched, 1);
}

#[test]
fn p54_dirty_inflight_waits_then_dispatches_once_again() {
    let (mut s, mut backend) = world();
    clear_queue(&mut s);
    let coord = [0, 1, 0];
    s.note_mesh_edit(coord);
    s.queue_mesh(coord);
    s.update(&mut backend, measure::camara(1), 1, 0);
    assert!(s.mesh_inflight.contains_key(&coord));
    s.queue_mesh(coord);
    s.queue_mesh(coord);
    s.update(&mut backend, measure::camara(1), 1, 0);
    assert_eq!(s.probe.remesh_log.borrow().len(), 1, "sigue en vuelo");
    settle(&mut s, &mut backend, measure::camara(1));
    let log = s.probe.remesh_log.borrow();
    let events: Vec<_> = log.iter().filter(|v| v.1 == coord).collect();
    assert_eq!(
        events.len(),
        2,
        "el aviso en vuelo no se pierde ni se multiplica"
    );
    assert!(events[0].0 < events[1].0);
}

fn script(reverse: bool) -> Vec<Coord3> {
    let (mut s, mut backend) = world();
    clear_queue(&mut s);
    let mut coords = vec![[0, 1, 0], [1, 1, 0], [-1, 1, 0], [0, 1, 1], [2, 1, 0]];
    if reverse {
        coords.reverse();
    }
    for coord in coords {
        s.queue_mesh(coord);
    }
    s.note_mesh_edit([1, 1, 0]);
    let mut water = vx_core::water::WaterSim::new();
    water.place_source(
        &sim::SectionTerrain {
            sections: &s.loaded,
        },
        16,
        75,
        16,
    );
    publish(&mut s, &mut water);
    // Todos los inputs están listos al empezar. Un único frame evita que el ritmo de
    // terminación de workers se convierta en una entrada accidental del guion.
    s.update(&mut backend, measure::camara(1), 12, 0);
    let log = s.probe.remesh_log.borrow();
    log.iter().map(|v| v.1).collect()
}

#[test]
fn p54_dispatch_order_is_deterministic_even_with_reversed_insertion() {
    assert_eq!(script(false), script(true));
}

#[test]
fn p54_zero_budget_includes_water() {
    let (mut s, mut backend) = world();
    let mut water = vx_core::water::WaterSim::new();
    water.place_source(
        &sim::SectionTerrain {
            sections: &s.loaded,
        },
        16,
        75,
        16,
    );
    publish(&mut s, &mut water);
    s.update(&mut backend, measure::camara(1), 0, 48);
    assert_eq!(s.mesh_stats().dispatched, 0);
}

#[test]
fn p54_legacy_keeps_old_slot_until_result_after_reloading() {
    let (mut s, mut backend) = world();
    clear_queue(&mut s);
    s.lit = false;
    let coord = [0, 1, 0];
    s.queue_mesh(coord);
    s.update(&mut backend, measure::camara(1), 1, 0);
    assert_eq!(s.mesh_inflight.get(&coord), Some(&0));
    s.cancel_mesh_slot(coord);
    s.forget_remesh(coord);
    *s.versions.get_mut(&[0, 0]).expect("columna cargada") += 1;
    s.queue_mesh(coord);
    s.update(&mut backend, measure::camara(1), 1, 0);
    assert_eq!(s.probe.remesh_log.borrow().len(), 1);
    settle(&mut s, &mut backend, measure::camara(1));
    let log = s.probe.remesh_log.borrow();
    assert_eq!(log.iter().filter(|v| v.1 == coord).count(), 2);
    assert!(s.mesh_inflight.is_empty());
}

#[test]
fn p54_water_waits_if_light_disappears_after_queueing() {
    let (mut s, mut backend) = world();
    clear_queue(&mut s);
    let coord = [0, 2, 0];
    let mut water = vx_core::water::WaterSim::new();
    water.place_source(
        &sim::SectionTerrain {
            sections: &s.loaded,
        },
        16,
        75,
        16,
    );
    publish(&mut s, &mut water);
    s.prepare_water_meshes();
    let saved = s
        .light
        .snapshot(coord)
        .expect("luz inicial")
        .light()
        .clone();
    s.light.remove(coord).expect("retirar luz");
    let before = s.water_stats().meshes;
    s.update(&mut backend, measure::camara(1), 1, 0);
    assert_eq!(s.water_stats().meshes, before);
    s.light.insert(coord, saved).expect("restaurar luz");
    s.water_light_changed(coord);
    s.update(&mut backend, measure::camara(1), 1, 0);
    // F9-P2: la malla de agua la hace un worker; el resultado se aplica en un frame posterior.
    s.settle_test_frames(&mut backend, 1);
    assert_eq!(s.water_stats().meshes, before + 1);
}

// --- F9-P2: el mallado de agua corre en un worker ---

/// El despacho solo reúne `Arc`: tras un frame con resultados desactivados la sección está
/// en vuelo y no se ha subido nada; la malla llega cuando se aplican resultados.
#[test]
fn f9p2_el_despacho_de_agua_no_malla_en_el_hilo_principal() {
    let (mut s, mut backend) = world();
    clear_queue(&mut s);
    let mut water = vx_core::water::WaterSim::new();
    water.place_source(
        &sim::SectionTerrain {
            sections: &s.loaded,
        },
        16,
        75,
        16,
    );
    publish(&mut s, &mut water);
    s.prepare_water_meshes();
    let before = s.water_stats();
    // Límite de despacho 12, resultados 0: se envían trabajos pero no se aplica ninguno.
    s.update(&mut backend, measure::camara(1), 12, 0);
    let after = s.water_stats();
    assert_eq!(
        after.meshes, before.meshes,
        "no debe haber mallado síncrono"
    );
    assert_eq!(after.empty_meshes, before.empty_meshes);
    assert!(
        s.water.as_ref().is_some_and(|w| !w.inflight.is_empty()),
        "las secciones con agua deben estar en el pool"
    );
    s.settle_test_frames(&mut backend, 12);
    let done = s.water_stats();
    assert!(done.meshes + done.empty_meshes > before.meshes + before.empty_meshes);
    assert!(s.water.as_ref().is_some_and(|w| w.inflight.is_empty()));
}

/// Un resultado de otra petición se descarta sin tocar el slot de la vigente; el vigente
/// libera el slot y se cuenta; tras descargar la sección, ni el vigente vale.
#[test]
fn f9p2_resultado_rancio_de_agua_se_descarta_por_identidad() {
    let (mut s, mut backend) = world();
    clear_queue(&mut s);
    let coord = [0, 2, 0];
    let slot = |s: &Streamer| {
        s.water
            .as_ref()
            .and_then(|w| w.inflight.get(&coord).copied())
    };
    s.water
        .as_mut()
        .expect("agua activa")
        .inflight
        .insert(coord, 7);

    assert!(!s.apply_water_mesh(&mut backend, coord, 6, None));
    assert_eq!(
        slot(&s),
        Some(7),
        "un resultado viejo no libera el slot nuevo"
    );

    let empty = s.water_stats().empty_meshes;
    assert!(s.apply_water_mesh(&mut backend, coord, 7, None));
    assert_eq!(slot(&s), None);
    assert_eq!(s.water_stats().empty_meshes, empty + 1);

    // Descargar la sección suelta la petición: el resultado que llegue después no cuenta.
    s.water
        .as_mut()
        .expect("agua activa")
        .inflight
        .insert(coord, 8);
    s.water_section_unloaded(&mut backend, coord);
    assert_eq!(slot(&s), None);
    assert!(!s.apply_water_mesh(&mut backend, coord, 8, None));
    assert_eq!(s.water_stats().empty_meshes, empty + 1);
}

/// Un fallo del worker libera el slot de su petición y vuelve a pedir la sección.
#[test]
fn f9p2_un_fallo_del_worker_de_agua_reencola_la_seccion() {
    let (mut s, _backend) = world();
    clear_queue(&mut s);
    let coord = [0, 2, 0];
    s.water
        .as_mut()
        .expect("agua activa")
        .inflight
        .insert(coord, 3);
    s.retry_failed(vx_jobs::FailTag::Water { coord, request: 2 });
    assert!(
        s.water_in_flight(coord),
        "un fallo viejo no libera el slot nuevo"
    );
    s.retry_failed(vx_jobs::FailTag::Water { coord, request: 3 });
    assert!(!s.water_in_flight(coord));
    assert!(s.water.as_ref().is_some_and(|w| w.pending.contains(&coord)));
}
