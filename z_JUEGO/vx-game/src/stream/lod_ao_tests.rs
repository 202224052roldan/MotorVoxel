//! PR 1 (LOD): pruebas del anillo exterior sin partición de AO en el streamer.
//!
//! Comprueban, sin GPU:
//! 1. Sin `--far-no-ao-radius`, el orden de despacho y las mallas subidas son idénticos a `mesh_lit`.
//! 2. Con radio `N`, las secciones cercanas (`d <= N`) se piden en `Full` y las lejanas
//!    (`d > N + 1`) en `Flat`, con menos triángulos y `ao = 3` en todos los vértices.
//! 3. Al mover la columna central, solo se remallan las secciones residentes que cruzan el borde,
//!    y reciben el modo correcto.
//! 4. La histéresis de 1 columna impide remallar en bucle al oscilar una columna ida y vuelta.
//! 5. Un resultado en vuelo con modo obsoleto se descarta, no queda subido y reencola la sección.
//! 6. Descargar una columna o resolverla como trivial limpia `uploaded_ao` (mapa acotado).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use vx_core::mesh_input::{Neighbors, Padded};
use vx_core::{Section, AIR, STONE};
use vx_mesh::ao::{AoHalo, AO_OPEN};
use vx_mesh::lit::{mesh_lit, mesh_lit_with_ao, LightHalo};
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{BackendInfo, Camera, FrameStats, RenderError};

use super::*;

/// Backend de prueba que conserva los vértices e índices iluminados subidos por sección.
struct RegistroLit {
    info: BackendInfo,
    mallas: BTreeMap<Coord3, (Vec<LitVertex>, Vec<u32>)>,
    subidas: u64,
}

impl RegistroLit {
    fn nuevo() -> Self {
        Self {
            info: BackendInfo {
                name: String::from("registro-lit"),
                backend: String::from("ninguno"),
                device_type: String::from("cpu"),
                max_texture_dim: 0,
                max_array_layers: 0,
            },
            mallas: BTreeMap::new(),
            subidas: 0,
        }
    }
}

impl RenderBackend for RegistroLit {
    fn info(&self) -> &BackendInfo {
        &self.info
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
    ) -> Result<(), RenderError> {
        Ok(())
    }
    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.mallas
            .insert(key.0, (vertices.to_vec(), indices.to_vec()));
        self.subidas += 1;
        Ok(())
    }
    fn remove_section(&mut self, key: SectionKey) {
        self.mallas.remove(&key.0);
    }
    fn resident_sections(&self) -> usize {
        self.mallas.len()
    }
    fn set_camera(&mut self, _camera: Camera) {}
    fn render(&mut self, _t: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}

/// Posición de cámara en el centro de la columna `col`, sección `sy = 0`.
fn camara_col(col: Coord2) -> [f32; 3] {
    [(col[0] * 32 + 16) as f32, 16.0, (col[1] * 32 + 16) as f32]
}

/// Sección con suelo y muros en `y = 1` para producir AO variado (0..=3) bajo cielo abierto.
fn seccion_con_ao() -> Arc<Section> {
    Arc::new(Section::from_fn(|x, y, z| {
        if y == 0 || (y == 1 && ((x == 8 && z % 4 < 2) || (x == 16 && z.is_multiple_of(3)))) {
            STONE
        } else {
            AIR
        }
    }))
}

/// Carga una columna con `suelo` en `sy = 0` y aire en el resto de secciones.
fn cargar_columna_suelo(
    s: &mut Streamer,
    backend: &mut RegistroLit,
    col: Coord2,
    suelo: &Arc<Section>,
    aire: &Arc<Section>,
) {
    let version = s.versions.get(&col).copied().unwrap_or(1) + 1;
    s.versions.insert(col, version);
    let sections: Vec<Arc<Section>> = (s.sy_min..=s.sy_max)
        .map(|sy| {
            if sy == 0 {
                Arc::clone(suelo)
            } else {
                Arc::clone(aire)
            }
        })
        .collect();
    assert!(s.apply_result(
        backend,
        JobResult::ColumnGenerated {
            col,
            version,
            sections,
            elapsed_us: 0,
        }
    ));
}

