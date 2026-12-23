//! Regresiones GPU opt-in de F7-P7.
//!
//! Son ignoradas por `cargo test --workspace` porque requieren un adaptador gráfico. Se
//! ejecutan explícitamente con Vulkan y llaman a las mismas funciones offscreen que usan
//! las fixtures de evidencia y la producción.

use vx_core::tex::foliage as tile;
use vx_render::atmosphere::AtmosphereConfig;
use vx_render::lights::{DynamicLight, LightId, LightKind, LightsConfig};
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{Camera, MeshVertex, SectionKey};

use crate::offscreen::{
    render_lit_atmosphere, render_lit_scene_with_lights_atmosphere, LitSection,
};
use crate::{test_gpu, texture_source::TextureSource};

const WIDTH: u32 = 64;
const HEIGHT: u32 = 64;

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p7_cielo_cambia_con_direccion_y_no_se_pega_a_la_pantalla() {
    let config = AtmosphereConfig::for_stream_radius(6).expect("radio válido");
    let vertices: [LitVertex; 0] = [];
    let indices: [u32; 0] = [];

    let horizon = render_lit_atmosphere(
        WIDTH,
        HEIGHT,
        SectionKey([0; 3]),
        &vertices,
        &indices,
        test_gpu::camera_at([0.0; 3], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
        &TextureSource::Classic,
        config,
    )
    .expect("cielo horizontal");
    let zenith = render_lit_atmosphere(
        WIDTH,
        HEIGHT,
        SectionKey([0; 3]),
        &vertices,
        &indices,
        test_gpu::camera_at([0.0; 3], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        &TextureSource::Classic,
        config,
    )
    .expect("cielo vertical");
    let translated = render_lit_atmosphere(
        WIDTH,
        HEIGHT,
        SectionKey([0; 3]),
        &vertices,
        &indices,
        test_gpu::camera_at([100.0, 0.0, 0.0], [100.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
        &TextureSource::Classic,
        config,
    )
    .expect("cielo trasladado");

    let center = |image: &[u8]| test_gpu::pixel(image, WIDTH, WIDTH / 2, HEIGHT / 2);
    assert_ne!(center(&horizon), center(&zenith));
    assert_eq!(center(&horizon), center(&translated));
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p7_niebla_cambia_el_fragmento_del_mundo() {
    let (vertices, indices) = lit_quad(4, 15, 0, 3);
    let camera = test_gpu::face_camera(4).0;
    let clear = AtmosphereConfig::for_stream_radius(6)
        .expect("radio válido")
        .with_fog_density(0.0)
        .expect("niebla cero");
    let dense = clear.with_fog_density(0.01).expect("niebla acotada");

    let without_fog = render_lit_atmosphere(
        WIDTH,
        HEIGHT,
        SectionKey([0; 3]),
        &vertices,
        &indices,
        camera,
        &TextureSource::Classic,
        clear,
    )
    .expect("mundo sin niebla");
    let with_fog = render_lit_atmosphere(
        WIDTH,
        HEIGHT,
        SectionKey([0; 3]),
        &vertices,
        &indices,
        camera,
        &TextureSource::Classic,
        dense,
    )
    .expect("mundo con niebla");
    assert_ne!(
        test_gpu::pixel(&without_fog, WIDTH, WIDTH / 2, HEIGHT / 2),
        test_gpu::pixel(&with_fog, WIDTH, WIDTH / 2, HEIGHT / 2),
        "la niebla no debe ser un parámetro muerto"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p7_con_niebla_cero_conserva_la_imagen_de_p6_en_la_superficie() {
    let (vertices, indices) = lit_quad(4, 15, 0, 3);
    let section = LitSection {
        key: SectionKey([0; 3]),
        vertices: &vertices,
        indices: &indices,
    };
    let camera = test_gpu::face_camera(4).0;
    let p6 = crate::offscreen::render_lit_scene_with_lights(
        WIDTH,
        HEIGHT,
        &[section],
        camera,
        &TextureSource::Classic,
        &[],
        LightsConfig::default(),
    )
    .expect("render P6 de referencia");
    let p7 = render_lit_scene_with_lights_atmosphere(
        WIDTH,
        HEIGHT,
        &[section],
        camera,
        &TextureSource::Classic,
        &[],
        LightsConfig::default(),
        AtmosphereConfig::for_stream_radius(6)
            .expect("radio válido")
            .with_fog_density(0.0)
            .expect("niebla cero"),
    )
    .expect("render P7 sin niebla");
    let background = &p6[..4];
    let mut covered = 0;
    let mut max_delta = 0;
    for (a, b) in p6.chunks_exact(4).zip(p7.chunks_exact(4)) {
        if a == background {
            continue;
        }
        covered += 1;
        max_delta = max_delta.max(
            (0..3)
                .map(|index| a[index].abs_diff(b[index]))
                .max()
                .unwrap_or(0),
        );
    }
    assert!(covered > 0, "la fixture no cubrió ningún píxel");
    assert!(
        max_delta <= 1,
        "P7 con niebla cero cambió la superficie de P6: delta {max_delta}"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p7_niebla_y_cielo_comparten_el_rayo_en_perspectiva_y_ortografica() {
    let light = VertexLight::new(0, 0, 3, 0).expect("luz de fixture");
    let vertices: Vec<_> = [[0, 0, 0], [32, 0, 0], [32, 32, 0], [0, 32, 0]]
        .into_iter()
        .map(|position| LitVertex::new(MeshVertex::new(position, 4, 0), light))
        .collect();
    let indices = [0, 1, 2, 0, 2, 3];
    let section = LitSection {
        key: SectionKey([0, 0, -2]),
        vertices: &vertices,
        indices: &indices,
    };
    let mut config = AtmosphereConfig::default()
        .with_fog_density(0.01)
        .expect("niebla saturada");
    config.sun_halo_strength = 0.0;

    for orthographic in [false, true] {
        let camera = fog_probe_camera(orthographic);
        let sky = render_lit_scene_with_lights_atmosphere(
            WIDTH,
            HEIGHT,
            &[],
            camera,
            &TextureSource::Classic,
            &[],
            LightsConfig::default(),
            config,
        )
        .expect("cielo de control");
        let fogged = render_lit_scene_with_lights_atmosphere(
            WIDTH,
            HEIGHT,
            &[section],
            camera,
            &TextureSource::Classic,
            &[],
            LightsConfig::default(),
            config,
        )
        .expect("mundo saturado");
        let max_delta = sky
            .chunks_exact(4)
            .zip(fogged.chunks_exact(4))
            .map(|(a, b)| {
                (0..3)
                    .map(|index| a[index].abs_diff(b[index]))
                    .max()
                    .unwrap_or(0)
            })
            .max()
            .unwrap_or(0);
        assert!(
            max_delta <= 1,
            "el rayo compartido no converge en proyección {orthographic:?}: delta {max_delta}"
        );
    }
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p7_el_rayo_del_cielo_no_colapsa_con_far_infinito() {
    // La proyección en perspectiva con plano lejano en el infinito deja far.w = 0. Si el
    // umbral de 1e-6 del shader mandara al fallback (0,1,0), TODA la pantalla sería el color
    // del cenit; si usara la terna homogénea bien, la imagen coincidiría con la de una
    // proyección finita equivalente.
    let config = AtmosphereConfig::default()
        .with_fog_density(0.01)
        .expect("niebla saturada");
    let vertices: [LitVertex; 0] = [];
    let indices: [u32; 0] = [];
    let near = 0.1f32;
    let infinite_far = Camera {
        view_proj: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, -1.0, -1.0],
            [-16.0, -16.0, -near, 0.0],
        ],
        eye: [16.0, 16.0, 0.0],
    };
    let render = |camera: Camera| {
        render_lit_atmosphere(
            WIDTH,
            HEIGHT,
            SectionKey([0; 3]),
            &vertices,
            &indices,
            camera,
            &TextureSource::Classic,
            config,
        )
        .expect("cielo de la regresión de far infinito")
    };
    let finite = render(fog_probe_camera(false));
    let infinite = render(infinite_far);
    let up = render(test_gpu::camera_at(
        [16.0, 16.0, 0.0],
        [16.0, 17.0, 0.0],
        [0.0, 0.0, 1.0],
    ));

    let max_delta = finite
        .chunks_exact(4)
        .zip(infinite.chunks_exact(4))
        .map(|(a, b)| {
            (0..3)
                .map(|index| a[index].abs_diff(b[index]))
                .max()
                .unwrap_or(0)
        })
        .max()
        .unwrap_or(0);
    assert!(
        max_delta <= 1,
        "far infinito no coincide con la proyección finita equivalente: delta {max_delta}"
    );

    let center = test_gpu::pixel(&infinite, WIDTH, WIDTH / 2, HEIGHT / 2);
    assert_ne!(
        center,
        test_gpu::pixel(&up, WIDTH, WIDTH / 2, HEIGHT / 2),
        "el rayo colapsó al color de 'arriba' (fallback por w≈0)"
    );
    assert_ne!(
        test_gpu::pixel(&infinite, WIDTH, WIDTH - 1, 1),
        center,
        "el rayo debe variar con el píxel, no ser un color plano"
    );
    let mut distinct = std::collections::HashSet::new();
    for pixel in infinite.chunks_exact(4) {
        distinct.insert([pixel[0], pixel[1], pixel[2]]);
    }
    assert!(
        distinct.len() > 4,
        "la imagen de cielo es casi plana: {} colores",
        distinct.len()
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p7_redimension_y_aspecto_actualizan_el_rayo_del_cielo() {
    let config = AtmosphereConfig::for_stream_radius(6).expect("radio válido");
    let vertices: [LitVertex; 0] = [];
    let indices: [u32; 0] = [];
    let wide = render_lit_atmosphere(
        96,
        48,
        SectionKey([0; 3]),
        &vertices,
        &indices,
        fog_probe_camera_with_aspect(2.0),
        &TextureSource::Classic,
        config,
    )
    .expect("cielo ancho");
    let tall = render_lit_atmosphere(
        48,
        96,
        SectionKey([0; 3]),
        &vertices,
        &indices,
        fog_probe_camera_with_aspect(0.5),
        &TextureSource::Classic,
        config,
    )
    .expect("cielo alto");
    assert_eq!(wide.len(), 96 * 48 * 4);
    assert_eq!(tall.len(), 48 * 96 * 4);
    assert!(wide.chunks_exact(4).all(|pixel| pixel[3] == 255));
    assert!(tall.chunks_exact(4).all(|pixel| pixel[3] == 255));
    assert_ne!(
        test_gpu::pixel(&wide, 96, 95, 1),
        test_gpu::pixel(&tall, 48, 47, 1),
        "el aspecto no debe colapsar a una misma muestra central"
    );
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p7_conserva_la_ruta_de_luces_dinamicas_de_p6() {
    let (vertices, indices) = lit_quad(4, 15, 0, 3);
    let section = LitSection {
        key: SectionKey([0; 3]),
        vertices: &vertices,
        indices: &indices,
    };
    let light = DynamicLight::new(
        LightId::new(1).expect("id"),
        LightKind::Stress,
        [0.5, 0.5, 6.0],
        10.0,
        [1.0, 0.7, 0.3],
        2.0,
    )
    .expect("luz válida");
    let image = render_lit_scene_with_lights_atmosphere(
        WIDTH,
        HEIGHT,
        &[section],
        test_gpu::face_camera(4).0,
        &TextureSource::Classic,
        &[light],
        LightsConfig::default(),
        AtmosphereConfig::for_stream_radius(6).expect("radio válido"),
    )
    .expect("pipeline P7 sobre P6");
    assert!(image.chunks_exact(4).any(|pixel| pixel[3] == 255));
}

#[test]
#[ignore = "requiere GPU; ejecutar con WGPU_BACKEND=vulkan"]
fn p7_conserva_el_alpha_cutout_del_follaje() {
    let config = AtmosphereConfig::for_stream_radius(6).expect("radio válido");
    let empty_vertices: [LitVertex; 0] = [];
    let empty_indices: [u32; 0] = [];
    let camera =
        test_gpu::camera_ortografica([1.0, 1.0, 4.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], 2.0);
    let sky = render_lit_atmosphere(
        WIDTH,
        HEIGHT,
        SectionKey([0; 3]),
        &empty_vertices,
        &empty_indices,
        camera,
        &TextureSource::Classic,
        config,
    )
    .expect("cielo de control");
    let (vertices, indices) = plant();
    let plant_image = render_lit_atmosphere(
        WIDTH,
        HEIGHT,
        SectionKey([0; 3]),
        &vertices,
        &indices,
        camera,
        &TextureSource::Classic,
        config,
    )
    .expect("follaje con P7");
    let equal = sky
        .chunks_exact(4)
        .zip(plant_image.chunks_exact(4))
        .filter(|(sky_pixel, plant_pixel)| sky_pixel == plant_pixel)
        .count();
    let different = sky
        .chunks_exact(4)
        .zip(plant_image.chunks_exact(4))
        .filter(|(sky_pixel, plant_pixel)| sky_pixel != plant_pixel)
        .count();
    assert!(equal > 0, "el discard del alpha debe dejar ver el cielo");
    assert!(
        different > 0,
        "la fixture debe conservar píxeles de follaje"
    );
}

fn lit_quad(normal: u8, sky: u8, block: u8, ao: u8) -> (Vec<LitVertex>, Vec<u32>) {
    let (mesh, indices) = test_gpu::face_quad(normal);
    let light = VertexLight::new(sky, block, ao, 0).expect("luz de vértice");
    let vertices = mesh
        .into_iter()
        .map(|vertex| LitVertex::new(vertex, light))
        .collect();
    (vertices, indices)
}

fn plant() -> (Vec<LitVertex>, Vec<u32>) {
    let light = VertexLight::new(15, 0, 3, 0).expect("luz de follaje");
    let mut vertices = Vec::with_capacity(8);
    let mut indices = Vec::with_capacity(12);
    for (normal, corners) in [
        (6u8, [[0, 0, 0], [2, 0, 2], [2, 2, 2], [0, 2, 0]]),
        (7u8, [[0, 0, 2], [2, 0, 0], [2, 2, 0], [0, 2, 2]]),
    ] {
        let base = vertices.len() as u32;
        vertices.extend(
            corners.into_iter().map(|position| {
                LitVertex::new(MeshVertex::new(position, normal, tile::LAYER), light)
            }),
        );
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (vertices, indices)
}

fn fog_probe_camera(orthographic: bool) -> Camera {
    let near = 0.1_f32;
    let far = 256.0_f32;
    let view_proj = if orthographic {
        [
            [1.0 / 32.0, 0.0, 0.0, 0.0],
            [0.0, 1.0 / 32.0, 0.0, 0.0],
            [0.0, 0.0, 1.0 / (near - far), 0.0],
            [-0.5, -0.5, near / (near - far), 1.0],
        ]
    } else {
        [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, far / (near - far), -1.0],
            [-16.0, -16.0, near * far / (near - far), 0.0],
        ]
    };
    Camera {
        view_proj,
        eye: [16.0, 16.0, 0.0],
    }
}

fn fog_probe_camera_with_aspect(aspect: f32) -> Camera {
    let mut camera = fog_probe_camera(false);
    camera.view_proj[0][0] /= aspect;
    camera
}
