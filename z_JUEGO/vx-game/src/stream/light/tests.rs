//! Pruebas de la integración F7-P4 en el streamer: luz, mallas y vigencia de inputs.
//!
//! Se inyectan resultados por la misma ruta que usa update (apply_result), sin depender
//! de cuándo terminan los workers. El trabajo de meshing se calcula en la prueba con el
//! mesher real; lo que se ejercita es la validación y la subida.

use super::*;
use std::time::{Duration, Instant};

use glam::{Mat4, Vec3};

use vx_core::block_light::EmissionTable;
use vx_core::boxels::{BoxelEdits, Shape};
use vx_core::light::{LightCell, LightSection};
use vx_core::mesh_input::{Neighbors, Padded};
use vx_core::{AIR, STONE};
use vx_mesh::ao::AoHalo;
use vx_mesh::lit::{mesh_lit, LightHalo};

struct LitBackend {
    lit_uploads: usize,
    legacy_uploads: usize,
    removed: usize,
    last: Vec<LitVertex>,
    /// (sección, nivel de bloque máximo, ¿algo con cielo y bloque a la vez?) por subida.
    uploaded: Vec<([i32; 3], u8, bool)>,
}

impl LitBackend {
    fn new() -> Self {
        Self {
            lit_uploads: 0,
            legacy_uploads: 0,
            removed: 0,
            last: Vec::new(),
            uploaded: Vec::new(),
        }
    }
}

impl RenderBackend for LitBackend {
    fn info(&self) -> &vx_render::BackendInfo {
        static INFO: std::sync::OnceLock<vx_render::BackendInfo> = std::sync::OnceLock::new();
        INFO.get_or_init(|| vx_render::BackendInfo {
            name: String::from("lit-falso"),
            backend: String::from("ninguno"),
            device_type: String::from("cpu"),
            max_texture_dim: 0,
            max_array_layers: 0,
        })
    }

    fn size(&self) -> (u32, u32) {
        (1, 1)
    }

    fn resize(&mut self, _width: u32, _height: u32) {}

    fn upload_section(
        &mut self,
        _key: SectionKey,
        _vertices: &[MeshVertex],
        _indices: &[u32],
    ) -> Result<(), vx_render::RenderError> {
        self.legacy_uploads += 1;
        Ok(())
    }

    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        _indices: &[u32],
    ) -> Result<(), vx_render::RenderError> {
        self.lit_uploads += 1;
        self.last = vertices.to_vec();
        let max_block = vertices
            .iter()
            .map(|vertex| vertex.light().block())
            .max()
            .unwrap_or(0);
        let both = vertices
            .iter()
            .any(|vertex| vertex.light().block() > 0 && vertex.light().sky() > 0);
        self.uploaded.push((key.0, max_block, both));
        Ok(())
    }

    fn remove_section(&mut self, _key: SectionKey) {
        self.removed += 1;
    }

    fn resident_sections(&self) -> usize {
        0
    }

    fn set_camera(&mut self, _camera: vx_render::Camera) {}

    fn render(&mut self, _t: f32) -> Result<vx_render::FrameStats, vx_render::RenderError> {
        Ok(vx_render::FrameStats::default())
    }
}

fn section_column(sy: i32) -> Arc<Section> {
    Arc::new(Section::from_fn(|_x, ly, _z| {
        if sy == 0 && ly == 0 {
            STONE
        } else {
            AIR
        }
    }))
}

fn loaded_grid(s: &mut Streamer, backend: &mut LitBackend) {
    let mut version = 1u64;
    for dz in -1..=1 {
        for dx in -1..=1 {
            let col = [dx, dz];
            s.versions.insert(col, version);
            let sections = (0..s.column_height).map(section_column).collect();
            assert!(s.apply_result(
                backend,
                JobResult::ColumnGenerated {
                    col,
                    version,
                    sections,
                    elapsed_us: 0,
                }
            ));
            version += 1;
        }
    }
    // Refresca target con max_dispatch=0: las nueve columnas quedan dentro.
    s.update(backend, [16.0, 16.0, 16.0], 0, 0);
}

fn work_for(s: &Streamer, col: Coord2) -> SkyWork {
    let input = s
        .sky_source(col, (s.sy_min, s.sy_max))
        .expect("fuente completa");
    SkyWork {
        col,
        version: s.versions[&col],
        source: input.source,
        column_versions: input.versions,
        emissions: s.emissions.clone(),
        band: None,
    }
}

fn sky_all(level: u8) -> LightSection {
    let mut light = LightSection::dark();
    if level > 0 {
        for y in 0..vx_core::SEC {
            for z in 0..vx_core::SEC {
                for x in 0..vx_core::SEC {
                    light
                        .set(x, y, z, LightCell::new(level, 0).unwrap())
                        .unwrap();
                }
            }
        }
    }
    light
}

fn insert_all_light(s: &mut Streamer, level: u8) {
    let coords: Vec<Coord3> = s.loaded.keys().copied().collect();
    for coord in coords {
        s.light.insert(coord, sky_all(level)).expect("revisión");
    }
}

fn mesh_from_work(work: &LitWork) -> vx_mesh::lit::LitMesh {
    let center = work.sections[1][1][1].as_ref().expect("centro").clone();
    let faces = [
        work.sections[0][1][1].clone(),
        work.sections[2][1][1].clone(),
        work.sections[1][0][1].clone(),
        work.sections[1][2][1].clone(),
        work.sections[1][1][0].clone(),
        work.sections[1][1][2].clone(),
    ];
    let neighbors = Neighbors {
        neg_x: faces[0].as_deref(),
        pos_x: faces[1].as_deref(),
        neg_y: faces[2].as_deref(),
        pos_y: faces[3].as_deref(),
        neg_z: faces[4].as_deref(),
        pos_z: faces[5].as_deref(),
    };
    let padded = Padded::new(&center, &neighbors);
    let mut ao_halo = AoHalo::new();
    let mut light_halo = LightHalo::new();
    for dz in -1..=1i32 {
        for dy in -1..=1i32 {
            for dx in -1..=1i32 {
                let index = [(dx + 1) as usize, (dy + 1) as usize, (dz + 1) as usize];
                let offset = [dx as i8, dy as i8, dz as i8];
                let axes = offset.iter().filter(|value| **value != 0).count();
                if axes >= 2 {
                    if let Some(section) = &work.sections[index[0]][index[1]][index[2]] {
                        ao_halo
                            .set_diagonal_section(offset, section.as_ref())
                            .unwrap();
                    }
                }
                if let Some(shape) = &work.shapes[index[0]][index[1]][index[2]] {
                    ao_halo.set_shape(offset, shape.clone()).unwrap();
                }
                if let Some(light) = &work.lights[index[0]][index[1]][index[2]] {
                    light_halo.set(offset, light.as_ref()).unwrap();
                }
            }
        }
    }
    mesh_lit(&padded, work.coord, &ao_halo, &light_halo)
}

#[test]
fn sky_result_inserts_light_and_marks_the_27_neighbours() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    loaded_grid(&mut s, &mut backend);
    s.pending_mesh.clear();

    let work = work_for(&s, [0, 0]);
    let light = SkyColumnLight {
        sections: vec![sky_all(15); s.column_height as usize],
        stats: Default::default(),
        block_stats: None,
    };
    assert!(s.apply_result(
        &mut backend,
        JobResult::SkyColumnPropagated {
            work: Box::new(work),
            result: Box::new(Ok(light)),
            elapsed_us: 0,
        }
    ));
    assert_eq!(s.light_sections(), s.column_height as usize);
    assert_eq!(s.stats.light_columns, 1);
    // Las secciones del centro y sus vecinas cargadas quedan pendientes de malla.
    for sy in 0..s.column_height {
        assert!(s.pending_mesh.contains(&[0, sy, 0]));
        assert!(s.pending_mesh.contains(&[1, sy, 1]));
    }
    assert!(s.light.snapshot([0, 0, 0]).is_some());
}

#[test]
fn stale_sky_results_are_rejected_and_requeued() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    loaded_grid(&mut s, &mut backend);
    let work = work_for(&s, [0, 0]);
    let light = SkyColumnLight {
        sections: vec![sky_all(15); s.column_height as usize],
        stats: Default::default(),
        block_stats: None,
    };

    // Vida vieja del centro.
    s.versions.insert([0, 0], s.versions[&[0, 0]] + 1);
    assert!(!s.apply_result(
        &mut backend,
        JobResult::SkyColumnPropagated {
            work: Box::new(work),
            result: Box::new(Ok(light.clone())),
            elapsed_us: 0,
        }
    ));
    assert_eq!(s.light_sections(), 0);

    // Un cambio de Arc de una vecina (regeneración) también invalida.
    let work = work_for(&s, [0, 0]);
    s.loaded.insert([1, 0, 1], Arc::new(Section::uniform(AIR)));
    assert!(!s.apply_result(
        &mut backend,
        JobResult::SkyColumnPropagated {
            work: Box::new(work),
            result: Box::new(Ok(light)),
            elapsed_us: 0,
        }
    ));
    assert_eq!(s.light_sections(), 0);
}

