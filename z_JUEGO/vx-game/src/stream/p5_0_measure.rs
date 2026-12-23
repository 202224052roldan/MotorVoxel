//! F8-P5.0: medición de la **amplificación** de una edición de bloque y de su latencia.
//!
//! No comprueba nada: mide. Por eso es `#[ignore]` y no corre en `cargo test`. Se ejecuta a mano:
//!
//! ```text
//! cargo test --release -p vx-game p5_0 -- --ignored --nocapture
//! ```
//!
//! Qué mide, por fila de la aceptación de P5:
//!
//! * **A2** — cuántas secciones marca para re-mallar **una** edición, cuántas columnas de luz
//!   invalida y cuántas secciones acaban re-malladas por la luz inducida. Se hace con el camino
//!   real de edición (`place_shape` → `mark_shape_changes`), no con una réplica.
//! * **A3** — latencia edición → malla subida, en frames, con el presupuesto real del juego
//!   (2 ms de streaming, 12 despachos y 48 resultados por frame).
//! * **A4** — dobles despachos de la misma sección en un frame, y cuántas veces se re-malla una
//!   sección cuando llegan varias ediciones seguidas.
//! * **A6** — coste de recalcular una columna de luz, medido con la misma función que usa el
//!   worker (`vx_core::sky::propagate`), en mundo normal y en el vertical.
//!
//! El mundo se congela igual que en `trivial_tests`: un primer latido con presupuesto cero fija
//! el objetivo y después se inyecta la generación por la misma ruta que `update`, con secciones
//! de verdad (`generate_column`). Así lo único que hay en vuelo es malla y luz.

use std::collections::BTreeSet;
use std::time::Instant;

use vx_core::boxels::Shape;
use vx_core::gen::{generate_column, WorldKind};
use vx_core::light::LightSnapshot;
use vx_core::sky;
use vx_core::{Section, SEC};
use vx_render::{BackendInfo, Camera, FrameStats, RenderError};

use super::*;

pub(super) const SEED: u32 = 20261027;
/// Radio de columnas cargadas en el escenario normal: 5x5 = 25 columnas.
const RADIO: i32 = 2;
/// Presupuesto de streaming del juego (`--stream-budget-ms` por defecto, 2 ms).
pub(super) const PRESUPUESTO_MS: u64 = 2;
/// Trabajos y resultados por frame del juego (`--dispatch 12`, `--results 48`).
const DISPATCH: usize = 12;
const RESULTS: usize = 48;
/// Tope de tiempo de pared para asentar: si se pasa, el escenario está mal montado.
///
/// Antes el tope eran 600 frames, pero un frame dura ~1,8 ms en Windows (el `sleep(1 ms)` real
/// es más largo que 1 ms), es decir ~1,1 s. En el portátil de referencia (2C/4T) el trabajo de
/// luz de un escenario tarda entre ~0,3 s y más de 1,1 s según el momento (el mismo trabajo de
/// luz cuesta ~8 ms o ~20-38 ms), y el test fallaba una de cada tres veces **sin** que el
/// streamer estuviera atascado: seguía avanzando.
const TOPE_ASENTAR_MS: u64 = 20_000;
/// Atasco de verdad: tantos frames seguidos sin que cambie nada y con trabajo aún pendiente.
/// Un trabajo de luz dura como mucho unas decenas de ms (~20 frames), así que esto es holgado.
const TOPE_SIN_PROGRESO: usize = 2_000;

// ---------------------------------------------------------------------------------------
// Backend de medición: no dibuja nada, apunta cuándo se sube cada sección.
// ---------------------------------------------------------------------------------------

pub(super) struct BackendMedida {
    info: BackendInfo,
    /// Frame lógico del escenario. Lo incrementa `paso`, nunca `update`.
    pub(super) frame: u64,
    /// `(frame, sección)` de cada subida, en orden.
    pub(super) subidas: Vec<(u64, Coord3)>,
    pub(super) residentes: BTreeSet<Coord3>,
}

impl BackendMedida {
    pub(super) fn nuevo() -> Self {
        Self {
            info: BackendInfo {
                name: String::from("medida"),
                backend: String::from("ninguno"),
                device_type: String::from("cpu"),
                max_texture_dim: 0,
                max_array_layers: 0,
            },
            frame: 0,
            subidas: Vec::new(),
            residentes: BTreeSet::new(),
        }
    }

    fn anotar(&mut self, key: SectionKey) {
        self.subidas.push((self.frame, key.0));
        self.residentes.insert(key.0);
    }
}

impl RenderBackend for BackendMedida {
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
        _vertices: &[MeshVertex],
        _indices: &[u32],
    ) -> Result<(), RenderError> {
        self.anotar(key);
        Ok(())
    }

    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        _vertices: &[LitVertex],
        _indices: &[u32],
    ) -> Result<(), RenderError> {
        self.anotar(key);
        Ok(())
    }

    fn remove_section(&mut self, key: SectionKey) {
        self.residentes.remove(&key.0);
    }

    fn resident_sections(&self) -> usize {
        self.residentes.len()
    }

    fn set_camera(&mut self, _camera: Camera) {}

    fn render(&mut self, _t: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}

// ---------------------------------------------------------------------------------------
// Escenario: mundo congelado y cargado por la ruta real
// ---------------------------------------------------------------------------------------

/// Cámara en el centro de la sección `sy` de la columna central.
pub(super) fn camara(sy: i32) -> [f32; 3] {
    [16.0, (sy * SEC as i32 + 16) as f32, 16.0]
}

/// Un frame de streaming con el presupuesto del juego.
pub(super) fn paso(s: &mut Streamer, backend: &mut BackendMedida, cam: [f32; 3]) {
    backend.frame += 1;
    s.update(backend, cam, DISPATCH, RESULTS);
}

/// Primer latido con presupuesto cero: fija el objetivo de generación sin despachar nada y le
/// da identidad a todas sus columnas. Después solo puede haber trabajo de malla y de luz.
pub(super) fn congelar_generacion(s: &mut Streamer, backend: &mut BackendMedida, cam: [f32; 3]) {
    s.update(backend, cam, 0, 0);
    let columnas: Vec<Coord2> = s.target.iter().copied().collect();
    for (indice, col) in columnas.into_iter().enumerate() {
        s.versions.insert(col, indice as u64 + 1);
    }
}

