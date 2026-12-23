//! F8-P6.3: los cultivos en la GPU con la pipeline de producción (opt-in, requiere adaptador).
//!
//! La malla de cultivos usa el vértice de 12 B y el shader del terreno, así que el render fuera
//! de pantalla del terreno la dibuja exactamente como el juego. Deja la imagen en
//! `target/tmp/p63_cultivos.rgba` (RGBA8, 640×400) para revisarla a ojo.
use glam::Vec3;
use vx_core::sim::plants::{Crop, Species, STAGE_BASE_TICKS};
use vx_core::tex::TileMap;
use vx_render::atmosphere::AtmosphereConfig;
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{Camera, MeshVertex, SectionKey};
use vx_render_wgpu::offscreen::render_lit_atmosphere;
use vx_render_wgpu::texture_source::TextureSource;

const WIDTH: u32 = 640;
const HEIGHT: u32 = 400;
const COORD: [i32; 3] = [0, 2, 0];

/// Suelo de hierba: caras +Y de la capa local y = 0 en 14×14 bloques.
fn ground() -> (Vec<LitVertex>, Vec<u32>) {
    let layer = TileMap::new().layer(vx_core::GRASS, 2);
    let light = VertexLight::new(15, 0, 3, 0).expect("luz");
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for z in 0..14u16 {
        for x in 0..14u16 {
            let base = vertices.len() as u32;
            for [cx, cz] in [[x, z], [x + 1, z], [x + 1, z + 1], [x, z + 1]] {
                vertices.push(LitVertex::new(
                    MeshVertex::new([cx, 1, cz], 2, layer),
                    light,
                ));
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    (vertices, indices)
}

/// Campo de trigo: cada columna `x` en una etapa (0..=7, repetidas) y la última franja madura.
fn field() -> Vec<([i32; 3], Crop)> {
    let mut crops = Vec::new();
    for z in 2..12 {
        for x in 1..13 {
            let stage = if z >= 9 { 7 } else { (x - 1) % 8 };
            let ticks = u64::try_from(stage).expect("etapa") * (STAGE_BASE_TICKS + 400);
            let crop =
                Crop::planted(Species::Wheat, 9, [x, 65, z], 0).advance(9, [x, 65, z], ticks);
            crops.push(([x, 65, z], crop));
        }
    }
    crops
}

fn camera() -> Camera {
    let eye = Vec3::new(6.5, 68.4, -3.0);
    let look = Vec3::new(6.5, 65.2, 6.5);
    let view = crate::look_at_rh(eye, look, Vec3::Y);
    let proj = crate::perspective_rh(70f32.to_radians(), WIDTH as f32 / HEIGHT as f32, 0.1, 200.0);
    Camera {
        view_proj: (proj * view).to_cols_array_2d(),
        eye: eye.to_array(),
    }
}

fn render(vertices: &[LitVertex], indices: &[u32]) -> Vec<u8> {
    render_lit_atmosphere(
        WIDTH,
        HEIGHT,
        SectionKey(COORD),
        vertices,
        indices,
        camera(),
        &TextureSource::Classic,
        AtmosphereConfig::for_stream_radius(6).expect("radio"),
    )
    .expect("render fuera de pantalla")
}

#[test]
#[ignore = "requiere GPU; deja target/tmp/p63_cultivos.rgba para revisarla"]
fn p63_el_campo_de_trigo_se_dibuja_con_la_pipeline_del_terreno() {
    let (mut vertices, mut indices) = ground();
    let bare = render(&vertices, &indices);
    let (crop_vertices, crop_indices) = vx_jobs::crops::mesh_section(COORD, field(), None);
    let offset = vertices.len() as u32;
    vertices.extend_from_slice(&crop_vertices);
    indices.extend(crop_indices.iter().map(|i| i + offset));
    let image = render(&vertices, &indices);
    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
    std::fs::create_dir_all(&out).expect("salida");
    std::fs::write(out.join("p63_cultivos.rgba"), &image).expect("imagen");
    let changed = image
        .chunks_exact(4)
        .zip(bare.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count();
    let total = (WIDTH * HEIGHT) as usize;
    assert!(
        changed * 10 > total,
        "el trigo cubre muy poco: {changed} de {total} píxeles"
    );
}
