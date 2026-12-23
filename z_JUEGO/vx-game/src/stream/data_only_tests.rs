//! F8-P3 (cierre): zonas de ancla de máquina **solo datos** (sin malla ni GPU).
//!
//! Un backend que apunta las secciones residentes por clave sustituye a la GPU. Cubre:
//!
//! * con un ancla lejana, la zona se carga entera y **ninguna** de sus secciones llega al
//!   backend;
//! * al acercar la cámara, la zona se malla y se sube;
//! * al alejarla, las mallas se retiran del backend y la zona sigue cargada;
//! * la luz de la zona se calcula igualmente (decisión documentada);
//! * sin anclas de máquina no hay columnas de solo datos.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use super::*;
use vx_core::sim::schedule::{fixed_of_column, Anchor, AnchorKind};
use vx_render::lit_vertex::LitVertex;
use vx_render::{BackendInfo, Camera, FrameStats, RenderError};

/// Backend que apunta qué secciones tiene residentes y cuántas retiradas recibió.
struct Claves {
    info: BackendInfo,
    residentes: BTreeSet<Coord3>,
    subidas: u64,
    retiradas: u64,
}

impl Claves {
    fn nuevo() -> Self {
        Self {
            info: BackendInfo {
                name: String::from("claves"),
                backend: String::from("ninguno"),
                device_type: String::from("cpu"),
                max_texture_dim: 0,
                max_array_layers: 0,
            },
            residentes: BTreeSet::new(),
            subidas: 0,
            retiradas: 0,
        }
    }

    /// Secciones residentes cuya columna cae en `columnas`.
    fn en_zona(&self, columnas: &[Coord2]) -> usize {
        self.residentes
            .iter()
            .filter(|key| columnas.contains(&[key[0], key[2]]))
            .count()
    }
}

