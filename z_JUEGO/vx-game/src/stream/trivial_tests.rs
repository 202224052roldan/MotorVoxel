//! F13-P8a: secciones trivialmente vacías.
//!
//! Escenarios sin GPU: las columnas se inyectan por `apply_result` (la misma ruta de
//! aceptación que usa `update`) y el backend guarda los bytes subidos. La equivalencia se
//! comprueba con la cámara asentada: las mallas **con geometría** de la ruta con regla y de
//! la ruta sin regla tienen que ser idénticas byte a byte.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::*;
use vx_core::boxels::Shape;
use vx_core::light::LightSection;
use vx_core::{BlockId, Section, AIR, STONE};
use vx_render::{BackendInfo, Camera, FrameStats, RenderError};

/// Backend que guarda los bytes exactos de la última malla subida por sección.
///
/// Una entrada vacía es una malla sin geometría (el streamer de antes la subía igual).
struct Registro {
    info: BackendInfo,
    subidas: BTreeMap<[i32; 3], Vec<u8>>,
    /// Llamadas de subida, incluidas las vacías.
    llamadas: u64,
    retiradas: u64,
}

impl Registro {
    fn nuevo() -> Self {
        Self {
            info: BackendInfo {
                name: String::from("registro"),
                backend: String::from("ninguno"),
                device_type: String::from("cpu"),
                max_texture_dim: 0,
                max_array_layers: 0,
            },
            subidas: BTreeMap::new(),
            llamadas: 0,
            retiradas: 0,
        }
    }

    fn guardar(&mut self, key: SectionKey, bytes: Vec<u8>) {
        self.llamadas += 1;
        self.subidas.insert(key.0, bytes);
    }

    /// Solo las mallas con geometría: las que se ven. Comparar esto es la equivalencia.
    fn con_geometria(&self) -> BTreeMap<[i32; 3], Vec<u8>> {
        self.subidas
            .iter()
            .filter(|(_, bytes)| !bytes.is_empty())
            .map(|(key, bytes)| (*key, bytes.clone()))
            .collect()
    }
}

/// Bytes de un vértice legacy (8 B) y de un índice (4 B), en orden de subida.
fn bytes_planos(vertices: &[MeshVertex], indices: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vertices.len() * MeshVertex::SIZE + indices.len() * 4);
    for vertex in vertices {
        for value in vertex.pos {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&vertex.meta.to_le_bytes());
    }
    for index in indices {
        out.extend_from_slice(&index.to_le_bytes());
    }
    out
}

/// Bytes de un vértice iluminado (12 B) y de un índice (4 B), en orden de subida.
fn bytes_iluminados(vertices: &[LitVertex], indices: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vertices.len() * LitVertex::SIZE + indices.len() * 4);
    for vertex in vertices {
        out.extend_from_slice(&bytes_planos(&[vertex.mesh()], &[]));
        out.extend_from_slice(&vertex.light_bits().to_le_bytes());
        out.extend_from_slice(&vertex.pad().to_le_bytes());
    }
    for index in indices {
        out.extend_from_slice(&index.to_le_bytes());
    }
    out
}

impl RenderBackend for Registro {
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
        let bytes = bytes_planos(vertices, indices);
        self.guardar(key, bytes);
        Ok(())
    }
    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        let bytes = bytes_iluminados(vertices, indices);
        self.guardar(key, bytes);
        Ok(())
    }
    fn remove_section(&mut self, key: SectionKey) {
        self.retiradas += 1;
        self.subidas.remove(&key.0);
    }
    fn resident_sections(&self) -> usize {
        self.subidas.len()
    }
    fn set_camera(&mut self, _camera: Camera) {}
    fn render(&mut self, _t: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}

fn una_quad() -> vx_mesh::Quad {
    vx_mesh::Quad {
        x: 0,
        y: 0,
        z: 0,
        w: 8,
        h: 4,
        dir: 0,
        block: vx_core::GRASS,
    }
}

/// Una columna entera del bloque dado.
fn columnas_de(bloque: BlockId) -> Vec<Arc<Section>> {
    (0..COLUMN_HEIGHT)
        .map(|_| Arc::new(Section::uniform(bloque)))
        .collect()
}

