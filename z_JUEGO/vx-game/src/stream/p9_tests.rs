//! Pruebas de selección por rayo y de recarga aislada (F4 · P9).
//!
//! Sin GPU: el rayo se prueba contra secciones cargadas de verdad y la recarga de punta a
//! punta contra un backend de mentira que solo cuenta lo que le piden. Comprueba lo que F6
//! necesita: impacto correcto (positivo, negativo, fronteras), «sin bloque», tope en la
//! primera sección no cargada, capa por cara golpeada y que recargar **no** meshea ni toca
//! el streamer.

use super::*;
use vx_core::gen::WorldKind;
use vx_core::tex::{
    TileId, FACE_NEG_X, FACE_NEG_Y, FACE_NEG_Z, FACE_POS_X, FACE_POS_Y, FACE_POS_Z,
};
use vx_core::{Section, AIR, GRASS, STONE, WATER};
use vx_render::{BackendInfo, Camera, FrameStats, LayerReload, RenderError};

/// Backend de mentira: cuenta recargas y no dibuja nada.
struct BackendP9 {
    info: BackendInfo,
    subidas: u32,
    descargas: u32,
    recargas: u32,
    capa: Option<u16>,
    niveles: usize,
    primeros_bytes: Vec<u8>,
}

impl BackendP9 {
    fn nuevo() -> Self {
        Self {
            info: BackendInfo {
                name: String::from("falso-p9"),
                backend: String::from("ninguno"),
                device_type: String::from("cpu"),
                max_texture_dim: 0,
                max_array_layers: 0,
            },
            subidas: 0,
            descargas: 0,
            recargas: 0,
            capa: None,
            niveles: 0,
            primeros_bytes: Vec::new(),
        }
    }
}

impl RenderBackend for BackendP9 {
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
        self.descargas += 1;
    }

    fn resident_sections(&self) -> usize {
        0
    }

    fn set_camera(&mut self, _camera: Camera) {}

    fn reload_texture_layer(
        &mut self,
        layer: u16,
        mips: &[&[u8]],
    ) -> Result<LayerReload, RenderError> {
        self.recargas += 1;
        self.capa = Some(layer);
        self.niveles = mips.len();
        self.primeros_bytes = mips.first().map(|level| level.to_vec()).unwrap_or_default();
        Ok(LayerReload {
            calls: mips.len(),
            bytes: mips.iter().map(|level| level.len()).sum(),
            cpu_ms: 0.0,
        })
    }

    fn render(&mut self, _t: f32) -> Result<FrameStats, RenderError> {
        Ok(FrameStats::default())
    }
}

/// Sección con un único bloque en la posición local pedida y aire en el resto.
fn seccion_con_bloque(local: (usize, usize, usize), block: vx_core::BlockId) -> Section {
    Section::from_fn(|x, y, z| if (x, y, z) == local { block } else { AIR })
}

/// Sección con varios bloques; el resto, aire.
fn seccion_con_bloques(bloques: &[((usize, usize, usize), vx_core::BlockId)]) -> Section {
    Section::from_fn(|x, y, z| {
        bloques
            .iter()
            .find(|(local, _)| *local == (x, y, z))
            .map(|(_, block)| *block)
            .unwrap_or(AIR)
    })
}

/// Streamer con las secciones dadas ya cargadas y sin trabajos en vuelo.
fn streamer_con(secciones: &[([i32; 3], Section)]) -> Streamer {
    let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
    streamer.loaded.clear();
    for (coord, section) in secciones {
        streamer.loaded.insert(*coord, Arc::new(section.clone()));
    }
    streamer
}

/// Dirección unitaria a partir de un vector (las pruebas usan direcciones de eje o diagonal).
fn dir(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / len, v[1] / len, v[2] / len]
}