#[test]
fn stale_sky_result_from_an_edited_neighbour_is_rejected() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    loaded_grid(&mut s, &mut backend);
    let work = work_for(&s, [0, 0]);
    let light = SkyColumnLight {
        sections: vec![sky_all(15); s.column_height as usize],
        stats: Default::default(),
        block_stats: None,
    };
    // Edición mínima en la columna vecina: el snapshot de formas cambia.
    s.place_shape([16, 16, 16], &Shape::rectangular([2, 2, 2]).unwrap(), STONE)
        .expect("colocación válida");
    assert!(!s.apply_result(
        &mut backend,
        JobResult::SkyColumnPropagated {
            work: Box::new(work),
            result: Box::new(Ok(light)),
            elapsed_us: 0,
        }
    ));
    assert_eq!(s.light_sections(), 0);
    assert!(s.light_pending_columns() > 0, "la columna debe reencolarse");
}

#[test]
fn lit_mesh_waits_for_light_and_uploads_lit_vertices() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    loaded_grid(&mut s, &mut backend);
    insert_all_light(&mut s, 15);
    let coord = [0, 0, 0];
    let version = s.versions[&[0, 0]];
    let work = {
        let job = s.lit_job(coord, version, 0, 10).expect("trabajo lit");
        match job {
            Job::MeshLit { work, .. } => work,
            _ => panic!("se esperaba MeshLit"),
        }
    };
    let mesh = mesh_from_work(&work);
    assert!(mesh.quad_count() > 0);
    let request = work.request;
    s.mesh_inflight.insert(coord, request);
    assert!(s.apply_result(
        &mut backend,
        JobResult::LitMeshed {
            work,
            mesh,
            elapsed_us: 0,
        }
    ));
    assert_eq!(backend.legacy_uploads, 0);
    assert_eq!(backend.lit_uploads, 1);
    assert!(!backend.last.is_empty());
    assert!(backend.last.iter().any(|vertex| vertex.light().sky() == 15));
    assert!(backend
        .last
        .iter()
        .any(|vertex| vertex.light().ao() == vx_mesh::ao::AO_OPEN));
}

#[test]
fn lit_mesh_is_rejected_when_a_diagonal_or_the_light_changes() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    loaded_grid(&mut s, &mut backend);
    insert_all_light(&mut s, 15);
    let coord = [0, 0, 0];
    let version = s.versions[&[0, 0]];
    let job_work = |s: &Streamer| match s.lit_job(coord, version, 0, 10).expect("trabajo") {
        Job::MeshLit { work, .. } => work,
        _ => panic!("se esperaba MeshLit"),
    };
    let work = job_work(&s);
    let mesh = mesh_from_work(&work);
    s.mesh_inflight.insert(coord, work.request);

    // Recarga de una sección diagonal (la que solo usa el AO).
    s.loaded.insert([1, 1, 1], Arc::new(Section::uniform(AIR)));
    assert!(!s.apply_result(
        &mut backend,
        JobResult::LitMeshed {
            work,
            mesh: mesh.clone(),
            elapsed_us: 0,
        }
    ));
    assert_eq!(backend.lit_uploads, 0);
    assert!(s.pending_mesh.contains(&coord));

    // Cambio de luz de una vecina: el stamp por sección lo detecta.
    let work = job_work(&s);
    s.mesh_inflight.insert(coord, work.request);
    s.light
        .section_mut([1, 0, 1])
        .unwrap()
        .set(0, 0, 0, LightCell::new(0, 0).unwrap())
        .unwrap();
    assert!(!s.apply_result(
        &mut backend,
        JobResult::LitMeshed {
            work,
            mesh,
            elapsed_us: 0,
        }
    ));
    assert_eq!(backend.lit_uploads, 0);
}

#[test]
fn failed_workers_requeue_light_and_mesh_slots() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    loaded_grid(&mut s, &mut backend);
    let coord = [0, 0, 0];
    let col = [0, 0];
    let request = 10;
    s.mesh_inflight.insert(coord, request);
    s.pending_mesh.remove(&coord);
    s.light_inflight.insert(col);
    s.light_pending.remove(&col);
    let _ = s.apply_result(
        &mut backend,
        JobResult::Failed {
            elapsed_us: 0,
            tag: FailTag::Mesh { coord, request },
        },
    );
    let _ = s.apply_result(
        &mut backend,
        JobResult::Failed {
            elapsed_us: 0,
            tag: FailTag::Light(col),
        },
    );
    assert!(!s.mesh_inflight.contains_key(&coord));
    assert!(s.pending_mesh.contains(&coord));
    assert!(!s.light_inflight.contains(&col));
    assert!(s.light_pending.contains(&col));
}

#[test]
fn legacy_mode_does_not_allocate_light_or_dispatch_lit_jobs() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    assert!(!s.is_lit());
    loaded_grid(&mut s, &mut backend);
    assert!(s.light_sections() == 0);
    assert!(s.light_pending_columns() == 0);
    assert!(s.lit_job([0, 0, 0], 1, 0, 1).is_none());
    // El camino legacy sigue subiendo 8 B (lo comprueba stream::tests con sus fixtures).
}

#[test]
fn real_workers_make_progress_with_sky_and_lit_meshes() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(2, WorldKind::Plain, 20261027, 1);
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        s.update(&mut backend, [16.0, 32.0, 16.0], 8, 32);
        if s.light_sections() > 0 && backend.lit_uploads >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(s.light_sections() > 0, "no se propagó ninguna columna");
    assert!(s.stats().light_columns > 0);
    assert!(
        backend.lit_uploads >= 2,
        "no se subió ninguna malla iluminada ({} subidas)",
        backend.lit_uploads
    );
    assert_eq!(backend.legacy_uploads, 0, "la ruta lit no debe usar 8 B");
}

#[test]
fn unload_and_reload_never_revalidate_old_light_work() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    loaded_grid(&mut s, &mut backend);
    insert_all_light(&mut s, 15);
    assert_eq!(s.light_sections(), 9 * s.column_height as usize);
    // Trabajo con las nueve columnas de la vida anterior.
    let stale = work_for(&s, [0, 0]);
    let stale_light = SkyColumnLight {
        sections: vec![sky_all(15); s.column_height as usize],
        stats: Default::default(),
        block_stats: None,
    };

    // Alejar el centro descarga las nueve columnas y con ellas su luz residente.
    s.update(&mut backend, [4096.0, 16.0, 4096.0], 0, 0);
    assert!(s.versions.is_empty(), "las columnas deben descargarse");
    assert_eq!(s.light_sections(), 0, "la luz de las columnas va con ellas");

    // Recargar exactamente las mismas coordenadas: vida nueva, versiones nuevas.
    let mut version = 10_000u64;
    for dz in -1..=1 {
        for dx in -1..=1 {
            let col = [dx, dz];
            s.versions.insert(col, version);
            let sections = (0..s.column_height).map(section_column).collect();
            assert!(s.apply_result(
                &mut backend,
                JobResult::ColumnGenerated {
                    col,
                    version,
                    sections,
                    elapsed_us: 0,
                }
            ));
            version += 1;
        }
    }
    s.update(&mut backend, [16.0, 16.0, 16.0], 0, 0);

    // Aunque la escena sea idéntica, la identidad de la columna cambió: el resultado de
    // la vida anterior no puede aplicarse (ABA).
    assert!(
        !s.apply_result(
            &mut backend,
            JobResult::SkyColumnPropagated {
                work: Box::new(stale),
                result: Box::new(Ok(stale_light)),
                elapsed_us: 0,
            }
        ),
        "un resultado de la vida anterior tras recargar no es válido"
    );
    assert_eq!(s.light_sections(), 0);
    assert!(s.light_pending_columns() > 0, "debe reencolarse la luz");
}

#[test]
fn replacing_and_erasing_an_edit_invalidates_diagonals_and_light_again() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    // F8-P5.3: este test fija el contrato del marcado de antes (26 vecinas y 3×3 columnas),
    // que sigue vivo detrás de `--legacy-edits`. El marcado con frontera y la luz
    // incremental, que son el comportamiento por defecto, los cubre `relight_tests`.
    s.set_incremental_edits(false);
    loaded_grid(&mut s, &mut backend);
    // Parte de una cola de luz limpia: así se mide lo que añade la edición, no lo que ya
    // estaba pendiente de la carga inicial.
    s.light_pending.clear();
    let shape = Shape::rectangular([2, 2, 2]).expect("forma");

    s.place_shape([16, 16, 16], &shape, STONE)
        .expect("colocación válida sobre aire");
    let first = s.mesh_revision([1, 0, 1]);
    assert!(first > 0, "la diagonal de AO debe invalidarse");
    assert_eq!(
        s.light_pending.len(),
        9,
        "la edición invalida la luz de 3x3 columnas"
    );

    // Borrar la edición vuelve a invalidar (no basta con que ya hubiera una revisión).
    s.erase_shape([16, 16, 16], &shape)
        .expect("borrado válido sobre la pieza");
    let second = s.mesh_revision([1, 0, 1]);
    assert!(
        second > first,
        "borrar debe subir otra vez la revisión de la diagonal"
    );
    assert_eq!(s.light_pending.len(), 9);

    // Un trabajo de luz despachado antes de «reponer» la misma pieza queda stale por el
    // snapshot de formas, aunque los bloques base no hayan cambiado.
    let stale = work_for(&s, [0, 0]);
    s.place_shape([16, 16, 16], &shape, STONE)
        .expect("reposición válida");
    assert!(
        !s.apply_result(
            &mut backend,
            JobResult::SkyColumnPropagated {
                work: Box::new(stale),
                result: Box::new(Ok(SkyColumnLight {
                    sections: vec![sky_all(15); s.column_height as usize],
                    stats: Default::default(),
                    block_stats: None,
                })),
                elapsed_us: 0,
            }
        ),
        "reponer la misma pieza cambia el snapshot de formas"
    );
    assert_eq!(s.light_sections(), 0);
}