/// Propaga e inserta la luz de cielo real de `col` sin depender de hilos.
fn aceptar_luz(s: &mut Streamer, backend: &mut RegistroLit, col: Coord2) {
    let work = s.sky_work(col).expect("fuente de luz completa");
    let result = vx_core::sky::propagate(&work.source).expect("propagación válida");
    assert!(s.apply_result(
        backend,
        JobResult::SkyColumnPropagated {
            work: Box::new(work),
            result: Box::new(Ok(result)),
            elapsed_us: 0,
        }
    ));
}

/// Carga una rejilla de columnas `xs × zs`, fija el centro y propaga su luz real.
fn preparar_rejilla(
    s: &mut Streamer,
    backend: &mut RegistroLit,
    xs: std::ops::RangeInclusive<i32>,
    zs: std::ops::RangeInclusive<i32>,
    centro: Coord2,
) {
    let suelo = seccion_con_ao();
    let aire = Arc::new(Section::uniform(AIR));
    for z in zs.clone() {
        for x in xs.clone() {
            cargar_columna_suelo(s, backend, [x, z], &suelo, &aire);
        }
    }
    s.update(backend, camara_col(centro), 0, 0);
    s.target = s.versions.keys().copied().collect();
    for z in zs {
        for x in xs.clone() {
            aceptar_luz(s, backend, [x, z]);
        }
    }
    s.rebuild_mesh_order();
}

/// Construye la malla iluminada de un `LitWork` exactamente como lo hace el worker.
fn mesh_from_work(work: &LitWork, mode: AoMode) -> vx_mesh::lit::LitMesh {
    let center = work.sections[1][1][1].as_ref().expect("centro").clone();
    let mates = [
        work.sections[0][1][1].clone(),
        work.sections[2][1][1].clone(),
        work.sections[1][0][1].clone(),
        work.sections[1][2][1].clone(),
        work.sections[1][1][0].clone(),
        work.sections[1][1][2].clone(),
    ];
    let neighbors = Neighbors {
        neg_x: mates[0].as_deref(),
        pos_x: mates[1].as_deref(),
        neg_y: mates[2].as_deref(),
        pos_y: mates[3].as_deref(),
        neg_z: mates[4].as_deref(),
        pos_z: mates[5].as_deref(),
    };
    let padded = Padded::new(&center, &neighbors);
    let mut ao_halo = AoHalo::new();
    let mut light_halo = LightHalo::new();
    for dz in -1..=1i32 {
        for dy in -1..=1i32 {
            for dx in -1..=1i32 {
                let index = [(dx + 1) as usize, (dy + 1) as usize, (dz + 1) as usize];
                let offset = [dx as i8, dy as i8, dz as i8];
                if offset.iter().filter(|value| **value != 0).count() >= 2 {
                    if let Some(section) = &work.sections[index[0]][index[1]][index[2]] {
                        ao_halo
                            .set_diagonal_section(offset, section.as_ref())
                            .expect("sección diagonal");
                    }
                }
                if let Some(shape) = &work.shapes[index[0]][index[1]][index[2]] {
                    ao_halo.set_shape(offset, shape.clone()).expect("forma");
                }
                if let Some(light) = &work.lights[index[0]][index[1]][index[2]] {
                    light_halo.set(offset, light.as_ref()).expect("luz");
                }
            }
        }
    }
    match mode {
        AoMode::Full => mesh_lit(&padded, work.coord, &ao_halo, &light_halo),
        AoMode::Flat => mesh_lit_with_ao(&padded, work.coord, &ao_halo, &light_halo, AoMode::Flat),
    }
}

/// Prepara `lit_job`, marca el slot en vuelo, malla con `work.ao` y sube por `apply_lit_mesh`.
fn mallar_y_subir(s: &mut Streamer, backend: &mut RegistroLit, coord: Coord3) -> AoMode {
    let version = s
        .versions
        .get(&[coord[0], coord[2]])
        .copied()
        .expect("columna cargada");
    let request = s.next_mesh_request().expect("identidad de petición");
    let Job::MeshLit { work, .. } = s
        .lit_job(coord, version, 0, request)
        .expect("trabajo lit preparado")
    else {
        panic!("se esperaba Job::MeshLit");
    };
    let ao = work.ao;
    s.mesh_inflight.insert(coord, request);
    let mesh = mesh_from_work(&work, ao);
    assert!(
        s.apply_lit_mesh(backend, work, mesh),
        "el resultado lit de {coord:?} ({ao:?}) debe aceptarse"
    );
    ao
}

