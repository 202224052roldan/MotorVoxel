//! CONTRATO DE VERTICES — no se toca al optimizar.
//!
//! Congela la expansión quad -> (vertices, indices) y, sobre todo, una invariante que ya nos
//! costó un bug: las posiciones son **locales a la sección** (0..=32). El origen va aparte,
//! por uniform por dibujo. Si alguien vuelve a meter coordenadas absolutas en u16, este test
//! falla en vez de aparecer "medio mundo invisible" en pantalla.

use vx_core::gen::{generate_section, WorldKind};
use vx_core::mesh_input::Padded;
use vx_mesh::{build_buffers, mesh_greedy, MeshBuffers};

fn buffers_de(kind: WorldKind, sy: i32) -> MeshBuffers {
    let s = generate_section(kind, 0, sy, 0, 20261027);
    let p = Padded::isolated(&s);
    let quads = mesh_greedy(&p);
    let mut b = MeshBuffers::default();
    build_buffers(&quads, &mut b);
    b
}

#[test]
fn cada_quad_produce_4_vertices_y_6_indices() {
    for (kind, sy) in [
        (WorldKind::Plain, 1),
        (WorldKind::Caves, 1),
        (WorldKind::City, 1),
    ] {
        let s = generate_section(kind, 0, sy, 0, 20261027);
        let p = Padded::isolated(&s);
        let quads = mesh_greedy(&p);
        let b = buffers_de(kind, sy);
        assert_eq!(b.verts.len(), quads.len() * 4, "{kind:?}: vértices");
        assert_eq!(b.indices.len(), quads.len() * 6, "{kind:?}: índices");
    }
}

#[test]
fn los_indices_apuntan_a_vertices_validos() {
    for (kind, sy) in [
        (WorldKind::Plain, 1),
        (WorldKind::Caves, 1),
        (WorldKind::City, 1),
    ] {
        let b = buffers_de(kind, sy);
        let n = b.verts.len() as u32;
        for (i, idx) in b.indices.iter().enumerate() {
            assert!(
                *idx < n,
                "{kind:?}: índice {i} = {idx} fuera de rango (n={n})"
            );
        }
    }
}

/// LA invariante del bug de F5: nada de coordenadas absolutas.
#[test]
fn las_posiciones_son_locales_a_la_seccion() {
    for (kind, sy) in [
        (WorldKind::Plain, 1),
        (WorldKind::Caves, 1),
        (WorldKind::City, 1),
    ] {
        let b = buffers_de(kind, sy);
        for (pos, _, _) in &b.verts {
            for (eje, v) in pos.iter().enumerate() {
                assert!(
                    *v <= 32,
                    "{kind:?}: coordenada local fuera de la sección (eje {eje} = {v}). \
                     Las posiciones deben ser 0..=32 y el origen ir por uniform."
                );
            }
        }
    }
}

#[test]
fn cada_vertice_hereda_direccion_y_material_del_quad() {
    let s = generate_section(WorldKind::Caves, 0, 1, 0, 20261027);
    let p = Padded::isolated(&s);
    let quads = mesh_greedy(&p);
    let mut b = MeshBuffers::default();
    build_buffers(&quads, &mut b);
    for (qi, q) in quads.iter().enumerate() {
        for v in 0..4 {
            let (_, dir, block) = b.verts[qi * 4 + v];
            assert_eq!(dir, q.dir, "quad {qi}: dirección del vértice {v}");
            assert_eq!(block, q.block, "quad {qi}: material del vértice {v}");
        }
    }
}
// Nota de diseño: NO se congela un hash del orden de emisión. Un optimizador legítimo puede
// reordenar los quads sin cambiar la imagen; el conjunto de caras ya está congelado en
// contrato_mesher.rs. Aquí se congela la EXPANSIÓN: 4 vértices / 6 índices, índices válidos,
// coordenadas locales y atributos heredados del quad.