/// Primer latido con presupuesto cero: fija el objetivo de generación sin despachar nada, y
/// después le da identidad a todas sus columnas. Así lo único que puede despacharse en el
/// resto del escenario es malla: si aparece un trabajo, es de malla.
fn congelar_generacion(s: &mut Streamer) {
    s.update(&mut Registro::nuevo(), [16.0, 16.0, 16.0], 0, 0);
    let columnas: Vec<Coord2> = s.target.iter().copied().collect();
    for (indice, col) in columnas.into_iter().enumerate() {
        s.versions.insert(col, indice as u64 + 1);
    }
}

/// Inyecta la generación de una columna ya pedida (misma ruta que `update`).
fn cargar(s: &mut Streamer, backend: &mut Registro, col: Coord2, bloque: BlockId) {
    let version = s.versions[&col];
    assert!(s.apply_result(
        backend,
        JobResult::ColumnGenerated {
            col,
            version,
            sections: columnas_de(bloque),
            elapsed_us: 0,
        }
    ));
}

/// Bombea hasta que no queda nada en vuelo ni cambia nada durante un rato.
fn asentar(s: &mut Streamer, backend: &mut Registro, camara: [f32; 3]) {
    let limite = Instant::now() + Duration::from_secs(120);
    let mut quietos = 0;
    while Instant::now() < limite {
        let antes = (backend.llamadas, backend.retiradas, s.stats.jobs_done);
        s.update(backend, camara, 8, 64);
        std::thread::sleep(Duration::from_millis(2));
        let ahora = (backend.llamadas, backend.retiradas, s.stats.jobs_done);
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

/// Cámara apoyada en la superficie del terreno de la semilla de las pruebas: la ventana de
/// malla cubre el suelo, así que hay mallas con geometría de verdad y aire por encima.
fn camara_sobre_el_suelo(kind: WorldKind) -> [f32; 3] {
    let suelo = vx_core::gen::height_at(kind, 16, 16, 20_261_027);
    [16.0, suelo as f32 + 8.0, 16.0]
}

/// Carga las nueve columnas de un 3x3: la del centro queda con sus cuatro vecinas, así que
/// es la única que puede mallarse (como en el streaming real, el anillo exterior espera).
fn cargar_3x3(s: &mut Streamer, backend: &mut Registro, bloque: BlockId) {
    for dz in -1..=1 {
        for dx in -1..=1 {
            cargar(s, backend, [dx, dz], bloque);
        }
    }
}

/// Con la cámara asentada, las mallas con geometría de la ruta con regla tienen que ser las
/// mismas (byte a byte) que las de la ruta sin regla; la regla solo puede ahorrar trabajo.
fn mallas_identicas_con_y_sin_regla(crear: impl Fn() -> Streamer, camara: [f32; 3], ruta: &str) {
    let mut sin_backend = Registro::nuevo();
    let mut sin = crear().with_trivial_rule(false);
    asentar(&mut sin, &mut sin_backend, camara);

    let mut con_backend = Registro::nuevo();
    let mut con = crear();
    asentar(&mut con, &mut con_backend, camara);

    let sin_geometria = sin_backend.con_geometria();
    let con_geometria = con_backend.con_geometria();
    assert!(
        sin_geometria.len() > 10,
        "{ruta}: el escenario debe tener mallas con geometría de verdad"
    );
    assert_eq!(
        con_geometria.keys().collect::<Vec<_>>(),
        sin_geometria.keys().collect::<Vec<_>>(),
        "{ruta}: la regla pierde o inventa secciones visibles"
    );
    for (key, bytes) in &sin_geometria {
        assert_eq!(
            con_geometria.get(key),
            Some(bytes),
            "{ruta}: la malla de {key:?} cambió byte a byte"
        );
    }
    // Y la regla tiene que haber ahorrado trabajo de mallado de verdad: menos trabajos de
    // malla (las subidas vacías ya no vienen de un worker) y secciones resueltas sin él.
    assert!(
        con.stats().sections_trivial > 0,
        "{ruta}: la regla no resolvió ninguna sección"
    );
    assert!(
        con.stats().sections_meshed < sin.stats().sections_meshed,
        "{ruta}: con regla {} mallas de trabajo, sin regla {} (no se ahorró nada)",
        con.stats().sections_meshed,
        sin.stats().sections_meshed
    );
    println!(
        "[trivial] {ruta}: {} secciones triviales ({} macizas), mallas de trabajo {} -> {}",
        con.stats().sections_trivial,
        con.stats().sections_trivial_solid,
        sin.stats().sections_meshed,
        con.stats().sections_meshed
    );
}

#[test]
fn el_aire_uniforme_no_despacha_malla_y_queda_resuelto() {
    let mut backend = Registro::nuevo();
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.set_inflight_mult(8);
    let centro = [16.0, 16.0, 16.0];
    congelar_generacion(&mut s);
    cargar_3x3(&mut s, &mut backend, AIR);

    s.update(&mut backend, centro, 8, 0);
    assert_eq!(s.stats.sections_trivial, 3, "la columna del centro, entera");
    assert_eq!(
        s.stats.sections_trivial_solid, 0,
        "ninguna es interior macizo"
    );
    assert_eq!(s.stats.sections_meshed, 0);
    assert_eq!(
        s.jobs.inflight(),
        0,
        "no se despachó ningún trabajo de malla"
    );
    assert_eq!(
        backend.llamadas, 3,
        "una sola subida vacía por sección resuelta"
    );
    assert!(backend.con_geometria().is_empty());
    for sy in 0..COLUMN_HEIGHT {
        assert!(s.trivial.contains(&[0, sy, 0]));
        assert!(!s.pending_mesh.contains(&[0, sy, 0]));
    }
    assert_eq!(
        s.pending_mesh.len(),
        9 * COLUMN_HEIGHT as usize - 3,
        "las columnas del borde esperan a sus vecinas, como siempre"
    );

    // Un reencolado (luz nueva de una vecina, una columna que vuelve) reevalúa la regla
    // pero no vuelve a tocar el backend: ese trabajo repetido es el desperdicio medido.
    let subidas = backend.llamadas;
    for sy in 0..COLUMN_HEIGHT {
        s.pending_mesh.insert([0, sy, 0]);
    }
    s.update(&mut backend, centro, 8, 0);
    assert_eq!(backend.llamadas, subidas, "resolver otra vez no sube nada");
    assert_eq!(s.stats.sections_trivial, 3, "no se recuenta");
    assert!(s
        .pending_mesh
        .iter()
        .all(|coord| coord[0] != 0 || coord[2] != 0));
}

#[test]
fn el_interior_macizo_solo_se_resuelve_con_las_seis_vecinas_macizas() {
    let mut backend = Registro::nuevo();
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.set_inflight_mult(8);
    let centro = [16.0, 16.0, 16.0];
    congelar_generacion(&mut s);
    cargar_3x3(&mut s, &mut backend, STONE);
    s.update(&mut backend, centro, 8, 0);
    assert_eq!(
        s.stats.sections_trivial_solid, 1,
        "solo [0,1,0] está enterrada"
    );
    assert!(s.trivial.contains(&[0, 1, 0]));
    assert!(
        !s.trivial.contains(&[0, 0, 0]),
        "sin vecina de abajo asoma cara"
    );
    assert!(
        !s.trivial.contains(&[0, 2, 0]),
        "sin vecina de arriba asoma cara"
    );
    assert_eq!(s.jobs.inflight(), 2, "las dos que asoman caras se mallan");

    // Una vecina que no es uniforme (tiene un hueco) deja asomar la cara: hay que mallar.
    let con_hueco = Arc::new(Section::from_fn(
        |x, y, _z| {
            if x == 0 && y == 0 {
                AIR
            } else {
                STONE
            }
        },
    ));
    s.loaded.insert([1, 1, 0], con_hueco);
    s.pending_mesh.insert([0, 1, 0]);
    s.update(&mut backend, centro, 8, 0);
    assert!(
        !s.trivial.contains(&[0, 1, 0]),
        "con una vecina hueca ya no es interior"
    );
    assert_eq!(s.jobs.inflight(), 3, "ahora también se malla la del centro");

    // Y con una vecina ausente tampoco: la cara exterior se dibuja.
    let mut sin_backend = Registro::nuevo();
    let mut sin = Streamer::new(1, WorldKind::Plain, 42, 1);
    sin.set_inflight_mult(8);
    congelar_generacion(&mut sin);
    cargar_3x3(&mut sin, &mut sin_backend, STONE);
    sin.update(&mut sin_backend, centro, 8, 0);
    assert!(sin.trivial.contains(&[0, 1, 0]));
    sin.loaded.remove(&[0, 2, 0]);
    sin.pending_mesh.insert([0, 1, 0]);
    sin.update(&mut sin_backend, centro, 8, 0);
    assert!(
        !sin.trivial.contains(&[0, 1, 0]),
        "sin la vecina de arriba no puede ser interior"
    );
}

#[test]
fn una_pieza_f6_en_una_seccion_de_aire_vuelve_a_pedir_malla() {
    let mut backend = Registro::nuevo();
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.set_inflight_mult(8);
    let centro = [16.0, 16.0, 16.0];
    congelar_generacion(&mut s);
    cargar_3x3(&mut s, &mut backend, AIR);
    s.update(&mut backend, centro, 8, 0);
    assert!(s.trivial.contains(&[0, 1, 0]));
    let subidas = backend.llamadas;

    // Una pieza es geometría real: la sección vuelve a pedir malla.
    let origen = [0, 32 * 16 + 8, 0];
    s.place_shape(
        origen,
        &Shape::rectangular([4, 4, 4]).expect("pieza"),
        STONE,
    )
    .expect("celda cargada");
    s.update(&mut backend, centro, 8, 0);
    assert!(!s.trivial.contains(&[0, 1, 0]));
    assert_eq!(s.jobs.inflight(), 1, "solo la sección editada");

    // La edición marca a las 26 vecinas, pero una vecina de aire sin piezas propias no
    // gana geometría: sigue resuelta como vacía y no vuelve a tocar el backend.
    for vecina in [[0, 0, 0], [0, 2, 0]] {
        assert!(
            s.trivial.contains(&vecina),
            "la vecina {vecina:?} de aire no debe re-mallarse"
        );
    }
    assert_eq!(backend.llamadas, subidas, "las vecinas no suben nada");
}

#[test]
fn el_aire_en_el_borde_conserva_las_cinco_hierbas() {
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    let air = [0, 1, 0];
    streamer.loaded.insert(air, Arc::new(Section::uniform(AIR)));
    for grass in [
        vx_core::GRASS,
        vx_core::GRASS_DRY,
        vx_core::GRASS_JUNGLE,
        vx_core::GRASS_COLD,
        vx_core::GRASS_MEADOW,
    ] {
        streamer
            .loaded
            .insert([0, 0, 0], Arc::new(Section::uniform(grass)));
        assert_eq!(
            streamer.trivial_kind(air),
            None,
            "el aire sobre la hierba {grass:?} debe mallarse para conservar las plantas"
        );
    }
}

#[test]
fn el_aire_sobre_hierba_conserva_la_decoracion_de_plantas() {
    // Caso que la regla NO puede saltarse: la decoración de plantas de una sección de aire
    // nace en su fila y=0 si la sección de abajo tiene hierba en el borde superior.
    let mut backend = Registro::nuevo();
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.set_inflight_mult(8);
    let centro = [16.0, 16.0, 16.0];
    congelar_generacion(&mut s);
    for dz in -1..=1 {
        for dx in -1..=1 {
            let version = s.versions[&[dx, dz]];
            let sections: Vec<Arc<Section>> = (0..COLUMN_HEIGHT)
                .map(|sy| Arc::new(Section::uniform(if sy == 0 { vx_core::GRASS } else { AIR })))
                .collect();
            assert!(s.apply_result(
                &mut backend,
                JobResult::ColumnGenerated {
                    col: [dx, dz],
                    version,
                    sections,
                    elapsed_us: 0,
                }
            ));
        }
    }
    s.update(&mut backend, centro, 8, 0);
    assert!(
        !s.trivial.contains(&[0, 1, 0]),
        "el aire sobre hierba lleva plantas: no puede saltarse"
    );
    assert!(
        s.trivial.contains(&[0, 2, 0]),
        "dos secciones sobre la hierba ya no hay nada que decorar"
    );

    // Evidencia con el mesher real y el mismo `Padded` que arma el trabajo de malla: esa
    // sección emite geometría (plantas) y saltarla la perdería.
    let centro_aire = Section::uniform(AIR);
    let debajo_hierba = Section::uniform(vx_core::GRASS);
    let vecinos = vx_core::mesh_input::Neighbors {
        neg_y: Some(&debajo_hierba),
        ..Default::default()
    };
    let padded = vx_core::mesh_input::Padded::new(&centro_aire, &vecinos);
    let quads = vx_mesh::foliage::mesh_vegetated(&padded, [0, 1, 0]);
    assert!(
        !quads.is_empty(),
        "la sección de aire sobre hierba emite plantas"
    );
    assert!(
        quads.iter().all(|quad| quad.y == 0),
        "y todas nacen en su fila y=0"
    );
}

#[test]
fn una_malla_vieja_se_sustituye_por_una_vacia_cuando_la_seccion_queda_enterrada() {
    let mut backend = Registro::nuevo();
    let mut s = Streamer::new(1, WorldKind::Plain, 42, 1);
    s.set_inflight_mult(8);
    let centro = [16.0, 16.0, 16.0];
    congelar_generacion(&mut s);
    for col in [[-1, 0], [1, 0], [0, -1], [0, 1]] {
        cargar(&mut s, &mut backend, col, STONE);
    }
    // La columna del centro solo tiene sy 0 y 1: falta la de arriba, así que [0,1,0]
    // asoma su cara superior y se malla.
    for sy in 0..2 {
        s.loaded
            .insert([0, sy, 0], Arc::new(Section::uniform(STONE)));
    }
    let version = s.versions[&[0, 0]];
    assert!(s.apply_result(
        &mut backend,
        JobResult::SectionMeshed {
            coord: [0, 1, 0],
            version,
            quads: vec![una_quad()],
            elapsed_us: 0,
        }
    ));
    assert!(backend.con_geometria().contains_key(&[0, 1, 0]));
    assert_eq!(backend.llamadas, 1);

    // Aparece la sección de arriba: la de abajo queda enterrada y su malla sobra.
    s.loaded
        .insert([0, 2, 0], Arc::new(Section::uniform(STONE)));
    s.pending_mesh.insert([0, 1, 0]);
    s.update(&mut backend, centro, 8, 0);
    assert!(s.trivial.contains(&[0, 1, 0]), "queda interior macizo");
    assert!(
        !backend.con_geometria().contains_key(&[0, 1, 0]),
        "la malla vieja no puede sobrevivir"
    );
    assert_eq!(
        backend.llamadas, 2,
        "se sustituye por una vacía, una sola vez"
    );

    // Y no se vuelve a tocar el backend cuando la sección se reencola.
    s.pending_mesh.insert([0, 1, 0]);
    s.update(&mut backend, centro, 8, 0);
    assert_eq!(backend.llamadas, 2, "resolver dos veces es trabajo tirado");
}

#[test]
fn la_ruta_iluminada_tampoco_malla_el_aire_uniforme() {
    let mut backend = Registro::nuevo();
    let mut s = Streamer::new_lit(1, WorldKind::Plain, 42, 1);
    s.set_inflight_mult(8);
    let centro = [16.0, 16.0, 16.0];
    congelar_generacion(&mut s);
    cargar_3x3(&mut s, &mut backend, AIR);
    // Luz en todas las secciones: sin la regla, el trabajo de malla iluminada saldría.
    let coords: Vec<Coord3> = s.loaded.keys().copied().collect();
    for coord in coords {
        s.light
            .insert(coord, LightSection::dark())
            .expect("luz válida");
    }
    for _ in 0..4 {
        s.update(&mut backend, centro, 8, 64);
    }
    assert!(
        backend.con_geometria().is_empty(),
        "ninguna malla con geometría en la ruta iluminada"
    );
    assert!(
        s.mesh_inflight.is_empty(),
        "ningún trabajo de malla en vuelo"
    );
    assert_eq!(s.stats.sections_meshed, 0);
    assert_eq!(s.stats.sections_trivial, 3, "la columna del centro");
    assert_eq!(backend.llamadas, 3, "una sola subida vacía por sección");
}

#[test]
fn la_regla_no_cambia_ninguna_malla_con_geometria_en_la_ruta_legacy() {
    mallas_identicas_con_y_sin_regla(
        || Streamer::new(2, WorldKind::Vertical, 20_261_027, 1),
        camara_sobre_el_suelo(WorldKind::Vertical),
        "legacy",
    );
}

#[test]
fn la_regla_no_cambia_ninguna_malla_con_geometria_en_la_ruta_iluminada() {
    mallas_identicas_con_y_sin_regla(
        || Streamer::new_lit(2, WorldKind::VerticalBiomes, 20_261_027, 1),
        camara_sobre_el_suelo(WorldKind::VerticalBiomes),
        "iluminada",
    );
}