/// Inyecta la generación de una columna ya pedida (misma ruta que `update`), con secciones
/// **de verdad** del generador.
pub(super) fn cargar_columna(
    s: &mut Streamer,
    backend: &mut BackendMedida,
    col: Coord2,
    kind: WorldKind,
) {
    let version = s.versions[&col];
    let sections: Vec<Arc<Section>> = generate_column(kind, col[0], col[1], SEED)
        .into_iter()
        .map(Arc::new)
        .collect();
    assert_eq!(sections.len() as i32, s.column_height, "alto de columna");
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

/// Carga todas las columnas del objetivo.
pub(super) fn cargar_todas(s: &mut Streamer, backend: &mut BackendMedida, kind: WorldKind) {
    let columnas: Vec<Coord2> = s.target.iter().copied().collect();
    for col in columnas {
        cargar_columna(s, backend, col, kind);
    }
}

/// Corre frames hasta que no queda nada en vuelo y no progresa nada durante tres frames.
///
/// No se espera a que `pending_mesh` esté vacío: las secciones del borde del área cargada
/// esperan vecinas que no van a llegar, y eso es lo normal en el streaming.
pub(super) fn asentar(s: &mut Streamer, backend: &mut BackendMedida, cam: [f32; 3]) -> usize {
    let mut quietos = 0usize;
    let mut frames = 0usize;
    let mut sin_progreso = 0usize;
    let inicio = Instant::now();
    while inicio.elapsed() < std::time::Duration::from_millis(TOPE_ASENTAR_MS) {
        let antes = (
            s.stats.jobs_done,
            backend.subidas.len(),
            s.mesh_inflight.len(),
            s.light_inflight.len(),
        );
        paso(s, backend, cam);
        frames += 1;
        let sin_vuelo =
            s.mesh_inflight.is_empty() && s.light_inflight.is_empty() && s.jobs.inflight() == 0;
        let ahora = (
            s.stats.jobs_done,
            backend.subidas.len(),
            s.mesh_inflight.len(),
            s.light_inflight.len(),
        );
        if sin_vuelo && antes == ahora {
            quietos += 1;
            if quietos >= 3 {
                return frames;
            }
        } else {
            quietos = 0;
        }
        if antes == ahora {
            sin_progreso += 1;
            assert!(
                sin_progreso < TOPE_SIN_PROGRESO,
                "el streamer está atascado: {TOPE_SIN_PROGRESO} frames sin progreso; estado: {}",
                estado(s, backend)
            );
        } else {
            sin_progreso = 0;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!(
        "el streamer no se asentó en {TOPE_ASENTAR_MS} ms ({frames} frames); estado: {}",
        estado(s, backend)
    );
}

/// Qué le queda al streamer: sirve para distinguir «va lento» de «está atascado».
fn estado(s: &Streamer, backend: &BackendMedida) -> String {
    format!(
        "busy_us {} | jobs_done {} | subidas {} | cargadas {} | pending_mesh {} | mesh_waiting {}          | mesh_inflight {} | light_pending {} | light_dirty {} | light_inflight {} | relight          sky/block {}/{} (en vuelo {}) | pool en vuelo {}",
        s.stats.busy_us,
        s.stats.jobs_done,
        backend.subidas.len(),
        s.loaded.len(),
        s.pending_mesh.len(),
        s.mesh_waiting.len(),
        s.mesh_inflight.len(),
        s.light_pending.len(),
        s.light_dirty.len(),
        s.light_inflight.len(),
        s.relight_sky.len(),
        s.relight_block.len(),
        s.relight_inflight,
        s.jobs.inflight()
    )
}

/// Secciones que **esta** edición marcó para re-mallar: las que llevan su revisión.
pub(super) fn marcadas_por(s: &Streamer, revision: u64) -> BTreeSet<Coord3> {
    s.mesh_revisions
        .iter()
        .filter(|(_, &value)| value == revision)
        .map(|(&coord, _)| coord)
        .collect()
}

/// Origen en unidades de 1/16 de bloque de la celda `cell` dentro de la sección `sec`.
pub(super) fn origen(sec: Coord3, cell: [i32; 3]) -> [i64; 3] {
    std::array::from_fn(|axis| i64::from(sec[axis] * SEC as i32 + cell[axis]) * 16)
}

/// Una forma de 1/4 de bloque, que no cruza celdas ni secciones.
pub(super) fn forma() -> Shape {
    Shape::rectangular([4; 3]).expect("forma de 1/4 de bloque")
}

// ---------------------------------------------------------------------------------------
// A2/A3/A4 en mundo normal
// ---------------------------------------------------------------------------------------

/// Los cuatro casos de la fila A2: la celda editada está en el interior de la sección o toca
/// una cara, una arista o una esquina.
const CASOS: [(&str, [i32; 3]); 4] = [
    ("interior", [16, 16, 16]),
    ("cara", [0, 16, 16]),
    ("arista", [0, 0, 16]),
    ("esquina", [0, 0, 0]),
];

fn escenario_normal(legacy: bool) {
    let kind = WorldKind::Plain;
    let cam = camara(1);
    let sec: Coord3 = [0, 1, 0];
    let mut backend = BackendMedida::nuevo();
    let mut s = Streamer::new_lit(2, kind, SEED, RADIO);
    s.set_incremental_edits(!legacy);
    s.set_stream_budget(Some(std::time::Duration::from_millis(PRESUPUESTO_MS)));
    let huecos = s.max_inflight();
    s.set_result_slack(huecos * 2);
    s.set_mesh_reserve((huecos / 3).max(1));

    // Coste de luz de una columna: la misma función que ejecuta el worker.
    let columnas_luz: Vec<Coord2> = (-1..=1)
        .flat_map(|dz| (-1..=1).map(move |dx| [dx, dz]))
        .collect();

    congelar_generacion(&mut s, &mut backend, cam);
    cargar_todas(&mut s, &mut backend, kind);
    let frames_inicial = asentar(&mut s, &mut backend, cam);
    println!(
        "escenario normal: {:?} radio {RADIO} | {} columnas, {} secciones, {} en GPU | \
         asentado en {frames_inicial} frames | presupuesto {PRESUPUESTO_MS} ms, {DISPATCH} \
         despachos y {RESULTS} resultados por frame",
        kind,
        s.loaded_cols.len(),
        s.loaded.len(),
        backend.residentes.len()
    );

    // --- A6: coste medido de recalcular una columna de luz ---
    let mut ns_columna: Vec<f64> = Vec::new();
    for col in &columnas_luz {
        let Some(work) = s.sky_work(*col) else {
            continue;
        };
        let t = Instant::now();
        let resultado = sky::propagate(&work.source).expect("propagación de columna");
        ns_columna.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(&resultado);
    }
    let ms_columna = mediana(&mut ns_columna.clone());
    println!(
        "A6 coste de una columna de luz (propagate, 9 columnas del 3x3): p50 {ms_columna:.3} ms \
         | min {:.3} | max {:.3}",
        ns_columna.iter().copied().fold(f64::INFINITY, f64::min),
        ns_columna.iter().copied().fold(0.0f64, f64::max)
    );

    // --- A2: amplificación de una edición, por posición de la celda ---
    println!();
    println!("--- A2 amplificación de UNA edición de bloque (ruta iluminada) ---");
    println!(
        "{:<13} {:>9} {:>9} {:>9} {:>9} {:>10} {:>10} {:>10} {:>9} {:>7} {:>8}",
        "caso",
        "marcadas",
        "encoladas",
        "columnas",
        "luces-ejec",
        "secciones",
        "subidas",
        "repeticiones",
        "inducidas",
        "frames",
        "cpu-ms"
    );
    let mut filas_a2 = Vec::new();
    let borde = borde_cargado(&s);
    // Al final se añaden dos filas más: el borde del área cargada (que sí filtra) y un bloque
    // completo en el interior (que sí cambia la luz, a diferencia de una pieza de 1/4).
    let casos: Vec<(&str, Coord3, Shape)> = CASOS
        .iter()
        .map(|(nombre, _cell)| (*nombre, sec, forma()))
        .chain(std::iter::once(("borde-area", borde, forma())))
        .chain(std::iter::once((
            "bloque-entero",
            sec,
            Shape::rectangular([16; 3]).expect("bloque completo"),
        )))
        .collect();
    for (nombre, seccion, shape) in casos {
        let cell = if nombre == "bloque-entero" {
            celda_aire(&s, seccion, [8, 8, 8])
        } else if nombre == "borde-area" {
            celda_aire(&s, seccion, [16, 16, 16])
        } else {
            celda_aire(
                &s,
                seccion,
                CASOS.iter().find(|(n, _)| *n == nombre).expect("caso").1,
            )
        };
        let sec = seccion;
        let origen = origen(sec, cell);
        // Dejar la celda en aire sin contar esta edición.
        s.erase_shape(origen, &shape).expect("borrar");
        asentar(&mut s, &mut backend, cam);

        let pendientes_antes = s.pending_mesh.clone();
        let luz_antes = s.light_pending.clone();
        let subidas_antes = backend.subidas.len();
        let revision_antes = s.edit_serial;

        s.place_shape(origen, &shape, vx_core::ROCK)
            .expect("colocar");

        let revision = s.edit_serial;
        assert_eq!(revision, revision_antes + 1, "una revisión por edición");
        let marcadas = marcadas_por(&s, revision);
        let encoladas = s.pending_mesh.difference(&pendientes_antes).count();
        let columnas = s.light_pending.difference(&luz_antes).count();
        let luces_antes = s.probe.light_dispatched.get();
        let cpu_antes = s.jobs.busy_us();

        let frames = asentar(&mut s, &mut backend, cam);
        let cpu_ms = (s.jobs.busy_us() - cpu_antes) as f64 / 1000.0;
        let luces = s.probe.light_dispatched.get() - luces_antes;
        let subidas = &backend.subidas[subidas_antes..];
        let distintas: BTreeSet<Coord3> = subidas.iter().map(|(_, coord)| *coord).collect();
        let inducidas = distintas
            .iter()
            .filter(|coord| !marcadas.contains(*coord))
            .count();
        let repeticiones = subidas.len() - distintas.len();

        println!(
            "{nombre:<13} {:>9} {:>9} {:>9} {:>9} {:>10} {:>10} {:>10} {:>9} {:>7} {:>8.1}",
            marcadas.len(),
            encoladas,
            columnas,
            luces,
            distintas.len(),
            subidas.len(),
            repeticiones,
            inducidas,
            frames,
            cpu_ms
        );
        filas_a2.push((
            nombre,
            marcadas.len(),
            encoladas,
            columnas,
            subidas.len(),
            inducidas,
            frames,
        ));

        // Restaurar y asentar para que el caso siguiente mida lo mismo.
        s.erase_shape(origen, &shape).expect("restaurar");
        asentar(&mut s, &mut backend, cam);
    }

    // --- A3: latencia edición -> malla subida, con 30 ediciones ---
    println!();
    println!("--- A3 latencia edición -> malla subida (30 ediciones) ---");
    let mut latencias: Vec<f64> = Vec::new();
    let mut latencias_borde: Vec<f64> = Vec::new();
    let mut ms_pared: Vec<f64> = Vec::new();
    let mut sin_subir = 0usize;
    for i in 0..30i32 {
        // Alterna interior (16,16,16) y esquina (0,0,0), desplazando la columna para no
        // reutilizar siempre la misma sección.
        let interior = i % 2 == 0;
        let base = if interior { [16, 16, 16] } else { [0, 0, 0] };
        let desplazamiento = (i / 2) % 4;
        let cell = [
            base[0] + desplazamiento * 2,
            base[1],
            base[2] + desplazamiento * 2,
        ];
        let cell = celda_aire(&s, sec, cell);
        let origen = origen(sec, cell);
        s.erase_shape(origen, &forma()).expect("borrar");
        asentar(&mut s, &mut backend, cam);

        let revision_antes = s.edit_serial;
        let subidas_antes = backend.subidas.len();
        let frame_edicion = backend.frame;
        let reloj = Instant::now();
        s.place_shape(origen, &forma(), vx_core::ROCK)
            .expect("colocar");
        let marcadas = marcadas_por(&s, s.edit_serial);
        assert_eq!(s.edit_serial, revision_antes + 1);
        asentar(&mut s, &mut backend, cam);
        ms_pared.push(reloj.elapsed().as_secs_f64() * 1000.0);

        // Primer frame en que se sube cada sección marcada.
        let mut primera: std::collections::BTreeMap<Coord3, u64> =
            std::collections::BTreeMap::new();
        for &(frame, coord) in &backend.subidas[subidas_antes..] {
            if marcadas.contains(&coord) {
                primera.entry(coord).or_insert(frame);
            }
        }
        for coord in &marcadas {
            match primera.get(coord) {
                Some(&frame) => {
                    let latencia = (frame.saturating_sub(frame_edicion)) as f64;
                    latencias.push(latencia);
                    if !interior {
                        latencias_borde.push(latencia);
                    }
                }
                None => sin_subir += 1,
            }
        }

        s.erase_shape(origen, &forma()).expect("restaurar");
        asentar(&mut s, &mut backend, cam);
    }
    latencias.sort_by(f64::total_cmp);
    latencias_borde.sort_by(f64::total_cmp);
    ms_pared.sort_by(f64::total_cmp);
    println!(
        "ms de pared edición -> última subida: p50 {:.1} ms | p95 {:.1} | máx {:.1}",
        percentil(&ms_pared, 50.0),
        percentil(&ms_pared, 95.0),
        ms_pared.last().copied().unwrap_or(0.0)
    );
    println!(
        "n = {} secciones marcadas | p50 {:.0} frames | p95 {:.0} | máx {:.0} | sin subir {}",
        latencias.len(),
        percentil(&latencias, 50.0),
        percentil(&latencias, 95.0),
        latencias.last().copied().unwrap_or(0.0),
        sin_subir
    );
    if !latencias_borde.is_empty() {
        println!(
            "  ediciones en esquina (n = {}): p50 {:.0} | p95 {:.0} | máx {:.0}",
            latencias_borde.len(),
            percentil(&latencias_borde, 50.0),
            percentil(&latencias_borde, 95.0),
            latencias_borde.last().copied().unwrap_or(0.0)
        );
    }

    // --- A4: dobles despachos por frame ---
    println!();
    println!("--- A4 dobles despachos ---");
    let mut por_frame: std::collections::BTreeMap<u64, Vec<Coord3>> =
        std::collections::BTreeMap::new();
    for &(frame, coord) in s.probe.dispatch_log.borrow().iter() {
        por_frame.entry(frame).or_default().push(coord);
    }
    let mut dobles = 0usize;
    let mut frames_con_dobles = 0usize;
    for coords in por_frame.values() {
        let mut vistas = BTreeSet::new();
        let mut en_este_frame = 0usize;
        for coord in coords {
            if !vistas.insert(*coord) {
                en_este_frame += 1;
            }
        }
        if en_este_frame > 0 {
            frames_con_dobles += 1;
            dobles += en_este_frame;
        }
    }
    let total_despachos: usize = por_frame.values().map(Vec::len).sum();
    println!(
        "despachos totales {} en {} frames | secciones despachadas dos veces en el MISMO frame: \
         {dobles} (en {frames_con_dobles} frames)",
        total_despachos,
        por_frame.len()
    );

    // Varias ediciones seguidas en la misma sección, sin asentar entre ellas.
    let mut celdas = Vec::new();
    for k in 0..5i32 {
        celdas.push(celda_aire(&s, sec, [4 + k * 4, 20, 4]));
    }
    for cell in &celdas {
        s.erase_shape(origen(sec, *cell), &forma()).expect("borrar");
    }
    asentar(&mut s, &mut backend, cam);
    let subidas_antes = backend.subidas.len();
    for cell in &celdas {
        s.place_shape(origen(sec, *cell), &forma(), vx_core::ROCK)
            .expect("colocar");
    }
    asentar(&mut s, &mut backend, cam);
    let veces = backend.subidas[subidas_antes..]
        .iter()
        .filter(|(_, coord)| *coord == sec)
        .count();
    println!(
        "5 ediciones seguidas en la sección {sec:?} sin asentar entre ellas: se re-malló {veces} \
         vez/veces (1 = agrupado, 5 = una por edición)"
    );
    for cell in &celdas {
        s.erase_shape(origen(sec, *cell), &forma())
            .expect("restaurar");
    }
    asentar(&mut s, &mut backend, cam);

    // --- Resumen de la cadena completa: unidades medidas x coste medido ---
    let (_, marcadas, _, columnas, remalladas, inducidas, _) = filas_a2[0];
    println!();
    println!("--- A6 reparto del coste por edición (interior) ---");
    println!(
        "unidades: {marcadas} secciones marcadas, {columnas} columnas de luz, {remalladas} \
         subidas de malla ({inducidas} de secciones fuera del conjunto marcado)"
    );
    println!(
        "coste de luz: {columnas} × {ms_columna:.3} ms = {:.3} ms | el coste de malla va aparte, \
         medido con lit_bench (ver la entrega)",
        columnas as f64 * ms_columna
    );
}

/// Si la celda pedida no es aire, desplaza dentro de la sección hasta encontrar una que lo sea.
///
/// Las cuatro posiciones (interior, cara, arista, esquina) se respetan: solo se mueve la celda
/// a lo largo de los ejes que **no** definen el caso, para no cambiar qué caras toca.
pub(super) fn celda_aire(s: &Streamer, sec: Coord3, cell: [i32; 3]) -> [i32; 3] {
    let section = s.loaded.get(&sec).expect("sección cargada");
    let es_aire = |cell: [i32; 3]| {
        section.get(cell[0] as usize, cell[1] as usize, cell[2] as usize) == vx_core::AIR
    };
    if es_aire(cell) {
        return cell;
    }
    // Solo se mueve por los ejes que **no** están pegados al borde: moverse por un eje en 0 o
    // en 31 cambiaría qué caras de la sección toca la celda y, con ello, el caso que se mide.
    for delta in 1..=14i32 {
        for eje in 0..3 {
            if cell[eje] == 0 || cell[eje] == 31 {
                continue;
            }
            let mut candidato = cell;
            candidato[eje] = (cell[eje] + delta).min(30);
            if es_aire(candidato) {
                return candidato;
            }
            let mut candidato = cell;
            candidato[eje] = (cell[eje] - delta).max(1);
            if es_aire(candidato) {
                return candidato;
            }
        }
    }
    // Sin aire cerca: se devuelve la celda pedida y la edición será un no-op (se verá en 0 marcas).
    cell
}

/// Sección del borde del área cargada, para ver el filtro de `queue_mesh`.
fn borde_cargado(s: &Streamer) -> Coord3 {
    let radio = s
        .target
        .iter()
        .map(|col| col[0].abs().max(col[1].abs()))
        .max();
    let x = radio.unwrap_or(3);
    [x, 1, 0]
}

pub(super) fn mediana(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    if values.is_empty() {
        return 0.0;
    }
    values[values.len() / 2]
}

/// Percentil por interpolación lineal sobre una lista **ya ordenada**.
pub(super) fn percentil(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let posicion = (p / 100.0) * (values.len() - 1) as f64;
    let bajo = posicion.floor() as usize;
    let alto = posicion.ceil() as usize;
    if bajo == alto {
        values[bajo]
    } else {
        let mezcla = posicion - bajo as f64;
        values[bajo] * (1.0 - mezcla) + values[alto] * mezcla
    }
}

// ---------------------------------------------------------------------------------------
// A6 en mundo vertical
// ---------------------------------------------------------------------------------------

fn escenario_vertical(legacy: bool) {
    let kind = WorldKind::VerticalBiomes;
    let cam = camara(0);
    let mut backend = BackendMedida::nuevo();
    let mut s = Streamer::new_lit(2, kind, SEED, 1).with_vertical_window(5);
    s.set_incremental_edits(!legacy);
    s.set_stream_budget(Some(std::time::Duration::from_millis(PRESUPUESTO_MS)));

    congelar_generacion(&mut s, &mut backend, cam);
    cargar_todas(&mut s, &mut backend, kind);
    let frames = asentar(&mut s, &mut backend, cam);

    let columnas_luz: Vec<Coord2> = (-1..=1)
        .flat_map(|dz| (-1..=1).map(move |dx| [dx, dz]))
        .collect();
    let mut muestras: Vec<f64> = Vec::new();
    for col in &columnas_luz {
        let Some(work) = s.sky_work(*col) else {
            continue;
        };
        let t = Instant::now();
        let resultado = sky::propagate(&work.source).expect("propagación de columna");
        muestras.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(&resultado);
    }
    let ms_columna = mediana(&mut muestras.clone());
    println!();
    println!(
        "escenario vertical: {:?} radio 1, ventana 5 | objetivo {} columnas, {} con identidad, \
         {} cargadas ({} completas), {} secciones en GPU | asentado en {frames} frames",
        kind,
        s.target.len(),
        s.versions.len(),
        s.loaded.len() as i32 / s.column_height.max(1),
        s.loaded_cols.len(),
        backend.residentes.len()
    );
    println!(
        "A6 vertical: coste de una columna de luz (propagate, 9 columnas del 3x3): p50 \
         {ms_columna:.3} ms | min {:.3} | max {:.3}",
        muestras.iter().copied().fold(f64::INFINITY, f64::min),
        muestras.iter().copied().fold(0.0f64, f64::max)
    );

    // Una edición en una sección del centro con las vecinas cargadas: cuántas se marcan.
    let centro = s.center_sy;
    let sec: Coord3 = [0, centro, 0];
    let cell = celda_aire(&s, sec, [16, 16, 16]);
    let origen = origen(sec, cell);
    s.erase_shape(origen, &forma()).expect("borrar");
    asentar(&mut s, &mut backend, cam);

    let luz_antes = s.light_pending.clone();
    let pendientes_antes = s.pending_mesh.clone();
    s.place_shape(origen, &forma(), vx_core::ROCK)
        .expect("colocar");
    let marcadas = marcadas_por(&s, s.edit_serial);
    let encoladas = s.pending_mesh.difference(&pendientes_antes).count();
    let columnas = s.light_pending.difference(&luz_antes).count();
    let frames = asentar(&mut s, &mut backend, cam);
    println!(
        "A2 vertical: 1 edición marca {} secciones, encola {encoladas} para re-mallar e invalida \
         {columnas} columnas de luz; asentar cuesta {frames} frames",
        marcadas.len()
    );
    s.erase_shape(origen, &forma()).expect("restaurar");
    asentar(&mut s, &mut backend, cam);
}

// ---------------------------------------------------------------------------------------
// Corrección B1: luz inducida de verdad, en un mundo con columna profunda
// ---------------------------------------------------------------------------------------

/// Origen en 1/16 de una celda en coordenadas de **bloque de mundo**.
pub(super) fn origen_mundo(block: [i32; 3]) -> [i64; 3] {
    std::array::from_fn(|axis| i64::from(block[axis]) * 16)
}

/// Una forma de un bloque entero.
pub(super) fn bloque() -> Shape {
    Shape::rectangular([16; 3]).expect("bloque completo")
}

/// Foto de la luz de todas las secciones cargadas. `LightSnapshot` clona un `Arc`.
fn snapshot_luz(s: &Streamer) -> std::collections::BTreeMap<Coord3, Option<LightSnapshot>> {
    s.loaded
        .keys()
        .map(|&coord| (coord, s.light.snapshot(coord)))
        .collect()
}

/// ¿La luz de la sección es distinta entre las dos fotos? Compara el **payload**, no la
/// identidad del `Arc` (dos recálculos idénticos no cuentan como cambio).
fn luz_distinta(antes: Option<&LightSnapshot>, despues: Option<&LightSnapshot>) -> bool {
    match (antes, despues) {
        (None, None) => false,
        (Some(a), Some(b)) => a.light() != b.light(),
        _ => true,
    }
}

/// Secciones cuya luz cambió de verdad.
fn secciones_con_luz_cambiada(
    antes: &std::collections::BTreeMap<Coord3, Option<LightSnapshot>>,
    despues: &std::collections::BTreeMap<Coord3, Option<LightSnapshot>>,
) -> Vec<Coord3> {
    let mut out = Vec::new();
    for (coord, viejo) in antes {
        let nuevo = despues.get(coord).and_then(Option::as_ref);
        if luz_distinta(viejo.as_ref(), nuevo) {
            out.push(*coord);
        }
    }
    out
}

/// El desenlace de un caso medido en el pozo de cielo.
struct CasoPozo {
    marcadas: usize,
    columnas: usize,
    luces: u64,
    cambiadas: usize,
    cambiadas_fuera: usize,
    subidas: usize,
    fuera: usize,
    frames: usize,
    /// CPU de los workers gastada hasta asentar (malla + luz), medida dentro de cada trabajo.
    cpu_ms: f64,
}

/// Mide una edición completa: coloca (`true`) o quita (`false`) un bloque y cuenta todo.
fn medir_caso(
    s: &mut Streamer,
    backend: &mut BackendMedida,
    cam: [f32; 3],
    origen: [i64; 3],
    shape: &Shape,
    colocar: bool,
) -> CasoPozo {
    let luz_antes = s.light_pending.clone();
    let subidas_antes = backend.subidas.len();
    let luces_antes = s.probe.light_dispatched.get();
    let foto_antes = snapshot_luz(s);
    let cpu_antes = s.jobs.busy_us();

    if colocar {
        s.place_shape(origen, shape, vx_core::ROCK)
            .expect("colocar");
    } else {
        s.erase_shape(origen, shape).expect("quitar");
    }
    let marcadas = marcadas_por(s, s.edit_serial);
    let columnas = s.light_pending.difference(&luz_antes).count();

    let frames = asentar(s, backend, cam);
    let cpu_ms = (s.jobs.busy_us() - cpu_antes) as f64 / 1000.0;
    let luces = s.probe.light_dispatched.get() - luces_antes;
    let foto_despues = snapshot_luz(s);
    let cambiadas = secciones_con_luz_cambiada(&foto_antes, &foto_despues);
    let subidas: BTreeSet<Coord3> = backend.subidas[subidas_antes..]
        .iter()
        .map(|(_, coord)| *coord)
        .collect();
    let fuera = subidas
        .iter()
        .filter(|coord| !marcadas.contains(*coord))
        .count();
    let cambiadas_fuera = cambiadas
        .iter()
        .filter(|coord| !marcadas.contains(*coord))
        .count();
    CasoPozo {
        marcadas: marcadas.len(),
        columnas,
        luces,
        cambiadas: cambiadas.len(),
        cambiadas_fuera,
        subidas: subidas.len(),
        fuera,
        frames,
        cpu_ms,
    }
}

/// Secciones que cualquier edición con revisión posterior a `desde` marcó para re-mallar.
fn marcadas_desde(s: &Streamer, desde: u64) -> BTreeSet<Coord3> {
    s.mesh_revisions
        .iter()
        .filter(|(_, &value)| value > desde)
        .map(|(&coord, _)| coord)
        .collect()
}

/// Una fila de la tabla de costes: qué marca una edición y cuánto trabajo de worker cuesta.
struct FilaCoste {
    marcadas: usize,
    columnas: usize,
    celdas_luz: usize,
    cambiadas: usize,
    subidas: usize,
    frames: usize,
    ms_pared: f64,
    cpu_ms: f64,
}

/// Mide una edición (o una secuencia corta de ellas) hasta que el streamer se asienta.
fn medir_costes(
    s: &mut Streamer,
    backend: &mut BackendMedida,
    cam: [f32; 3],
    editar: impl FnOnce(&mut Streamer),
) -> FilaCoste {
    let revision = s.edit_serial;
    let luz_antes = s.light_pending.clone();
    let sucias_antes = s.light_dirty.clone();
    let subidas_antes = backend.subidas.len();
    let foto_antes = snapshot_luz(s);
    let cpu_antes = s.jobs.busy_us();
    let reloj = Instant::now();
    editar(s);
    let marcadas = marcadas_desde(s, revision).len();
    let columnas = s.light_pending.difference(&luz_antes).count()
        + s.light_dirty.difference(&sucias_antes).count();
    let (celdas_cielo, celdas_bloque) = s.relight_pending();
    let frames = asentar(s, backend, cam);
    let ms_pared = reloj.elapsed().as_secs_f64() * 1000.0;
    let cpu_ms = (s.jobs.busy_us() - cpu_antes) as f64 / 1000.0;
    let foto_despues = snapshot_luz(s);
    let cambiadas = secciones_con_luz_cambiada(&foto_antes, &foto_despues).len();
    let subidas: BTreeSet<Coord3> = backend.subidas[subidas_antes..]
        .iter()
        .map(|(_, coord)| *coord)
        .collect();
    FilaCoste {
        marcadas,
        columnas,
        celdas_luz: celdas_cielo.max(celdas_bloque),
        cambiadas,
        subidas: subidas.len(),
        frames,
        ms_pared,
        cpu_ms,
    }
}

fn imprimir_coste(nombre: &str, fila: &FilaCoste) {
    println!(
        "{nombre:<36} {:>9} {:>9} {:>7} {:>10} {:>10} {:>7} {:>9.1} {:>9.1}",
        fila.marcadas,
        fila.columnas,
        fila.celdas_luz,
        fila.cambiadas,
        fila.subidas,
        fila.frames,
        fila.ms_pared,
        fila.cpu_ms
    );
}

fn cabecera_costes() {
    println!(
        "{:<36} {:>9} {:>9} {:>7} {:>10} {:>10} {:>7} {:>9} {:>9}",
        "caso",
        "marcadas",
        "columnas",
        "celdas",
        "luz-cambia",
        "re-mallad",
        "frames",
        "pared ms",
        "cpu ms"
    );
}

/// Coste de una edición por **clase de cambio**, con la CPU de los workers medida dentro de cada
/// trabajo. Es la tabla de aceptación de P5.3.
fn escenario_costes(legacy: bool) {
    let kind = WorldKind::Plain;
    let cam = camara(1);
    let mut backend = BackendMedida::nuevo();
    let lampara = vx_core::block_light::EmissionTable::new([(vx_core::GOLD_ORE, 14)])
        .expect("tabla de emisión");
    let mut s = Streamer::new_lit_with_emissions(2, kind, SEED, RADIO, lampara);
    s.set_incremental_edits(!legacy);
    s.set_stream_budget(Some(std::time::Duration::from_millis(PRESUPUESTO_MS)));
    let huecos = s.max_inflight();
    s.set_result_slack(huecos * 2);
    s.set_mesh_reserve((huecos / 3).max(1));
    congelar_generacion(&mut s, &mut backend, cam);
    cargar_todas(&mut s, &mut backend, kind);
    asentar(&mut s, &mut backend, cam);

    println!();
    println!(
        "--- Costes por clase de edición (Plain, radio {RADIO}, con una lámpara en la tabla) ---"
    );
    cabecera_costes();

    // Una celda de roca del interior de la sección más baja, con roca encima.
    let sec: Coord3 = [0, 0, 0];
    let roca = (2..30i32)
        .rev()
        .map(|y| [16, y, 16])
        .find(|c| {
            bloque_y_luz(&s, [c[0], c[1], c[2]]).0 == Some(vx_core::STONE)
                && bloque_y_luz(&s, [c[0], c[1] + 1, c[2]]).0 == Some(vx_core::STONE)
        })
        .expect("una celda de piedra con piedra encima");
    let esquina = Shape::rectangular([4; 3]).expect("esquina");

    // piedra -> tierra: se talla una esquina y se rellena con tierra. La celda sigue opaca.
    let fila = medir_costes(&mut s, &mut backend, cam, |s| {
        s.erase_shape(origen(sec, roca), &esquina).expect("tallar");
        s.place_shape(origen(sec, roca), &esquina, vx_core::DIRT)
            .expect("rellenar con tierra");
    });
    imprimir_coste("piedra -> tierra (interior)", &fila);
    // Restaurar: quitar la tierra y devolver la esquina de piedra.
    s.erase_shape(origen(sec, roca), &esquina).expect("quitar");
    s.place_shape(origen(sec, roca), &esquina, vx_core::STONE)
        .expect("devolver");
    asentar(&mut s, &mut backend, cam);

    // Una celda de aire en el interior de la sección alta.
    let alta: Coord3 = [0, 2, 0];
    let aire = celda_aire(&s, alta, [16, 16, 16]);
    let fila = medir_costes(&mut s, &mut backend, cam, |s| {
        s.place_shape(origen(alta, aire), &forma(), vx_core::ROCK)
            .expect("pieza fina");
    });
    imprimir_coste("pieza fina en aire (interior)", &fila);
    s.erase_shape(origen(alta, aire), &forma()).expect("quitar");
    asentar(&mut s, &mut backend, cam);

    let fila = medir_costes(&mut s, &mut backend, cam, |s| {
        s.place_shape(origen(alta, aire), &bloque(), vx_core::ROCK)
            .expect("bloque entero");
    });
    imprimir_coste("bloque entero en aire (interior)", &fila);
    s.erase_shape(origen(alta, aire), &bloque())
        .expect("quitar");
    asentar(&mut s, &mut backend, cam);

    let cara = celda_aire(&s, alta, [0, 16, 16]);
    let fila = medir_costes(&mut s, &mut backend, cam, |s| {
        s.place_shape(origen(alta, cara), &bloque(), vx_core::ROCK)
            .expect("bloque en la cara");
    });
    imprimir_coste("bloque entero en aire (cara)", &fila);
    s.erase_shape(origen(alta, cara), &bloque())
        .expect("quitar");
    asentar(&mut s, &mut backend, cam);

    let fila = medir_costes(&mut s, &mut backend, cam, |s| {
        s.place_shape(origen(alta, aire), &bloque(), vx_core::GOLD_ORE)
            .expect("lámpara");
    });
    imprimir_coste("lámpara (emisor 14) en aire", &fila);
    let fila = medir_costes(&mut s, &mut backend, cam, |s| {
        s.erase_shape(origen(alta, aire), &bloque())
            .expect("quitar");
    });
    imprimir_coste("quitar la lámpara", &fila);
    let r = s.relight_stats();
    println!(
        "luz incremental: {} trabajos, {} aceptados, {} descartados, {} recálculos de columnas",
        r.jobs, r.applied, r.stale, r.fallbacks
    );
}

/// Ruta **legacy** (sin `--skylight`): cuántas secciones marca una edición.
fn escenario_legacy(legacy: bool) {
    let kind = WorldKind::Plain;
    let cam = camara(1);
    let sec: Coord3 = [0, 1, 0];
    let mut backend = BackendMedida::nuevo();
    let mut s = Streamer::new(1, kind, SEED, RADIO);
    s.set_incremental_edits(!legacy);
    s.set_stream_budget(Some(std::time::Duration::from_millis(PRESUPUESTO_MS)));

    congelar_generacion(&mut s, &mut backend, cam);
    cargar_todas(&mut s, &mut backend, kind);
    asentar(&mut s, &mut backend, cam);

    let cell = celda_aire(&s, sec, [16, 16, 16]);
    let origen = origen(sec, cell);
    s.erase_shape(origen, &forma()).expect("borrar");
    asentar(&mut s, &mut backend, cam);

    let pendientes_antes = s.pending_mesh.clone();
    let subidas_antes = backend.subidas.len();
    let frame_edicion = backend.frame;
    let reloj = Instant::now();
    s.place_shape(origen, &forma(), vx_core::ROCK)
        .expect("colocar");
    let marcadas = marcadas_por(&s, s.edit_serial);
    let encoladas = s.pending_mesh.difference(&pendientes_antes).count();
    let _frames = asentar(&mut s, &mut backend, cam);
    let subidas: BTreeSet<Coord3> = backend.subidas[subidas_antes..]
        .iter()
        .map(|(_, coord)| *coord)
        .collect();
    let ultimo = backend.subidas[subidas_antes..]
        .iter()
        .map(|(frame, _)| *frame)
        .max()
        .unwrap_or(frame_edicion);
    println!();
    println!("--- A2 ruta legacy (sin luz): Streamer::new ---");
    println!(
        "1 edición: {} secciones marcadas, {encoladas} encoladas, {} secciones re-malladas, \
         {} frames de latencia, {:.1} ms de pared",
        marcadas.len(),
        subidas.len(),
        ultimo.saturating_sub(frame_edicion),
        reloj.elapsed().as_secs_f64() * 1000.0
    );
    s.erase_shape(origen, &forma()).expect("restaurar");
    asentar(&mut s, &mut backend, cam);
}

/// Primer bloque **sólido** de la columna (x, z) mirando desde arriba, con el generador real.
///
/// `height_at` es una aproximación (no incluye rasgos celulares ni árboles): para abrir un
/// pozo que llegue al cielo hace falta el dato exacto.
pub(super) fn primera_solida(kind: WorldKind, x: i32, z: i32) -> i32 {
    let columna = generate_column(
        kind,
        x.div_euclid(SEC as i32),
        z.div_euclid(SEC as i32),
        SEED,
    );
    let lx = x.rem_euclid(SEC as i32) as usize;
    let lz = z.rem_euclid(SEC as i32) as usize;
    for (indice, section) in columna.iter().enumerate().rev() {
        for ly in (0..SEC).rev() {
            if section.get(lx, ly, lz) != vx_core::AIR {
                return kind.sy_min() * SEC as i32 + indice as i32 * SEC as i32 + ly as i32;
            }
        }
    }
    kind.max_y()
}

/// Bloque efectivo (terreno + overlay de ediciones) y nivel de cielo de una celda de mundo.
pub(super) fn bloque_y_luz(s: &Streamer, cell: [i32; 3]) -> (Option<vx_core::BlockId>, Option<u8>) {
    let sec: Coord3 = [
        cell[0].div_euclid(SEC as i32),
        cell[1].div_euclid(SEC as i32),
        cell[2].div_euclid(SEC as i32),
    ];
    let local: [usize; 3] = std::array::from_fn(|axis| cell[axis].rem_euclid(SEC as i32) as usize);
    let base = s
        .loaded
        .get(&sec)
        .map(|sec| sec.get(local[0], local[1], local[2]));
    let bloque = base.map(|base| s.edits.sample(cell, [0, 0, 0], base));
    let cielo = s
        .light
        .snapshot(sec)
        .and_then(|snap| snap.light().get(local[0], local[1], local[2]).ok())
        .map(vx_core::light::LightCell::sky);
    (bloque, cielo)
}

/// Busca una celda de **aire con cielo 0** (cueva o bolsa bajo tierra) cerca de `centro`.
fn celda_sin_cielo(s: &Streamer, centro: [i32; 3]) -> Option<[i32; 3]> {
    for dy in 0..24i32 {
        for dz in -12..=12i32 {
            for dx in -12..=12i32 {
                let cell = [centro[0] + dx, centro[1] - dy, centro[2] + dz];
                let (Some(bloque), Some(cielo)) = bloque_y_luz(s, cell) else {
                    continue;
                };
                if bloque == vx_core::AIR && cielo == 0 {
                    return Some(cell);
                }
            }
        }
    }
    None
}

/// Corrección B1: pozo de cielo en el mundo vertical, donde sí hay secciones debajo.
///
/// En `Plain` (3 secciones por columna) el cubo 3x3x3 de una edición **es** toda la columna
/// de las 9 columnas afectadas, así que la luz no puede re-mallar nada fuera de las 27 por
/// construcción. En el vertical (33 secciones) sí: tapar el pozo cambia la luz de todas las
/// secciones de debajo.
fn escenario_vertical_pozo(legacy: bool) {
    let kind = WorldKind::VerticalBiomes;
    // `height_at` es aproximada (no cuenta rasgos ni árboles): se busca la **primera celda
    // sólida de verdad** de la columna (16, ·, 16) generándola. Si no, el pozo no llega al
    // cielo y no cambia ninguna luz.
    let superficie = primera_solida(kind, 16, 16);
    let cam = [16.0, superficie as f32 + 8.0, 16.0];
    let mut backend = BackendMedida::nuevo();
    let mut s = Streamer::new_lit(2, kind, SEED, 1).with_vertical_window(7);
    s.set_incremental_edits(!legacy);
    s.set_stream_budget(Some(std::time::Duration::from_millis(PRESUPUESTO_MS)));

    congelar_generacion(&mut s, &mut backend, cam);
    cargar_todas(&mut s, &mut backend, kind);
    asentar(&mut s, &mut backend, cam);

    // Coste medido de una columna de luz **en este escenario** (misma función que el worker).
    let columnas_luz: Vec<Coord2> = (-1..=1)
        .flat_map(|dz| (-1..=1).map(move |dx| [dx, dz]))
        .collect();
    let mut muestras: Vec<f64> = Vec::new();
    for col in &columnas_luz {
        let Some(work) = s.sky_work(*col) else {
            continue;
        };
        let t = Instant::now();
        let resultado = sky::propagate(&work.source).expect("propagación");
        muestras.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(&resultado);
    }
    let ms_luz = mediana(&mut muestras.clone());
    println!();
    println!(
        "--- B1 escenario vertical con pozo de cielo: {:?} radio 1, ventana 7 | superficie \
         y={superficie} | {} columnas, {} secciones en GPU ---",
        kind,
        s.loaded_cols.len(),
        backend.residentes.len()
    );
    println!(
        "A6 vertical: columna de luz p50 {ms_luz:.3} ms (min {:.3}, max {:.3}) | malla de \
         referencia lit_bench Plain 1.157 ms/sección",
        muestras.iter().copied().fold(f64::INFINITY, f64::min),
        muestras.iter().copied().fold(0.0f64, f64::max)
    );

    // Pozo: 1x1 en (16, ·, 16) desde la superficie hacia abajo, abierto en trozos de 16
    // bloques para que el asentamiento no acumule demasiado trabajo de golpe.
    let fondo = superficie - 96;
    let mut borrados = 0;
    for y in (fondo..=superficie).rev() {
        s.erase_shape(origen_mundo([16, y, 16]), &bloque())
            .expect("abrir pozo");
        borrados += 1;
        if borrados % 16 == 0 {
            asentar(&mut s, &mut backend, cam);
        }
    }
    asentar(&mut s, &mut backend, cam);
    println!(
        "pozo abierto: {borrados} bloques de (16, ·, 16) desde y={} hasta y={fondo}",
        superficie - 1
    );

    // Diagnóstico: bloque y cielo dentro del pozo recién abierto.
    println!(
        "diagnóstico: {} secciones con luz de {} cargadas | banda de [0,0] = {:?}",
        s.light.len(),
        s.loaded.len(),
        s.light_band.get(&[0, 0]).copied()
    );
    for y in [
        superficie,
        superficie - 2,
        superficie - 20,
        superficie - 48,
        superficie - 90,
    ] {
        let (bloque, luz) = bloque_y_luz(&s, [16, y, 16]);
        println!("  (16, {y}, 16): bloque {bloque:?} | cielo {luz:?}");
    }
    let tapa = [16, superficie - 1, 16];
    let suelo_pozo = [16, fondo + 48, 16];

    println!();
    println!(
        "{:<34} {:>9} {:>9} {:>8} {:>10} {:>11} {:>10} {:>8} {:>8} {:>9}",
        "caso",
        "marcadas",
        "columnas",
        "luces",
        "luz-cambia",
        "camb-fuera",
        "re-mallad",
        "fuera-27",
        "frames",
        "total ms"
    );
    println!("(la columna «total ms» es la estimación vieja de P5.0; la CPU medida va debajo)");
    let imprimir = |nombre: &str, caso: &CasoPozo| {
        let total_ms = caso.marcadas as f64 * 1.1571 + caso.columnas as f64 * ms_luz;
        println!(
            "{nombre:<34} {:>9} {:>9} {:>8} {:>10} {:>11} {:>10} {:>8} {:>8} {:>9.1}",
            caso.marcadas,
            caso.columnas,
            caso.luces,
            caso.cambiadas,
            caso.cambiadas_fuera,
            caso.subidas,
            caso.fuera,
            caso.frames,
            total_ms
        );
        println!("    CPU de workers medida: {:.1} ms", caso.cpu_ms);
    };

    // (a) tapar el pozo a cielo abierto: la sombra baja por todo el pozo.
    let caso = medir_caso(
        &mut s,
        &mut backend,
        cam,
        origen_mundo(tapa),
        &bloque(),
        true,
    );
    imprimir("(a) tapar el pozo (sombra abajo)", &caso);

    // (b) quitar la tapa: la luz vuelve a bajar por el pozo.
    let caso = medir_caso(
        &mut s,
        &mut backend,
        cam,
        origen_mundo(tapa),
        &bloque(),
        false,
    );
    imprimir("(b) abrir el pozo (luz abajo)", &caso);

    // (c) edición interior bajo tierra, en una celda que ya está a cielo 0: no debe cambiar
    // ninguna luz. Se busca una bolsa de aire sin cielo; si no hay, se usa el fondo del pozo
    // (que tras taparlo también está a 0).
    let bajo_tierra = celda_sin_cielo(&s, [16, superficie - 40, 16]);
    let (nombre_c, destino_c) = match bajo_tierra {
        Some(cell) => ("(c) aire bajo tierra (cielo 0)", cell),
        None => ("(c) fondo del pozo (cielo 0)", suelo_pozo),
    };
    if bajo_tierra.is_none() {
        s.place_shape(origen_mundo(tapa), &bloque(), vx_core::ROCK)
            .expect("tapar de nuevo");
        asentar(&mut s, &mut backend, cam);
    }
    let caso = medir_caso(
        &mut s,
        &mut backend,
        cam,
        origen_mundo(destino_c),
        &bloque(),
        true,
    );
    imprimir(nombre_c, &caso);
    let r = s.relight_stats();
    println!(
        "luz incremental (incluye abrir el pozo): {} trabajos, {} aceptados, {} descartados, {} recálculos de columnas ({} celdas), {} secciones de luz cambiadas",
        r.jobs, r.applied, r.stale, r.fallbacks, r.fallback_cells, r.sections_changed
    );

    // Restaurar el mundo: quitar el bloque del fondo y la tapa.
    s.erase_shape(origen_mundo(suelo_pozo), &bloque())
        .expect("restaurar fondo");
    s.erase_shape(origen_mundo(tapa), &bloque())
        .expect("restaurar tapa");
    asentar(&mut s, &mut backend, cam);
}

// ---------------------------------------------------------------------------------------
// La medida
// ---------------------------------------------------------------------------------------

/// Medición de F8-P5.0. No comprueba: imprime. Ver la cabecera del módulo.
#[test]
#[ignore = "medición: se ejecuta a mano con --ignored --nocapture"]
fn p5_0_amplificacion_y_latencia() {
    println!("=== F8-P5.0 medición de amplificación y latencia de una edición de bloque ===");
    println!(
        "nota: máquina compartida; las cifras son de esta sesión y el portátil no está medido"
    );
    let comienzo = Instant::now();
    // «Antes» es el marcado de P5.0 (27 secciones, 9 columnas de luz enteras) forzado con el
    // mismo código; «después» es P5.3. Misma corrida, mismo mundo, misma máquina.
    for legacy in [true, false] {
        println!();
        println!(
            "################ {} ################",
            if legacy {
                "ANTES (marcado de P5.0: 27 secciones, 9 columnas de luz enteras)"
            } else {
                "DESPUÉS (P5.3: marcado con frontera + luz incremental)"
            }
        );
        escenario_normal(legacy);
        escenario_costes(legacy);
        escenario_legacy(legacy);
        escenario_vertical(legacy);
        escenario_vertical_pozo(legacy);
    }
    println!();
    println!(
        "tiempo total de la medición: {:.1} s",
        comienzo.elapsed().as_secs_f64()
    );
}
