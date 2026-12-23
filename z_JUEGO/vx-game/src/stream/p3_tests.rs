//! F8-P3: anclas de máquina en el streamer (sin GPU).
//!
//! Un backend que solo cuenta subidas y retiradas sustituye a la GPU y se bombea `update`
//! hasta que el streaming se asienta. Cubre la aceptación de P3:
//!
//! * sin anclas de máquina el objetivo es **exactamente** el disco de la cámara (el
//!   comportamiento de siempre);
//! * con un ancla de máquina su zona sigue cargada aunque la cámara se aleje ≥ 20 columnas;
//! * al quitar el ancla, su zona se descarga.

use std::time::{Duration, Instant};

use super::*;
use vx_core::sim::schedule::{fixed_of_column, Anchor, AnchorKind};
use vx_render::{BackendInfo, Camera, FrameStats, RenderError};

/// Backend mínimo: cuenta lo que el streamer sube y retira.
struct Residentes {
    info: BackendInfo,
    subidas: u64,
    retiradas: u64,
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
            subidas: 0,
            retiradas: 0,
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
        _key: SectionKey,
        _vertices: &[MeshVertex],
        _indices: &[u32],
    ) -> Result<(), RenderError> {
        self.subidas += 1;
        Ok(())
    }
    fn remove_section(&mut self, _key: SectionKey) {
        self.retiradas += 1;
    }
    fn resident_sections(&self) -> usize {
        0
    }
    fn set_camera(&mut self, _camera: Camera) {}
    fn render(&mut self, _t: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}