#[test]
fn el_rayo_encuentra_el_bloque_y_la_cara_de_entrada() {
    let streamer = streamer_con(&[([0, 0, 0], seccion_con_bloque((5, 6, 7), STONE))]);
    let hit = streamer
        .select_block([5.5, 6.5, 1.0], [0.0, 0.0, 1.0])
        .expect("el rayo debe encontrar la piedra");
    assert_eq!(hit.block, STONE);
    assert_eq!(hit.voxel, [5, 6, 7]);
    assert_eq!(hit.section, SectionKey([0, 0, 0]));
    assert_eq!(hit.normal, FACE_NEG_Z, "entra por la cara -Z");

    // Desde el otro lado, la cara de entrada es la opuesta.
    let hit = streamer
        .select_block([5.5, 6.5, 12.0], [0.0, 0.0, -1.0])
        .expect("el rayo debe encontrar la piedra desde +Z");
    assert_eq!(hit.normal, FACE_POS_Z);

    // Y en vertical, para cubrir otro eje.
    let hit = streamer
        .select_block([5.5, 10.5, 7.5], [0.0, -1.0, 0.0])
        .expect("el rayo debe encontrar la piedra desde arriba");
    assert_eq!(hit.normal, FACE_POS_Y);
}

#[test]
fn el_rayo_funciona_en_coordenadas_negativas_de_seccion_y_de_bloque() {
    // Bloque en la esquina local (31, 5, 5) de la sección (-1, 0, 0): mundo (-1, 5, 5).
    let streamer = streamer_con(&[([-1, 0, 0], seccion_con_bloque((31, 5, 5), STONE))]);
    let hit = streamer
        .select_block_within([0.5, 5.5, 5.5], [-1.0, 0.0, 0.0], 32.0)
        .expect("el rayo debe entrar en la sección negativa");
    assert_eq!(hit.voxel, [-1, 5, 5]);
    assert_eq!(hit.section, SectionKey([-1, 0, 0]));
    assert_eq!(hit.normal, FACE_POS_X, "moverse hacia -X entra por +X");

    // Diagonal negativa en las tres componentes: el vóxel y la sección son los correctos.
    let streamer = streamer_con(&[([-1, -1, -1], seccion_con_bloque((0, 0, 0), STONE))]);
    let hit = streamer
        .select_block_within([-30.5, -30.5, -30.5], dir([-1.0, -1.0, -1.0]), 64.0)
        .expect("el rayo diagonal debe encontrar la esquina");
    assert_eq!(hit.voxel, [-32, -32, -32]);
    assert_eq!(hit.section, SectionKey([-1, -1, -1]));
    assert_eq!(hit.normal, FACE_POS_Z, "el último eje cruzado es Z");
}

#[test]
fn un_rayo_sin_bloque_o_fuera_de_distancia_devuelve_none() {
    let streamer = streamer_con(&[([0, 0, 0], Section::uniform(AIR))]);
    assert_eq!(
        streamer.select_block([16.0, 16.0, 16.0], [0.0, 1.0, 0.0]),
        None
    );
    // El rayo sale del volumen cargado en y=32: ahí se detiene.
    assert_eq!(
        streamer.select_block([16.0, 16.0, 16.0], dir([0.0, 1.0, 0.2])),
        None
    );
    // Tope de distancia explícito.
    assert_eq!(
        streamer.select_block_within([16.0, 16.0, 16.0], [0.0, 0.0, -1.0], 0.5),
        None
    );
    // Dirección nula y entradas no finitas: no se inventa un impacto.
    assert_eq!(
        streamer.select_block([16.0, 16.0, 16.0], [0.0, 0.0, 0.0]),
        None
    );
    assert_eq!(
        streamer.select_block([f32::NAN, 0.0, 0.0], [0.0, 0.0, 1.0]),
        None
    );

    // Con un bloque en el camino, el mismo rayo sí lo encuentra.
    let streamer = streamer_con(&[([0, 0, 0], seccion_con_bloque((16, 16, 1), STONE))]);
    assert!(streamer
        .select_block([16.0, 16.0, 16.0], [0.0, 0.0, -1.0])
        .is_some());
}

