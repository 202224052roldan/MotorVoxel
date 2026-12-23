//! F13-P3/P4: ventana vertical de malla y luz por bandas en el streamer (sin GPU).
//!
//! Un backend que apunta las secciones residentes sustituye a la GPU; se bombea `update`
//! con workers reales hasta que el trabajo termina.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use super::light::LIGHT_KEEP;
use super::*;
use vx_render::lit_vertex::LitVertex;
use vx_render::{BackendInfo, Camera, FrameStats, RenderError};

struct Residentes {
    info: BackendInfo,
    secciones: BTreeSet<[i32; 3]>,
    /// Secciones subidas con al menos un triángulo.
    con_geometria: BTreeSet<[i32; 3]>,
    subidas: u64,
    retiradas: u64,
    /// Secciones con malla de agua subida (F9).
    agua: BTreeSet<[i32; 3]>,
    agua_cambios: u64,
}

impl Residentes {
    fn nuevo() -> Self {
        Self {
            info: BackendInfo {
                name: String::from("residentes"),
                backend: String::from("ninguno"),
                device_type: String::from("cpu"),
                max_texture_dim: 0,
                max_array_layers: 0,
            },
            secciones: BTreeSet::new(),
            con_geometria: BTreeSet::new(),
            subidas: 0,
            retiradas: 0,
            agua: BTreeSet::new(),
            agua_cambios: 0,
        }
    }
}

