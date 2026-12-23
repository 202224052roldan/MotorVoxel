//! Pruebas del streamer: vigencia de las peticiones entre vidas de una columna.
//!
//! Sin GPU: [`BackendFalso`] cuenta subidas/descargas y captura los vértices. Los escenarios fijan
//! `max_results = 0` para no depender de cuándo termina un worker; los resultados se
//! inyectan por `Streamer::apply_result`, la misma ruta de aceptación que usa `update`.

use super::*;
use vx_core::{BlockId, Section, DIRT, STONE};
use vx_render::{BackendInfo, Camera, FrameStats, RenderError};

#[path = "readiness_tests.rs"]
mod readiness_tests;

/// Backend de mentira: captura lo que el streamer le pide, sin dibujar.
struct BackendFalso {
    info: BackendInfo,
    subidas: u32,
    descargas: u32,
    residentes: usize,
    vertices: Vec<MeshVertex>,
}

impl BackendFalso {
    fn nuevo() -> Self {
        Self {
            info: BackendInfo {
                name: String::from("falso"),
                backend: String::from("ninguno"),
                device_type: String::from("cpu"),
                max_texture_dim: 0,
                max_array_layers: 0,
            },
            subidas: 0,
            descargas: 0,
            residentes: 0,
            vertices: Vec::new(),
        }
    }
}

impl RenderBackend for BackendFalso {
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
        vertices: &[MeshVertex],
        _indices: &[u32],
    ) -> Result<(), RenderError> {
        self.subidas += 1;
        self.residentes += 1;
        self.vertices = vertices.to_vec();
        Ok(())
    }

    fn remove_section(&mut self, _key: SectionKey) {
        self.descargas += 1;
        self.residentes = self.residentes.saturating_sub(1);
    }

    fn resident_sections(&self) -> usize {
        self.residentes
    }

    fn set_camera(&mut self, _camera: Camera) {}

    fn render(&mut self, _t: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}

#[test]
fn cambiar_el_radio_rehace_el_objetivo_sin_recrear_el_streamer() {
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 2);
    let mut backend = BackendFalso::nuevo();
    s.update(&mut backend, [16.0, 16.0, 16.0], 0, 0);
    let antes = s.target.len();
    assert_eq!(s.mesh_half(), DEFAULT_MESH_HALF);

    s.set_radius(4, 3);
    s.update(&mut backend, [16.0, 16.0, 16.0], 0, 0);
    assert!(
        s.target.len() > antes,
        "el radio mayor debe ampliar el objetivo: {} -> {}",
        antes,
        s.target.len()
    );
    assert_eq!(s.mesh_half(), 1, "la ventana vertical también se actualiza");
}

#[test]
fn el_streamer_sube_capas_por_cara_y_conserva_32_bytes_por_quad() {
    let mut backend = BackendFalso::nuevo();
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.versions.insert([-2, 3], 21);
    let quads = [0, 2, 3]
        .map(|dir| vx_mesh::Quad {
            x: 0,
            y: 0,
            z: 0,
            w: 8,
            h: 4,
            dir,
            block: vx_core::GRASS,
        })
        .to_vec();
    assert!(s.apply_result(
        &mut backend,
        JobResult::SectionMeshed {
            coord: [-2, 1, 3],
            version: 21,
            quads,
            elapsed_us: 0,
        }
    ));
    assert_eq!(backend.subidas, 1);
    assert_eq!(backend.vertices.len() * MeshVertex::SIZE, 3 * 32);
    for (face, (normal, layer)) in [(0, 3), (2, 2), (3, 1)].into_iter().enumerate() {
        for vertex in &backend.vertices[face * 4..face * 4 + 4] {
            assert_eq!(vertex.meta >> 13, normal);
            assert_eq!(vertex.meta & 0x1FFF, layer);
            assert!(vertex.pos.into_iter().all(|p| p <= 32));
        }
    }
}

#[test]
fn un_material_sin_capa_no_se_sube_ni_se_cuenta_como_malla_aplicada() {
    let mut backend = BackendFalso::nuevo();
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.versions.insert([0, 0], 1);
    assert!(!s.apply_result(
        &mut backend,
        JobResult::SectionMeshed {
            coord: [0, 1, 0],
            version: 1,
            quads: vec![vx_mesh::Quad {
                x: 0,
                y: 0,
                z: 0,
                w: 1,
                h: 1,
                dir: 0,
                block: 17
            }],
            elapsed_us: 0,
        }
    ));
    assert_eq!(backend.subidas, 0);
    assert_eq!(s.stats.sections_meshed, 0);
}

