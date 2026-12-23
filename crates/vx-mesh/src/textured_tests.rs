//! Regresiones de la expansión con capas: catálogo completo y geometría real.
use super::*;
use vx_core::gen::{generate_section, WorldKind};
use vx_core::tex::TileMap;

/// Id de un número de material con estado 0 (las tablas de abajo están transcritas como
/// materiales de §2.5, igual que en el catálogo de texturas).
const fn mat(material: u16) -> BlockId {
    vx_core::block_id(material as u8, 0)
}

fn quad(block: BlockId, dir: u8) -> Quad {
    Quad {
        x: 0,
        y: 0,
        z: 0,
        w: 8,
        h: 4,
        dir,
        block,
    }
}

#[test]
fn los_16_materiales_hornean_sus_seis_caras_sin_alterar_la_geometria() {
    // Tabla independiente de la implementación: +X,-X,+Y,-Y,+Z,-Z.
    let expected = [
        [0, 0, 0, 0, 0, 0],
        [1, 1, 1, 1, 1, 1],
        [3, 3, 2, 1, 3, 3],
        [4, 4, 4, 4, 4, 4],
        [5, 5, 5, 5, 5, 5],
        [7, 7, 6, 6, 7, 7],
        [8, 8, 8, 8, 8, 8],
        [9, 9, 9, 9, 9, 9],
        [10, 10, 10, 10, 10, 10],
        [11, 11, 11, 11, 11, 11],
        [12, 12, 12, 12, 12, 12],
        [13, 13, 13, 13, 13, 13],
        [14, 14, 14, 14, 14, 14],
        [15, 15, 15, 15, 15, 15],
        [17, 17, 16, 16, 17, 17],
        [18, 18, 18, 18, 18, 18],
    ];
    let map = TileMap::new();
    let quads: Vec<_> = (1..=16u16)
        .flat_map(|material| (0..6).map(move |dir| quad(mat(material), dir)))
        .collect();
    let mut legacy = MeshBuffers::default();
    build_buffers(&quads, &mut legacy);
    let textured = build_buffers_textured(&quads, &map).expect("catálogo válido");
    assert_eq!(textured.indices, legacy.indices);
    assert_eq!(textured.verts.len(), quads.len() * 4);
    assert_eq!(textured.indices.len(), quads.len() * 6);
    let mut used = std::collections::BTreeSet::new();
    for (index, q) in quads.iter().enumerate() {
        let layer = expected[(q.block as usize >> 5) - 1][q.dir as usize];
        used.insert(layer);
        for vertex in index * 4..index * 4 + 4 {
            assert_eq!(textured.verts[vertex].0, legacy.verts[vertex].0);
            assert_eq!(textured.verts[vertex].1, q.dir);
            assert_eq!(
                textured.verts[vertex].2, layer,
                "bloque {}, cara {}",
                q.block, q.dir
            );
            assert_eq!(
                legacy.verts[vertex].2, q.block,
                "la API anterior conserva el id"
            );
        }
    }
    assert_eq!(
        used.into_iter().collect::<Vec<_>>(),
        (0..19).collect::<Vec<_>>()
    );
}

#[test]
fn el_builder_conserva_un_quad_greedy_de_8x4_sin_subdividirlo() {
    // P7: el builder no debe convertir un quad greedy de 8x4 en 32 quads unidad.
    let map = TileMap::new();
    let greedy = quad(mat(1), DIR_POS_Z);
    let mut legacy = MeshBuffers::default();
    build_buffers(&[greedy], &mut legacy);
    let textured = build_buffers_textured(&[greedy], &map).expect("piedra registrada");

    assert_eq!(greedy.area(), 32);
    assert_eq!(textured.verts.len(), 4);
    assert_eq!(textured.indices.len(), 6);
    assert_eq!(textured.indices, legacy.indices);
    assert_eq!(textured.indices, vec![0, 1, 2, 0, 2, 3]);
    let corners = [[0, 0, 1], [8, 0, 1], [8, 4, 1], [0, 4, 1]];
    for (vertex, expected) in textured.verts.iter().zip(corners) {
        assert_eq!(vertex.0, expected);
        assert_eq!(vertex.1, DIR_POS_Z);
        assert_eq!(vertex.2, 0);
        assert!(vertex.0.iter().all(|p| *p <= SEC as u16));
    }
    assert_eq!(textured.verts.len() * 8, 32);
}

