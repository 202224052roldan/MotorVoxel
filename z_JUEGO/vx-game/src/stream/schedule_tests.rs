//! F13-P8b: planificacion acotada del streamer.
//!
//! Lo que se comprueba aqui, sin GPU:
//!
//! 1. El indice de prioridad de la cola de malla y de la de generacion es **exactamente** el
//!    de una ordenacion completa calculada aparte, tambien despues de mover el centro.
//! 2. Lo que no se puede despachar se aparta y vuelve al indice cuando cambia lo suyo (llega
//!    una vecina, llega su luz) sin recorrer la cola.
//! 3. Con el pool lleno no se prepara ningun candidato.
//! 4. El coste de planificar por frame no crece con el tamano de las colas.
//! 5. Las mallas asentadas son las que produce el mesher con el estado del mundo, y no
//!    dependen del ritmo de despacho.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use vx_core::mesh_input::{Neighbors, Padded};
use vx_core::{Section, AIR, STONE};
use vx_mesh::ao::AoHalo;
use vx_mesh::lit::{mesh_lit, LightHalo};
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{BackendInfo, Camera, FrameStats, RenderError};

use super::*;

// ---------------------------------------------------------------------------------------
// Infraestructura: backend con la huella de cada malla subida.
// ---------------------------------------------------------------------------------------

/// Backend que guarda la huella (bytes logicos) de la ultima malla subida por seccion.
struct Huellas {
    info: BackendInfo,
    mallas: BTreeMap<[i32; 3], u64>,
    subidas: u64,
}

impl Huellas {
    fn nuevo() -> Self {
        Self {
            info: BackendInfo {
                name: String::from("huellas"),
                backend: String::from("ninguno"),
                device_type: String::from("cpu"),
                max_texture_dim: 0,
                max_array_layers: 0,
            },
            mallas: BTreeMap::new(),
            subidas: 0,
        }
    }

    fn guardar<T: std::fmt::Debug>(&mut self, key: SectionKey, vertices: &[T], indices: &[u32]) {
        self.mallas.insert(key.0, huella_de(vertices, indices));
        self.subidas += 1;
    }
}

/// Huella de una malla: vertices (por su Debug, que lleva posicion, normal, capa y luz) e
/// indices. Dos mallas son iguales byte a byte si y solo si su huella coincide.
fn huella_de<T: std::fmt::Debug>(vertices: &[T], indices: &[u32]) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    format!("{vertices:?}").hash(&mut hasher);
    indices.hash(&mut hasher);
    hasher.finish()
}

