//! F5 (revisión del pool): reglas del cupo, hueco liberado al terminar y conversión de
//! mallas en el worker.
//!
//! Las reglas de aceptación se prueban con [`Quota`] (números puros) para no depender de
//! lo rápido que terminen los workers; el comportamiento con hilos reales se prueba
//! esperando a que el trabajo termine, nunca con tiempos fijos.

use std::time::Duration;

use super::*;
use vx_core::light::{LightCell, LightSection};
use vx_core::{AIR, SEC, STONE};

fn quota(active: u64, inflight: u64, max: u64, slack: u64, reserve: u64) -> Quota {
    Quota {
        active,
        inflight,
        max,
        slack,
        reserve,
    }
}

/// Espera (con plazo) a que el pool no tenga nada encolado ni en ejecución.
fn wait_idle(jobs: &JobSystem) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while jobs.active() > 0 {
        assert!(Instant::now() < deadline, "el worker no terminó el trabajo");
        thread::sleep(Duration::from_millis(1));
    }
}

fn receive(jobs: &JobSystem) -> JobResult {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(result) = jobs.try_recv() {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "el pool no devolvió el resultado"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn sin_margen_la_regla_es_la_de_siempre() {
    // inflight < max, con active <= inflight: exactamente `can_accept` de antes de F5.
    for max in 0..6u64 {
        for inflight in 0..8u64 {
            for active in 0..=inflight {
                let q = quota(active, inflight, max, 0, 0);
                assert_eq!(q.fits_mesh(), inflight < max, "{q:?}");
                assert_eq!(q.fits_bulk(), inflight < max, "{q:?}");
            }
        }
    }
}

#[test]
fn con_margen_cuenta_lo_que_se_ejecuta_y_acota_lo_que_espera() {
    // Cupo 4 y margen 8: los resultados sin recoger no ocupan hueco de ejecución...
    assert!(quota(0, 4, 4, 8, 0).fits_mesh());
    assert!(quota(3, 11, 4, 8, 0).fits_mesh());
    // ...pero el canal no crece sin límite.
    assert!(!quota(0, 12, 4, 8, 0).fits_mesh());
    // Y sigue sin poder haber más de `max` trabajos en ejecución.
    assert!(!quota(4, 4, 4, 8, 0).fits_mesh());
}

#[test]
fn la_reserva_deja_huecos_solo_para_mallas() {
    // Cupo 6 con reserva 2: generación y luz se cortan a 4 en ejecución; las mallas no.
    let reserve = 2;
    for active in 0..6u64 {
        let q = quota(active, active, 6, 12, reserve);
        assert!(q.fits_mesh(), "{q:?}");
        assert_eq!(q.fits_bulk(), active < 4, "{q:?}");
    }
    // La reserva nunca se come el cupo entero: con cupo 1 la generación sigue entrando.
    assert!(quota(0, 0, 1, 2, 5).fits_bulk());
    assert!(!quota(1, 1, 1, 2, 5).fits_bulk());
}

#[test]
fn sin_margen_el_hueco_espera_a_que_se_recoja() {
    let jobs = JobSystem::new(1, WorldKind::Plain, 42);
    assert!(jobs.submit(Job::GenerateColumn {
        col: [0, 0],
        version: 1,
        priority: 0,
    }));
    wait_idle(&jobs);
    assert_eq!(jobs.inflight(), 1, "el resultado espera en el canal");
    assert!(
        !jobs.can_accept(),
        "sin margen el hueco no se libera al terminar"
    );
    assert!(matches!(receive(&jobs), JobResult::ColumnGenerated { .. }));
    assert!(jobs.can_accept());
}

#[test]
fn con_margen_el_hueco_se_libera_al_terminar() {
    let jobs = JobSystem::new(1, WorldKind::Plain, 42);
    jobs.set_result_slack(2);
    assert!(jobs.submit(Job::GenerateColumn {
        col: [0, 0],
        version: 1,
        priority: 0,
    }));
    wait_idle(&jobs);
    assert_eq!(jobs.inflight(), 1, "el resultado sigue sin recoger");
    assert!(
        jobs.can_accept(),
        "con margen el worker deja su hueco libre al terminar"
    );
    assert!(matches!(receive(&jobs), JobResult::ColumnGenerated { .. }));
    assert_eq!(jobs.inflight(), 0);
}

#[test]
fn un_panico_libera_el_hueco_de_ejecucion_con_margen() {
    let jobs = JobSystem::new(1, WorldKind::Plain, 42);
    jobs.set_result_slack(2);
    assert!(jobs.submit(Job::Panic { priority: 0 }));
    wait_idle(&jobs);
    assert!(jobs.can_accept());
    assert!(matches!(receive(&jobs), JobResult::Failed { .. }));
    assert_eq!(jobs.inflight(), 0);
    assert_eq!(jobs.active(), 0);
}

/// Sección central y sus seis vecinas de una columna Plain, listas para `Job::MeshSection`.
fn plain_section_job(coord: Coord3) -> Job {
    let column = |cx: i32, cz: i32| generate_column(WorldKind::Plain, cx, cz, 42);
    let center = column(coord[0], coord[2]);
    let sy = coord[1] as usize;
    let at = |cx: i32, cz: i32| Some(Arc::new(column(cx, cz)[sy].clone()));
    Job::MeshSection {
        coord,
        version: 1,
        priority: 0,
        center: Arc::new(center[sy].clone()),
        neighbors: [
            at(coord[0] - 1, coord[2]),
            at(coord[0] + 1, coord[2]),
            Some(Arc::new(center[sy - 1].clone())),
            Some(Arc::new(center[sy + 1].clone())),
            at(coord[0], coord[2] - 1),
            at(coord[0], coord[2] + 1),
        ],
    }
}

#[test]
fn con_tabla_el_worker_entrega_los_mismos_vertices_que_el_hilo_principal() {
    let coord = [0, 1, 0];
    let map = Arc::new(TileMap::new());

    // Ruta de siempre: el worker devuelve quads y la conversión se hace fuera.
    let plain = JobSystem::new(1, WorldKind::Plain, 42);
    assert!(plain.submit(plain_section_job(coord)));
    let JobResult::SectionMeshed { quads, .. } = receive(&plain) else {
        panic!("sin tabla el worker entrega quads");
    };
    assert!(
        !quads.is_empty(),
        "la sección de superficie debe tener geometría"
    );
    let bufs = vx_mesh::foliage::build_buffers_vegetated(&quads, &map).expect("capas");
    let expected: Vec<MeshVertex> = bufs
        .verts
        .iter()
        .map(|(p, n, layer)| MeshVertex::new(*p, *n, *layer))
        .collect();

    // Ruta F5: el worker convierte con la tabla compartida.
    let built = JobSystem::with_tilemap(1, WorldKind::Plain, 42, Some(Arc::clone(&map)));
    assert!(built.submit(plain_section_job(coord)));
    let JobResult::MeshBuilt {
        origin: BuiltOrigin::Section {
            coord: got,
            version,
        },
        mesh: Ok(mesh),
        ..
    } = receive(&built)
    else {
        panic!("con tabla el worker entrega la malla convertida");
    };
    assert_eq!((got, version), (coord, 1));
    let BuiltVertices::Plain(vertices) = mesh.vertices else {
        panic!("la ruta legacy usa vértices de 8 B");
    };
    assert_eq!(format!("{vertices:?}"), format!("{expected:?}"));
    assert_eq!(mesh.indices, bufs.indices);
}

#[test]
fn la_conversion_iluminada_es_la_del_streamer() {
    // Suelo de piedra con un corte de cielo: la malla tiene varios niveles de luz por vértice.
    let section = Section::from_fn(|_x, y, _z| if y == 0 { STONE } else { AIR });
    let padded = Padded::isolated(&section);
    let mut light = LightSection::dark();
    for y in 0..SEC {
        for z in 0..SEC {
            for x in 0..SEC {
                let sky = if y == 1 && x < 16 { 15 } else { 0 };
                light
                    .set(x, y, z, LightCell::new(sky, 0).expect("cielo válido"))
                    .expect("coordenada válida");
            }
        }
    }
    let mut lights = vx_mesh::lit::LightHalo::new();
    lights.set([0, 0, 0], &light).expect("centro válido");
    let halo = vx_mesh::ao::AoHalo::new();
    let mesh = vx_mesh::lit::mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let map = TileMap::new();

    // La conversión que hacía (y sigue haciendo con resultados sin convertir) el streamer.
    let buffers = mesh.build_buffers(&map).expect("capas");
    let expected: Vec<LitVertex> = buffers
        .verts
        .iter()
        .map(|v| {
            LitVertex::new(
                MeshVertex::new(v.pos, v.normal, v.layer),
                VertexLight::new(v.sky, v.block, v.ao, 0).expect("luz de vértice válida"),
            )
        })
        .collect();
    assert!(!expected.is_empty());

    let built = build_lit(&mesh, &map).expect("conversión");
    let BuiltVertices::Lit(vertices) = built.vertices else {
        panic!("la ruta iluminada usa vértices de 12 B");
    };
    assert_eq!(format!("{vertices:?}"), format!("{expected:?}"));
    assert_eq!(built.indices, buffers.indices);
}

// --- P0-3: contadores por familia ---

/// El pool cuenta lo aceptado por familia (no lo rechazado) y el resultado conserva su
/// familia y su coste, que es lo que el streamer usa para contar el desperdicio.
#[test]
fn el_pool_cuenta_lo_aceptado_por_familia() {
    let jobs = JobSystem::new(1, WorldKind::Plain, 42);
    assert!(JobKind::ALL.iter().all(|&kind| jobs.submitted(kind) == 0));
    assert!(jobs.submit(Job::GenerateColumn {
        col: [0, 0],
        version: 1,
        priority: 0
    }));
    wait_idle(&jobs);
    assert_eq!(jobs.submitted(JobKind::Generate), 1);
    assert_eq!(jobs.submitted(JobKind::Mesh), 0);
    let result = receive(&jobs);
    assert_eq!(result.kind(), JobKind::Generate);
    assert!(result.elapsed_us() > 0);
}

/// Un pánico del worker cuenta en la familia del trabajo que cayó, no en `Generate`.
#[test]
fn un_fallo_conserva_la_familia_del_trabajo() {
    let failed = |tag| JobResult::Failed { elapsed_us: 7, tag };
    assert_eq!(failed(FailTag::Other).kind(), JobKind::Generate);
    assert_eq!(
        failed(FailTag::Mesh {
            coord: [0; 3],
            request: 1
        })
        .kind(),
        JobKind::Mesh
    );
    assert_eq!(failed(FailTag::Light([0, 0])).kind(), JobKind::Light);
    assert_eq!(failed(FailTag::Relight).kind(), JobKind::Relight);
    assert_eq!(
        failed(FailTag::Water {
            coord: [0; 3],
            request: 1
        })
        .kind(),
        JobKind::Water
    );
    assert_eq!(failed(FailTag::Other).elapsed_us(), 7);
}

/// Lo despachado que aún no se recogió está «en vuelo»; el resto suma sin pasarse.
#[test]
fn el_tally_calcula_lo_que_sigue_en_vuelo() {
    let tally = JobTally {
        submitted: 10,
        applied: 6,
        stale: 2,
        failed: 1,
        stale_us: 500,
    };
    assert_eq!(tally.in_flight(), 1);
    assert_eq!(JobTally::default().in_flight(), 0);
}

/// El worker respeta `LitWork::ao` (`Full` frente a `Flat`) y devuelve el modo en el resultado.
#[test]
fn el_worker_respeta_el_modo_de_ao_y_lo_devuelve() {
    let section = Arc::new(Section::from_fn(|x, y, z| {
        if y == 0 || (y == 1 && x == 8 && z.is_multiple_of(2)) {
            STONE
        } else {
            AIR
        }
    }));
    let light = Arc::new(
        LightSection::from_bytes(&[0x0F; vx_core::light::LIGHT_BYTES]).expect("cielo 15 válido"),
    );
    let make_work = |ao: AoMode, request: u64| {
        let mut sections: Slots<Option<Arc<Section>>> = Default::default();
        sections[1][1][1] = Some(Arc::clone(&section));
        let mut lights: Slots<Option<Arc<LightSection>>> = Default::default();
        lights[1][1][1] = Some(Arc::clone(&light));
        Box::new(LitWork {
            coord: [0, 0, 0],
            version: 1,
            revision: 0,
            request,
            sections,
            shapes: Default::default(),
            lights,
            light_stamps: Default::default(),
            ao,
        })
    };

    let jobs = JobSystem::new(1, WorldKind::Plain, 42);
    assert!(jobs.submit(Job::MeshLit {
        priority: 0,
        work: make_work(AoMode::Full, 1),
    }));
    let JobResult::LitMeshed {
        work: full_work,
        mesh: full_mesh,
        ..
    } = receive(&jobs)
    else {
        panic!("se esperaba LitMeshed en modo Full");
    };
    assert_eq!(full_work.ao, AoMode::Full);

    assert!(jobs.submit(Job::MeshLit {
        priority: 0,
        work: make_work(AoMode::Flat, 2),
    }));
    let JobResult::LitMeshed {
        work: flat_work,
        mesh: flat_mesh,
        ..
    } = receive(&jobs)
    else {
        panic!("se esperaba LitMeshed en modo Flat");
    };
    assert_eq!(flat_work.ao, AoMode::Flat);
    assert!(
        flat_mesh.quad_count() < full_mesh.quad_count(),
        "Flat ({}) debe producir menos quads que Full ({})",
        flat_mesh.quad_count(),
        full_mesh.quad_count()
    );
    assert!(flat_mesh
        .coarse
        .iter()
        .all(|q| q.ao == [vx_mesh::ao::AO_OPEN; 4]));

    // También con tabla de capas (ruta `MeshBuilt`): conserva `work.ao` en `BuiltOrigin::Lit`.
    let map = Arc::new(TileMap::new());
    let built_jobs = JobSystem::with_tilemap(1, WorldKind::Plain, 42, Some(map));
    assert!(built_jobs.submit(Job::MeshLit {
        priority: 0,
        work: make_work(AoMode::Flat, 3),
    }));
    let JobResult::MeshBuilt {
        origin: BuiltOrigin::Lit(built_work),
        mesh: Ok(built_mesh),
        ..
    } = receive(&built_jobs)
    else {
        panic!("se esperaba MeshBuilt para LitWork");
    };
    assert_eq!(built_work.ao, AoMode::Flat);
    let BuiltVertices::Lit(vertices) = built_mesh.vertices else {
        panic!("la malla iluminada debe devolver vértices Lit");
    };
    assert!(!vertices.is_empty());
    assert!(vertices
        .iter()
        .all(|v| v.light().ao() == vx_mesh::ao::AO_OPEN));
}