/// Carga las nueve columnas de una escena con la misma fábrica de secciones.
fn load_columns(s: &mut Streamer, backend: &mut LitBackend, section: impl Fn(i32) -> Arc<Section>) {
    let mut version = 1u64;
    for dz in -1..=1 {
        for dx in -1..=1 {
            let col = [dx, dz];
            s.versions.insert(col, version);
            let sections = (0..s.column_height).map(&section).collect();
            assert!(s.apply_result(
                backend,
                JobResult::ColumnGenerated {
                    col,
                    version,
                    sections,
                    elapsed_us: 0,
                }
            ));
            version += 1;
        }
    }
    s.update(backend, [16.0, 16.0, 16.0], 0, 0);
}

fn insert_dark_light(s: &mut Streamer) {
    let coords: Vec<Coord3> = s.loaded.keys().copied().collect();
    for coord in coords {
        s.light.insert(coord, LightSection::dark()).expect("luz");
    }
}

#[test]
fn physical_world_ceiling_gets_sky_in_mesh_and_lit_vertex() {
    for (kind, expected_sections) in [(WorldKind::Plain, 3i32), (WorldKind::Scenic, 8i32)] {
        let mut backend = LitBackend::new();
        let mut s = Streamer::new_lit(1, kind, 42, 1);
        assert_eq!(s.column_height, expected_sections);
        let rock = Arc::new(Section::uniform(STONE));
        load_columns(&mut s, &mut backend, |_| rock.clone());
        insert_dark_light(&mut s);
        let coord = [0, expected_sections - 1, 0];
        let version = s.versions[&[0, 0]];
        let work = match s.lit_job(coord, version, 0, 1).expect("trabajo") {
            Job::MeshLit { work, .. } => work,
            _ => panic!("se esperaba MeshLit"),
        };
        let mesh = mesh_from_work(&work);
        // En la malla gruesa el plano está en coordenadas de bloque (0..32), no en
        // octavos: la cara superior del techo físico es el plano y=31 de la sección.
        let top: Vec<_> = mesh
            .coarse
            .iter()
            .filter(|quad| quad.dir == vx_mesh::DIR_POS_Y && quad.plane[1] == 31)
            .collect();
        assert!(
            !top.is_empty(),
            "{kind:?}: falta la cara superior del techo físico"
        );
        assert!(
            top.iter().all(|quad| quad.sky == [15; 4]),
            "{kind:?}: el techo físico del mundo debe recibir cielo abierto: {:?}",
            top.iter().map(|quad| quad.sky).collect::<Vec<_>>()
        );
        // F7-P5: cielo conocido 15 no significa bloque 15. La sección virtual del techo
        // deja el canal block a 0, y el muestreo lo respeta.
        assert!(
            top.iter().all(|quad| quad.block == [0; 4]),
            "{kind:?}: el techo físico no puede heredar luz de bloque: {:?}",
            top.iter().map(|quad| quad.block).collect::<Vec<_>>()
        );
        s.mesh_inflight.insert(coord, 1);
        assert!(s.apply_result(
            &mut backend,
            JobResult::LitMeshed {
                work,
                mesh,
                elapsed_us: 0,
            }
        ));
        assert!(
            backend.last.iter().any(|vertex| vertex.light().sky() == 15),
            "{kind:?}: el LitVertex del techo físico debe llevar cielo 15"
        );
        assert!(
            backend
                .last
                .iter()
                .all(|vertex| vertex.light().block() == 0),
            "{kind:?}: el techo físico debe llevar bloque 0"
        );
    }
}

#[test]
fn physical_ceiling_does_not_leak_under_a_roof_or_into_unknown_neighbours() {
    // Techo de una capa en la sección superior, aire debajo: la cara superior ve el
    // cielo virtual (15), la inferior sigue a oscuras (0).
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    let section = |sy: i32| {
        Arc::new(Section::from_fn(move |_x, y, _z| {
            if sy == 2 && y == 31 {
                STONE
            } else {
                AIR
            }
        }))
    };
    load_columns(&mut s, &mut backend, section);
    insert_dark_light(&mut s);
    let coord = [0, 2, 0];
    let version = s.versions[&[0, 0]];
    let work = match s.lit_job(coord, version, 0, 1).expect("trabajo") {
        Job::MeshLit { work, .. } => work,
        _ => panic!("se esperaba MeshLit"),
    };
    let mesh = mesh_from_work(&work);
    let top: Vec<_> = mesh
        .coarse
        .iter()
        .filter(|quad| quad.dir == vx_mesh::DIR_POS_Y && quad.plane[1] == 31)
        .collect();
    let bottom: Vec<_> = mesh
        .coarse
        .iter()
        .filter(|quad| quad.dir == vx_mesh::DIR_NEG_Y && quad.plane[1] == 31)
        .collect();
    assert!(!top.is_empty() && !bottom.is_empty());
    assert!(top.iter().all(|quad| quad.sky == [15; 4]));
    assert!(top.iter().all(|quad| quad.block == [0; 4]));
    assert!(
        bottom.iter().all(|quad| quad.block == [0; 4]),
        "el techo virtual no aporta bloque a la cara inferior"
    );
    assert!(
        bottom.iter().all(|quad| quad.sky == [0; 4]),
        "el cielo virtual no puede atravesar el techo: {:?}",
        bottom.iter().map(|quad| quad.sky).collect::<Vec<_>>()
    );

    // Solo la columna central cargada: el techo físico del centro es conocido, pero los
    // vecinos laterales siguen siendo desconocidos y no deben inventar cielo.
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    let rock = Arc::new(Section::uniform(STONE));
    let sections = (0..s.column_height).map(|_| rock.clone()).collect();
    s.versions.insert([0, 0], 1);
    assert!(s.apply_result(
        &mut backend,
        JobResult::ColumnGenerated {
            col: [0, 0],
            version: 1,
            sections,
            elapsed_us: 0,
        }
    ));
    insert_dark_light(&mut s);
    let work = match s.lit_job([0, 2, 0], 1, 0, 2).expect("trabajo") {
        Job::MeshLit { work, .. } => work,
        _ => panic!("se esperaba MeshLit"),
    };
    let mesh = mesh_from_work(&work);
    let top: Vec<_> = mesh
        .coarse
        .iter()
        .filter(|quad| quad.dir == vx_mesh::DIR_POS_Y && quad.plane[1] == 31)
        .collect();
    assert!(!top.is_empty());
    let skies: Vec<u8> = top.iter().flat_map(|quad| quad.sky).collect();
    assert!(
        skies.iter().all(|sky| *sky <= 15),
        "ningún muestreo puede pasar de 15: {skies:?}"
    );
    assert!(
        skies.contains(&15),
        "el techo físico de la columna cargada sí es cielo abierto: {skies:?}"
    );
    assert!(
        skies.iter().any(|sky| *sky < 15),
        "un vecino lateral desconocido no puede abrir cielo: {skies:?}"
    );
}

#[test]
fn old_mesh_result_or_failure_cannot_clear_the_new_request_slot() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    loaded_grid(&mut s, &mut backend);
    insert_all_light(&mut s, 15);
    let coord = [0, 0, 0];
    let version = s.versions[&[0, 0]];
    let old_work = match s.lit_job(coord, version, 0, 10).expect("trabajo viejo") {
        Job::MeshLit { work, .. } => work,
        _ => panic!("se esperaba MeshLit"),
    };
    let old_mesh = mesh_from_work(&old_work);

    // La sección se descargó y volvió a encolarse: el slot pertenece ahora a la petición
    // 11. Un resultado y un fallo de la 10 no deben limpiar ese slot ni reencolar.
    s.mesh_inflight.insert(coord, 11);
    s.pending_mesh.remove(&coord);
    assert!(!s.apply_result(
        &mut backend,
        JobResult::LitMeshed {
            work: old_work,
            mesh: old_mesh,
            elapsed_us: 0,
        }
    ));
    assert_eq!(s.mesh_inflight.get(&coord).copied(), Some(11));
    assert!(!s.pending_mesh.contains(&coord));
    let _ = s.apply_result(
        &mut backend,
        JobResult::Failed {
            elapsed_us: 0,
            tag: FailTag::Mesh { coord, request: 10 },
        },
    );
    assert_eq!(s.mesh_inflight.get(&coord).copied(), Some(11));
    assert_eq!(backend.lit_uploads, 0);

    // La petición nueva sí aplica y libera su slot.
    let new_work = match s.lit_job(coord, version, 0, 11).expect("trabajo nuevo") {
        Job::MeshLit { work, .. } => work,
        _ => panic!("se esperaba MeshLit"),
    };
    let new_mesh = mesh_from_work(&new_work);
    assert!(s.apply_result(
        &mut backend,
        JobResult::LitMeshed {
            work: new_work,
            mesh: new_mesh,
            elapsed_us: 0,
        }
    ));
    assert!(!s.mesh_inflight.contains_key(&coord));
    assert_eq!(backend.lit_uploads, 1);
}