impl RenderBackend for Residentes {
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
        self.secciones.insert(key.0);
        Ok(())
    }
    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        _vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.subidas += 1;
        self.secciones.insert(key.0);
        if !indices.is_empty() {
            self.con_geometria.insert(key.0);
        }
        Ok(())
    }
    fn remove_section(&mut self, key: SectionKey) {
        if self.secciones.remove(&key.0) {
            self.retiradas += 1;
        }
    }
    fn resident_sections(&self) -> usize {
        self.secciones.len()
    }
    fn set_camera(&mut self, _camera: Camera) {}
    fn render(&mut self, _t: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
    fn enable_water(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    fn upload_water_section(
        &mut self,
        key: SectionKey,
        _vertices: &[LitVertex],
        _indices: &[u32],
    ) -> Result<(), RenderError> {
        self.agua_cambios += 1;
        self.agua.insert(key.0);
        Ok(())
    }
    fn remove_water_section(&mut self, key: SectionKey) {
        self.agua_cambios += 1;
        self.agua.remove(&key.0);
    }
}

/// Tope absoluto para asentar. Es solo una red de seguridad: lo que detecta un atasco de
/// verdad es [`SIN_PROGRESO`].
const TOPE_ASENTAR: Duration = Duration::from_secs(900);
/// Tiempo seguido sin que cambie nada (subidas, retiradas, agua o trabajos hechos) con trabajo
/// aún en vuelo. En debug una columna del mundo vertical tarda decenas de segundos, y con los
/// 210 tests en paralelo sobre 2C/4T un tope fijo de 120 s fallaba aunque el streamer avanzara:
/// el test pasa solo en ~72 s y fallaba en la suite completa (741 s).
const SIN_PROGRESO: Duration = Duration::from_secs(60);

/// Bombea hasta que no queda trabajo de generación, luz ni malla. Falla si se atasca (nada
/// cambia durante [`SIN_PROGRESO`]) o si pasa [`TOPE_ASENTAR`].
fn asentar(s: &mut Streamer, backend: &mut Residentes, camara: [f32; 3]) {
    let limite = Instant::now() + TOPE_ASENTAR;
    let mut ultimo_progreso = Instant::now();
    let mut quietos = 0;
    while Instant::now() < limite {
        let antes = (
            backend.subidas,
            backend.retiradas,
            backend.agua_cambios,
            s.stats.jobs_done,
        );
        s.update(backend, camara, 8, 64);
        std::thread::sleep(Duration::from_millis(2));
        let ahora = (
            backend.subidas,
            backend.retiradas,
            backend.agua_cambios,
            s.stats.jobs_done,
        );
        // El anillo exterior (radio+2) nunca se malla y queda en `pending_mesh`: no se
        // espera a que la cola esté vacía, solo a que no haya nada en vuelo ni cambios.
        // La generación en vuelo también cuenta (como en los demás `asentar`): mientras una
        // columna se genera, la luz de sus vecinas espera sin producir cambios, y con la CPU
        // cargada una columna lenta duraba más que la racha de quietud; el paso siguiente
        // heredaba su carga y el recálculo entero de las 3x3 vecinas.
        let sin_vuelo =
            s.mesh_inflight.is_empty() && s.light_inflight.is_empty() && s.jobs.inflight() == 0;
        if antes != ahora {
            ultimo_progreso = Instant::now();
        }
        assert!(
            ultimo_progreso.elapsed() < SIN_PROGRESO,
            "el streamer está atascado: {SIN_PROGRESO:?} sin cambios; en vuelo: mallas {}, luz {},              pool {}, jobs_done {}",
            s.mesh_inflight.len(),
            s.light_inflight.len(),
            s.jobs.inflight(),
            s.stats.jobs_done
        );
        if antes == ahora && sin_vuelo {
            quietos += 1;
            if quietos > 100 {
                return;
            }
        } else {
            quietos = 0;
        }
    }
    panic!("el streamer no se asentó en {TOPE_ASENTAR:?}");
}

fn y_de_seccion(sy: i32) -> f32 {
    (sy * 32 + 16) as f32
}

fn rango(backend: &Residentes) -> (i32, i32) {
    let lo = backend.secciones.iter().map(|k| k[1]).min().unwrap();
    let hi = backend.secciones.iter().map(|k| k[1]).max().unwrap();
    (lo, hi)
}

#[test]
fn solo_se_mallan_las_secciones_de_la_ventana_y_la_luz_las_cubre() {
    let mut backend = Residentes::nuevo();
    let mut s = Streamer::new_lit(2, WorldKind::VerticalBiomes, 20_261_027, 1);
    // Cámara a media altura del rango (sy = 12, y ≈ 400).
    asentar(&mut s, &mut backend, [16.0, y_de_seccion(12), 16.0]);

    let (lo, hi) = s.resident_range().expect("ventana aplicada");
    assert_eq!((lo, hi), (10, 14), "M = 5 centrada en sy = 12");
    assert!(!backend.secciones.is_empty(), "debe haber malla");
    let mut por_sy = std::collections::BTreeMap::<i32, usize>::new();
    for key in &backend.con_geometria {
        *por_sy.entry(key[1]).or_default() += 1;
    }
    println!(
        "secciones con geometría por sy: {por_sy:?} de {} subidas",
        backend.secciones.len()
    );
    let (min, max) = rango(&backend);
    assert!(
        min >= lo && max <= hi,
        "ninguna malla fuera de la ventana: {min}..{max}"
    );
    // Cada sección malladas tiene luz en ella y en sus 26 vecinas (si están cargadas).
    for key in &backend.secciones {
        for dy in -1..=1 {
            let n = [key[0], key[1] + dy, key[2]];
            assert!(
                s.light.snapshot(n).is_some(),
                "falta luz en {n:?} vecina de {key:?}"
            );
        }
    }
    // La luz no se extiende por toda la columna: es una banda.
    let por_columna = s.light_sections() / s.light_band.len().max(1);
    assert!(
        por_columna <= 11,
        "la luz debe ser una banda, no {por_columna} secciones por columna"
    );
    assert!(s.light_sections() > 0);
}

#[test]
fn subir_mueve_la_ventana_sin_thrashing() {
    let mut backend = Residentes::nuevo();
    let mut s = Streamer::new_lit(2, WorldKind::VerticalBiomes, 20_261_027, 1);
    asentar(&mut s, &mut backend, [16.0, y_de_seccion(12), 16.0]);
    let retiradas_iniciales = backend.retiradas;

    // Una sección arriba: la ventana crece, no se retira nada (histéresis).
    asentar(&mut s, &mut backend, [16.0, y_de_seccion(13), 16.0]);
    assert_eq!(s.resident_range(), Some((10, 15)));
    assert_eq!(backend.retiradas, retiradas_iniciales);
    // Bajar de nuevo no vuelve a mallar nada ya residente.
    let subidas = backend.subidas;
    asentar(&mut s, &mut backend, [16.0, y_de_seccion(12), 16.0]);
    assert_eq!(s.resident_range(), Some((10, 15)));
    assert_eq!(
        backend.subidas, subidas,
        "sin remallar al bajar una sección"
    );

    // Tres secciones más arriba: lo de abajo sale.
    asentar(&mut s, &mut backend, [16.0, y_de_seccion(16), 16.0]);
    let (lo, hi) = s.resident_range().unwrap();
    assert_eq!((lo, hi), (13, 18));
    let (min, max) = rango(&backend);
    assert!(
        min >= lo && max <= hi,
        "malla {min}..{max} fuera de {lo}..{hi}"
    );
    assert!(backend.retiradas > retiradas_iniciales);
    for key in &backend.secciones {
        assert!(s.light.snapshot(*key).is_some());
    }
}

#[test]
fn en_el_borde_del_mundo_la_ventana_se_recorta() {
    let mut backend = Residentes::nuevo();
    let mut s = Streamer::new_lit(2, WorldKind::VerticalBiomes, 20_261_027, 1);
    asentar(&mut s, &mut backend, [16.0, y_de_seccion(24), 16.0]);
    assert_eq!(s.resident_range(), Some((22, 24)));
    let mut abajo = Residentes::nuevo();
    let mut s = Streamer::new_lit(2, WorldKind::VerticalBiomes, 20_261_027, 1);
    asentar(&mut s, &mut abajo, [16.0, y_de_seccion(-8), 16.0]);
    assert_eq!(s.resident_range(), Some((-8, -6)));
}

#[test]
fn los_mundos_clasicos_siguen_con_la_columna_completa() {
    let mut backend = Residentes::nuevo();
    let mut s = Streamer::new_lit(2, WorldKind::Plain, 42, 1);
    asentar(&mut s, &mut backend, [16.0, 40.0, 16.0]);
    assert_eq!(s.resident_range(), Some((0, 2)));
    assert!(s.light_band.values().all(|band| *band == (0, 2)));
}

#[test]
fn la_ventana_se_puede_ensanchar() {
    let mut backend = Residentes::nuevo();
    let mut s =
        Streamer::new_lit(2, WorldKind::VerticalBiomes, 20_261_027, 1).with_vertical_window(7);
    asentar(&mut s, &mut backend, [16.0, y_de_seccion(12), 16.0]);
    assert_eq!(s.resident_range(), Some((9, 15)));
}

/// Luz de todas las secciones guardadas en las dos instancias, comparada celda a celda.
fn misma_luz_en_comun(a: &Streamer, b: &Streamer) -> usize {
    let mut comparadas = 0;
    for (col, &(lo, hi)) in &a.light_band {
        let Some(&(blo, bhi)) = b.light_band.get(col) else {
            continue;
        };
        for sy in lo.max(blo)..=hi.min(bhi) {
            let n = [col[0], sy, col[1]];
            let la = a.light.snapshot(n).expect("banda sin luz en a");
            let lb = b.light.snapshot(n).expect("banda sin luz en b");
            assert_eq!(la.light(), lb.light(), "luz distinta en {n:?}");
            comparadas += 1;
        }
    }
    comparadas
}

#[test]
fn mover_la_ventana_solo_propaga_lo_que_falta_y_da_la_misma_luz() {
    let mut backend = Residentes::nuevo();
    let mut s = Streamer::new_lit(2, WorldKind::VerticalBiomes, 20_261_027, 1);
    asentar(&mut s, &mut backend, [16.0, y_de_seccion(12), 16.0]);
    let antes = (s.stats.light_columns, s.stats.light_volume_sections);

    // Una sección arriba: la necesidad crece en una sección (17 → núcleo 1 + 2 de halo).
    asentar(&mut s, &mut backend, [16.0, y_de_seccion(13), 16.0]);
    let columnas = s.stats.light_columns - antes.0;
    let volumen = s.stats.light_volume_sections - antes.1;
    assert!(columnas > 0, "la ventana nueva debe pedir luz");
    assert!(
        volumen <= columnas * 3,
        "incremental: {volumen} secciones de volumen para {columnas} columnas (entera serían {})",
        columnas * 10
    );

    // Varias subidas y una bajada; después se compara con un streamer nuevo asentado allí.
    for sy in [15, 17, 16] {
        asentar(&mut s, &mut backend, [16.0, y_de_seccion(sy), 16.0]);
    }
    let mut fresco_backend = Residentes::nuevo();
    let mut fresco = Streamer::new_lit(2, WorldKind::VerticalBiomes, 20_261_027, 1);
    asentar(
        &mut fresco,
        &mut fresco_backend,
        [16.0, y_de_seccion(16), 16.0],
    );
    let comparadas = misma_luz_en_comun(&s, &fresco);
    assert!(comparadas > 50, "solo {comparadas} secciones en común");

    // La banda guardada no crece sin límite: lo necesario ± LIGHT_KEEP.
    let (need_lo, need_hi) = s.light_need();
    for (col, &(lo, hi)) in &s.light_band {
        assert!(
            lo >= need_lo - LIGHT_KEEP && hi <= need_hi + LIGHT_KEEP,
            "banda {lo}..={hi} de {col:?} fuera de {need_lo}..={need_hi} ± {LIGHT_KEEP}"
        );
    }
    assert_eq!(
        s.light_sections(),
        s.light_band
            .values()
            .map(|(lo, hi)| (hi - lo + 1) as usize)
            .sum()
    );
}

#[test]
fn las_secciones_uniformes_de_luz_comparten_memoria() {
    let mut backend = Residentes::nuevo();
    let mut s = Streamer::new_lit(2, WorldKind::VerticalBiomes, 20_261_027, 1);
    asentar(&mut s, &mut backend, [16.0, y_de_seccion(16), 16.0]);
    let logicos = s.light_bytes();
    let fisicos = s.light_physical_bytes();
    println!("luz: {logicos} B lógicos, {fisicos} B físicos");
    assert!(
        fisicos < logicos,
        "el aire sobre el terreno debe compartirse"
    );
}

/// Busca cerca del origen una columna cuyo suelo queda bajo el mar (hay agua generada).
fn columna_con_mar() -> [f32; 3] {
    for r in 0..64 {
        for (dx, dz) in [(1, 0), (0, 1), (-1, 0), (0, -1)] {
            let x = 16 + dx * r * 32;
            let z = 16 + dz * r * 32;
            let suelo = vx_core::gen::height_at(WorldKind::VerticalBiomes, x, z, 20_261_027);
            if suelo < vx_core::gen::biome::SEA_LEVEL - 8 {
                return [x as f32, y_de_seccion(12), z as f32];
            }
        }
    }
    panic!("no hay mar cerca del origen con esta semilla");
}

#[test]
fn el_agua_sigue_la_ventana_y_espera_a_su_luz() {
    let mut backend = Residentes::nuevo();
    let mut s = Streamer::new_lit(2, WorldKind::VerticalBiomes, 20_261_027, 1);
    s.enable_water(&mut backend).expect("agua");
    let mar = columna_con_mar();
    asentar(&mut s, &mut backend, mar);
    assert!(
        !backend.agua.is_empty(),
        "a nivel del mar debe haber agua mallada"
    );
    let (lo, hi) = s.resident_range().unwrap();
    for key in &backend.agua {
        assert!(
            key[1] >= lo && key[1] <= hi,
            "agua {key:?} fuera de {lo}..={hi}"
        );
        assert!(s.light.snapshot(*key).is_some(), "agua {key:?} sin luz");
    }

    // Muy por encima del mar: ni terreno ni agua de sy 12.
    asentar(&mut s, &mut backend, [mar[0], y_de_seccion(22), mar[2]]);
    let (lo, hi) = s.resident_range().unwrap();
    assert!(lo > 12);
    assert!(
        backend.agua.iter().all(|key| key[1] >= lo && key[1] <= hi),
        "queda agua flotando fuera de la ventana: {:?}",
        backend.agua
    );

    // Al volver, el agua vuelve.
    asentar(&mut s, &mut backend, mar);
    assert!(backend.agua.iter().any(|key| key[1] == 12));
}