#[test]
fn la_expansion_texturada_conserva_los_tres_meshers_en_coordenadas_negativas() {
    let map = TileMap::new();
    for world in [WorldKind::Plain, WorldKind::Caves, WorldKind::City] {
        for sy in 0..3 {
            let section = generate_section(world, -2, sy, -3, 1234);
            let padded = Padded::isolated(&section);
            for mesh in [mesh_naive, mesh_greedy, mesh_binary] {
                let quads = mesh(&padded);
                let mut legacy = MeshBuffers::default();
                build_buffers(&quads, &mut legacy);
                let textured = build_buffers_textured(&quads, &map).expect("material generado");
                assert_eq!(textured.indices, legacy.indices);
                assert_eq!(textured.verts.len(), legacy.verts.len());
                for (new, old) in textured.verts.iter().zip(&legacy.verts) {
                    assert_eq!((new.0, new.1), (old.0, old.1));
                    assert!(new.0.into_iter().all(|p| p <= SEC as u16));
                    assert!(new.2 < map.layer_count());
                }
            }
        }
    }
}

#[test]
fn entradas_invalidas_no_producen_buffers_y_el_vacio_es_valido() {
    let map = TileMap::new();
    for (block, dir) in [
        (AIR, 0),
        // Material 200: sin registro (F13-P6a registra hasta el 41).
        (mat(200), 0),
        (u16::MAX, 0),
        (mat(1), 6),
        (mat(1), u8::MAX),
    ] {
        let quads = [quad(mat(1), 0), quad(block, dir)];
        assert_eq!(
            build_buffers_textured(&quads, &map).unwrap_err(),
            TextureLayerError {
                quad: 1,
                block,
                dir
            }
        );
    }
    let empty = build_buffers_textured(&[], &map).expect("una sección vacía es válida");
    assert!(empty.verts.is_empty());
    assert!(empty.indices.is_empty());
}

#[test]
#[ignore = "medición manual; cargo test --release -p vx-mesh benchmark_expansion -- --ignored --nocapture"]
fn benchmark_expansion() {
    use std::hint::black_box;
    use std::time::Instant;
    let map = TileMap::new();
    let quads: Vec<_> = (0..40_000)
        .map(|i| quad(mat(1 + (i % 16) as u16), (i % 6) as u8))
        .collect();
    let legacy = || {
        let mut out = MeshBuffers {
            verts: Vec::with_capacity(quads.len() * 4),
            indices: Vec::with_capacity(quads.len() * 6),
        };
        build_buffers(black_box(&quads), &mut out);
        black_box(out);
    };
    let textured = || {
        black_box(build_buffers_textured(black_box(&quads), black_box(&map)).unwrap());
    };
    for _ in 0..3 {
        legacy();
        textured();
    }
    let mut before = Vec::new();
    let mut after = Vec::new();
    let measure = |run: &dyn Fn()| {
        let start = Instant::now();
        for _ in 0..10 {
            run();
        }
        start.elapsed().as_secs_f64() * 1000.0 / 10.0
    };
    for repetition in 0..9 {
        if repetition % 2 == 0 {
            before.push(measure(&legacy));
            after.push(measure(&textured));
        } else {
            after.push(measure(&textured));
            before.push(measure(&legacy));
        }
    }
    before.sort_by(f64::total_cmp);
    after.sort_by(f64::total_cmp);
    println!("[p5] 40000 quads; ms mediana/pasada: ids={:.3}, capas={:.3}; 3 calentamientos + 9x10 alternadas", before[4], after[4]);
}