/// Tres secciones uniformes del bloque dado: basta para que la aceptación de generación
/// las inserte y para distinguir qué vida de la columna dejó sus datos en el mapa.
fn secciones_de(bloque: BlockId) -> Vec<Arc<Section>> {
    (0..COLUMN_HEIGHT)
        .map(|_| Arc::new(Section::uniform(bloque)))
        .collect()
}

/// Deja el streamer de vuelta en la columna [0,0] tras un ciclo salir/volver y devuelve
/// las identidades de la vida anterior y de la vigente.
fn streamer_tras_salir_y_volver(backend: &mut BackendFalso) -> (Streamer, u64, u64) {
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    // Margen de trabajos en vuelo: el escenario no depende de la velocidad del worker.
    s.set_inflight_mult(8);

    s.update(backend, [0.0, 0.0, 0.0], 1, 0);
    let vieja = s.versions[&[0, 0]];

    // Alejarse más allá del radio de descarga: la columna sale del mapa de vigencia.
    s.update(backend, [3200.0, 0.0, 0.0], 0, 0);
    assert!(
        !s.versions.contains_key(&[0, 0]),
        "una columna descargada no debe conservar su identidad"
    );

    s.update(backend, [0.0, 0.0, 0.0], 1, 0);
    let nueva = s.versions[&[0, 0]];
    assert_ne!(
        vieja, nueva,
        "el escenario debe producir identidades distintas"
    );
    (s, vieja, nueva)
}

/// Escenario determinista del defecto: descargar una columna y volver a pedirla no
/// puede reutilizar la identidad de la petición anterior (ABA).
#[test]
fn al_salir_y_volver_no_se_reutiliza_la_identidad_de_peticion() {
    let mut backend = BackendFalso::nuevo();
    let (_s, vieja, nueva) = streamer_tras_salir_y_volver(&mut backend);
    assert!(
        nueva > vieja,
        "la identidad vigente debe ser posterior a la vieja: vieja={vieja} nueva={nueva}"
    );
}

/// Un resultado de generación de la vida anterior se descarta; el de la petición
/// vigente sí se aplica.
#[test]
fn generacion_antigua_no_reemplaza_los_datos_vigentes() {
    let mut backend = BackendFalso::nuevo();
    let (mut s, vieja, nueva) = streamer_tras_salir_y_volver(&mut backend);

    // Resultado tardío de la vida anterior, con contenido distinto del vigente.
    let antigua = s.apply_result(
        &mut backend,
        JobResult::ColumnGenerated {
            col: [0, 0],
            version: vieja,
            sections: secciones_de(DIRT),
            elapsed_us: 0,
        },
    );
    assert!(
        !antigua,
        "un resultado de la vida anterior no puede aceptarse"
    );
    assert!(
        s.loaded.is_empty(),
        "el resultado viejo no debe cargar datos"
    );
    assert_eq!(s.stats.columns_loaded, 0);
    assert_eq!(s.pending_mesh.len(), 0);

    let vigente = s.apply_result(
        &mut backend,
        JobResult::ColumnGenerated {
            col: [0, 0],
            version: nueva,
            sections: secciones_de(STONE),
            elapsed_us: 0,
        },
    );
    assert!(vigente, "la petición vigente sí debe aplicarse");
    assert_eq!(s.loaded.len(), COLUMN_HEIGHT as usize);
    assert_eq!(s.stats.columns_loaded, 1);

    // Un segundo tardío de la vida anterior tampoco puede reemplazar lo ya aplicado.
    let tardia = s.apply_result(
        &mut backend,
        JobResult::ColumnGenerated {
            col: [0, 0],
            version: vieja,
            sections: secciones_de(DIRT),
            elapsed_us: 0,
        },
    );
    assert!(
        !tardia,
        "un tardío posterior sigue siendo de la vida anterior"
    );
    assert_eq!(s.stats.columns_loaded, 1, "no debe contarse dos veces");
    for sy in 0..COLUMN_HEIGHT {
        assert_eq!(
            s.loaded[&[0, sy, 0]].get(0, 0, 0),
            STONE,
            "el tardío no debe reemplazar los datos vigentes"
        );
    }
}

