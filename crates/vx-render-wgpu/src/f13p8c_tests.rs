//! Regresión GPU opt-in de F13-P8c: niebla vertical de D13-5.
//!
//! Requiere un adaptador gráfico; se ejecuta a mano como el resto de pruebas GPU:
//!
//!   cargo test -p vx-render-wgpu --lib -- --ignored f13p8c --test-threads=1
//!
//! Reproduce el corte que el streaming vertical deja a `M/2 · 32` bloques del ojo con
//! un suelo a esa distancia y comprueba que la rampa de F13-P8c lo funde con el cielo.

use vx_core::tex::FACE_POS_Y;
use vx_render::atmosphere::AtmosphereConfig;
use vx_render::lights::LightsConfig;
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{Camera, MeshVertex, SectionKey};

use crate::offscreen::{render_lit_scene_with_lights_atmosphere, LitSection};
use crate::{test_gpu, texture_source::TextureSource};

const WIDTH: u32 = 64;
const HEIGHT: u32 = 64;

/// Distancia al corte vertical de una ventana M = 7 (`--vertical-window 7`, o radio 3 por
/// defecto): M/2 · 32 = 96 bloques. El mecanismo es el mismo para cualquier M.
const VERTICAL_CUT: f32 = 96.0;

/// Cámara ortográfica a 96 bloques del suelo, mirando hacia abajo.
fn floor_camera() -> Camera {
    test_gpu::camera_ortografica(
        [16.0, VERTICAL_CUT, 16.0],
        [16.0, 0.0, 16.0],
        [0.0, 0.0, 1.0],
        40.0,
    )
}

/// Suelo de 32×32 en la sección [0, 0, 0], con la normal +Y y luz de cielo.
fn floor_wall() -> (Vec<LitVertex>, Vec<u32>) {
    let light = VertexLight::new(15, 0, 3, 0).expect("luz de suelo");
    let corners = [[0u16, 0, 0], [32, 0, 0], [32, 0, 32], [0, 0, 32]];
    let vertices = corners
        .into_iter()
        .map(|position| LitVertex::new(MeshVertex::new(position, FACE_POS_Y, 0), light))
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

fn max_delta(a: &[u8], b: &[u8]) -> u8 {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .map(|(left, right)| {
            (0..3)
                .map(|index| left[index].abs_diff(right[index]))
                .max()
                .unwrap_or(0)
        })
        .max()
        .unwrap_or(0)
}

fn render(sections: &[LitSection<'_>], config: AtmosphereConfig) -> Vec<u8> {
    render_lit_scene_with_lights_atmosphere(
        WIDTH,
        HEIGHT,
        sections,
        floor_camera(),
        &TextureSource::Classic,
        &[],
        LightsConfig::default(),
        config,
    )
    .expect("render del suelo con atmósfera")
}

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored"]
fn p8c_la_niebla_vertical_funde_el_corte_de_la_ventana_con_el_cielo() {
    // D13-5: el suelo está exactamente a la distancia del corte vertical (96 bloques).
    // Sin niebla vertical la niebla exponencial deja pasar terreno y el corte se ve; con
    // la rampa de una sección (inicio 96, ancho 32) funde con el cielo y el píxel es el
    // mismo color de cielo que el fondo.
    let (vertices, indices) = floor_wall();
    let section = LitSection {
        key: SectionKey([0, 0, 0]),
        vertices: &vertices,
        indices: &indices,
    };
    let base = AtmosphereConfig::for_stream_radius(6).expect("radio válido");
    let sky_only = render(&[], base);
    let without_vertical = render(&[section], base);
    let with_vertical = render(
        &[section],
        base.with_vertical_fog(VERTICAL_CUT, 32.0)
            .expect("niebla vertical válida"),
    );

    let seam_without = max_delta(&without_vertical, &sky_only);
    let seam_with = max_delta(&with_vertical, &sky_only);
    println!("[p8c] costura vertical: sin niebla {seam_without}, con niebla {seam_with}");
    assert!(
        seam_without >= 8,
        "la fixture debe reproducir el corte vertical sin niebla: costura {seam_without}"
    );
    assert!(
        seam_with <= 2,
        "la niebla vertical debe fundir el corte con el cielo: costura {seam_with} \
         (sin niebla {seam_without})"
    );
    assert!(
        seam_with < seam_without,
        "la niebla vertical debe mejorar el corte: {seam_with} < {seam_without}"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con --ignored"]
fn p8c_la_niebla_vertical_apagada_no_cambia_la_imagen() {
    // Aditividad: con el ancho a 0 o con la rampa lejos del ojo, la imagen es la de P7
    // byte a byte (el suelo está a 96 bloques y la rampa empieza en 968).
    let (vertices, indices) = floor_wall();
    let section = LitSection {
        key: SectionKey([0, 0, 0]),
        vertices: &vertices,
        indices: &indices,
    };
    let base = AtmosphereConfig::for_stream_radius(6).expect("radio válido");
    let apagada = render(&[section], base);
    let explicita_cero = render(
        &[section],
        base.with_vertical_fog(0.0, 0.0).expect("cero válido"),
    );
    let fuera_de_rango = render(
        &[section],
        base.with_vertical_fog(1000.0, 32.0)
            .expect("rampa lejana válida"),
    );
    assert_eq!(
        max_delta(&apagada, &explicita_cero),
        0,
        "ancho 0 == P7/P8 exacto"
    );
    assert_eq!(
        max_delta(&apagada, &fuera_de_rango),
        0,
        "una rampa más allá del corte no cambia la imagen"
    );
}