#[test]
fn el_rayo_se_detiene_en_la_primera_seccion_no_cargada() {
    // Hay un bloque en la sección (1, 0, 0) y el rayo atraviesa (0, 0, 0), que está cargada
    // y vacía. Si (1, 0, 0) no está cargada, no se puede saber qué hay: None.
    let streamer = streamer_con(&[([0, 0, 0], Section::uniform(AIR))]);
    assert_eq!(
        streamer.select_block([5.5, 5.5, 5.5], [1.0, 0.0, 0.0]),
        None,
        "no debe devolver un bloque de una sección que no está cargada"
    );

    // Con la sección cargada, el impacto existe y es el bloque esperado.
    let streamer = streamer_con(&[
        ([0, 0, 0], Section::uniform(AIR)),
        ([1, 0, 0], seccion_con_bloque((0, 5, 5), STONE)),
    ]);
    let hit = streamer
        .select_block([5.5, 5.5, 5.5], [1.0, 0.0, 0.0])
        .expect("con la sección cargada el bloque está");
    assert_eq!(hit.voxel, [32, 5, 5]);
    assert_eq!(hit.section, SectionKey([1, 0, 0]));
    assert_eq!(hit.normal, FACE_NEG_X, "moverse hacia +X entra por -X");
}

#[test]
fn las_fronteras_de_bloque_y_de_seccion_no_desplazan_el_impacto() {
    // Bloque exactamente en el primer vóxel de la sección (local 0): el rayo que viene de la
    // sección anterior entra por +X sin desplazarse al vóxel 31.
    let streamer = streamer_con(&[([1, 0, 0], seccion_con_bloque((0, 0, 0), STONE))]);
    let hit = streamer
        .select_block_within([31.5, 0.5, 0.5], [1.0, 0.0, 0.0], 16.0)
        .expect("el bloque de la frontera debe encontrarse");
    assert_eq!(hit.voxel, [32, 0, 0]);
    assert_eq!(hit.section, SectionKey([1, 0, 0]));
    assert_eq!(hit.normal, FACE_NEG_X);

    // Origen exactamente en la coordenada entera de la frontera: el vóxel de origen no se
    // comprueba (la cámara está en el aire) y el primero que se mira es el siguiente.
    let streamer = streamer_con(&[([1, 0, 0], seccion_con_bloque((0, 0, 0), STONE))]);
    assert_eq!(
        streamer.select_block_within([32.0, 0.5, 0.5], [1.0, 0.0, 0.0], 4.0),
        None,
        "el vóxel de origen no se considera impacto"
    );

    // Rayo que corre justo por el plano z = 32.0 de una frontera de vóxel.
    let streamer = streamer_con(&[([0, 0, 0], seccion_con_bloque((16, 0, 31), STONE))]);
    let hit = streamer
        .select_block_within([16.5, 0.5, 32.0], [0.0, 0.0, -1.0], 8.0)
        .expect("el plano de frontera debe resolver al vóxel 31");
    assert_eq!(hit.voxel, [16, 0, 31]);
    assert_eq!(hit.normal, FACE_POS_Z);
}