/// Convierte un `LitMesh` en los mismos vértices/índices que sube el streamer.
fn buffers_lit(s: &Streamer, mesh: &vx_mesh::lit::LitMesh) -> (Vec<LitVertex>, Vec<u32>) {
    let buffers = mesh.build_buffers(s.tilemap()).expect("buffers lit");
    let mut vertices = Vec::with_capacity(buffers.verts.len());
    for vertex in &buffers.verts {
        let light = VertexLight::new(vertex.sky, vertex.block, vertex.ao, 0).expect("luz");
        vertices.push(LitVertex::new(
            MeshVertex::new(vertex.pos, vertex.normal, vertex.layer),
            light,
        ));
    }
    (vertices, buffers.indices)
}

/// Bombea el streamer real hasta asentarse.
fn asentar(s: &mut Streamer, backend: &mut RegistroLit, camara: [f32; 3]) {
    let limite = Instant::now() + Duration::from_secs(60);
    let mut quietos = 0;
    while Instant::now() < limite {
        let antes = (backend.subidas, s.stats.jobs_done);
        s.update(backend, camara, 8, 64);
        std::thread::sleep(Duration::from_millis(2));
        let ahora = (backend.subidas, s.stats.jobs_done);
        let sin_vuelo =
            s.mesh_inflight.is_empty() && s.light_inflight.is_empty() && s.jobs.inflight() == 0;
        if antes == ahora && sin_vuelo {
            quietos += 1;
            if quietos > 60 {
                return;
            }
        } else {
            quietos = 0;
        }
    }
    panic!("el streamer no se asentó en 60 s");
}

#[test]
fn sin_flag_mismo_orden_de_despacho_y_mismas_mallas() {
    let mut backend = RegistroLit::nuevo();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 20261027, 2);
    preparar_rejilla(&mut s, &mut backend, -3..=3, -3..=3, [0, 0]);

    // El índice de prioridad coincide exactamente con la ordenación completa.
    let mut esperado: Vec<Coord3> = s
        .pending_mesh
        .iter()
        .copied()
        .filter(|c| s.mesh_dispatchable(*c))
        .collect();
    esperado.sort_by_key(|c| s.mesh_key(*c));
    let indice: Vec<Coord3> = s.mesh_ready.iter().map(|k| [k.1, k.2, k.3]).collect();
    assert_eq!(indice, esperado, "sin flag el orden de despacho no cambia");

    // Cada trabajo preparado sin flag pide Full.
    for z in -2..=2 {
        for x in -2..=2 {
            let coord = [x, 0, z];
            let version = s.versions[&[x, z]];
            let Job::MeshLit { work, .. } = s.lit_job(coord, version, 0, 1).expect("lit_job")
            else {
                panic!("se esperaba MeshLit");
            };
            assert_eq!(work.ao, AoMode::Full);
        }
    }

    // Asentamiento real con workers: cada malla subida coincide byte a byte con `mesh_lit`.
    let mut backend_real = RegistroLit::nuevo();
    let mut real = Streamer::new_lit(2, WorldKind::Plain, 20261027, 1);
    asentar(&mut real, &mut backend_real, camara_col([0, 0]));
    assert!(!backend_real.mallas.is_empty());
    for (&coord, (verts, indices)) in &backend_real.mallas {
        if verts.is_empty() && indices.is_empty() {
            continue;
        }
        let version = real.versions[&[coord[0], coord[2]]];
        let Job::MeshLit { work, .. } = real.lit_job(coord, version, 0, 1).expect("oráculo")
        else {
            panic!("se esperaba MeshLit");
        };
        assert_eq!(work.ao, AoMode::Full);
        let esperado = buffers_lit(&real, &mesh_from_work(&work, AoMode::Full));
        assert_eq!(
            format!("{verts:?}"),
            format!("{:?}", esperado.0),
            "sin flag los vértices de {coord:?} deben ser idénticos a mesh_lit"
        );
        assert_eq!(
            indices, &esperado.1,
            "sin flag los índices de {coord:?} deben ser idénticos a mesh_lit"
        );
    }
    let stats = real.lod_ao_stats();
    assert_eq!(stats.radius, None);
    assert_eq!(stats.sections_flat, 0);
    assert_eq!(stats.mode_remeshes, 0);
}