/// Un meshing de la vida anterior no sube geometría; el de la petición vigente sí.
#[test]
fn meshing_antiguo_no_sube_geometria_al_backend() {
    let mut backend = BackendFalso::nuevo();
    let (mut s, vieja, nueva) = streamer_tras_salir_y_volver(&mut backend);
    // coord = [x, y, z]; la columna de [0,0] es la clave [x, z] = [0, 0].
    let coord = [0, 1, 0];

    let antigua = s.apply_result(
        &mut backend,
        JobResult::SectionMeshed {
            coord,
            version: vieja,
            quads: Vec::new(),
            elapsed_us: 0,
        },
    );
    assert!(
        !antigua,
        "un meshing de la vida anterior no puede aceptarse"
    );
    assert_eq!(
        backend.subidas, 0,
        "no puede subirse geometría de una vida anterior"
    );
    assert_eq!(s.stats.sections_meshed, 0);

    let vigente = s.apply_result(
        &mut backend,
        JobResult::SectionMeshed {
            coord,
            version: nueva,
            quads: Vec::new(),
            elapsed_us: 0,
        },
    );
    assert!(vigente, "el meshing vigente sí debe aplicarse");
    assert_eq!(backend.subidas, 1);
    assert_eq!(s.stats.sections_meshed, 1);

    // Un tardío posterior tampoco puede volver a subir geometría de la vida anterior.
    let tardia = s.apply_result(
        &mut backend,
        JobResult::SectionMeshed {
            coord,
            version: vieja,
            quads: Vec::new(),
            elapsed_us: 0,
        },
    );
    assert!(!tardia);
    assert_eq!(backend.subidas, 1, "no puede subirse geometría vieja");
    assert_eq!(s.stats.sections_meshed, 1);
}

/// Varios ciclos de salir/volver con más de una columna: ninguna identidad se repite y
/// no queda una entrada por cada columna visitada.
#[test]
fn varios_ciclos_y_columnas_no_reutilizan_identidades() {
    let mut backend = BackendFalso::nuevo();
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.set_inflight_mult(8);

    // 4 ciclos × 2 peticiones = 8, el tope de trabajos en vuelo de este escenario.
    let mut vistas: Vec<u64> = Vec::new();
    for ciclo in 0..4 {
        s.update(&mut backend, [0.0, 0.0, 0.0], 2, 0);
        assert_eq!(s.versions.len(), 2, "ciclo {ciclo}: faltan peticiones");
        let actuales: Vec<u64> = s.versions.values().copied().collect();
        let distintas: HashSet<u64> = actuales.iter().copied().collect();
        assert_eq!(
            distintas.len(),
            actuales.len(),
            "ciclo {ciclo}: dos columnas compartieron identidad"
        );
        for &v in &actuales {
            assert!(
                !vistas.contains(&v),
                "ciclo {ciclo}: identidad reutilizada ({v})"
            );
        }

        // Salir de la zona: no puede quedar una entrada por cada columna visitada.
        s.update(&mut backend, [3200.0, 0.0, 0.0], 0, 0);
        assert!(
            s.versions.is_empty(),
            "ciclo {ciclo}: quedó historial de columnas descargadas"
        );
        assert!(s.loaded.is_empty());
        assert_eq!(s.stats.columns, 0);
        vistas.extend(actuales);
    }
}

/// Contador agotado: no se emiten identidades nuevas ni se envuelve a una antigua.
#[test]
fn contador_agotado_no_reemite_identidades_antiguas() {
    let mut backend = BackendFalso::nuevo();
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.set_inflight_mult(8);

    s.update(&mut backend, [0.0, 0.0, 0.0], 1, 0);
    let vieja = s.versions[&[0, 0]];

    // Borde del contador: la siguiente petición consume u64::MAX; después ya no hay más.
    s.next_request_id = u64::MAX - 1;
    s.update(&mut backend, [3200.0, 0.0, 0.0], 0, 0);
    s.update(&mut backend, [0.0, 0.0, 0.0], 1, 0);
    assert_eq!(s.versions[&[0, 0]], u64::MAX);

    s.update(&mut backend, [3200.0, 0.0, 0.0], 0, 0);
    assert!(s.versions.is_empty());
    s.update(&mut backend, [0.0, 0.0, 0.0], 1, 0);
    assert!(
        s.versions.is_empty(),
        "agotado el contador no puede emitir identidad"
    );

    // La vida vieja sigue rechazándose: no hay reutilización silenciosa.
    let aplicado = s.apply_result(
        &mut backend,
        JobResult::ColumnGenerated {
            col: [0, 0],
            version: vieja,
            sections: secciones_de(STONE),
            elapsed_us: 0,
        },
    );
    assert!(!aplicado);
    assert!(s.loaded.is_empty());
}