#[test]
fn la_capa_seleccionada_es_la_de_la_cara_golpeada() {
    // Hierba (bloque 3): +Y = capa 2, laterales = 3 y -Y = 1 (alias de tierra).
    let streamer = streamer_con(&[([0, 0, 0], seccion_con_bloque((5, 5, 5), GRASS))]);
    let arriba = streamer
        .select_block([5.5, 10.5, 5.5], [0.0, -1.0, 0.0])
        .expect("testa");
    assert_eq!(arriba.normal, FACE_POS_Y);
    assert_eq!(streamer.layer_of_hit(&arriba), Some(2));

    let abajo = streamer
        .select_block([5.5, 0.5, 5.5], [0.0, 1.0, 0.0])
        .expect("base");
    assert_eq!(abajo.normal, FACE_NEG_Y);
    assert_eq!(streamer.layer_of_hit(&abajo), Some(1), "alias de tierra");

    let lado = streamer
        .select_block([10.5, 5.5, 5.5], [-1.0, 0.0, 0.0])
        .expect("lateral");
    assert_eq!(streamer.layer_of_hit(&lado), Some(3));

    // Un bloque sin material registrado no tiene capa: F6 no puede recargar.
    // Material 200: fuera del catálogo de F4 y del de biomas (41 materiales desde F13-P6a).
    let streamer = streamer_con(&[(
        [0, 0, 0],
        seccion_con_bloque((5, 5, 5), vx_core::block_id(200, 0)),
    )]);

    let hit = streamer
        .select_block([5.5, 10.5, 5.5], [0.0, -1.0, 0.0])
        .expect("impacto en material desconocido");
    assert_eq!(streamer.layer_of_hit(&hit), None);
}

#[test]
fn la_recarga_de_p9_no_meshea_ni_toca_el_streamer() {
    let streamer = streamer_con(&[([0, 0, 0], seccion_con_bloque((5, 5, 5), GRASS))]);
    let secciones_antes = streamer.loaded.len();
    let estadisticas_antes = (
        streamer.stats().sections_meshed,
        streamer.stats().sections,
        streamer.stats().columns_loaded,
        streamer.stats().pending,
    );
    let mut backend = BackendP9::nuevo();

    // Recarga de la capa legacy de hierba alta (18), que es la que existe hoy en la tabla.
    let capa = TileId::TallGrass.as_index() as u16;
    let report = vx_render_wgpu::reload::reload_layer(&mut backend, streamer.tilemap(), capa, 1)
        .expect("la capa 18 debe recargarse");
    assert_eq!(report.layer, capa);
    assert_eq!(report.tile, Some(TileId::TallGrass));
    assert_eq!(report.calls, 6);
    assert_eq!(report.bytes, 5460);
    assert_eq!(report.variant, 1);
    assert_eq!(backend.recargas, 1);
    assert_eq!(backend.capa, Some(capa));
    assert_eq!(backend.niveles, 6);

    // Nada de geometría: la recarga no sube ni descarga secciones.
    assert_eq!(backend.subidas, 0);
    assert_eq!(backend.descargas, 0);
    assert_eq!(streamer.loaded.len(), secciones_antes);
    assert_eq!(
        (
            streamer.stats().sections_meshed,
            streamer.stats().sections,
            streamer.stats().columns_loaded,
            streamer.stats().pending,
        ),
        estadisticas_antes,
        "la recarga no debe tocar los contadores del streamer"
    );

    // Misma semilla -> mismos bytes; variante distinta -> bytes distintos.
    let map = streamer.tilemap();
    let misma = vx_render_wgpu::reload::render_layer_mips(map, capa, 1).expect("variante 1");
    assert_eq!(
        misma.level(0),
        &backend.primeros_bytes[..],
        "determinismo por variante"
    );
    let base = vx_render_wgpu::reload::render_layer_mips(map, capa, 0).expect("variante 0");
    assert_ne!(
        base.level(0),
        &backend.primeros_bytes[..],
        "la variante de sesión debe cambiar la imagen"
    );

    // Recargar otra vez la misma capa sigue sin tocar la malla ni el contador de subidas.
    vx_render_wgpu::reload::reload_layer(&mut backend, map, capa, 2).expect("segunda recarga");
    assert_eq!(backend.recargas, 2);
    assert_eq!(backend.subidas, 0);
    assert_eq!(streamer.stats().sections_meshed, estadisticas_antes.0);
}