#[test]
fn con_flag_las_cercanas_se_piden_en_full_y_las_lejanas_en_flat() {
    let mut backend = RegistroLit::nuevo();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 20261027, 5);
    s.set_far_no_ao_radius(Some(1));
    preparar_rejilla(&mut s, &mut backend, -4..=4, -4..=4, [0, 0]);

    let cerca_0 = [0, 0, 0];
    let cerca_1 = [1, 0, 0];
    let lejos_a = [3, 0, 0]; // d² = 9 > (1 + 1)² = 4
    let lejos_b = [-2, 0, 2]; // d² = 8 > 4

    assert_eq!(mallar_y_subir(&mut s, &mut backend, cerca_0), AoMode::Full);
    assert_eq!(mallar_y_subir(&mut s, &mut backend, cerca_1), AoMode::Full);
    assert_eq!(mallar_y_subir(&mut s, &mut backend, lejos_a), AoMode::Flat);
    assert_eq!(mallar_y_subir(&mut s, &mut backend, lejos_b), AoMode::Flat);

    let (verts_full, idx_full) = &backend.mallas[&cerca_0];
    let (verts_flat, idx_flat) = &backend.mallas[&lejos_a];
    assert!(
        idx_flat.len() < idx_full.len(),
        "Flat ({}) debe emitir menos triángulos que Full ({}) en el mismo terreno",
        idx_flat.len() / 3,
        idx_full.len() / 3
    );
    assert!(
        verts_flat.iter().all(|v| v.light().ao() == AO_OPEN),
        "todos los vértices en Flat llevan AO abierto ({AO_OPEN})"
    );
    assert!(
        verts_full.iter().any(|v| v.light().ao() < AO_OPEN),
        "el terreno de prueba debe producir AO variado en Full"
    );

    let stats = s.lod_ao_stats();
    assert_eq!(stats.radius, Some(1));
    assert_eq!(stats.sections_full, 2);
    assert_eq!(stats.sections_flat, 2);
    assert_eq!(stats.mode_remeshes, 0);
}

#[test]
fn al_mover_el_centro_se_remallan_solo_las_secciones_que_cruzan_el_borde() {
    let mut backend = RegistroLit::nuevo();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 20261027, 6);
    s.set_far_no_ao_radius(Some(1));
    preparar_rejilla(&mut s, &mut backend, -2..=5, -2..=2, [0, 0]);

    // Subimos las secciones interiores del eje X en sy = 0 (todas tienen sus 4 vecinas).
    for x in -1..=4 {
        mallar_y_subir(&mut s, &mut backend, [x, 0, 0]);
    }
    assert_eq!(s.uploaded_ao.get(&[0, 0, 0]), Some(&AoMode::Full));
    assert_eq!(s.uploaded_ao.get(&[1, 0, 0]), Some(&AoMode::Full));
    assert_eq!(s.uploaded_ao.get(&[2, 0, 0]), Some(&AoMode::Full)); // d²=4 (histéresis inicial)
    assert_eq!(s.uploaded_ao.get(&[3, 0, 0]), Some(&AoMode::Flat));
    assert_eq!(s.uploaded_ao.get(&[4, 0, 0]), Some(&AoMode::Flat));
    for x in -1..=4 {
        assert!(!s.pending_mesh.contains(&[x, 0, 0]));
    }

    // Movemos la cámara a la columna [3, 0]:
    // - [0, 0, 0] (d²=9 > 4) y [-1, 0, 0] (d²=16 > 4) pasan de Full a Flat.
    // - [3, 0, 0] (d²=0 <= 1) y [4, 0, 0] (d²=1 <= 1) pasan de Flat a Full.
    // - [1, 0, 0] (d²=4, banda de histéresis) y [2, 0, 0] (d²=1) ya estaban en Full: NO se remallan.
    s.update(&mut backend, camara_col([3, 0]), 0, 0);
    assert!(s.pending_mesh.contains(&[-1, 0, 0]));
    assert!(s.pending_mesh.contains(&[0, 0, 0]));
    assert!(s.pending_mesh.contains(&[3, 0, 0]));
    assert!(s.pending_mesh.contains(&[4, 0, 0]));
    assert!(
        !s.pending_mesh.contains(&[1, 0, 0]),
        "[1,0,0] entra en banda de histéresis ya estando en Full: no debe remallarse"
    );
    assert!(
        !s.pending_mesh.contains(&[2, 0, 0]),
        "[2,0,0] ya estaba en Full y sigue en Full: no debe remallarse"
    );
    assert_eq!(s.lod_ao_stats().mode_remeshes, 4);

    assert_eq!(
        mallar_y_subir(&mut s, &mut backend, [0, 0, 0]),
        AoMode::Flat
    );
    assert_eq!(
        mallar_y_subir(&mut s, &mut backend, [3, 0, 0]),
        AoMode::Full
    );
    assert_eq!(
        mallar_y_subir(&mut s, &mut backend, [4, 0, 0]),
        AoMode::Full
    );
    assert_eq!(s.uploaded_ao.get(&[0, 0, 0]), Some(&AoMode::Flat));
    assert_eq!(s.uploaded_ao.get(&[3, 0, 0]), Some(&AoMode::Full));
    assert_eq!(s.uploaded_ao.get(&[4, 0, 0]), Some(&AoMode::Full));
}