/// Bombea `update` hasta que no queda trabajo de generación ni de malla (o vence el tiempo).
fn asentar(s: &mut Streamer, backend: &mut Residentes, camara: [f32; 3]) {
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

/// Posición de cámara en el centro de una columna.
fn camara_de(col: Coord2) -> [f32; 3] {
    [(col[0] * 32 + 16) as f32, 40.0, (col[1] * 32 + 16) as f32]
}

fn objetivo_ordenado(s: &Streamer) -> Vec<Coord2> {
    let mut columns: Vec<Coord2> = s.target.iter().copied().collect();
    columns.sort_unstable();
    columns
}

/// Sin anclas de máquina, el objetivo y la descarga son exactamente los de antes.
#[test]
fn sin_anclas_el_objetivo_es_el_disco_de_la_camara() {
    let mut backend = Residentes::nuevo();
    let mut s = Streamer::new(2, WorldKind::Plain, 20_261_027, 1);
    asentar(&mut s, &mut backend, camara_de([0, 0]));
    assert_eq!(s.anchor_count(), 0);
    let esperado = disco([0, 0], s.radius + 2);
    assert_eq!(objetivo_ordenado(&s), esperado, "objetivo de siempre");
    for col in &esperado {
        assert!(s.loaded_cols.contains(col), "columna {col:?} sin cargar");
    }

    // La cámara se aleja 20 columnas: el objetivo se mueve y lo viejo se descarga.
    asentar(&mut s, &mut backend, camara_de([20, 0]));
    assert_eq!(s.center_col, [20, 0]);
    assert_eq!(objetivo_ordenado(&s), disco([20, 0], s.radius + 2));
    assert!(
        !s.versions.contains_key(&[0, 0]),
        "la columna vieja tiene que descargarse"
    );
}

/// El objetivo es la **unión** del disco de la cámara y del ancla de máquina.
#[test]
fn el_objetivo_es_la_union_de_los_discos() {
    let mut backend = Residentes::nuevo();
    let mut s = Streamer::new(2, WorldKind::Plain, 20_261_027, 1);
    let ancla = Anchor::new(
        7,
        AnchorKind::Machine,
        [fixed_of_column(0), 0, fixed_of_column(0)],
        2,
    );
    assert!(s.add_anchor(ancla));
    assert_eq!(s.anchor_count(), 1);
    asentar(&mut s, &mut backend, camara_de([40, 0]));

    let mut union = disco([40, 0], s.radius + 2);
    union.extend(disco([0, 0], 2 + 2));
    union.sort_unstable();
    assert_eq!(objetivo_ordenado(&s), union, "unión de los dos discos");
    // La prioridad de carga y malla sigue siendo la distancia a la cámara (F8-P3 no la
    // cambia): la columna de la cámara va antes que la del ancla en la lista de faltantes.
    let posicion = |col: Coord2| {
        s.missing_cols
            .iter()
            .position(|candidate| *candidate == col)
    };
    let camara = posicion([40, 0]).expect("columna de la cámara en la lista");
    let ancla_lejos = posicion([0, 0]).expect("columna del ancla en la lista");
    assert!(camara < ancla_lejos, "la cámara manda en la prioridad");
}

/// Aceptación: con un ancla de máquina en (0,0), la cámara se aleja ≥ 20 columnas y la zona
/// del ancla sigue cargada; al quitar el ancla, esa zona se descarga.
#[test]
fn un_ancla_de_maquina_mantiene_su_zona_cargada() {
    let mut backend = Residentes::nuevo();
    let mut s = Streamer::new(2, WorldKind::Plain, 20_261_027, 1);
    let ancla = Anchor::new(
        7,
        AnchorKind::Machine,
        [fixed_of_column(0), 0, fixed_of_column(0)],
        2,
    );
    assert!(s.add_anchor(ancla));

    // Cámara ya lejos (columna 40): la zona del ancla tiene que cargarse igualmente.
    asentar(&mut s, &mut backend, camara_de([40, 0]));
    let zonas = s.anchor_zones();
    assert_eq!(zonas.len(), 1);
    assert_eq!(zonas[0].id, 7);
    assert!(
        zonas[0].total >= 25,
        "el disco radio+2 del ancla tiene columnas: {}",
        zonas[0].total
    );
    assert_eq!(
        zonas[0].loaded, zonas[0].total,
        "la zona del ancla se carga con la cámara lejos"
    );
    let zona = disco([0, 0], 2 + 2);
    for col in &zona {
        assert!(
            s.loaded_cols.contains(col),
            "columna {col:?} del ancla sin cargar"
        );
    }

    // La cámara se aleja 20 columnas más: la zona del ancla sigue cargada.
    asentar(&mut s, &mut backend, camara_de([60, 0]));
    assert_eq!(s.center_col, [60, 0]);
    assert!(
        Streamer::column_distance([0, 0], s.center_col)
            > (s.radius + 3) as u32 * (s.radius + 3) as u32,
        "la zona del ancla está fuera del radio de descarga de la cámara"
    );
    for col in &zona {
        assert!(
            s.loaded_cols.contains(col),
            "columna {col:?} del ancla sin cargar"
        );
    }
    let zonas = s.anchor_zones();
    assert_eq!(zonas[0].loaded, zonas[0].total, "la zona sigue completa");

    // Al quitar el ancla, su zona se descarga (ya no la pide nadie).
    assert!(s.remove_anchor(7));
    assert!(!s.remove_anchor(7), "quitar dos veces no hace nada");
    asentar(&mut s, &mut backend, camara_de([60, 0]));
    assert!(s.anchor_zones().is_empty());
    for col in &zona {
        assert!(
            !s.loaded_cols.contains(col),
            "columna {col:?} del ancla se tenía que descargar"
        );
        assert!(!s.versions.contains_key(col));
    }
}

/// El ancla del jugador es la cámara: registrar otra no tiene efecto.
#[test]
fn el_ancla_del_jugador_no_se_registra() {
    let mut s = Streamer::new(1, WorldKind::Plain, 1, 1);
    let jugador = Anchor::new(0, AnchorKind::Player, [0, 0, 0], 8);
    assert!(!s.add_anchor(jugador));
    assert_eq!(s.anchor_count(), 0);
    assert!(!s.remove_anchor(0));
}

/// Varias anclas a la vez y **mover** una (reinsertar el mismo id): cada zona se mantiene
/// por su cuenta y la vieja se suelta cuando el ancla se muda.
#[test]
fn varias_anclas_y_mover_una_mantiene_solo_sus_zonas() {
    let mut backend = Residentes::nuevo();
    let mut s = Streamer::new(2, WorldKind::Plain, 20_261_027, 1);
    // Dos anclas lejos de la cámara y entre sí.
    for (id, col) in [(11u64, [0, 0]), (12, [30, 0])] {
        let ancla = Anchor::new(
            id,
            AnchorKind::Machine,
            [fixed_of_column(col[0]), 0, fixed_of_column(col[1])],
            1,
        );
        assert!(s.add_anchor(ancla), "ancla {id}");
    }
    assert_eq!(s.anchor_count(), 2);
    asentar(&mut s, &mut backend, camara_de([60, 0]));
    let zonas = s.anchor_zones();
    assert_eq!(zonas.len(), 2);
    for zona in &zonas {
        assert_eq!(
            zona.loaded, zona.total,
            "zona del ancla {} completa",
            zona.id
        );
    }
    let zona_11 = disco([0, 0], 1 + 2);
    let zona_12 = disco([30, 0], 1 + 2);
    for col in zona_11.iter().chain(zona_12.iter()) {
        assert!(s.loaded_cols.contains(col), "columna {col:?} sin cargar");
    }

    // Mover el ancla 12 a otra columna lejos: su zona vieja se suelta y la nueva se carga;
    // la del ancla 11 no se toca.
    let nueva = [10, 40];
    let movida = Anchor::new(
        12,
        AnchorKind::Machine,
        [fixed_of_column(nueva[0]), 0, fixed_of_column(nueva[1])],
        1,
    );
    assert!(s.add_anchor(movida), "mover reutiliza el id");
    assert_eq!(s.anchor_count(), 2, "mover no duplica");
    asentar(&mut s, &mut backend, camara_de([60, 0]));
    let zonas = s.anchor_zones();
    assert_eq!(zonas.len(), 2);
    for zona in &zonas {
        assert_eq!(
            zona.loaded, zona.total,
            "zona del ancla {} completa",
            zona.id
        );
    }
    let zona_12_nueva = disco(nueva, 1 + 2);
    for col in &zona_12_nueva {
        assert!(
            s.loaded_cols.contains(col),
            "columna {col:?} de la zona nueva"
        );
    }
    for col in &zona_11 {
        assert!(s.loaded_cols.contains(col), "la otra ancla no se mueve");
    }
    // Las columnas de la zona vieja que no toca nadie se descargan.
    for col in &zona_12 {
        if !zona_11.contains(col) {
            assert!(
                !s.loaded_cols.contains(col),
                "columna {col:?} de la zona vieja"
            );
        }
    }
}