#[test]
fn light_none_to_some_invalidates_only_related_meshes() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    loaded_grid(&mut s, &mut backend);
    insert_all_light(&mut s, 15);
    let coord = [0, 0, 0];
    let version = s.versions[&[0, 0]];
    // Descargar la columna (1,1): sus secciones desaparecen y su luz también. El trabajo
    // del centro se construye con ese vecino en None (desconocido).
    for sy in 0..s.column_height {
        let n = [1, sy, 1];
        s.loaded.remove(&n);
        let _ = s.light.remove(n);
        s.pending_mesh.remove(&n);
    }
    s.versions.remove(&[1, 1]);
    let old_work = match s.lit_job(coord, version, 0, 30).expect("trabajo con None") {
        Job::MeshLit { work, .. } => work,
        _ => panic!("se esperaba MeshLit"),
    };
    let mesh = mesh_from_work(&old_work);
    s.mesh_inflight.insert(coord, 30);

    // Recargar la columna e insertar su luz: el None -> Some debe invalidar el trabajo
    // que se construyó sin ella y marcar la malla para rehacer.
    let version_reload = 100u64;
    s.versions.insert([1, 1], version_reload);
    let sections = (0..s.column_height).map(section_column).collect();
    assert!(s.apply_result(
        &mut backend,
        JobResult::ColumnGenerated {
            col: [1, 1],
            version: version_reload,
            sections,
            elapsed_us: 0,
        }
    ));
    for sy in 0..s.column_height {
        s.light.insert([1, sy, 1], sky_all(15)).expect("luz vecina");
    }
    assert!(s.pending_mesh.contains(&coord));
    assert!(!s.apply_result(
        &mut backend,
        JobResult::LitMeshed {
            work: old_work,
            mesh,
            elapsed_us: 0,
        }
    ));
    assert_eq!(backend.lit_uploads, 0);

    // Una luz en una columna no relacionada (fuera de las 27 secciones) no invalida el
    // trabajo nuevo: la validación es por vecindad, no global.
    let work = match s.lit_job(coord, version, 0, 31).expect("trabajo") {
        Job::MeshLit { work, .. } => work,
        _ => panic!("se esperaba MeshLit"),
    };
    let mesh = mesh_from_work(&work);
    s.mesh_inflight.insert(coord, 31);
    s.light.insert([10, 0, 10], sky_all(0)).expect("luz lejana");
    assert!(s.apply_result(
        &mut backend,
        JobResult::LitMeshed {
            work,
            mesh,
            elapsed_us: 0,
        }
    ));
    assert_eq!(backend.lit_uploads, 1);
}

#[test]
#[ignore = "banco manual: mide arranque y edición de la ruta iluminada sin GPU"]
fn bench_startup_and_edit_lit() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(3, WorldKind::Plain, 20261027, 2);
    let start = Instant::now();
    let mut first_upload = None;
    let target_sections = 49 * 3;
    while start.elapsed() < Duration::from_secs(60) {
        s.update(&mut backend, [16.0, 32.0, 16.0], 16, 64);
        if first_upload.is_none() && backend.lit_uploads > 0 {
            first_upload = Some(start.elapsed());
        }
        if s.versions.len() >= 49
            && s.light_sections() >= target_sections
            && backend.lit_uploads >= 40
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let startup = start.elapsed();
    println!(
        "[bench-lit] arranque: {} ms | primeras mallas {} ms | columnas {} | secciones de luz {} | mallas subidas {} | cola {}",
        startup.as_millis(),
        first_upload.map(|d| d.as_millis()).unwrap_or(0),
        s.versions.len(),
        s.light_sections(),
        backend.lit_uploads,
        s.stats().pending
    );
    assert!(s.light_sections() >= target_sections, "luz incompleta");
    assert!(backend.lit_uploads >= 40, "mallas insuficientes");

    // Edición en la columna central: invalida la luz de 3x3 columnas y remeshea.
    let light_before = s.stats().light_columns;
    let uploads_before = backend.lit_uploads;
    let edit_start = Instant::now();
    s.place_shape(
        [8 * 16, 60 * 16, 8 * 16],
        &Shape::rectangular([2, 2, 2]).unwrap(),
        STONE,
    )
    .expect("colocación válida sobre aire");
    while edit_start.elapsed() < Duration::from_secs(30) {
        s.update(&mut backend, [16.0, 32.0, 16.0], 16, 64);
        if s.stats().light_columns >= light_before + 9 && backend.lit_uploads > uploads_before {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let edit = edit_start.elapsed();
    println!(
        "[bench-lit] edición: {} ms | columnas de luz {} -> {} | mallas subidas {} -> {}",
        edit.as_millis(),
        light_before,
        s.stats().light_columns,
        uploads_before,
        backend.lit_uploads
    );
    assert!(
        s.stats().light_columns > light_before,
        "la edición no invalidó luz"
    );
    assert!(
        backend.lit_uploads > uploads_before,
        "la edición no remesheó"
    );
}

/// Prueba visual real: una losa a medio bloque con cielo abierto se propaga con la ruta
/// real, se malla con el muestreador real, se convierte a LitVertex y se renderiza en la
/// GPU. Si el muestreador tomara el nibble 0 de la celda parcial, la cara superior saldría
/// negra. Requiere GPU (ignorada por defecto).
#[test]
#[ignore = "requiere GPU: losa iluminada con propagación real, sampler real y LitVertex"]
fn slab_top_face_is_lit_in_a_real_gpu_render() {
    use vx_core::sky::{propagate, SkyColumnSource};
    use vx_core::tex::TileMap;
    use vx_mesh::lit::mesh_lit;
    use vx_render::lit_vertex::{LitVertex, VertexLight};

    // Forma F6: losa en la mitad inferior de la celda (4,4,4), mundo de aire.
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [4 * 16, 4 * 16, 4 * 16],
            &Shape::rectangular([16, 8, 16]).expect("losa"),
            STONE,
            |_| Some(AIR),
        )
        .expect("colocación válida");
    let shape = edits.snapshot([0, 0, 0]).expect("forma central");

    // Propagación real de la columna central (9 columnas de aire con la losa en la
    // sección 0). La celda de la losa queda opaca y su nibble vale 0; el resto, 15.
    let high = 3i32;
    let mut source = SkyColumnSource::new(high as usize * vx_core::SEC).expect("altura");
    for dz in -1..=1i32 {
        for dx in -1..=1i32 {
            let sections: Vec<Arc<Section>> =
                (0..high).map(|_| Arc::new(Section::uniform(AIR))).collect();
            let shapes = if dx == 0 && dz == 0 {
                vec![Some(shape.clone()), None, None]
            } else {
                vec![None, None, None]
            };
            source
                .set_column([dx as i8, dz as i8], sections, shapes)
                .expect("columna");
        }
    }
    let light = propagate(&source).expect("propagación");
    assert_eq!(
        light.sections[0].get(4, 4, 4).expect("celda").sky(),
        0,
        "la celda parcial es opaca para la propagación"
    );
    assert_eq!(light.sections[0].get(4, 5, 4).expect("celda").sky(), 15);

    // Sampler real + LitVertex.
    let padded = Padded::isolated(&Section::uniform(AIR));
    let mut halo = AoHalo::new();
    halo.set_shape([0, 0, 0], shape).expect("forma");
    let center_light = light.sections[0].clone();
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &center_light).expect("luz");
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let map = TileMap::new();
    let buffers = mesh.build_buffers(&map).expect("buffers");
    let top: Vec<_> = mesh
        .fine
        .iter()
        .filter(|quad| quad.dir == vx_mesh::DIR_POS_Y && quad.plane[1] == 4 * 8 + 4)
        .collect();
    assert!(!top.is_empty(), "falta la cara superior fina de la losa");
    assert!(
        top.iter().all(|quad| quad.sky == [15; 4]),
        "el sampler real no encendió la cara superior de la losa"
    );
    let lit: Vec<LitVertex> = buffers
        .verts
        .iter()
        .map(|vertex| {
            LitVertex::new(
                MeshVertex::new(vertex.pos, vertex.normal, vertex.layer),
                VertexLight::new(vertex.sky, vertex.block, vertex.ao, 0).expect("luz"),
            )
        })
        .collect();
    assert!(lit.iter().any(|vertex| vertex.light().sky() == 15));

    // Cámara cenital: solo la cara superior ocupa la imagen. Sin fix, sería negra.
    let eye = Vec3::new(4.5, 10.0, 4.5);
    let look = Vec3::new(4.5, 4.3, 4.5);
    let view = look_at_rh(eye, look, Vec3::new(0.0, 0.0, 1.0));
    // glam 0.34 movió las proyecciones a `camera`: DirectX/WebGPU es Y arriba y Z [0,1].
    let proj = glam::camera::rh::proj::directx::orthographic(-1.8, 1.8, -1.8, 1.8, 0.1, 50.0);
    let camera = vx_render::Camera {
        view_proj: (proj * view).to_cols_array_2d(),
        eye: eye.to_array(),
    };
    let image = vx_render_wgpu::offscreen::render_lit(
        64,
        64,
        SectionKey([0, 0, 0]),
        &lit,
        &buffers.indices,
        camera,
        &vx_render_wgpu::texture_source::TextureSource::Classic,
    )
    .expect("render GPU de la losa");
    let background = image[..4].to_vec();
    let mut covered = 0usize;
    let mut luma_sum = 0.0f32;
    let mut luma_max = 0.0f32;
    for pixel in image.chunks_exact(4) {
        if pixel.to_vec() == background {
            continue;
        }
        covered += 1;
        let linear = [pixel[0], pixel[1], pixel[2]].map(|b| {
            let value = f32::from(b) / 255.0;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        });
        let luma = 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
        luma_sum += luma;
        luma_max = luma_max.max(luma);
    }
    assert!(covered > 200, "la losa no cubre píxeles: {covered}");
    let mean = luma_sum / covered as f32;
    // La losa usa la capa de piedra (oscura): a cielo 15 y AO abierto el valor lineal
    // esperado ronda 0.17, no 0.5. El fallo original daba 0 (nibble de la celda opaca):
    // estos umbrales separan con holgura «iluminada» de «negra» sin exigir un color claro.
    assert!(
        luma_max > 0.12 && mean > 0.08,
        "la losa se renderiza negra: mean={mean} max={luma_max}"
    );
    if let Some(directory) = std::env::var_os("VOXEL_P4_ARTIFACTS") {
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).ok();
        std::fs::write(directory.join("p4-losa-lit.bmp"), bmp(&image, 64, 64)).ok();
        println!(
            "[p4-losa] BMP {} | media lineal {mean:.4} | max {luma_max:.4}",
            directory.join("p4-losa-lit.bmp").display()
        );
    }
}