/// Regresión del hallazgo de revisión: el presupuesto de cruces NO es la distancia.
///
/// Origen (0.5, 0.5, 0.5), diagonal (1,1,1), un STONE en [15,15,15] y distancia 26. La
/// entrada a ese vóxel está en 14.5 * sqrt(3) ≈ 25.115 < 26, así que DEBE devolverse. Hacen
/// falta 45 cruces de plano (15 por eje); con el tope antiguo `ceil(distancia) + 2` = 28 se
/// quedaba a mitad de camino. La distancia esperada es 26, no se sube para ocultar el fallo.
#[test]
fn el_presupuesto_de_cruces_cubre_la_diagonal_a_26_bloques() {
    let streamer = streamer_con(&[([0, 0, 0], seccion_con_bloque((15, 15, 15), STONE))]);
    let hit = streamer
        .select_block_within([0.5, 0.5, 0.5], [1.0, 1.0, 1.0], 26.0)
        .expect("la diagonal debe llegar al bloque a 25.115 bloques");
    assert_eq!(hit.voxel, [15, 15, 15]);
    assert_eq!(hit.section, SectionKey([0, 0, 0]));
    // Los tres ejes empatan en t; el desempate es X, luego Y, luego Z, así que la última
    // cara cruzada para entrar en el vóxel es la de -Z.
    assert_eq!(hit.normal, FACE_NEG_Z);

    // La misma escena con la distancia real insuficiente no devuelve el bloque: el test
    // separa «presupuesto de cruces» de «alcance».
    assert_eq!(
        streamer.select_block_within([0.5, 0.5, 0.5], [1.0, 1.0, 1.0], 25.0),
        None,
        "25.0 < 25.115: el bloque está fuera de la distancia real"
    );

    // La diagonal simétrica en negativos necesita el mismo presupuesto.
    let streamer = streamer_con(&[([0, 0, 0], seccion_con_bloque((15, 15, 15), STONE))]);
    let hit = streamer
        .select_block_within([30.5, 30.5, 30.5], [-1.0, -1.0, -1.0], 26.0)
        .expect("la diagonal negativa debe llegar al mismo bloque");
    assert_eq!(hit.voxel, [15, 15, 15]);
    assert_eq!(hit.normal, FACE_POS_Z);
}

/// Entradas adversariales de `max_distance`: ni pánico, ni bucle sin cota, ni falsos positivos.
#[test]
fn max_distance_no_finito_negativo_o_desmedido_devuelve_none_sin_panico() {
    let streamer = streamer_con(&[([0, 0, 0], seccion_con_bloque((5, 5, 5), STONE))]);
    let origen = [5.5, 10.5, 5.5];
    let dir = [0.0, -1.0, 0.0];
    for limite in [
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
        -1.0,
        f32::MAX,
        1e9,
    ] {
        assert_eq!(
            streamer.select_block_within(origen, dir, limite),
            None,
            "límite {limite} debe devolver None sin pánico"
        );
    }
    // Un límite grande pero acotado sigue funcionando: no se rechaza por tamaño sin motivo.
    let hit = streamer
        .select_block_within(origen, dir, 1_000.0)
        .expect("un límite acotado no debe rechazarse");
    assert_eq!(hit.voxel, [5, 5, 5]);
}

/// Coordenadas fuera del espacio i32 y direcciones enormes: saturación y `checked_add`.
#[test]
fn coordenadas_fuera_de_rango_o_direccion_enorme_no_desbordan() {
    let streamer = streamer_con(&[([0, 0, 0], Section::uniform(AIR))]);
    for origen in [
        [1e30, 0.5, 0.5],
        [-1e30, 0.5, 0.5],
        [i32::MAX as f32, 0.5, 0.5],
        [i32::MIN as f32, 0.5, 0.5],
    ] {
        assert_eq!(
            streamer.select_block_within(origen, [1.0, 0.0, 0.0], 10.0),
            None,
            "origen {origen:?}"
        );
        assert_eq!(
            streamer.select_block_within(origen, [-1.0, 0.0, 0.0], 10.0),
            None,
            "origen {origen:?} hacia el otro lado"
        );
    }
    // Componentes enormes en la dirección: se normalizan y el impacto sigue siendo el mismo.
    let streamer = streamer_con(&[([0, 0, 0], seccion_con_bloque((5, 5, 0), STONE))]);
    let hit = streamer
        .select_block_within([0.5, 0.5, 0.5], [1e30, 1e30, 0.0], 20.0)
        .expect("la dirección enorme debe normalizarse");
    assert_eq!(hit.voxel, [5, 5, 0]);
}

