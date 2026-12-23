use super::*;
use vx_core::{mesh_input::Neighbors, Section, GRASS, STONE};

#[test]
fn planta_son_dos_planos_y_no_oculta_la_piedra_vecina() {
    let section = Section::from_fn(|x, y, z| match [x, y, z] {
        [1, 1, 1] => tile::BLOCK,
        [2, 1, 1] => STONE,
        _ => AIR,
    });
    let p = Padded::isolated(&section);
    let quads = mesh_vegetated(&p, [-2, 1, 3]);
    assert_eq!(quads.iter().filter(|q| q.block == STONE).count(), 6);
    let plants: Vec<_> = quads
        .iter()
        .filter(|q| q.block == tile::BLOCK)
        .copied()
        .collect();
    assert_eq!(plants.len(), 2);
    let buffers = build_buffers_vegetated(&plants, &TileMap::new()).unwrap();
    assert_eq!(buffers.verts.len(), 8);
    assert_eq!(buffers.indices.len(), 12);
    for (plane, vertices) in buffers.verts.chunks_exact(4).enumerate() {
        assert!(vertices
            .iter()
            .all(|(p, n, l)| p.iter().all(|&v| (1..=2).contains(&v))
                && *n == 6 + plane as u8
                && *l == tile::LAYER));
        assert_eq!(vertices.iter().filter(|(p, _, _)| p[1] == 1).count(), 2);
        // Diagonal de cada plano: nunca hay una pared alineada con X o Z.
        assert_ne!(vertices[0].0[0], vertices[1].0[0]);
        assert_ne!(vertices[0].0[2], vertices[1].0[2]);
    }
    assert!(build_buffers_textured(&plants, &TileMap::new()).is_err());
    assert!(p.raw_data().contains(&tile::BLOCK), "no mutar la entrada");
}

#[test]
fn decoracion_es_estable_y_solo_nace_sobre_hierba_libre() {
    let section = Section::from_fn(|x, y, z| {
        if y == 0 {
            GRASS
        } else if x < 16 && y == 1 && z < 16 {
            STONE
        } else {
            AIR
        }
    });
    let p = Padded::isolated(&section);
    let quads = mesh_vegetated(&p, [-8, 0, -11]);
    assert_eq!(quads, mesh_vegetated(&p, [-8, 0, -11]));
    let cubes: Vec<_> = quads.iter().filter(|q| q.dir < 6).copied().collect();
    assert_eq!(cubes, mesh_greedy(&p));
    let plants: Vec<_> = quads.iter().filter(|q| q.dir >= 6).collect();
    assert!(!plants.is_empty());
    for q in plants {
        assert_eq!(q.y, 1);
        assert_eq!(p.at(q.x as i32, 1, q.z as i32), AIR);
        assert_eq!(p.at(q.x as i32, 0, q.z as i32), GRASS);
    }
}

#[test]
fn halo_vertical_y_horizontal_no_pierden_plantas_ni_caras() {
    let below = Section::uniform(GRASS);
    let center = Section::uniform(AIR);
    let p = Padded::new(
        &center,
        &Neighbors {
            neg_y: Some(&below),
            ..Default::default()
        },
    );
    let quads = mesh_vegetated(&p, [0, 1, 0]);
    assert!(!quads.is_empty());
    assert!(quads.iter().all(|q| q.dir >= 6 && q.y == 0));
    let buffers = build_buffers_vegetated(&quads, &TileMap::new()).unwrap();
    assert!(buffers
        .verts
        .iter()
        .all(|(p, _, _)| p.iter().all(|&v| v <= 32)));
    let center = Section::uniform(STONE);
    let neighbor = Section::uniform(tile::BLOCK);
    let p = Padded::new(
        &center,
        &Neighbors {
            pos_x: Some(&neighbor),
            ..Default::default()
        },
    );
    let quads = mesh_vegetated(&p, [i32::MAX, i32::MIN, -1]);
    assert_eq!(quads.len(), 6);
    assert!(quads.iter().all(|q| q.block == STONE));
}

#[test]
fn builder_valida_patrones_y_conserva_cubos_byte_a_byte() {
    let section = Section::uniform(STONE);
    let quads = mesh_greedy(&Padded::isolated(&section));
    let map = TileMap::new();
    let legacy = build_buffers_textured(&quads, &map).unwrap();
    let actual = build_buffers_vegetated(&quads, &map).unwrap();
    assert_eq!(actual.verts, legacy.verts);
    assert_eq!(actual.indices, legacy.indices);
    let good = Quad {
        x: 31,
        y: 31,
        z: 31,
        w: 1,
        h: 1,
        dir: CROSS_A,
        block: tile::BLOCK,
    };
    let edge = build_buffers_vegetated(&[good], &map).unwrap();
    assert!(edge
        .verts
        .iter()
        .all(|(p, _, _)| p.iter().all(|&v| v <= 32)));
    for bad in [
        Quad { dir: 8, ..good },
        Quad {
            block: STONE,
            ..good
        },
        Quad { w: 2, ..good },
        Quad { x: 32, ..good },
    ] {
        assert!(build_buffers_vegetated(&[bad], &map).is_err());
    }
}

#[test]
#[ignore = "medición manual: comparar coste adicional de decoración en release"]
fn benchmark_vegetated() {
    use std::{hint::black_box, time::Instant};
    let p = Padded::isolated(&vx_core::gen::generate_section(
        vx_core::gen::WorldKind::Plain,
        0,
        1,
        0,
        42,
    ));
    for _ in 0..10 {
        black_box(mesh_greedy(&p));
        black_box(mesh_vegetated(&p, [0, 1, 0]));
    }
    let decorated = mesh_vegetated(&p, [0, 1, 0]);
    println!(
        "[vegetated] quads solidos={} plantas={} total={}",
        mesh_greedy(&p).len(),
        decorated.iter().filter(|q| q.dir >= CROSS_A).count() / 2,
        decorated.len()
    );
    for round in 0..7 {
        let measure = |foliage| {
            let start = Instant::now();
            for _ in 0..100 {
                black_box(if foliage {
                    mesh_vegetated(&p, [0, 1, 0])
                } else {
                    mesh_greedy(&p)
                });
            }
            start.elapsed().as_secs_f64() * 10_000.0
        };
        let (old, new) = if round % 2 == 0 {
            (measure(false), measure(true))
        } else {
            let new = measure(true);
            (measure(false), new)
        };
        println!("[vegetated] us/seccion solidos={old:.3} con_plantas={new:.3}");
    }
}

/// Las hierbas de los biomas de F13-P6a (seca, de selva, fría y de pradera) también dan matas:
/// `vx-mesh` usa la lista cerrada `vx_core::is_grass_top`, no solo `GRASS` (D-01 del
/// inventario de `z_JUEGO`).
#[test]
fn las_hierbas_de_bioma_tambien_dan_plantas() {
    for grass in [
        vx_core::GRASS_DRY,
        vx_core::GRASS_JUNGLE,
        vx_core::GRASS_COLD,
        vx_core::GRASS_MEADOW,
    ] {
        let section = Section::from_fn(|_, y, _| if y == 0 { grass } else { AIR });
        let p = Padded::isolated(&section);
        let quads = mesh_vegetated(&p, [-8, 0, -11]);
        let plants: Vec<_> = quads.iter().filter(|q| q.dir >= 6).collect();
        assert!(!plants.is_empty(), "sin plantas sobre {grass:?}");
        for q in plants {
            assert_eq!(q.y, 1);
            assert_eq!(p.at(q.x as i32, 0, q.z as i32), grass);
        }
    }
}