/// Losa a medio bloque bajo agua: la propagación real filtra el cielo (7 en el agua
/// inmediata) y el sampler real debe llevar ese 7 a la cara superior, no 15. Se renderiza
/// con el pipeline iluminado para que la evidencia sea una imagen, no solo números.
#[test]
#[ignore = "requiere GPU: losa filtrada con propagación real, sampler real y LitVertex"]
fn filtered_slab_top_face_is_lit_but_not_full_sky_in_a_real_gpu_render() {
    use vx_core::sky::{propagate, SkyColumnSource};
    use vx_core::WATER;

    let high = 3i32;
    // Solo la primera sección tiene agua; las superiores son aire abierto.
    let sections: Vec<Arc<Section>> = (0..high)
        .map(|sy| {
            Arc::new(Section::from_fn(move |_x, y, _z| {
                if sy == 0 && (5..=12).contains(&y) {
                    WATER
                } else {
                    AIR
                }
            }))
        })
        .collect();
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [4 * 16, 4 * 16, 4 * 16],
            &Shape::rectangular([16, 8, 16]).expect("losa"),
            STONE,
            |_| Some(AIR),
        )
        .expect("colocación válida");
    let shape = edits.snapshot([0, 0, 0]).expect("forma central");

    let mut source = SkyColumnSource::new(high as usize * vx_core::SEC).expect("altura");
    for dz in -1..=1i32 {
        for dx in -1..=1i32 {
            let shapes = if dx == 0 && dz == 0 {
                vec![Some(shape.clone()), None, None]
            } else {
                vec![None, None, None]
            };
            source
                .set_column([dx as i8, dz as i8], sections.clone(), shapes)
                .expect("columna");
        }
    }
    let light = propagate(&source).expect("propagación");
    let near = light.sections[0].get(4, 5, 4).expect("celda").sky();
    let far = light.sections[0].get(4, 12, 4).expect("celda").sky();
    assert_eq!(near, 7, "agua inmediata");
    assert_eq!(far, 14, "agua lejana");

    let padded = Padded::isolated(sections[0].as_ref());
    let mut halo = AoHalo::new();
    halo.set_shape([0, 0, 0], shape).expect("forma");
    let center_light = light.sections[0].clone();
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &center_light).expect("luz");
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let map = TileMap::new();
    let buffers = mesh.build_buffers(&map).expect("buffers");
    let top: Vec<_> = mesh
        .fine
        .iter()
        .filter(|quad| quad.dir == vx_mesh::DIR_POS_Y && quad.plane[1] == 4 * 8 + 4)
        .collect();
    assert!(!top.is_empty(), "falta la cara superior fina de la losa");
    for quad in &top {
        assert!(
            quad.sky.iter().all(|sky| *sky <= near),
            "la losa filtrada no puede saltarse el agua: {:?}",
            quad.sky
        );
        assert!(
            quad.sky.contains(&near),
            "la losa debe leer el agua inmediata, no quedar negra: {:?}",
            quad.sky
        );
    }
    let lit: Vec<LitVertex> = buffers
        .verts
        .iter()
        .map(|vertex| {
            LitVertex::new(
                MeshVertex::new(vertex.pos, vertex.normal, vertex.layer),
                VertexLight::new(vertex.sky, vertex.block, vertex.ao, 0).expect("luz"),
            )
        })
        .collect();
    let eye = Vec3::new(4.5, 10.0, 4.5);
    let look = Vec3::new(4.5, 4.3, 4.5);
    let view = look_at_rh(eye, look, Vec3::new(0.0, 0.0, 1.0));
    let proj = glam::camera::rh::proj::directx::orthographic(-1.8, 1.8, -1.8, 1.8, 0.1, 50.0);
    let camera = vx_render::Camera {
        view_proj: (proj * view).to_cols_array_2d(),
        eye: eye.to_array(),
    };
    let image = vx_render_wgpu::offscreen::render_lit(
        64,
        64,
        SectionKey([0, 0, 0]),
        &lit,
        &buffers.indices,
        camera,
        &vx_render_wgpu::texture_source::TextureSource::Classic,
    )
    .expect("render GPU de la losa filtrada");
    let background = image[..4].to_vec();
    let mut covered = 0usize;
    let mut luma_sum = 0.0f32;
    for pixel in image.chunks_exact(4) {
        if pixel.to_vec() == background {
            continue;
        }
        covered += 1;
        let linear = [pixel[0], pixel[1], pixel[2]].map(|b| {
            let value = f32::from(b) / 255.0;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        });
        luma_sum += 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
    }
    assert!(
        covered > 200,
        "la losa filtrada no cubre píxeles: {covered}"
    );
    let mean = luma_sum / covered as f32;
    assert!(
        mean > 0.02,
        "la losa filtrada se renderiza negra: media {mean}"
    );
    if let Some(directory) = std::env::var_os("VOXEL_P4_ARTIFACTS") {
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).ok();
        std::fs::write(directory.join("p4-losa-filtrada.bmp"), bmp(&image, 64, 64)).ok();
        println!(
            "[p4-losa-filtrada] BMP {} | media lineal {mean:.4} | agua cercana {near}",
            directory.join("p4-losa-filtrada.bmp").display()
        );
    }
}

#[test]
fn unload_and_reload_with_sources_never_revalidates_old_light() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit_with_emissions(1, WorldKind::Plain, 42, 1, lamp_table());
    loaded_grid(&mut s, &mut backend);
    drive(&mut s, &mut backend);
    s.place_shape(LAMP_ORIGIN, &full_block(), vx_core::GOLD_ORE)
        .expect("colocación válida");
    drive(&mut s, &mut backend);
    assert!(s.light_sections_with_block() >= 1, "la fuente no propagó");

    // Foto de la vida actual de las nueve columnas.
    let stale_work = work_for(&s, [0, 0]);
    let stale_light = propagate_work(&stale_work);

    // Descargar todo (el centro se aleja) y volver a cargar las mismas coordenadas: es
    // una vida nueva con identidades nuevas. La edición de la lámpara sobrevive (es la
    // capa de sesión), así que la recarga también tiene que volver a propagar la fuente.
    s.update(&mut backend, [4096.0, 16.0, 4096.0], 0, 0);
    assert!(s.versions.is_empty(), "las columnas deben descargarse");
    assert_eq!(
        s.light_sections_with_block(),
        0,
        "la luz se fue con las columnas"
    );
    loaded_grid(&mut s, &mut backend);

    // El resultado de la vida anterior no puede aplicarse, aunque los números de versión
    // coincidan (los Arc de sección son otros).
    assert!(!s.apply_result(
        &mut backend,
        JobResult::SkyColumnPropagated {
            work: Box::new(stale_work),
            result: Box::new(Ok(stale_light)),
            elapsed_us: 0,
        }
    ));
    drive(&mut s, &mut backend);
    assert!(
        s.light_sections_with_block() >= 1,
        "tras la recarga, la fuente debe volver a propagar"
    );
}

#[test]
fn una_antorcha_colocada_emite_luz_y_retirarla_la_apaga() {
    let mut backend = LitBackend::new();
    let table = EmissionTable::new([(vx_core::TORCH, 14)]).expect("tabla de la antorcha");
    let mut s = Streamer::new_lit_with_emissions(1, WorldKind::Plain, 42, 1, table);
    loaded_grid(&mut s, &mut backend);
    drive(&mut s, &mut backend);
    assert_eq!(
        s.light_sections_with_block(),
        0,
        "sin fuentes no hay bloque"
    );

    let shape = Shape::rectangular([4, 14, 4]).expect("antorcha fina");
    s.place_shape(LAMP_ORIGIN, &shape, vx_core::TORCH)
        .expect("colocación válida");
    drive(&mut s, &mut backend);
    assert!(
        s.light_sections_with_block() >= 1,
        "la antorcha colocada debe propagar luz de bloque"
    );

    s.erase_shape(LAMP_ORIGIN, &shape).expect("retirada válida");
    drive(&mut s, &mut backend);
    assert_eq!(
        s.light_sections_with_block(),
        0,
        "retirar la antorcha no puede dejar luz residual"
    );
}

