//! Regresiones GPU de la fase C, paso C2 (día y noche). Ignoradas por defecto: requieren
//! GPU (`cargo test -p vx-render-wgpu -- --ignored daylight`).

use vx_render::atmosphere::daylight::sky_state;
use vx_render::atmosphere::AtmosphereConfig;
use vx_render::lights::LightsConfig;
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::SectionKey;

use crate::offscreen::{render_lit_scene_with_lights_atmosphere, LitSection};
use crate::{test_gpu, texture_source::TextureSource};

const SIZE: u32 = 64;

/// Media RGB de los píxeles que cubre la cara (los que no son el fondo).
fn render_face(config: AtmosphereConfig, block: u8) -> [f32; 3] {
    let (mesh, indices) = test_gpu::face_quad(2);
    let light = VertexLight::new(15, block, 3, 0).expect("luz de vértice");
    let vertices: Vec<LitVertex> = mesh
        .into_iter()
        .map(|vertex| LitVertex::new(vertex, light))
        .collect();
    let section = LitSection {
        key: SectionKey([0; 3]),
        vertices: &vertices,
        indices: &indices,
    };
    let pixels = render_lit_scene_with_lights_atmosphere(
        SIZE,
        SIZE,
        &[section],
        test_gpu::face_camera(2).0,
        &TextureSource::Classic,
        &[],
        LightsConfig::default(),
        config.with_fog_density(0.0).expect("niebla cero"),
    )
    .expect("render");
    let center = ((SIZE / 2 * SIZE + SIZE / 2) * 4) as usize;
    [0, 1, 2].map(|k| f32::from(pixels[center + k]))
}

#[test]
#[ignore = "requiere GPU: cargo test -p vx-render-wgpu -- --ignored daylight"]
fn a_mediodia_la_cara_es_identica_y_de_noche_se_oscurece_en_azul() {
    let base = AtmosphereConfig::for_stream_radius(6).expect("radio");
    let reference = render_face(base, 0);
    let noon = render_face(sky_state(0.25, 0).apply(base), 0);
    assert_eq!(reference, noon, "el mediodía debe dar la imagen de siempre");

    let midnight = render_face(sky_state(0.75, 0).apply(base), 0);
    let luminance = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    println!("[daylight] mediodía {reference:?} · medianoche {midnight:?}");
    assert!(
        luminance(midnight) < luminance(reference) * 0.5,
        "de noche la cara debe oscurecerse: {midnight:?} frente a {reference:?}"
    );
    // Luz de luna blanca azulada: el azul pesa más, relativamente, que de día.
    let blue_share = |c: [f32; 3]| c[2] / (c[0] + c[1] + c[2]).max(1.0);
    assert!(
        blue_share(midnight) > blue_share(reference),
        "tono azulado de noche"
    );

    // Las antorchas no dependen de la hora: con luz de bloque, la noche se ilumina.
    let torch_night = render_face(sky_state(0.75, 0).apply(base), 15);
    assert!(
        luminance(torch_night) > luminance(midnight) * 2.0,
        "la antorcha sigue alumbrando"
    );
}