/// Origen exactamente en una frontera de vóxel, con dirección negativa y positiva.
#[test]
fn el_origen_en_la_frontera_con_direccion_negativa_entra_al_voxel_anterior() {
    // Bloque al lado negativo justo en la frontera: empezando en x = 5.0 y yendo a -X se
    // entra en el vóxel 4 en t = 0.
    let streamer = streamer_con(&[([0, 0, 0], seccion_con_bloque((4, 5, 5), STONE))]);
    let hit = streamer
        .select_block_within([5.0, 5.5, 5.5], [-1.0, 0.0, 0.0], 10.0)
        .expect("frontera con dirección negativa");
    assert_eq!(hit.voxel, [4, 5, 5]);
    assert_eq!(hit.normal, FACE_POS_X);

    // Con dirección positiva el vóxel de origen (5) no se comprueba y el primero mirado es
    // el 6: el bloque en el 5 no se devuelve (decisión documentada).
    let streamer = streamer_con(&[([0, 0, 0], seccion_con_bloque((5, 5, 5), STONE))]);
    assert_eq!(
        streamer.select_block_within([5.0, 5.5, 5.5], [1.0, 0.0, 0.0], 10.0),
        None,
        "el vóxel de origen no se comprueba"
    );

    // La misma frontera en coordenadas negativas, cruzando de sección hacia -X.
    let streamer = streamer_con(&[
        ([-1, 0, 0], Section::uniform(AIR)),
        ([-2, 0, 0], seccion_con_bloque((31, 5, 5), STONE)),
    ]);
    let hit = streamer
        .select_block_within([-32.0, 5.5, 5.5], [-1.0, 0.0, 0.0], 10.0)
        .expect("frontera negativa de sección");
    assert_eq!(hit.voxel, [-33, 5, 5]);
    assert_eq!(hit.section, SectionKey([-2, 0, 0]));
    assert_eq!(hit.normal, FACE_POS_X);
}

/// El agua no genera geometría: no puede tapar el bloque que sí se ve.
#[test]
fn el_agua_no_intercepta_el_rayo_porque_no_tiene_geometria() {
    // Agua delante de una piedra: el rayo devuelve la piedra, no el agua invisible.
    let streamer = streamer_con(&[(
        [0, 0, 0],
        seccion_con_bloques(&[((5, 5, 5), WATER), ((5, 5, 7), STONE)]),
    )]);
    let hit = streamer
        .select_block([5.5, 5.5, 1.0], [0.0, 0.0, 1.0])
        .expect("la piedra visible debe seleccionarse");
    assert_eq!(hit.block, STONE);
    assert_eq!(hit.voxel, [5, 5, 7]);
    assert_ne!(hit.block, WATER);

    // Solo agua: no hay nada visible que seleccionar.
    let streamer = streamer_con(&[([0, 0, 0], Section::uniform(WATER))]);
    assert_eq!(
        streamer.select_block([5.5, 5.5, 1.0], [0.0, 0.0, 1.0]),
        None,
        "el agua no tiene caras y no debe devolverse"
    );

    // La capa del agua existe en la tabla: no se selecciona por no tener geometría, no por
    // falta de capa (esto cambiará cuando F9 dé caras a los líquidos).
    assert_eq!(streamer.tilemap().try_layer(WATER, FACE_POS_Y), Some(5));
}