#[test]
fn histeresis_evita_remallar_en_bucle_al_oscilar_una_columna() {
    let mut backend = RegistroLit::nuevo();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 20261027, 6);
    // Radio N = 2 -> Full si d <= 2 (d² <= 4), Flat si d > 3 (d² > 9), histéresis en (4, 9].
    s.set_far_no_ao_radius(Some(2));
    preparar_rejilla(&mut s, &mut backend, -5..=6, -3..=3, [0, 0]);

    // Subimos todo el anillo interior de sy = 0.
    for z in -2..=2 {
        for x in -4..=5 {
            mallar_y_subir(&mut s, &mut backend, [x, 0, z]);
        }
    }
    let borde = [3, 0, 0];
    assert_eq!(s.uploaded_ao.get(&borde), Some(&AoMode::Full));

    // Paso 1: retroceder a [-1, 0] lleva `borde` a d² = 16 > 9 -> cruza a Flat.
    s.update(&mut backend, camara_col([-1, 0]), 0, 0);
    assert!(s.pending_mesh.contains(&borde));
    let mut pendientes: Vec<Coord3> = s
        .pending_mesh
        .iter()
        .copied()
        .filter(|c| c[1] == 0 && s.uploaded_ao.contains_key(c))
        .collect();
    pendientes.sort_unstable();
    for coord in pendientes {
        mallar_y_subir(&mut s, &mut backend, coord);
    }
    assert_eq!(s.uploaded_ao.get(&borde), Some(&AoMode::Flat));

    // Ahora oscilar ida y vuelta entre [0, 0] y [-1, 0] (1 columna) no debe remallar nada
    // tras asentarse en [0, 0]: primero asentamos el paso de vuelta a [0, 0].
    s.update(&mut backend, camara_col([0, 0]), 0, 0);
    assert!(
        !s.pending_mesh.contains(&borde),
        "en [0,0], borde está en d²=9 (histéresis) y conserva Flat"
    );
    let mut pendientes_vuelta: Vec<Coord3> = s
        .pending_mesh
        .iter()
        .copied()
        .filter(|c| c[1] == 0 && s.uploaded_ao.contains_key(c))
        .collect();
    pendientes_vuelta.sort_unstable();
    for coord in pendientes_vuelta {
        mallar_y_subir(&mut s, &mut backend, coord);
    }

    let remallados_antes = s.lod_ao_stats().mode_remeshes;
    for paso in 0..6u32 {
        let centro = if paso.is_multiple_of(2) {
            [-1, 0]
        } else {
            [0, 0]
        };
        s.update(&mut backend, camara_col(centro), 0, 0);
        assert!(
            !s.pending_mesh.contains(&borde),
            "oscilar una columna no puede reencolar `borde` (paso {paso})"
        );
    }
    assert_eq!(
        s.lod_ao_stats().mode_remeshes,
        remallados_antes,
        "oscilar 1 columna entre [0,0] y [-1,0] no debe disparar ningún remallado en todo el disco"
    );

    // Y al acercarse a [1, 0] (d² = 4 <= 4), `borde` sí vuelve a Full; luego oscilar
    // entre [1, 0] y [0, 0] tampoco dispara remallados sobre `borde`.
    s.update(&mut backend, camara_col([1, 0]), 0, 0);
    assert!(s.pending_mesh.contains(&borde));
    assert_eq!(mallar_y_subir(&mut s, &mut backend, borde), AoMode::Full);
    for paso in 0..6u32 {
        let centro = if paso.is_multiple_of(2) {
            [0, 0]
        } else {
            [1, 0]
        };
        s.update(&mut backend, camara_col(centro), 0, 0);
        assert!(
            !s.pending_mesh.contains(&borde),
            "oscilar en el borde interior no puede reencolar `borde` (paso {paso})"
        );
    }
}