#[test]
#[ignore = "banco manual: mide colocar y retirar una fuente estática con propagación real"]
fn bench_lamp_place_and_remove() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit_with_emissions(3, WorldKind::Plain, 20261027, 2, lamp_table());
    let target_sections = 49 * 3;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(60) {
        s.update(&mut backend, [16.0, 32.0, 16.0], 16, 64);
        if s.versions.len() >= 49
            && s.light_sections() >= target_sections
            && backend.lit_uploads >= 40
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    println!(
        "[bench-lamp] arranque: {} ms | columnas {} | luz {} | mallas {} | con bloque {} | pendientes {}",
        start.elapsed().as_millis(),
        s.versions.len(),
        s.light_sections(),
        backend.lit_uploads,
        s.light_sections_with_block(),
        s.stats().pending
    );
    assert!(s.light_sections() >= target_sections, "luz incompleta");
    assert!(backend.lit_uploads >= 40, "mallas insuficientes");
    assert_eq!(
        s.light_sections_with_block(),
        0,
        "sin fuentes no hay bloque"
    );

    // Colocación de una lámpara en aire (misma API que el clic del jugador).
    let origin = [8 * 16, 60 * 16, 8 * 16];
    let light_before = s.stats().light_columns;
    let uploads_before = backend.lit_uploads;
    let place_start = Instant::now();
    s.place_shape(origin, &full_block(), vx_core::GOLD_ORE)
        .expect("colocación válida sobre aire");
    while place_start.elapsed() < Duration::from_secs(30) {
        s.update(&mut backend, [16.0, 32.0, 16.0], 16, 64);
        if s.stats().light_columns >= light_before + 9
            && backend.lit_uploads > uploads_before
            && s.light_sections_with_block() >= 1
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    println!(
        "[bench-lamp] colocación: {} ms | columnas de luz {} -> {} | mallas {} -> {} | secciones con bloque {} | emisores acum {}",
        place_start.elapsed().as_millis(),
        light_before,
        s.stats().light_columns,
        uploads_before,
        backend.lit_uploads,
        s.light_sections_with_block(),
        s.stats().block_emitters
    );
    assert!(s.light_sections_with_block() >= 1, "la fuente no propagó");
    assert!(backend.lit_uploads > uploads_before, "no se remesheó");

    // Retirada: debe volver a 0 sin luz residual.
    let mark = backend.uploaded.len();
    let uploads_before = backend.lit_uploads;
    let remove_start = Instant::now();
    s.erase_shape(origin, &full_block())
        .expect("retirada válida");
    while remove_start.elapsed() < Duration::from_secs(30) {
        s.update(&mut backend, [16.0, 32.0, 16.0], 16, 64);
        if s.light_sections_with_block() == 0 && backend.lit_uploads > uploads_before {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    println!(
        "[bench-lamp] retirada: {} ms | columnas de luz {} | mallas {} | secciones con bloque {} | luz residual en mallas nuevas {}",
        remove_start.elapsed().as_millis(),
        s.stats().light_columns,
        backend.lit_uploads,
        s.light_sections_with_block(),
        backend.uploaded[mark..]
            .iter()
            .filter(|(_, block, _)| *block > 0)
            .count()
    );
    assert_eq!(
        s.light_sections_with_block(),
        0,
        "luz residual tras retirar"
    );
    assert!(
        backend.uploaded[mark..]
            .iter()
            .all(|(_, block, _)| *block == 0),
        "quedó luz de bloque en las mallas nuevas"
    );
}

/// Prueba GPU de F7-P5: una fuente **propagada de verdad** (no `block` puesto a mano en
/// los vértices) ilumina una cavidad a la que no llega el cielo y, al retirar el bloque
/// emisor, la imagen vuelve a quedar oscura. Usa el mesher y el pipeline de producción y
/// el render fuera de pantalla de P4. Requiere GPU (ignorada por defecto).
#[test]
#[ignore = "requiere GPU: fuente estática con propagación real en una cavidad oscura"]
fn a_real_lamp_lights_a_dark_room_and_removal_darkens_it_in_a_real_gpu_render() {
    use vx_core::block_light::{propagate as propagate_block, EmissionTable};
    use vx_core::GOLD_ORE;

    let table = EmissionTable::new([(GOLD_ORE, 15)]).expect("tabla");
    let section = Arc::new(Section::from_fn(|x, y, z| {
        let cavity = (14..=16).contains(&x) && (11..=13).contains(&y) && (14..=16).contains(&z);
        if cavity {
            AIR
        } else {
            STONE
        }
    }));
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [15 * 16, 11 * 16, 15 * 16],
            &Shape::rectangular([16; 3]).expect("bloque"),
            GOLD_ORE,
            |_| Some(AIR),
        )
        .expect("lámpara colocada");

    // La misma cámara y la misma malla para las dos imágenes; solo cambia el estado de la
    // fuente, y el canal block viene de la propagación real en los dos casos.
    let render = |edits: &BoxelEdits| -> (Vec<u8>, u8) {
        let shape = edits.snapshot([0, 0, 0]);
        let mut source = vx_core::sky::SkyColumnSource::new(32).expect("altura");
        for dz in -1..=1i8 {
            for dx in -1..=1i8 {
                let shapes = vec![(dx == 0 && dz == 0).then(|| shape.clone()).flatten()];
                source
                    .set_column([dx, dz], vec![section.clone()], shapes)
                    .expect("columna");
            }
        }
        let light = propagate_block(&source, &table).expect("propagación");
        assert_eq!(
            light.sections[0].get(15, 12, 15).expect("celda").block(),
            if shape.is_some() { 14 } else { 0 },
            "la celda sobre la lámpara debe recibir el nivel propagado"
        );
        let padded = Padded::isolated(section.as_ref());
        let mut ao_halo = AoHalo::new();
        if let Some(shape) = shape {
            ao_halo.set_shape([0, 0, 0], shape).expect("forma");
        }
        let mut lights = LightHalo::new();
        lights
            .set([0, 0, 0], &light.sections[0])
            .expect("luz central");
        let mesh = mesh_lit(&padded, [0, 0, 0], &ao_halo, &lights);
        let buffers = mesh.build_buffers(&TileMap::new()).expect("buffers");
        let max_block = buffers.verts.iter().map(|v| v.block).max().unwrap_or(0);
        let vertices: Vec<LitVertex> = buffers
            .verts
            .iter()
            .map(|vertex| {
                LitVertex::new(
                    MeshVertex::new(vertex.pos, vertex.normal, vertex.layer),
                    VertexLight::new(vertex.sky, vertex.block, vertex.ao, 0).expect("luz"),
                )
            })
            .collect();
        let eye = Vec3::new(15.5, 12.7, 16.55);
        let look = Vec3::new(15.5, 11.8, 14.9);
        let view = look_at_rh(eye, look, Vec3::Y);
        let proj = glam::camera::rh::proj::directx::perspective(
            70f32.to_radians(),
            96.0 / 96.0,
            0.05,
            100.0,
        );
        let camera = vx_render::Camera {
            view_proj: (proj * view).to_cols_array_2d(),
            eye: eye.to_array(),
        };
        let image = vx_render_wgpu::offscreen::render_lit(
            96,
            96,
            SectionKey([0, 0, 0]),
            &vertices,
            &buffers.indices,
            camera,
            &vx_render_wgpu::texture_source::TextureSource::Classic,
        )
        .expect("render GPU");
        (image, max_block)
    };

    let (lit_image, lit_block) = render(&edits);
    let (dark_image, dark_block) = render(&BoxelEdits::default());
    assert_eq!(
        lit_block, 14,
        "la luz del vértice debe venir de la propagación"
    );
    assert_eq!(dark_block, 0, "sin fuente el canal block debe ser 0");

    let mean = |image: &[u8]| -> f32 {
        let background = &image[..4];
        let mut covered = 0usize;
        let mut sum = 0.0f64;
        for pixel in image.chunks_exact(4) {
            if pixel == background {
                continue;
            }
            covered += 1;
            let linear = [pixel[0], pixel[1], pixel[2]].map(|byte| {
                let value = f32::from(byte) / 255.0;
                if value <= 0.040_45 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            });
            sum += f64::from(0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2]);
        }
        if covered > 0 {
            (sum / covered as f64) as f32
        } else {
            0.0
        }
    };
    let lit_mean = mean(&lit_image);
    let dark_mean = mean(&dark_image);
    assert!(
        lit_mean > 0.02,
        "la cavidad con lámpara se renderiza oscura: media {lit_mean}"
    );
    assert!(
        dark_mean < lit_mean * 0.25,
        "retirar la fuente debe oscurecer la cavidad: {lit_mean} vs {dark_mean}"
    );
    println!("[p5-gpu] media lineal con lámpara {lit_mean:.4} | sin lámpara {dark_mean:.4}");
    if let Some(directory) = std::env::var_os("VOXEL_P5_ARTIFACTS") {
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).ok();
        std::fs::write(
            directory.join("p5-gpu-lampara-off.bmp"),
            bmp(&dark_image, 96, 96),
        )
        .ok();
        std::fs::write(
            directory.join("p5-gpu-lampara-on.bmp"),
            bmp(&lit_image, 96, 96),
        )
        .ok();
        println!(
            "[p5-gpu] BMP {}/p5-gpu-lampara-on.bmp y p5-gpu-lampara-off.bmp",
            directory.display()
        );
    }
}

