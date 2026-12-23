//! Regresiones GPU opt-in de las opciones de niebla del jugador: tramo sin niebla y
//! multiplicador de densidad.
//!
//! Son ignoradas por `cargo test --workspace` porque requieren un adaptador gráfico. Se
//! ejecutan con `cargo test -p vx-render-wgpu niebla -- --ignored`.

use vx_render::atmosphere::AtmosphereConfig;
use vx_render::lights::LightsConfig;
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{Camera, MeshVertex, SectionKey};

use crate::offscreen::{render_lit_scene_with_lights_atmosphere, LitSection};
use crate::{test_gpu, texture_source::TextureSource};

const WIDTH: u32 = 64;
const HEIGHT: u32 = 64;

/// Pared con la luz de cielo indicada (0 = dentro de una cueva).
fn wall_with_sky(sky: u8) -> (Vec<LitVertex>, Vec<u32>) {
    let light = VertexLight::new(sky, 0, 3, 0).expect("luz de pared");
    let corners = [[0u16, 0, 0], [0, 32, 0], [32, 32, 0], [32, 0, 0]];
    let vertices = corners
        .into_iter()
        .map(|position| LitVertex::new(MeshVertex::new(position, 4, 0), light))
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// Cámara ortográfica que mira de frente una pared a `distance` bloques.
fn camera_at(distance: f32) -> Camera {
    test_gpu::camera_ortografica(
        [16.0, 16.0, 0.0],
        [16.0, 16.0, -distance],
        [0.0, 1.0, 0.0],
        20.0,
    )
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

/// Pared en la sección `sz` (z de mundo = sz·32) vista desde el origen.
fn render_wall(sz: i32, config: AtmosphereConfig) -> Vec<u8> {
    render_wall_sky(sz, 15, config)
}

fn render_wall_sky(sz: i32, sky: u8, config: AtmosphereConfig) -> Vec<u8> {
    let (vertices, indices) = wall_with_sky(sky);
    let section = LitSection {
        key: SectionKey([0, 0, sz]),
        vertices: &vertices,
        indices: &indices,
    };
    render_lit_scene_with_lights_atmosphere(
        WIDTH,
        HEIGHT,
        &[section],
        camera_at(-(sz as f32) * 32.0),
        &TextureSource::Classic,
        &[],
        LightsConfig::default(),
        config,
    )
    .expect("render de la pared")
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn niebla_sin_tramo_despejado_reproduce_p7_byte_a_byte() {
    // Sin opciones del jugador la niebla es la de siempre: la ruta nueva con tramo 0 y
    // multiplicador 1 no puede cambiar ni un byte.
    let base = AtmosphereConfig::for_stream_radius(6).expect("radio válido");
    let from_zero = AtmosphereConfig::for_stream_radius_from(6, 0.0)
        .expect("tramo cero")
        .with_fog_scale(1.0)
        .expect("multiplicador 1");
    assert_eq!(
        max_delta(&render_wall(-4, base), &render_wall(-4, from_zero)),
        0
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn niebla_la_pared_dentro_del_tramo_despejado_no_lleva_niebla() {
    // Pared a 128 bloques: con la niebla de radio 6 ya se nota; con 160 bloques
    // despejados tiene que verse igual que sin niebla.
    let foggy = AtmosphereConfig::for_stream_radius(6).expect("radio válido");
    let clear = AtmosphereConfig::for_stream_radius_from(6, 160.0).expect("tramo de 160");
    let none = AtmosphereConfig::for_stream_radius(6)
        .expect("radio válido")
        .with_fog_scale(0.0)
        .expect("sin niebla");
    let foggy = render_wall(-4, foggy);
    let clear = render_wall(-4, clear);
    let none = render_wall(-4, none);
    let fog_delta = max_delta(&foggy, &none);
    let clear_delta = max_delta(&clear, &none);
    println!("[niebla] pared a 128: con niebla {fog_delta}, con tramo despejado {clear_delta}");
    assert!(
        fog_delta >= 4,
        "la fixture debe tener niebla visible: {fog_delta}"
    );
    assert_eq!(clear_delta, 0, "dentro del tramo despejado no hay niebla");
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn niebla_apagada_conserva_el_margen_del_borde() {
    // Sin bruma, la pared en el borde del radio 6 se sigue fundiendo con el cielo gracias
    // al margen horizontal: apagar la niebla no destapa el corte del streaming.
    let config = AtmosphereConfig::for_stream_radius(6)
        .expect("radio válido")
        .with_fog_margin(32.0)
        .expect("margen")
        .with_fog_scale(0.0)
        .expect("sin niebla");
    let sky_only = render_lit_scene_with_lights_atmosphere(
        WIDTH,
        HEIGHT,
        &[],
        camera_at(192.0),
        &TextureSource::Classic,
        &[],
        LightsConfig::default(),
        config,
    )
    .expect("cielo de control");
    let seam = max_delta(&render_wall(-6, config), &sky_only);
    println!("[niebla] costura en el borde sin bruma: {seam}");
    assert!(seam <= 2, "el borde debe seguir fundido: costura {seam}");
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn perspectiva_aerea_apagada_reproduce_p7_y_encendida_aclara_la_lejania() {
    // Sin bruma exponencial para aislar la perspectiva aérea.
    let none = AtmosphereConfig::for_stream_radius(6)
        .expect("radio válido")
        .with_fog_scale(0.0)
        .expect("sin niebla");
    let zero = none.with_aerial(0.0).expect("apagada");
    assert_eq!(max_delta(&render_wall(-4, none), &render_wall(-4, zero)), 0);

    let aerial = none.with_aerial(96.0).expect("perspectiva");
    let plain = render_wall(-4, none);
    let hazy = render_wall(-4, aerial);
    let delta = max_delta(&plain, &hazy);
    // La pared se aclara: la media de los canales sube.
    let mean = |image: &[u8]| {
        image
            .chunks_exact(4)
            .map(|p| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]))
            .sum::<u32>()
    };
    println!("[aérea] pared a 128: delta {delta}");
    assert!(delta >= 8, "la lejanía debe tomar la bruma: {delta}");
    assert!(mean(&hazy) > mean(&plain), "la bruma aclara");

    // Dentro de una cueva (sin luz de cielo) no hay bruma pastel.
    let cave_plain = render_wall_sky(-4, 0, none);
    let cave_hazy = render_wall_sky(-4, 0, aerial);
    assert_eq!(
        max_delta(&cave_plain, &cave_hazy),
        0,
        "la cueva no se aclara"
    );
}