fn cargar_paisaje(s: &mut Streamer, backend: &mut BackendFalso, col: Coord2) {
    s.versions.insert(col, 1);
    assert!(s.apply_result(
        backend,
        JobResult::ColumnGenerated {
            col,
            version: 1,
            sections: vx_core::gen::generate_column(WorldKind::Scenic, col[0], col[1], 20261027)
                .into_iter()
                .map(Arc::new)
                .collect(),
            elapsed_us: 0,
        }
    ));
}

#[test]
fn paisaje_invalida_y_descarga_las_ocho_secciones_de_sus_columnas() {
    let mut backend = BackendFalso::nuevo();
    let mut s = Streamer::new(1, WorldKind::Scenic, 20261027, 1);
    cargar_paisaje(&mut s, &mut backend, [1, 0]);
    s.pending_mesh.clear();
    cargar_paisaje(&mut s, &mut backend, [0, 0]);
    assert_eq!(s.loaded.len(), 16);
    assert!(
        s.pending_mesh.contains(&[1, 7, 0]),
        "el vecino alto debe invalidarse al cargar"
    );
    s.pending_mesh.clear();
    // La columna 0 queda a distancia 5; la 1 sigue en el margen de descarga (4).
    s.update(&mut backend, [160.0, 0.0, 0.0], 0, 0);
    assert_eq!(s.loaded.len(), 8);
    assert_eq!(backend.descargas, 8);
    assert!(s.loaded.keys().all(|key| key[0] == 1));
    assert!(
        s.pending_mesh.contains(&[1, 7, 0]),
        "el vecino alto debe invalidarse al salir"
    );
    s.update(&mut backend, [3200.0, 0.0, 0.0], 0, 0);
    assert!(s.loaded.is_empty());
    assert_eq!(backend.descargas, 16);
}

#[test]
fn paisaje_conserva_cincel_y_piezas_f6_entre_columnas_y_sobre_96_bloques() {
    use vx_core::boxels::Shape;
    let mut backend = BackendFalso::nuevo();
    let mut s = Streamer::new(1, WorldKind::Scenic, 20261027, 1);
    cargar_paisaje(&mut s, &mut backend, [0, 0]);
    cargar_paisaje(&mut s, &mut backend, [1, 0]);
    let base = s.loaded[&[0, 3, 0]].clone();
    // Cruza x=32 e y=128, ambos límites de sección. Son medidas y anclajes pares.
    let origin = [31 * 16 + 14, 127 * 16 + 14, 0];
    let shape = Shape::rectangular([4; 3]).unwrap();
    s.erase_shape(origin, &shape).unwrap();
    s.place_shape(origin, &shape, vx_core::ROCK).unwrap();
    assert!(
        Arc::ptr_eq(&base, &s.loaded[&[0, 3, 0]]),
        "el terreno base no se modifica"
    );
    for key in [[0, 3, 0], [1, 3, 0], [0, 4, 0], [1, 4, 0]] {
        assert!(s.edits.snapshot(key).is_some());
        assert!(s.pending_mesh.contains(&key));
        assert_ne!(s.mesh_revision(key), 0);
    }
    let point = [31.95, 128.05, 0.05];
    assert_eq!(
        s.select_shape(point, [0., -1., 0.]).unwrap().block,
        vx_core::ROCK
    );
    s.update(&mut backend, [3200., 0., 0.], 0, 0);
    assert!(s.loaded.is_empty());
    cargar_paisaje(&mut s, &mut backend, [0, 0]);
    cargar_paisaje(&mut s, &mut backend, [1, 0]);
    assert_eq!(
        s.select_shape(point, [0., -1., 0.]).unwrap().block,
        vx_core::ROCK
    );
    s.erase_shape(origin, &shape).unwrap();
    assert_eq!(
        s.edits.sample([31, 128, 0], [7, 0, 0], vx_core::ROCK),
        vx_core::AIR
    );
}
