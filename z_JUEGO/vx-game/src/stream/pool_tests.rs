//! F5 (revisión del pool) en el streamer: presupuesto de streaming por frame y
//! equivalencia del pool nuevo con el de antes.
//!
//! El pool nuevo cambia **cuándo** se despacha y se aplica cada trabajo, nunca **qué**
//! se sube: asentado el mundo, las mallas deben ser exactamente las mismas.

use std::collections::hash_map::DefaultHasher;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use super::*;
use vx_render::lit_vertex::LitVertex;
use vx_render::{BackendInfo, Camera, FrameStats, RenderError};

/// Backend que guarda la huella de la última malla subida por sección.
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

    fn guardar(&mut self, key: SectionKey, vertices: &impl std::fmt::Debug, indices: &[u32]) {
        let mut h = DefaultHasher::new();
        format!("{vertices:?}").hash(&mut h);
        indices.hash(&mut h);
        self.mallas.insert(key.0, h.finish());
        self.subidas += 1;
    }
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
        self.guardar(key, &vertices, indices);
        Ok(())
    }
    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.guardar(key, &vertices, indices);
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
    panic!("el streamer no se asentó en 120 s");
}

/// La configuración del juego (ver `configure_pool` en `main.rs`): cupo ×3, margen de
/// resultados, reserva de mallas y presupuesto de 2 ms.
fn pool_nuevo(s: &mut Streamer) {
    s.set_inflight_mult(3);
    let max = s.max_inflight();
    s.set_result_slack(max * 2);
    s.set_mesh_reserve((max / 3).max(1));
    s.set_stream_budget(Some(Duration::from_millis(2)));
}

#[test]
fn con_el_presupuesto_agotado_se_avanza_de_uno_en_uno() {
    let mut backend = Huellas::nuevo();
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.set_inflight_mult(4);
    s.set_stream_budget(Some(Duration::ZERO));
    // Presupuesto agotado desde el primer instante: aun así se despacha un trabajo.
    s.update(&mut backend, [16.0, 40.0, 16.0], 8, 0);
    assert_eq!(
        s.jobs.inflight(),
        1,
        "un solo despacho por bucle sin presupuesto"
    );
    let limite = Instant::now() + Duration::from_secs(15);
    while s.jobs.active() > 0 {
        assert!(Instant::now() < limite, "el worker no terminó");
        std::thread::sleep(Duration::from_millis(1));
    }
    // Y se aplica un único resultado por frame: nada se queda sin avanzar.
    s.update(&mut backend, [16.0, 40.0, 16.0], 0, 64);
    assert_eq!(s.stats.jobs_done, 1);

    // Sin presupuesto vuelven los topes por cantidad de siempre.
    s.set_stream_budget(None);
    s.update(&mut backend, [16.0, 40.0, 16.0], 8, 0);
    assert!(s.jobs.inflight() > 1);
}

#[test]
fn el_pool_nuevo_sube_las_mismas_mallas_que_el_de_antes() {
    let camara = [16.0, 12.0 * 32.0 + 16.0, 16.0];

    let mut antes_backend = Huellas::nuevo();
    let mut antes = Streamer::new_lit(3, WorldKind::VerticalBiomes, 20_261_027, 1);
    asentar(&mut antes, &mut antes_backend, camara);

    let mut nuevo_backend = Huellas::nuevo();
    let mut nuevo = Streamer::new_lit(3, WorldKind::VerticalBiomes, 20_261_027, 1);
    pool_nuevo(&mut nuevo);
    asentar(&mut nuevo, &mut nuevo_backend, camara);

    assert!(!antes_backend.mallas.is_empty(), "debe haber mallas");
    assert_eq!(
        antes_backend.mallas.keys().collect::<Vec<_>>(),
        nuevo_backend.mallas.keys().collect::<Vec<_>>(),
        "las mismas secciones residentes"
    );
    for (key, huella) in &antes_backend.mallas {
        assert_eq!(
            nuevo_backend.mallas.get(key),
            Some(huella),
            "malla distinta en {key:?}"
        );
    }
}

// --- P0-3: contadores de trabajo desperdiciado ---

/// Con la cámara quieta nada se desperdicia: todo lo despachado se aplica.
#[test]
fn con_la_camara_quieta_no_hay_trabajo_desperdiciado() {
    let mut backend = Huellas::nuevo();
    let mut s = Streamer::new(3, WorldKind::Plain, 42, 2);
    pool_nuevo(&mut s);
    asentar(&mut s, &mut backend, [16.0, 40.0, 16.0]);
    for kind in JobKind::ALL {
        let t = s.job_tally(kind);
        assert_eq!(t.stale, 0, "{}: {t:?}", kind.name());
        assert_eq!(t.stale_us, 0, "{}: {t:?}", kind.name());
        assert_eq!(t.failed, 0, "{}: {t:?}", kind.name());
        assert_eq!(t.in_flight(), 0, "{}: {t:?}", kind.name());
        assert_eq!(t.applied, t.submitted, "{}: {t:?}", kind.name());
    }
    assert!(s.job_tally(JobKind::Generate).submitted > 0);
    assert!(s.job_tally(JobKind::Mesh).submitted > 0);
}

/// Si la cámara se va antes de recoger, los resultados de las columnas ya descargadas se
/// cuentan como desperdicio, con el tiempo de worker que costaron.
#[test]
fn las_columnas_descargadas_con_trabajo_en_vuelo_cuentan_como_desperdicio() {
    let mut backend = Huellas::nuevo();
    let mut s = Streamer::new(2, WorldKind::Plain, 42, 1);
    s.set_inflight_mult(4);
    // Se despacha generación sin recoger nada.
    s.update(&mut backend, [16.0, 40.0, 16.0], 8, 0);
    let lanzadas = s.job_tally(JobKind::Generate).submitted;
    assert!(lanzadas > 0);
    let limite = Instant::now() + Duration::from_secs(30);
    while s.jobs.active() > 0 {
        assert!(Instant::now() < limite, "los workers no terminaron");
        std::thread::sleep(Duration::from_millis(1));
    }
    // La cámara se va lejos: las columnas se descargan y sus resultados llegan viejos.
    s.update(&mut backend, [100_000.0, 40.0, 100_000.0], 0, 64);
    let t = s.job_tally(JobKind::Generate);
    assert_eq!(t.submitted, lanzadas);
    assert_eq!(t.stale, lanzadas, "{t:?}");
    assert_eq!(t.applied, 0, "{t:?}");
    assert!(t.stale_us > 0, "el desperdicio debe traer su coste: {t:?}");
    assert_eq!(t.in_flight(), 0);
}