fn look_at_rh(eye: Vec3, center: Vec3, up: Vec3) -> Mat4 {
    let f = (center - eye).normalize();
    let s = f.cross(up).normalize();
    let u = s.cross(f);
    Mat4::from_cols_array(&[
        s.x,
        u.x,
        -f.x,
        0.0,
        s.y,
        u.y,
        -f.y,
        0.0,
        s.z,
        u.z,
        -f.z,
        0.0,
        -s.dot(eye),
        -u.dot(eye),
        f.dot(eye),
        1.0,
    ])
}

fn bmp(pixels: &[u8], width: u32, height: u32) -> Vec<u8> {
    let row_bytes = (width * 3) as usize;
    let padding = (4 - row_bytes % 4) % 4;
    let image_size = (row_bytes + padding) * height as usize;
    let mut out = Vec::with_capacity(54 + image_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((54 + image_size) as u32).to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(image_size as u32).to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&[0u8; 8]);
    for y in (0..height).rev() {
        for x in 0..width {
            let index = ((y * width + x) * 4) as usize;
            out.push(pixels[index + 2]);
            out.push(pixels[index + 1]);
            out.push(pixels[index]);
        }
        out.extend(std::iter::repeat_n(0u8, padding));
    }
    out
}

// ---------------------------------------------------------------------------------------
// F7-P5: emisores estáticos en el streamer (colocación, retirada y validación)
// ---------------------------------------------------------------------------------------

/// Tabla del MVP: el mineral de oro emite 15. Ningún otro material emite.
fn lamp_table() -> EmissionTable {
    EmissionTable::new([(vx_core::GOLD_ORE, 15)]).expect("tabla válida")
}

/// Celda de la lámpara de estas pruebas: aire a 8 bloques del suelo de la columna [0,0].
const LAMP_ORIGIN: [i64; 3] = [16 * 16, 8 * 16, 16 * 16];

fn full_block() -> Shape {
    Shape::rectangular([16; 3]).expect("bloque completo")
}

/// Resuelve la ruta iluminada en el hilo de la prueba con la **propagación real** y la
/// misma ruta `apply_result` que usa `update`, sin depender del planificador de workers.
///
/// Estas pruebas de emisores no bombean con workers: bajo la carga paralela de la suite
/// la espera podía superar el plazo y volverse frágil. El camino real de workers sigue
/// cubierto por P4 (`real_workers_make_progress_with_sky_and_lit_meshes`), por el smoke
/// del juego y por el banco `bench_lamp_place_and_remove`.
fn drive(s: &mut Streamer, backend: &mut LitBackend) -> (usize, usize) {
    // Mundo sintético de nueve columnas: el objetivo de generación se limita a las
    // columnas que existen para que una vecina ausente sea «desconocida y opaca» (la
    // política documentada) y no «pendiente de generar».
    s.target = s.versions.keys().copied().collect();
    let mut light_done = 0usize;
    let mut meshes_done = 0usize;
    for _ in 0..64 {
        let mut acted = false;
        let pending: Vec<Coord2> = s.light_pending.iter().copied().collect();
        for col in pending {
            if !s.light_column_loaded(col) {
                s.light_pending.remove(&col);
                continue;
            }
            let work = work_for(s, col);
            let result = propagate_work(&work);
            s.light_pending.remove(&col);
            if s.apply_result(
                backend,
                JobResult::SkyColumnPropagated {
                    work: Box::new(work),
                    result: Box::new(Ok(result)),
                    elapsed_us: 0,
                },
            ) {
                light_done += 1;
            }
            acted = true;
        }
        // F8-P5.3: la luz incremental de las ediciones, en síncrono como la de columna. Si no
        // cabe de forma exacta, el streamer cae al recálculo de columnas de arriba.
        if !s.relight_inflight && (!s.relight_sky.is_empty() || !s.relight_block.is_empty()) {
            match s.relight_input() {
                Some(input) => {
                    let result = vx_core::relight::relight(&input);
                    s.relight_inflight = true;
                    s.apply_result(
                        backend,
                        JobResult::Relit {
                            work: Box::new(vx_jobs::RelightWork { input }),
                            result: Box::new(result),
                            elapsed_us: 0,
                        },
                    );
                }
                None => s.relight_fallback(),
            }
            acted = true;
        }
        let coords: Vec<Coord3> = s.pending_mesh.iter().copied().collect();
        for coord in coords {
            let Some(version) = s.versions.get(&[coord[0], coord[2]]).copied() else {
                continue;
            };
            let Some(request) = s.next_mesh_request() else {
                break;
            };
            let Some(job) = s.lit_job(coord, version, 0, request) else {
                continue;
            };
            let Job::MeshLit { work, .. } = job else {
                continue;
            };
            s.pending_mesh.remove(&coord);
            s.mesh_inflight.insert(coord, request);
            let mesh = mesh_from_work(&work);
            if s.apply_result(
                backend,
                JobResult::LitMeshed {
                    work,
                    mesh,
                    elapsed_us: 0,
                },
            ) {
                meshes_done += 1;
            }
            acted = true;
        }
        if !acted {
            break;
        }
    }
    (light_done, meshes_done)
}

/// Propaga un trabajo de luz con la misma regla que el worker (tabla o solo cielo).
fn propagate_work(work: &SkyWork) -> vx_core::sky::SkyColumnLight {
    match &work.emissions {
        Some(table) => vx_core::block_light::propagate(&work.source, table).expect("propagación"),
        None => vx_core::sky::propagate(&work.source).expect("propagación"),
    }
}

#[test]
fn chisel_keeps_the_shadow_gradient_uploaded_in_every_preset() {
    use crate::graphics::GraphicsPreset::{High, Low, Medium, Ultra};
    use vx_core::boxels::POSITION_FLAG;

    for preset in [Low, Medium, High, Ultra] {
        let mut backend = LitBackend::new();
        let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
        s.center_col = [0, 0];
        s.set_far_no_ao_radius(preset.settings().far_no_ao_radius);
        load_columns(&mut s, &mut backend, |sy| {
            Arc::new(Section::from_fn(|_, y, z| {
                if sy == 0 && (y == 0 || (y == 1 && z == 15)) {
                    STONE
                } else {
                    AIR
                }
            }))
        });
        drive(&mut s, &mut backend);
        assert_eq!(s.desired_ao_mode([0; 3]), vx_mesh::lit::AoMode::Full);
        // Un golpe en la cara superior del suelo, junto al muro.
        s.erase_shape(
            [16 * 16 + 8, 14, 16 * 16 + 8],
            &Shape::rectangular([2; 3]).unwrap(),
        )
        .unwrap();
        assert_eq!(drive(&mut s, &mut backend), (0, 1));
        let mut interior = 0;
        for vertex in &backend.last {
            let mesh = vertex.mesh();
            let [x, y, z] = mesh.pos;
            if mesh.meta >> 13 != u16::from(vx_mesh::DIR_POS_Y)
                || x & POSITION_FLAG == 0
                || y != 8
                || !(128..=136).contains(&(x & !POSITION_FLAG))
                || !(129..136).contains(&z)
            {
                continue;
            }
            let eighths = z - 128;
            let sky = u16::from(vertex.light().sky()) * 8 + (vertex.pad() & 7);
            let ao = u16::from(vertex.light().ao()) * 8 + ((vertex.pad() >> 6) & 7);
            assert_eq!(sky, 8 * 8 + 7 * eighths, "{preset:?} {vertex:?}");
            assert_eq!(ao, 8 + 2 * eighths, "{preset:?} {vertex:?}");
            interior += 1;
        }
        assert!(interior > 0, "faltan los bordes del corte en {preset:?}");
    }
}

#[test]
fn editing_next_to_a_block_preserves_exposed_faces_and_lights_a_chiseled_hole() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    load_columns(&mut s, &mut backend, |sy| {
        Arc::new(Section::from_fn(|x, y, z| {
            if sy == 0 && (y == 0 || (x, y, z) == (16, 1, 16)) {
                STONE
            } else {
                AIR
            }
        }))
    });
    drive(&mut s, &mut backend);
    let mesh = |s: &Streamer| {
        let Some(Job::MeshLit { work, .. }) = s.lit_job([0; 3], s.versions[&[0; 2]], 0, 1) else {
            panic!("falta la malla iluminada");
        };
        mesh_from_work(&work)
    };
    // El suelo ocluye las dos esquinas inferiores. El vecino en -X no invade
    // la capa exterior de +X ni cambia la luz que recibe esa cara.
    let before = mesh(&s);
    let face = before
        .coarse
        .iter()
        .find(|q| q.dir == vx_mesh::DIR_POS_X && q.plane == [16, 1, 16])
        .unwrap();
    let neighbor = [15 * 16, 16, 16 * 16];
    for place in [true, false] {
        if place {
            s.place_shape(neighbor, &full_block(), STONE).unwrap();
        } else {
            s.erase_shape(neighbor, &full_block()).unwrap();
        }
        drive(&mut s, &mut backend);
        let after = mesh(&s);
        let side: Vec<_> = after
            .fine
            .iter()
            .filter(|q| q.dir == vx_mesh::DIR_POS_X && q.plane[0] == 17 * 8)
            .collect();
        assert_eq!(side.len(), 1, "la cara intacta cambió de subdivisión");
        assert_eq!(side[0].size, [8, 8]);
        assert_eq!(
            (side[0].sky, side[0].block, side[0].ao),
            (face.sky, face.block, face.ao)
        );
    }
    // Un hueco ciego de un microcubo de ancho. La celda sigue tapando el cielo
    // de la rejilla, así que basta con volver a mallar sin propagar columnas.
    s.erase_shape(
        [16 * 16 + 6, 16 + 6, 16 * 16],
        &Shape::rectangular([2, 2, 12]).unwrap(),
    )
    .unwrap();
    assert_eq!(s.relight_pending(), (0, 0));
    assert_eq!(drive(&mut s, &mut backend), (0, 1));
    let hole = mesh(&s);
    let walls: Vec<_> = hole
        .fine
        .iter()
        .filter(|q| {
            let axis = usize::from(q.dir / 2);
            !q.plane[axis].is_multiple_of(8)
        })
        .collect();
    assert_eq!(walls.iter().map(|q| q.area()).sum::<u32>(), 25);
    assert!(walls.iter().all(|q| q.sky == [15; 4]));
}