impl RenderBackend for Claves {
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
        self.subidas += 1;
        self.residentes.insert(key.0);
        Ok(())
    }
    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        _vertices: &[LitVertex],
        _indices: &[u32],
    ) -> Result<(), RenderError> {
        self.subidas += 1;
        self.residentes.insert(key.0);
        Ok(())
    }
    fn remove_section(&mut self, key: SectionKey) {
        self.retiradas += 1;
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

/// Bombea `update` hasta que no queda trabajo de generación ni de malla (o vence el tiempo).
fn asentar(s: &mut Streamer, backend: &mut Claves, camara: [f32; 3]) {
    let limite = Instant::now() + Duration::from_secs(120);
    let mut quietos = 0;
    while Instant::now() < limite {
        let antes = (backend.subidas, backend.retiradas, s.stats.jobs_done);
        s.update(backend, camara, 8, 64);
        std::thread::sleep(Duration::from_millis(2));
        let ahora = (backend.subidas, backend.retiradas, s.stats.jobs_done);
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

/// Columnas del disco de radio `r` alrededor de `center`, ordenadas.
fn disco(center: Coord2, r: i32) -> Vec<Coord2> {
    let mut columns = Vec::new();
    for dz in -r..=r {
        for dx in -r..=r {
            if dx * dx + dz * dz <= r * r {
                columns.push([center[0] + dx, center[1] + dz]);
            }
        }
    }
    columns.sort_unstable();
    columns
}

fn camara_de(col: Coord2) -> [f32; 3] {
    [(col[0] * 32 + 16) as f32, 40.0, (col[1] * 32 + 16) as f32]
}

fn ancla(id: u64, col: Coord2) -> Anchor {
    Anchor::new(
        id,
        AnchorKind::Machine,
        [fixed_of_column(col[0]), 0, fixed_of_column(col[1])],
        1,
    )
}

/// Columna del ancla de las pruebas y su zona (radio 1 + 2 de margen).
const ANCLA: Coord2 = [30, 0];

fn zona() -> Vec<Coord2> {
    disco(ANCLA, 1 + 2)
}

/// Todo junto, porque cada paso parte del estado asentado del anterior: lejos, cerca, lejos.
#[test]
fn la_zona_de_un_ancla_lejana_se_carga_sin_malla_se_malla_al_acercarse_y_se_retira_al_alejarse() {
    let mut backend = Claves::nuevo();
    let mut s = Streamer::new(2, WorldKind::Plain, 20_261_027, 1);
    assert!(s.add_anchor(ancla(7, ANCLA)));
    let zona = zona();

    // 1) Cámara lejos: la zona se carga entera, está en solo datos y nada llega al backend.
    asentar(&mut s, &mut backend, camara_de([0, 0]));
    for col in &zona {
        assert!(s.loaded_cols.contains(col), "columna {col:?} sin cargar");
        assert!(
            s.data_only.contains(col),
            "columna {col:?} debería ser solo datos"
        );
    }
    assert_eq!(
        backend.en_zona(&zona),
        0,
        "ninguna sección de la zona en la GPU"
    );
    assert!(
        !s.pending_mesh
            .iter()
            .any(|coord| zona.contains(&[coord[0], coord[2]])),
        "nada de la zona espera malla"
    );
    assert!(
        backend.residentes.len() > 20,
        "la cámara sí malla lo suyo: {}",
        backend.residentes.len()
    );
    let zonas = s.anchor_zones();
    assert_eq!(zonas[0].loaded, zonas[0].total, "zona completa");
    assert_eq!(zonas[0].data_only, zonas[0].total, "toda en solo datos");

    // 2) La cámara se acerca: la zona entra en su radio de malla y se sube.
    asentar(&mut s, &mut backend, camara_de(ANCLA));
    assert!(
        backend.en_zona(&zona) > 20,
        "la zona se malla al acercarse: {}",
        backend.en_zona(&zona)
    );
    for col in &zona {
        assert!(
            !s.data_only.contains(col),
            "columna {col:?} ya se ve y no puede ser solo datos"
        );
    }

    // 3) La cámara se aleja otra vez: las mallas se retiran y los datos se quedan.
    let retiradas = backend.retiradas;
    asentar(&mut s, &mut backend, camara_de([60, 0]));
    assert!(
        backend.retiradas > retiradas,
        "se retiraron mallas de la GPU"
    );
    assert_eq!(backend.en_zona(&zona), 0, "la zona ya no está en la GPU");
    for col in &zona {
        assert!(
            s.loaded_cols.contains(col),
            "los datos de {col:?} se quedan"
        );
        assert!(s.data_only.contains(col), "{col:?} vuelve a solo datos");
        for sy in s.sy_min..=s.sy_max {
            assert!(
                s.loaded.contains_key(&Streamer::coord3(*col, sy)),
                "sección {col:?}/{sy} cargada"
            );
        }
    }
    let zonas = s.anchor_zones();
    assert_eq!(zonas[0].loaded, zonas[0].total);
    assert_eq!(zonas[0].data_only, zonas[0].total);

    // 4) Al quitar el ancla, la zona se descarga y no queda rastro de solo datos.
    assert!(s.remove_anchor(7));
    asentar(&mut s, &mut backend, camara_de([60, 0]));
    assert!(s.data_only.is_empty(), "sin anclas no hay solo datos");
    for col in &zona {
        assert!(
            !s.loaded_cols.contains(col),
            "{col:?} se tenía que descargar"
        );
    }
}

/// Luz: las columnas de solo datos **sí** calculan su luz.
///
/// Es una decisión: la luz de la zona la necesitará la simulación (F8-P6), se calcula una
/// sola vez para una zona estática y quitarla obligaría a calcularla al acercarse la cámara
/// bloqueando el mallado de las columnas vecinas (`light_ready` espera la luz de las 3×3).
#[test]
fn la_luz_de_la_zona_de_solo_datos_se_calcula() {
    let mut backend = Claves::nuevo();
    let mut s = Streamer::new_lit(2, WorldKind::Plain, 20_261_027, 1);
    assert!(s.add_anchor(ancla(7, ANCLA)));
    asentar(&mut s, &mut backend, camara_de([0, 0]));
    let zona = zona();
    assert_eq!(
        backend.en_zona(&zona),
        0,
        "ninguna sección de la zona en la GPU"
    );
    for col in &zona {
        assert!(s.data_only.contains(col), "{col:?} solo datos");
    }
    // La luz de las columnas centrales de la zona existe en el almacén.
    let con_luz = zona
        .iter()
        .filter(|col| {
            (s.sy_min..=s.sy_max).any(|sy| s.light.snapshot(Streamer::coord3(**col, sy)).is_some())
        })
        .count();
    assert_eq!(con_luz, zona.len(), "luz calculada en toda la zona");
}

/// Con el ancla dentro del radio de la cámara nada pasa a solo datos: es lo de siempre.
#[test]
fn un_ancla_bajo_la_camara_se_malla_como_siempre() {
    let mut backend = Claves::nuevo();
    let mut s = Streamer::new(2, WorldKind::Plain, 20_261_027, 1);
    assert!(s.add_anchor(ancla(7, [0, 0])));
    asentar(&mut s, &mut backend, camara_de([0, 0]));
    assert!(s.data_only.is_empty());
    assert!(backend.residentes.len() > 20);
}

/// Sin anclas de máquina no hay estado nuevo: el conjunto de solo datos no se toca nunca.
#[test]
fn sin_anclas_no_hay_columnas_de_solo_datos() {
    let mut backend = Claves::nuevo();
    let mut s = Streamer::new(2, WorldKind::Plain, 20_261_027, 1);
    asentar(&mut s, &mut backend, camara_de([0, 0]));
    assert!(s.data_only.is_empty());
    asentar(&mut s, &mut backend, camara_de([20, 0]));
    assert!(s.data_only.is_empty());
    assert_eq!(s.anchor_count(), 0);
}