#[test]
fn resultado_de_modo_viejo_se_descarta_y_no_se_queda_subido() {
    let mut backend = RegistroLit::nuevo();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 20261027, 6);
    s.set_far_no_ao_radius(Some(1));
    preparar_rejilla(&mut s, &mut backend, -2..=4, -2..=2, [0, 0]);

    let coord = [0, 0, 0];
    let version = s.versions[&[0, 0]];
    let req_vieja = s.next_mesh_request().expect("req vieja");
    let Job::MeshLit {
        work: work_viejo, ..
    } = s
        .lit_job(coord, version, 0, req_vieja)
        .expect("trabajo viejo")
    else {
        panic!("se esperaba MeshLit");
    };
    assert_eq!(work_viejo.ao, AoMode::Full);
    s.mesh_inflight.insert(coord, req_vieja);
    let malla_vieja = mesh_from_work(&work_viejo, AoMode::Full);

    // Mientras el worker trabajaba en Full, la cámara se aleja a [3, 0] (d² = 9 > 4 -> Flat).
    s.update(&mut backend, camara_col([3, 0]), 0, 0);
    let subidas_antes = backend.subidas;
    assert!(
        !s.apply_lit_mesh(&mut backend, work_viejo, malla_vieja),
        "un resultado en Full cuando ya corresponde Flat debe descartarse"
    );
    assert_eq!(backend.subidas, subidas_antes, "no debe subirse al backend");
    assert!(!backend.mallas.contains_key(&coord));
    assert!(!s.uploaded_ao.contains_key(&coord));
    assert!(
        s.pending_mesh.contains(&coord),
        "la sección debe reencolarse para mallarse en el modo vigente"
    );

    // El siguiente trabajo sí se pide y sube en Flat.
    assert_eq!(mallar_y_subir(&mut s, &mut backend, coord), AoMode::Flat);
    assert_eq!(s.uploaded_ao.get(&coord), Some(&AoMode::Flat));
    let (verts, _) = &backend.mallas[&coord];
    assert!(verts.iter().all(|v| v.light().ao() == AO_OPEN));
}

#[test]
fn descargar_o_volver_trivial_limpia_uploaded_ao() {
    let mut backend = RegistroLit::nuevo();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 20261027, 2);
    s.set_far_no_ao_radius(Some(1));
    preparar_rejilla(&mut s, &mut backend, -2..=2, -2..=2, [0, 0]);

    let coord = [0, 0, 0];
    assert_eq!(mallar_y_subir(&mut s, &mut backend, coord), AoMode::Full);
    assert_eq!(s.lod_ao_stats().sections_full, 1);
    assert!(s.uploaded_ao.contains_key(&coord));

    // Al resolverse como trivial sale de `uploaded_ao`.
    s.resolve_trivial(&mut backend, coord, trivial::TrivialKind::SinCaras);
    assert!(!s.uploaded_ao.contains_key(&coord));
    assert_eq!(s.lod_ao_stats().sections_full, 0);

    // Volvemos a subir y luego descargamos toda la zona moviendo la cámara muy lejos.
    s.trivial.remove(&coord);
    assert_eq!(mallar_y_subir(&mut s, &mut backend, coord), AoMode::Full);
    assert_eq!(s.lod_ao_stats().sections_full, 1);

    s.update(&mut backend, [100_000.0, 16.0, 100_000.0], 0, 0);
    assert!(
        s.uploaded_ao.is_empty(),
        "al descargar las columnas, uploaded_ao debe quedar vacío"
    );
    let stats = s.lod_ao_stats();
    assert_eq!(stats.sections_full, 0);
    assert_eq!(stats.sections_flat, 0);
}