#[test]
fn chisel_continues_light_into_the_block_below() {
    // También se prueba con el corte en la frontera entre dos secciones.
    for y in [4, 32] {
        let mut backend = LitBackend::new();
        let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1).with_incremental_edits();
        load_columns(&mut s, &mut backend, |sy| {
            Arc::new(Section::from_fn(|_, local, _| {
                if sy * 32 + local as i32 <= y {
                    STONE
                } else {
                    AIR
                }
            }))
        });
        drive(&mut s, &mut backend);
        let micro = Shape::rectangular([2; 3]).unwrap();
        let mouth = [262, i64::from(y) * 16, 262];
        // Se atraviesa el bloque de arriba. Después se quita un único microcubo del de abajo.
        s.erase_shape(mouth, &Shape::rectangular([2, 16, 2]).unwrap())
            .unwrap();
        drive(&mut s, &mut backend);
        let mut cut = mouth;
        cut[1] -= 2;
        s.erase_shape(cut, &micro).unwrap();
        let verify = |s: &mut Streamer, backend: &mut LitBackend, expected, relight: bool| {
            let (relit, meshed) = drive(s, backend);
            if !relight {
                assert_eq!(relit, 0);
            }
            assert!(meshed > 0);
            let Some(Job::MeshLit { work, .. }) = s.lit_job([0; 3], s.versions[&[0; 2]], 0, 1)
            else {
                panic!("falta la malla iluminada");
            };
            let mesh = mesh_from_work(&work);
            let floor = mesh
                .fine
                .iter()
                .find(|q| q.dir == vx_mesh::DIR_POS_Y && q.plane == [131, y as u16 * 8 - 1, 131])
                .expect("falta el fondo del corte");
            assert_eq!(floor.size, [1, 1]);
            assert_eq!(floor.sky, [expected; 4], "y={y}, {floor:?}");
        };
        verify(&mut s, &mut backend, 15, false);
        s.place_shape(mouth, &micro, STONE).unwrap();
        verify(&mut s, &mut backend, 0, false);
        s.erase_shape(mouth, &micro).unwrap();
        verify(&mut s, &mut backend, 15, false);

        // Un tapón que ocupa la segunda capa de la sección vecina también
        // obliga a actualizar la malla inferior, aunque la celda filtre luz.
        if y == 32 {
            let cap = [mouth[0], mouth[1] + 16, mouth[2]];
            let revision = s.mesh_revision([0; 3]);
            s.place_shape(cap, &micro, STONE).unwrap();
            assert_ne!(s.mesh_revision([0; 3]), revision);
            verify(&mut s, &mut backend, 0, true);
            s.erase_shape(cap, &micro).unwrap();
            verify(&mut s, &mut backend, 15, true);
        }
    }
}

#[test]
fn placing_and_removing_a_lamp_changes_the_block_channel_and_the_vertices() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit_with_emissions(1, WorldKind::Plain, 42, 1, lamp_table());
    loaded_grid(&mut s, &mut backend);
    drive(&mut s, &mut backend);
    assert_eq!(s.light_sections(), 27, "faltan secciones de luz");
    assert!(backend.lit_uploads >= 27, "faltan mallas subidas");
    assert_eq!(s.light_sections_with_block(), 0);
    assert!(backend
        .last
        .iter()
        .all(|vertex| vertex.light().block() == 0));

    // Colocar la fuente es una edición F6 normal: desde F8-P5.3 su luz se actualiza de forma
    // incremental (o, si no cabe, con el recálculo de las 3×3 columnas).
    let mark = backend.uploaded.len();
    s.place_shape(LAMP_ORIGIN, &full_block(), vx_core::GOLD_ORE)
        .expect("colocación válida");
    drive(&mut s, &mut backend);
    assert!(
        s.light_sections_with_block() >= 1,
        "la lámpara no propagó luz de bloque"
    );
    assert!(
        s.stats().block_emitters > 0,
        "el contador de emisores no subió"
    );
    let lit_upload = backend.uploaded[mark..]
        .iter()
        .find(|(_, block, both)| *block > 0 && *both)
        .copied()
        .expect("alguna malla subida debe llevar cielo y bloque");
    assert!(
        lit_upload.1 >= 10,
        "nivel de bloque bajo en el vértice: {lit_upload:?}"
    );
    assert_eq!(LitVertex::SIZE, 12);

    // Retirar la fuente (misma API que el cincel) debe dejar el canal de bloque a 0.
    let mark = backend.uploaded.len();
    s.erase_shape(LAMP_ORIGIN, &full_block())
        .expect("retirada válida");
    drive(&mut s, &mut backend);
    assert_eq!(
        s.light_sections_with_block(),
        0,
        "quedó luz de bloque en el almacén tras retirar la fuente"
    );
    assert!(
        backend.uploaded[mark..]
            .iter()
            .all(|(_, block, _)| *block == 0),
        "quedó luz de bloque residual en las mallas nuevas"
    );
}

#[test]
fn a_light_result_computed_before_or_with_another_table_is_rejected() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit_with_emissions(1, WorldKind::Plain, 42, 1, lamp_table());
    loaded_grid(&mut s, &mut backend);
    drive(&mut s, &mut backend);
    assert_eq!(s.light_sections(), 27);

    // 1) Una foto del mismo almacén pero sin tabla de emisión no puede aceptarse:
    //    la validación compara la identidad de la tabla, no solo las columnas.
    let mut no_table = work_for(&s, [0, 0]);
    no_table.emissions = None;
    let result = propagate_work(&no_table);
    assert!(!s.apply_result(
        &mut backend,
        JobResult::SkyColumnPropagated {
            work: Box::new(no_table),
            result: Box::new(Ok(result)),
            elapsed_us: 0,
        }
    ));
    assert_eq!(s.light_sections_with_block(), 0);

    // 2) Un resultado calculado antes de colocar la lámpara es stale por la forma.
    let stale_work = work_for(&s, [0, 0]);
    let stale_light = propagate_work(&stale_work);
    assert!(stale_light
        .block_stats
        .is_some_and(|stats| stats.emitters == 0));
    s.place_shape(LAMP_ORIGIN, &full_block(), vx_core::GOLD_ORE)
        .expect("colocación válida");
    assert!(!s.apply_result(
        &mut backend,
        JobResult::SkyColumnPropagated {
            work: Box::new(stale_work),
            result: Box::new(Ok(stale_light)),
            elapsed_us: 0,
        }
    ));
    assert_eq!(
        s.light_sections_with_block(),
        0,
        "no puede aplicarse luz stale"
    );

    // 3) Reencolada, la propagación real sí enciende el canal de bloque.
    drive(&mut s, &mut backend);
    assert!(
        s.light_sections_with_block() >= 1,
        "el trabajo rechazado no se reencoló"
    );
}

#[test]
fn a_failed_light_worker_with_sources_frees_and_requeues_the_slot() {
    let mut backend = LitBackend::new();
    let mut s = Streamer::new_lit_with_emissions(2, WorldKind::Plain, 42, 1, lamp_table());
    loaded_grid(&mut s, &mut backend);
    s.place_shape(LAMP_ORIGIN, &full_block(), vx_core::GOLD_ORE)
        .expect("colocación válida");
    // Un slot en vuelo, sin lanzar un worker real: lo que se prueba es la liberación y
    // el reencolado al recibir el fallo con el tag de la columna. Se usa la columna
    // central, que está cargada y tiene versión vigente.
    let col = [0, 0];
    assert!(s.light_pending.contains(&col));
    s.light_pending.remove(&col);
    s.light_inflight.insert(col);
    assert!(!s.apply_result(
        &mut backend,
        JobResult::Failed {
            elapsed_us: 0,
            tag: FailTag::Light(col),
        }
    ));
    assert!(!s.light_inflight.contains(&col), "el slot debe liberarse");
    assert!(
        s.light_pending.contains(&col),
        "la columna debe reencolarse"
    );
    drive(&mut s, &mut backend);
    assert!(
        s.light_sections_with_block() >= 1,
        "tras el fallo, el trabajo reencolado no propagó la fuente"
    );
}
