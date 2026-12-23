//! Regresiones GPU opt-in de las texturas emisivas.
//!
//! Son ignoradas por `cargo test --workspace` porque requieren un adaptador gráfico. Se
//! ejecutan con `cargo test -p vx-render-wgpu brillo -- --ignored`.

use vx_render::atmosphere::{AtmosphereConfig, QUALITY_ALL};
use vx_render::emissive::{EmissiveLayer, EmissiveMask, EmissiveTable};
use vx_render::lights::LightsConfig;
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{Camera, MeshVertex, SectionKey};

use crate::offscreen::{
    render_lit_scene_with_lights_atmosphere, render_lit_scene_with_lights_atmosphere_emissive,
    LitSection,
};
use crate::{test_gpu, texture_source::TextureSource};

const WIDTH: u32 = 64;
const HEIGHT: u32 = 64;
/// Normal de la pared (la misma que usan las pruebas de niebla).
const WALL_NORMAL: u8 = 4;

fn layer_of(block: vx_core::BlockId) -> u16 {
    vx_core::tex::TileMap::new().layer(block, WALL_NORMAL)
}

/// Pared de 32×32 con la capa y la luz de cielo indicadas (0 = cueva a oscuras).
fn wall(layer: u16, sky: u8) -> (Vec<LitVertex>, Vec<u32>) {
    let light = VertexLight::new(sky, 0, 3, 0).expect("luz de pared");
    let corners = [[0u16, 0, 0], [0, 32, 0], [32, 32, 0], [32, 0, 0]];
    let vertices = corners
        .into_iter()
        .map(|position| LitVertex::new(MeshVertex::new(position, WALL_NORMAL, layer), light))
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// Cámara ortográfica que mira de frente la pared a 8 bloques (sin niebla apreciable).
/// `half_extent` es la semialtura visible en bloques.
fn camera(half_extent: f32) -> Camera {
    test_gpu::camera_ortografica(
        [16.5, 16.5, 8.0],
        [16.5, 16.5, 0.0],
        [0.0, 1.0, 0.0],
        half_extent,
    )
}

/// Vista lejana: muchos bloques en el encuadre.
const FAR: f32 = 20.0;
/// Vista de cerca: un bloque ocupa ~1 píxel por texel, sin mezcla de mips.
const NEAR: f32 = 1.0;

fn atmosphere() -> AtmosphereConfig {
    AtmosphereConfig::for_stream_radius(6).expect("radio válido")
}

fn render(layer: u16, sky: u8, config: AtmosphereConfig, table: Option<&EmissiveTable>) -> Vec<u8> {
    render_at(FAR, layer, sky, config, table)
}

fn render_at(
    half_extent: f32,
    layer: u16,
    sky: u8,
    config: AtmosphereConfig,
    table: Option<&EmissiveTable>,
) -> Vec<u8> {
    let (vertices, indices) = wall(layer, sky);
    let section = LitSection {
        key: SectionKey([0, 0, 0]),
        vertices: &vertices,
        indices: &indices,
    };
    let result = match table {
        Some(table) => render_lit_scene_with_lights_atmosphere_emissive(
            WIDTH,
            HEIGHT,
            &[section],
            camera(half_extent),
            &TextureSource::Classic,
            &[],
            LightsConfig::default(),
            config,
            table,
        ),
        None => render_lit_scene_with_lights_atmosphere(
            WIDTH,
            HEIGHT,
            &[section],
            camera(half_extent),
            &TextureSource::Classic,
            &[],
            LightsConfig::default(),
            config,
        ),
    };
    result.expect("render de la pared")
}

fn full(layer: u16, strength: f32) -> EmissiveTable {
    EmissiveTable::new([(
        layer,
        EmissiveLayer {
            strength,
            mask: EmissiveMask::Full,
        },
    )])
    .expect("tabla válida")
}

/// Media de los tres canales en la zona central (la pared llena el encuadre).
fn mean(rgba: &[u8]) -> f32 {
    let mut sum = 0u64;
    let mut count = 0u64;
    for y in 16..48 {
        for x in 16..48 {
            let index = ((y * WIDTH + x) * 4) as usize;
            sum += u64::from(rgba[index]) + u64::from(rgba[index + 1]) + u64::from(rgba[index + 2]);
            count += 3;
        }
    }
    sum as f32 / count as f32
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

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn brillo_tabla_vacia_no_cambia_ni_un_byte() {
    let crystal = layer_of(vx_core::CRYSTAL);
    for sky in [0, 15] {
        let base = render(crystal, sky, atmosphere(), None);
        let empty = render(crystal, sky, atmosphere(), Some(&EmissiveTable::default()));
        assert_eq!(max_delta(&base, &empty), 0, "cielo {sky}");
    }
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn brillo_el_cristal_se_ve_en_una_cueva_a_oscuras() {
    let crystal = layer_of(vx_core::CRYSTAL);
    let table = full(crystal, 0.85);
    let dark = mean(&render(crystal, 0, atmosphere(), None));
    let glowing = mean(&render(crystal, 0, atmosphere(), Some(&table)));
    // Otra capa en la tabla no puede encender el cristal.
    let other = full(layer_of(vx_core::STONE), 0.85);
    let untouched = mean(&render(crystal, 0, atmosphere(), Some(&other)));
    println!("[brillo] cristal a oscuras: {dark:.1} -> {glowing:.1} (otra capa: {untouched:.1})");
    assert!(dark < 30.0, "la fixture debe estar a oscuras: {dark}");
    assert!(glowing > dark + 60.0, "el cristal debe brillar: {glowing}");
    assert!(
        (untouched - dark).abs() < 0.01,
        "solo brilla la capa de la tabla"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn brillo_a_pleno_sol_no_quema_la_textura() {
    // A pleno sol la luz de la cara supera el brillo 0.5: manda la iluminación normal y la
    // imagen es la de siempre (el brillo es un suelo, no una suma).
    let crystal = layer_of(vx_core::CRYSTAL);
    let table = full(crystal, 0.5);
    let base = render(crystal, 15, atmosphere(), None);
    let lit = render(crystal, 15, atmosphere(), Some(&table));
    assert_eq!(max_delta(&base, &lit), 0);
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn brillo_el_oro_solo_enciende_sus_vetas() {
    // Máscara de saturación: las vetas amarillas brillan y la piedra gris sigue a oscuras.
    let gold = layer_of(vx_core::GOLD_ORE);
    let masked = EmissiveTable::new([(
        gold,
        EmissiveLayer {
            strength: 1.0,
            mask: EmissiveMask::Saturation {
                low: 0.15,
                high: 0.35,
            },
        },
    )])
    .expect("tabla válida");
    let dark = render_at(NEAR, gold, 0, atmosphere(), None);
    let veins = render_at(NEAR, gold, 0, atmosphere(), Some(&masked));
    let whole = render_at(NEAR, gold, 0, atmosphere(), Some(&full(gold, 1.0)));
    let (mut lit_px, mut grey_lit) = (0usize, 0usize);
    for (index, pixel) in veins.chunks_exact(4).enumerate() {
        let before = &dark[index * 4..index * 4 + 3];
        if (0..3).any(|c| pixel[c] > before[c] + 40) {
            lit_px += 1;
            let max = pixel[..3].iter().max().copied().unwrap_or(0);
            let min = pixel[..3].iter().min().copied().unwrap_or(0);
            if max - min < 20 {
                grey_lit += 1;
            }
        }
    }
    let (dark_mean, veins_mean, whole_mean) = (mean(&dark), mean(&veins), mean(&whole));
    println!(
        "[brillo] oro: {dark_mean:.1} -> vetas {veins_mean:.1} / entero {whole_mean:.1}; {lit_px} px encendidos, {grey_lit} grises"
    );
    assert!(lit_px > 0, "las vetas deben brillar");
    assert_eq!(grey_lit, 0, "la piedra gris no debe brillar");
    assert!(veins_mean > dark_mean + 5.0 && veins_mean < whole_mean - 10.0);
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn brillo_funciona_en_la_ruta_de_calidad() {
    let crystal = layer_of(vx_core::CRYSTAL);
    let config = atmosphere().with_quality(QUALITY_ALL).expect("calidad");
    let table = full(crystal, 0.85);
    let base = render(crystal, 0, config, None);
    let empty = render(crystal, 0, config, Some(&EmissiveTable::default()));
    let glowing = mean(&render(crystal, 0, config, Some(&table)));
    println!("[brillo] calidad: {:.1} -> {glowing:.1}", mean(&base));
    assert_eq!(max_delta(&base, &empty), 0);
    assert!(glowing > mean(&base) + 60.0);
}