impl RenderBackend for Huellas {
    fn info(&self) -> &BackendInfo {
        &self.info
    }
    fn size(&self) -> (u32, u32) {
        (1, 1)
    }
    fn resize(&mut self, _width: u32, _height: u32) {}
    fn upload_section(
        &mut self,
        key: SectionKey,
        vertices: &[MeshVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.guardar(key, vertices, indices);
        Ok(())
    }
    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.guardar(key, vertices, indices);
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

// ---------------------------------------------------------------------------------------
// Ayudas de escenario
// ---------------------------------------------------------------------------------------

/// Carga una columna entera por la misma ruta que usa update (apply_result).
fn cargar_columna(s: &mut Streamer, backend: &mut Huellas, col: Coord2, seccion: &Arc<Section>) {
    let version = s.versions.get(&col).copied().unwrap_or(1) + 1;
    s.versions.insert(col, version);
    let sections: Vec<Arc<Section>> = (s.sy_min..=s.sy_max).map(|_| Arc::clone(seccion)).collect();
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

/// Carga un cuadrado de columnas [-n..=n] por [-n..=n] con la misma seccion en vertical.
fn cargar_cuadrado(s: &mut Streamer, backend: &mut Huellas, n: i32, seccion: &Arc<Section>) {
    for dz in -n..=n {
        for dx in -n..=n {
            cargar_columna(s, backend, [dx, dz], seccion);
        }
    }
}

/// Posicion de la camara en el centro de la seccion sy de la columna [0, 0].
fn camara(sy: i32) -> [f32; 3] {
    [16.0, (sy * 32 + 16) as f32, 16.0]
}

/// Orden completo de la cola de malla: todas las secciones pendientes que se pueden
/// despachar, ordenadas como manda la prioridad. Es el oraculo del indice incremental.
fn orden_completo_malla(s: &Streamer) -> Vec<Coord3> {
    let mut todo: Vec<Coord3> = s
        .pending_mesh
        .iter()
        .copied()
        .filter(|coord| s.mesh_dispatchable(*coord))
        .collect();
    todo.sort_by_key(|coord| s.mesh_key(*coord));
    todo
}

/// Orden que recorre el despacho de malla (la primera, la mas cercana, primero).
fn orden_del_indice_malla(s: &Streamer) -> Vec<Coord3> {
    s.mesh_ready
        .iter()
        .map(|key| [key.1, key.2, key.3])
        .collect()
}

/// Orden completo de la cola de luz: columnas pendientes por cercania al centro.
fn orden_completo_luz(s: &Streamer) -> Vec<Coord2> {
    let mut todo: Vec<Coord2> = s.light_pending.iter().copied().collect();
    todo.sort_by_key(|col| {
        (
            Streamer::column_distance(*col, s.center_col),
            col[0],
            col[1],
        )
    });
    todo
}

/// Orden que recorre el despacho de luz.
fn orden_del_indice_luz(s: &Streamer) -> Vec<Coord2> {
    s.light_order.iter().map(|key| [key.1, key.2]).collect()
}

/// Orden completo de las columnas que faltan por pedir, por cercania al centro.
fn orden_completo_generacion(s: &Streamer) -> Vec<Coord2> {
    let mut todo: Vec<Coord2> = s
        .target
        .iter()
        .copied()
        .filter(|col| !s.versions.contains_key(col))
        .collect();
    todo.sort_by_key(|col| {
        (
            Streamer::column_distance(*col, s.center_col),
            col[0],
            col[1],
        )
    });
    todo
}

/// Lo que le queda por pedir al cursor de generacion.
fn orden_del_cursor_generacion(s: &Streamer) -> Vec<Coord2> {
    s.missing_cols[s.missing_at..]
        .iter()
        .copied()
        .filter(|col| s.target.contains(col) && !s.versions.contains_key(col))
        .collect()
}

/// Entrada de luz de una columna, construida **igual** que en `dispatch_light`.
fn trabajo_de_luz(s: &Streamer, col: Coord2) -> SkyWork {
    s.sky_work(col).expect("fuente completa")
}

/// Propaga una columna con la misma regla que el worker (sin emisores).
fn propagar(work: &SkyWork) -> vx_core::sky::SkyColumnLight {
    vx_core::sky::propagate(&work.source).expect("propagacion de columna")
}

/// Mete un resultado de luz por la misma ruta que usa `update`.
fn aceptar_luz(s: &mut Streamer, backend: &mut Huellas, col: Coord2) -> bool {
    let work = trabajo_de_luz(s, col);
    let result = propagar(&work);
    s.apply_result(
        backend,
        JobResult::SkyColumnPropagated {
            work: Box::new(work),
            result: Box::new(Ok(result)),
            elapsed_us: 0,
        },
    )
}

/// Contadores de la planificacion (sondeo de pruebas) y sus deltas por frame.
#[derive(Debug, Default, PartialEq, Eq)]
struct Coste {
    malla_evaluada: u64,
    luz_evaluada: u64,
    candidatos_examinados: u64,
    trabajos_preparados: u64,
    luz_preparada: u64,
}

impl Coste {
    fn leer(s: &Streamer) -> Self {
        Self {
            malla_evaluada: s.probe.mesh_ready_evals.get(),
            luz_evaluada: s.probe.light_loaded_evals.get(),
            candidatos_examinados: s.probe.mesh_examined.get(),
            trabajos_preparados: s.probe.lit_job_calls.get(),
            luz_preparada: s.probe.sky_source_calls.get(),
        }
    }

    fn menos(&self, antes: &Self) -> Self {
        Self {
            malla_evaluada: self.malla_evaluada - antes.malla_evaluada,
            luz_evaluada: self.luz_evaluada - antes.luz_evaluada,
            candidatos_examinados: self.candidatos_examinados - antes.candidatos_examinados,
            trabajos_preparados: self.trabajos_preparados - antes.trabajos_preparados,
            luz_preparada: self.luz_preparada - antes.luz_preparada,
        }
    }
}

/// Bombea hasta que no queda nada en vuelo ni cambia nada durante un rato.
fn asentar(s: &mut Streamer, backend: &mut Huellas, camara: [f32; 3]) {
    let limite = Instant::now() + Duration::from_secs(120);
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
            if quietos > 100 {
                return;
            }
        } else {
            quietos = 0;
        }
    }
    panic!("el streamer no se asento en 120 s");
}

/// Deja el cupo del pool lleno de resultados sin recoger: el worker libera su hueco de
/// ejecucion, pero el streamer no recoge nada, asi que no entra ningun trabajo nuevo. Es
/// determinista (no depende de lo rapido que termine el worker).
fn llenar_el_pool(s: &Streamer) {
    s.set_inflight_mult(1);
    let mut encolados = 0;
    while encolados < s.max_inflight() {
        assert!(s.jobs.submit(Job::GenerateColumn {
            col: [9, 9],
            version: encolados + 1,
            priority: 0,
        }));
        encolados += 1;
    }
    assert!(!s.jobs.can_accept(), "el cupo debe quedar lleno");
    assert!(!s.jobs.can_accept_bulk());
}

/// Malla que el mesher produce con el estado actual del mundo, en la misma forma que el
/// streamer sube (LitVertex de 12 B e indices). Es el oraculo de equivalencia.
fn malla_esperada(s: &Streamer, coord: Coord3) -> Option<(Vec<LitVertex>, Vec<u32>)> {
    let version = s.versions.get(&[coord[0], coord[2]]).copied()?;
    let Job::MeshLit { work, .. } = s.lit_job(coord, version, 0, 1)? else {
        return None;
    };
    let mesh = mesh_from_work(&work);
    let buffers = mesh.build_buffers(s.tilemap()).ok()?;
    let mut vertices = Vec::with_capacity(buffers.verts.len());
    for vertex in &buffers.verts {
        let light = VertexLight::new(vertex.sky, vertex.block, vertex.ao, 0).ok()?;
        vertices.push(LitVertex::new(
            MeshVertex::new(vertex.pos, vertex.normal, vertex.layer),
            light,
        ));
    }
    Some((vertices, buffers.indices))
}

/// Malla iluminada a partir de las 27 entradas del trabajo (las mismas que ve el worker).
fn mesh_from_work(work: &LitWork) -> vx_mesh::lit::LitMesh {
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
                            .expect("seccion diagonal");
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
    mesh_lit(&padded, work.coord, &ao_halo, &light_halo)
}

/// Seccion **no uniforme** (una cueva de un bloque): no es trivial, asi que necesita luz.
fn seccion_con_hueco() -> Arc<Section> {
    Arc::new(Section::from_fn(
        |x, y, _z| {
            if x == 0 && y == 0 {
                AIR
            } else {
                STONE
            }
        },
    ))
}

/// La cola de malla tiene mas secciones que las que puede mirar una promocion.
fn cola_grande(s: &Streamer) -> bool {
    s.pending_mesh.len() > 5 * (s.sy_max - s.sy_min + 1) as usize
}

/// Da por propagada la luz de las columnas del cuadrado [-n..=n] por [-n..=n]: banda que
/// cubre todo lo necesario y sin marcas de suciedad. Es el estado que deja apply_sky_result.
fn declarar_luz_lista(s: &mut Streamer, n: i32) {
    let (lo, hi) = s.light_need();
    for dz in -n..=n {
        for dx in -n..=n {
            let col = [dx, dz];
            s.light_band.insert(col, (lo, hi));
            s.light_dirty.remove(&col);
        }
    }
}

// ---------------------------------------------------------------------------------------
// 1. El indice es exactamente la ordenacion completa, tambien al mover el centro.
// ---------------------------------------------------------------------------------------

#[test]
fn el_indice_de_malla_y_de_generacion_es_la_ordenacion_completa_al_mover_el_centro() {
    let mut backend = Huellas::nuevo();
    let mut s = Streamer::new(1, WorldKind::Vertical, 20261027, 2);
    let piedra = Arc::new(Section::uniform(STONE));
    cargar_cuadrado(&mut s, &mut backend, 1, &piedra);
    s.update(&mut backend, camara(4), 0, 0);

    // El cuadrado de 3x3 deja listas las secciones de la columna central (tienen sus cuatro
    // vecinas) y esperando a las del borde: hay mezcla de las dos mitades de la cola.
    assert!(!s.mesh_ready.is_empty(), "debe haber secciones listas");
    assert!(!s.mesh_waiting.is_empty(), "y secciones esperando vecinas");
    assert_eq!(orden_del_indice_malla(&s), orden_completo_malla(&s));
    assert_eq!(
        orden_del_cursor_generacion(&s),
        orden_completo_generacion(&s)
    );
    let listas = orden_del_indice_malla(&s);
    let mut completo = listas.clone();
    completo.sort_by_key(|coord| s.mesh_key(*coord));
    assert_eq!(listas, completo, "de mas cerca a mas lejos");
    let mut sin_repetir = listas.clone();
    sin_repetir.dedup();
    assert_eq!(sin_repetir, listas, "sin duplicados en el indice");

    // Y la lista de lo que falta esta ordenada de cerca a lejos.
    let faltan = orden_del_cursor_generacion(&s);
    let mut ordenadas = faltan.clone();
    ordenadas.sort_by_key(|col| {
        (
            Streamer::column_distance(*col, s.center_col),
            col[0],
            col[1],
        )
    });
    assert_eq!(faltan, ordenadas);

    // Mover el centro una columna: la distancia cambia para todo y hay que reordenar. Despues
    // del movimiento el indice sigue siendo la ordenacion completa.
    s.update(&mut backend, [48.0, camara(4)[1], 16.0], 0, 0);
    assert_eq!(s.center_col, [1, 0]);
    assert_eq!(orden_del_indice_malla(&s), orden_completo_malla(&s));
    assert_eq!(
        orden_del_cursor_generacion(&s),
        orden_completo_generacion(&s)
    );
    // La primera de la cola es la mas cercana al centro nuevo.
    let primera = *orden_del_indice_malla(&s).first().expect("cola no vacia");
    let distancia = Streamer::column_distance([primera[0], primera[2]], s.center_col);
    let minimo = s
        .pending_mesh
        .iter()
        .filter(|coord| s.mesh_dispatchable(**coord))
        .map(|coord| Streamer::column_distance([coord[0], coord[2]], s.center_col))
        .min()
        .expect("hay candidatas");
    assert_eq!(distancia, minimo, "el despacho empieza por la mas cercana");
    assert_eq!(
        s.mesh_ready.len() + s.mesh_waiting.len(),
        s.pending_mesh.len(),
        "el indice cubre la cola entera"
    );
}

// ---------------------------------------------------------------------------------------
// 2. Lo que cambia entra en el indice sin recorrer la cola.
// ---------------------------------------------------------------------------------------

#[test]
fn una_vecina_que_llega_promociona_su_seccion_sin_recorrer_la_cola() {
    let mut backend = Huellas::nuevo();
    let mut s = Streamer::new(1, WorldKind::Vertical, 20261027, 2);
    let piedra = Arc::new(Section::uniform(STONE));
    // Un cuadrado de 5x5 al que le falta una columna: la cola es grande (las secciones de
    // las columnas del borde esperan a vecinas que no existen) y las cuatro columnas que
    // rodean el hueco esperan justo a la que falta.
    for dz in -2..=2 {
        for dx in -2..=2 {
            if (dx, dz) != (-1, 0) {
                cargar_columna(&mut s, &mut backend, [dx, dz], &piedra);
            }
        }
    }
    s.update(&mut backend, camara(4), 0, 0);
    let victima = [0, s.center_sy, 0];
    assert!(
        s.mesh_waiting.contains(&victima),
        "sin la columna de su izquierda no puede mallarse"
    );
    assert!(
        cola_grande(&s),
        "la cola debe ser grande para que la prueba valga"
    );

    // Llega la vecina que faltaba. La promocion se paga por las secciones de las columnas
    // afectadas (la que llega y sus cuatro vecinas), no por el tamano de la cola.
    let antes = Coste::leer(&s);
    let cola = s.pending_mesh.len();
    cargar_columna(&mut s, &mut backend, [-1, 0], &piedra);
    let coste = Coste::leer(&s).menos(&antes);
    assert!(
        s.mesh_ready.contains(&s.mesh_key(victima)),
        "la seccion debe entrar en el indice al llegar su vecina"
    );
    assert!(!s.mesh_waiting.contains(&victima));
    assert!(
        coste.malla_evaluada <= 5 * (s.sy_max - s.sy_min + 1) as u64,
        "la promocion mira las 5 columnas afectadas, no la cola: {} evaluaciones con {} pendientes",
        coste.malla_evaluada,
        cola
    );
    assert!(
        coste.malla_evaluada < cola as u64,
        "y menos que la cola entera: {} < {}",
        coste.malla_evaluada,
        cola
    );
    assert_eq!(
        s.mesh_ready.len() + s.mesh_waiting.len(),
        s.pending_mesh.len(),
        "el indice sigue cubriendo la cola"
    );
}

// ---------------------------------------------------------------------------------------
// 3. La luz que llega promociona su seccion y el orden de luz es el completo.
// ---------------------------------------------------------------------------------------

#[test]
fn la_luz_que_llega_promociona_su_seccion_sin_recorrer_la_cola() {
    let mut backend = Huellas::nuevo();
    let mut s = Streamer::new_lit(1, WorldKind::VerticalBiomes, 20261027, 2);
    let hueca = seccion_con_hueco();
    cargar_cuadrado(&mut s, &mut backend, 1, &hueca);
    s.update(&mut backend, camara(4), 0, 0);

    // Sin luz propagada, el indice de luz es la ordenacion completa y las secciones que no
    // son triviales esperan luz (no se despachan con ceros).
    assert_eq!(orden_del_indice_luz(&s), orden_completo_luz(&s));
    assert!(!s.light_pending.is_empty(), "hay columnas esperando luz");
    let victima = [0, s.center_sy, 0];
    assert!(
        s.mesh_waiting.contains(&victima),
        "una seccion no trivial sin luz espera"
    );
    assert!(!s.mesh_ready.contains(&s.mesh_key(victima)));

    // Llega la luz de las nueve columnas y se avisa de la seccion: entra en el indice.
    declarar_luz_lista(&mut s, 1);
    let antes = Coste::leer(&s);
    let cola = s.pending_mesh.len();
    s.mark_meshes_using_light(victima);
    let coste = Coste::leer(&s).menos(&antes);
    assert!(
        s.mesh_ready.contains(&s.mesh_key(victima)),
        "con su luz, la seccion entra en el indice"
    );
    assert!(!s.mesh_waiting.contains(&victima));
    assert!(
        coste.malla_evaluada <= 27,
        "el aviso mira las 27 secciones vecinas, no la cola: {} con {} pendientes",
        coste.malla_evaluada,
        cola
    );
    assert_eq!(
        orden_del_indice_luz(&s),
        orden_completo_luz(&s),
        "el indice de luz sigue siendo el completo"
    );
}

// ---------------------------------------------------------------------------------------
// 4. Con el pool lleno no se prepara nada.
// ---------------------------------------------------------------------------------------

#[test]
fn con_el_pool_lleno_no_se_preparan_candidatos() {
    let mut backend = Huellas::nuevo();
    let mut s = Streamer::new_lit(1, WorldKind::VerticalBiomes, 20261027, 2);
    let hueca = seccion_con_hueco();
    cargar_cuadrado(&mut s, &mut backend, 1, &hueca);
    declarar_luz_lista(&mut s, 1);
    s.rebuild_mesh_order();
    s.update(&mut backend, camara(4), 0, 0);
    // Con luz y vecinas, hay secciones listas para mallar y columnas para propagar.
    assert!(!s.mesh_ready.is_empty(), "hay mallas listas");
    assert!(!s.light_pending.is_empty(), "hay luz pendiente");

    llenar_el_pool(&s);
    let antes = Coste::leer(&s);
    let listas = s.mesh_ready.len();
    let cola_luz = s.light_pending.len();
    s.update(&mut backend, camara(4), 8, 0);
    let coste = Coste::leer(&s).menos(&antes);
    assert_eq!(
        coste.trabajos_preparados, 0,
        "no se prepara ningun trabajo de malla"
    );
    assert_eq!(
        coste.luz_preparada, 0,
        "ni ninguna entrada de luz (reunir 9 columnas es lo caro)"
    );
    assert_eq!(s.mesh_ready.len(), listas, "la cola de malla no se toca");
    assert_eq!(s.light_pending.len(), cola_luz, "la de luz tampoco");
    assert_eq!(
        s.jobs.inflight(),
        1,
        "no se encolo nada mas (solo el trabajo del cupo)"
    );
}

// ---------------------------------------------------------------------------------------
// 5. El coste de planificar no crece con la cola.
// ---------------------------------------------------------------------------------------

#[test]
fn la_planificacion_no_crece_con_el_tamano_de_la_cola() {
    // Dos mundos iguales, con colas de luz muy distintas (una vacia y otra con doscientas
    // columnas que no estan cargadas). Un frame sin cambios no puede evaluar nada que
    // dependa de la cola.
    let mut chico = Streamer::new_lit(1, WorldKind::VerticalBiomes, 20261027, 2);
    let mut backend_chico = Huellas::nuevo();
    let mut grande = Streamer::new_lit(1, WorldKind::VerticalBiomes, 20261027, 2);
    let mut backend_grande = Huellas::nuevo();
    let hueca = seccion_con_hueco();
    cargar_cuadrado(&mut chico, &mut backend_chico, 1, &hueca);
    cargar_cuadrado(&mut grande, &mut backend_grande, 1, &hueca);
    chico.update(&mut backend_chico, camara(4), 0, 0);
    grande.update(&mut backend_grande, camara(4), 0, 0);
    for shift in 0..200 {
        grande.light_pending.insert([500 + shift, 500]);
    }
    grande.rebuild_light_order();
    assert!(grande.light_pending.len() >= 200);

    // Frame sin cambios (mismo centro) y sin cupo: no se evalua nada, ni con cola grande.
    for s in [&mut chico, &mut grande] {
        llenar_el_pool(s);
    }
    let antes_chico = Coste::leer(&chico);
    let antes_grande = Coste::leer(&grande);
    chico.update(&mut backend_chico, camara(4), 8, 0);
    grande.update(&mut backend_grande, camara(4), 8, 0);
    let coste_chico = Coste::leer(&chico).menos(&antes_chico);
    let coste_grande = Coste::leer(&grande).menos(&antes_grande);
    assert_eq!(
        coste_grande, coste_chico,
        "el coste de un frame sin cambios no puede depender de la cola"
    );
    assert_eq!(coste_grande.malla_evaluada, 0, "no se evalua is_mesh_ready");
    assert_eq!(coste_grande.luz_evaluada, 0, "ni light_column_loaded");

    // Y con cupo, el frame examina un numero acotado de candidatos. Se comprueba con dos
    // colas de luz del mismo mundo: una sin nada pendiente y otra con 200 columnas que no
    // estan cargadas. El coste del frame es el mismo.
    let mut abierto = Streamer::new_lit(1, WorldKind::VerticalBiomes, 20261027, 2);
    let mut backend_abierto = Huellas::nuevo();
    let mut abierto_grande = Streamer::new_lit(1, WorldKind::VerticalBiomes, 20261027, 2);
    let mut backend_abierto_grande = Huellas::nuevo();
    cargar_cuadrado(&mut abierto, &mut backend_abierto, 1, &hueca);
    cargar_cuadrado(&mut abierto_grande, &mut backend_abierto_grande, 1, &hueca);
    abierto.set_inflight_mult(8);
    abierto_grande.set_inflight_mult(8);
    abierto.update(&mut backend_abierto, camara(4), 0, 0);
    abierto_grande.update(&mut backend_abierto_grande, camara(4), 0, 0);
    // Las dos colas son mas grandes que lo que un frame puede examinar (la pequena tiene 50
    // columnas de mas), asi que el trabajo del frame es el mismo en las dos.
    for shift in 0..50 {
        abierto.light_pending.insert([500 + shift, 500]);
    }
    abierto.rebuild_light_order();
    for shift in 0..200 {
        abierto_grande.light_pending.insert([500 + shift, 500]);
    }
    abierto_grande.rebuild_light_order();
    let pendientes = abierto_grande.light_pending.len();
    let antes = Coste::leer(&abierto);
    let antes_grande = Coste::leer(&abierto_grande);
    abierto.update(&mut backend_abierto, camara(4), 8, 0);
    abierto_grande.update(&mut backend_abierto_grande, camara(4), 8, 0);
    let coste = Coste::leer(&abierto).menos(&antes);
    let coste_grande = Coste::leer(&abierto_grande).menos(&antes_grande);
    assert!(
        coste.candidatos_examinados <= 8 + MESH_SCAN_SLACK as u64,
        "un frame examina como mucho max_dispatch + holgura, no la cola: {}",
        coste.candidatos_examinados
    );
    assert_eq!(
        coste_grande.candidatos_examinados, coste.candidatos_examinados,
        "las 200 columnas de mas no hacen que se examinen mas candidatos"
    );
    assert_eq!(
        coste_grande.luz_evaluada, coste.luz_evaluada,
        "ni que se consulte mas la luz: {} evaluaciones con {} pendientes",
        coste_grande.luz_evaluada, pendientes
    );
    assert!(
        coste_grande.luz_evaluada < pendientes as u64,
        "desde luego no la cola entera"
    );
}

// ---------------------------------------------------------------------------------------
// 5b. Un recalculo de luz identico tambien tiene que reclasificar lo que esperaba.
// ---------------------------------------------------------------------------------------

#[test]
fn un_recalculo_de_luz_identico_reclasifica_lo_que_esperaba() {
    let mut backend = Huellas::nuevo();
    let mut s = Streamer::new_lit(1, WorldKind::VerticalBiomes, 20261027, 2);
    let hueca = seccion_con_hueco();
    cargar_cuadrado(&mut s, &mut backend, 1, &hueca);
    s.set_inflight_mult(16);
    s.update(&mut backend, camara(4), 0, 0);
    // Objetivo = columnas cargadas: una vecina ausente es «desconocida», no pendiente de
    // generar (la misma preparacion que usan las pruebas de luz con `drive`).
    s.target = s.versions.keys().copied().collect();

    // Luz real de las nueve columnas, por la ruta de aceptacion de update.
    for dz in -1..=1 {
        for dx in -1..=1 {
            assert!(aceptar_luz(&mut s, &mut backend, [dx, dz]));
        }
    }
    s.rebuild_mesh_order(); // estado de partida conocido
    let victima = [0, s.center_sy, 0];
    assert!(
        s.mesh_ready.contains(&s.mesh_key(victima)),
        "con su luz y sus vecinas, la seccion esta lista"
    );

    // Una carga cercana ensucia el 3x3 (ruta real) y la seccion vuelve a entrar en la cola
    // mientras una columna de su 3x3 no cubre: se aparta a la espera.
    s.invalidate_light_columns_around([0, 0]);
    s.queue_mesh(victima);
    assert!(s.mesh_waiting.contains(&victima), "espera por la luz sucia");
    let luz_antes = s.stats.light_sections;

    // Se recalculan las nueve columnas y todas dan la MISMA luz: no se inserta ni una seccion,
    // asi que no hay aviso a los 27 vecinos. Antes de esta PR la cola se recorria entera cada
    // frame y daba igual; ahora la seccion tiene que volver al indice por su cuenta.
    for dz in -1..=1 {
        for dx in -1..=1 {
            assert!(aceptar_luz(&mut s, &mut backend, [dx, dz]));
        }
    }
    assert_eq!(
        s.stats.light_sections, luz_antes,
        "el recalculo es identico: no se inserto ninguna seccion"
    );
    assert!(s.light_dirty.is_empty(), "el 3x3 quedo limpio");
    assert!(
        s.mesh_ready.contains(&s.mesh_key(victima)),
        "sin reclasificar, la seccion se queda esperando para siempre"
    );
    assert!(!s.mesh_waiting.contains(&victima));
    assert!(
        s.mesh_inflight.is_empty(),
        "reclasificar no puede poner nada en vuelo por si solo"
    );

    // Y sin mover el centro llega a despacharse.
    s.update(&mut backend, camara(4), 8, 0);
    assert!(
        s.mesh_inflight.contains_key(&victima),
        "la seccion se despacha sin mover la camara"
    );
}

// ---------------------------------------------------------------------------------------
// 6. Equivalencia: lo subido es lo que produce el mesher con el estado del mundo.
// ---------------------------------------------------------------------------------------

#[test]
fn las_mallas_asentadas_son_las_del_mesher_en_la_ruta_iluminada() {
    let mut backend = Huellas::nuevo();
    let mut s = Streamer::new_lit(2, WorldKind::VerticalBiomes, 20261027, 1);
    asentar(&mut s, &mut backend, camara(12));

    assert!(!backend.mallas.is_empty(), "debe haber mallas subidas");
    // Ninguna seccion que espera es en realidad despachable: si una columna se recalcula y da
    // la misma luz, sus secciones tienen que volver al indice solas.
    for coord in &s.mesh_waiting {
        assert!(
            !s.mesh_dispatchable(*coord),
            "la seccion {coord:?} espera sin que le falte nada"
        );
    }
    for (coord, huella) in &backend.mallas {
        let Some((vertices, indices)) = malla_esperada(&s, *coord) else {
            panic!("asentado el mundo, la seccion {coord:?} debe poder mallarse");
        };
        assert_eq!(
            huella_de(&vertices, &indices),
            *huella,
            "la malla subida de {coord:?} no es la que produce el mesher"
        );
    }
    assert!(
        s.stats.sections_meshed > 0 || s.stats.sections_trivial > 0,
        "el asentamiento tiene que haber resuelto secciones"
    );
    let (lo, hi) = s.resident_range().expect("ventana");
    assert!(lo <= s.center_sy && s.center_sy <= hi);
}

// ---------------------------------------------------------------------------------------
// 7. El ritmo de despacho no cambia las mallas.
// ---------------------------------------------------------------------------------------

#[test]
fn el_ritmo_de_despacho_no_cambia_las_mallas_subidas() {
    let camara = [16.0, 40.0, 16.0];

    let mut rapido_backend = Huellas::nuevo();
    let mut rapido = Streamer::new(2, WorldKind::Plain, 20261027, 1);
    rapido.set_inflight_mult(3);
    let max = rapido.max_inflight();
    rapido.set_result_slack(max * 2);
    rapido.set_mesh_reserve((max / 3).max(1));
    rapido.set_stream_budget(Some(Duration::from_millis(2)));
    asentar(&mut rapido, &mut rapido_backend, camara);

    // El ritmo mas desfavorable posible: sin presupuesto de tiempo y recogiendo un resultado
    // por frame.
    let mut lento_backend = Huellas::nuevo();
    let mut lento = Streamer::new(2, WorldKind::Plain, 20261027, 1);
    let limite = Instant::now() + Duration::from_secs(120);
    let mut quietos = 0;
    while Instant::now() < limite {
        let antes = lento_backend.subidas;
        lento.update(&mut lento_backend, camara, 8, 1);
        std::thread::sleep(Duration::from_millis(2));
        if antes == lento_backend.subidas && lento.jobs.inflight() == 0 {
            quietos += 1;
            if quietos > 100 {
                break;
            }
        } else {
            quietos = 0;
        }
    }

    assert!(!rapido_backend.mallas.is_empty(), "debe haber mallas");
    for s in [&rapido, &lento] {
        for coord in &s.mesh_waiting {
            assert!(
                !s.mesh_dispatchable(*coord),
                "la seccion {coord:?} espera sin que le falte nada"
            );
        }
    }
    assert_eq!(
        rapido_backend.mallas.keys().collect::<Vec<_>>(),
        lento_backend.mallas.keys().collect::<Vec<_>>(),
        "las mismas secciones residentes"
    );
    for (key, huella) in &rapido_backend.mallas {
        assert_eq!(
            lento_backend.mallas.get(key),
            Some(huella),
            "malla distinta en {key:?}"
        );
    }
}
