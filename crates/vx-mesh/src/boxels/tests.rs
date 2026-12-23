use super::*;
use std::collections::{BTreeMap, BTreeSet};
use vx_core::{
    boxels::{BoxelEdits, Shape},
    mesh_input::Neighbors,
    Section, STONE, WOOD,
};

fn snapshots(edits: &BoxelEdits, coord: [i32; 3]) -> ShapeSnapshots {
    std::array::from_fn(|slot| {
        let (x, y, z) = if slot == 0 {
            (0, 0, 0)
        } else {
            dir_offset((slot - 1) as u8 ^ 1)
        };
        edits.snapshot([coord[0] + x, coord[1] + y, coord[2] + z])
    })
}
type Face = (u8, [i32; 3], BlockId);
fn expand(mesh: &BoxelMesh, coord: [i32; 3]) -> BTreeSet<Face> {
    let mut out = BTreeSet::new();
    let mut add = |dir: u8, plane: [u16; 3], size: [u16; 2], block: BlockId| {
        for v in 0..size[1] {
            for u in 0..size[0] {
                let mut p = plane.map(i32::from);
                match dir {
                    0 | 1 => {
                        p[2] += i32::from(u);
                        p[1] += i32::from(v)
                    }
                    2 | 3 => {
                        p[0] += i32::from(u);
                        p[2] += i32::from(v)
                    }
                    _ => {
                        p[0] += i32::from(u);
                        p[1] += i32::from(v)
                    }
                }
                for i in 0..3 {
                    p[i] += coord[i] * 256;
                }
                assert!(out.insert((dir, p, block)), "cara duplicada {dir} {p:?}");
            }
        }
    };
    for q in &mesh.coarse {
        if q.dir >= 6 {
            continue;
        }
        let mut p = [u16::from(q.x) * 8, u16::from(q.y) * 8, u16::from(q.z) * 8];
        if q.dir.is_multiple_of(2) {
            p[q.dir as usize / 2] += 8;
        }
        add(q.dir, p, [u16::from(q.w) * 8, u16::from(q.h) * 8], q.block);
    }
    for q in &mesh.fine {
        add(q.dir, q.plane, q.size, q.block);
    }
    out
}
/// Oráculo de microcubos explícitos: no usa el culling ni el greedy del mesher.
fn expected(
    edits: &BoxelEdits,
    base: &BTreeMap<[i32; 3], BlockId>,
    coord: [i32; 3],
) -> BTreeSet<Face> {
    let mut cells = base.keys().copied().collect::<BTreeSet<_>>();
    for slot in 0..7 {
        let (x, y, z) = if slot == 0 {
            (0, 0, 0)
        } else {
            dir_offset((slot - 1) as u8 ^ 1)
        };
        let key = [coord[0] + x, coord[1] + y, coord[2] + z];
        if let Some(section) = edits.snapshot(key) {
            for (p, _) in section.cells() {
                cells.insert(std::array::from_fn(|i| key[i] * 32 + i32::from(p[i])));
            }
        }
    }
    let mut cubes = BTreeMap::new();
    for cell in cells {
        for y in 0..8 {
            for z in 0..8 {
                for x in 0..8 {
                    let micro = [x, y, z];
                    let block = if let Some(parts) = edits.cell(cell) {
                        parts
                            .pieces()
                            .iter()
                            .find(|p| {
                                (0..3).all(|i| {
                                    p.bounds.min()[i] <= micro[i] * 2
                                        && micro[i] * 2 < p.bounds.max()[i]
                                })
                            })
                            .map_or(AIR, |p| p.block)
                    } else {
                        base.get(&cell).copied().unwrap_or(AIR)
                    };
                    if block != AIR {
                        cubes.insert(
                            std::array::from_fn(|i| cell[i] * 8 + i32::from(micro[i])),
                            block,
                        );
                    }
                }
            }
        }
    }
    let offsets = [
        [1, 0, 0],
        [-1, 0, 0],
        [0, 1, 0],
        [0, -1, 0],
        [0, 0, 1],
        [0, 0, -1],
    ];
    let mut out = BTreeSet::new();
    for (pos, block) in &cubes {
        if pos.map(|v| v.div_euclid(256)) != coord {
            continue;
        }
        for (dir, offset) in offsets.iter().enumerate() {
            let neighbor = std::array::from_fn(|i| pos[i] + offset[i]);
            if !cubes.contains_key(&neighbor) {
                let mut p = *pos;
                if dir.is_multiple_of(2) {
                    p[dir / 2] += 1;
                }
                out.insert((dir as u8, p, *block));
            }
        }
    }
    out
}
fn check(edits: &BoxelEdits, base: &BTreeMap<[i32; 3], BlockId>, coord: [i32; 3]) -> BoxelMesh {
    check_mode(edits, base, coord, true)
}
fn check_mode(
    edits: &BoxelEdits,
    base: &BTreeMap<[i32; 3], BlockId>,
    coord: [i32; 3],
    boxes: bool,
) -> BoxelMesh {
    let sections: Vec<_> = (0..7)
        .map(|slot| {
            let (x, y, z) = if slot == 0 {
                (0, 0, 0)
            } else {
                dir_offset((slot - 1) as u8 ^ 1)
            };
            let key = [coord[0] + x, coord[1] + y, coord[2] + z];
            Section::from_fn(|x, y, z| {
                *base
                    .get(&[
                        key[0] * 32 + x as i32,
                        key[1] * 32 + y as i32,
                        key[2] * 32 + z as i32,
                    ])
                    .unwrap_or(&AIR)
            })
        })
        .collect();
    let p = Padded::new(
        &sections[0],
        &Neighbors {
            neg_x: Some(&sections[1]),
            pos_x: Some(&sections[2]),
            neg_y: Some(&sections[3]),
            pos_y: Some(&sections[4]),
            neg_z: Some(&sections[5]),
            pos_z: Some(&sections[6]),
        },
    );
    let mesh = mesh_boxels_with(&p, coord, &snapshots(edits, coord), boxes);
    assert_eq!(expand(&mesh, coord), expected(edits, base, coord));
    mesh
}

#[test]
fn unedited_path_keeps_exact_legacy_geometry_and_bytes() {
    for kind in [
        vx_core::gen::WorldKind::Plain,
        vx_core::gen::WorldKind::Caves,
        vx_core::gen::WorldKind::City,
    ] {
        let section = vx_core::gen::generate_section(kind, 0, 1, 0, 42);
        let p = Padded::isolated(&section);
        let a = foliage::mesh_vegetated(&p, [0, 1, 0]);
        let b = mesh_boxels(&p, [0, 1, 0], &std::array::from_fn(|_| None));
        assert_eq!(a, b.coarse);
        assert!(b.fine.is_empty());
        let map = vx_core::tex::TileMap::new();
        let a = foliage::build_buffers_vegetated(&a, &map).unwrap();
        let b = b.build_buffers(&map).unwrap();
        assert_eq!(a.verts, b.verts);
        assert_eq!(a.indices, b.indices);
    }
}
#[test]
fn thin_post_and_complementary_materials_match_independent_surface() {
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [0; 3],
            &Shape::rectangular([4, 10, 4]).unwrap(),
            STONE,
            |_| Some(AIR),
        )
        .unwrap();
    let mesh = check(&edits, &BTreeMap::new(), [0; 3]);
    assert_eq!(mesh.fine.len(), 6);
    assert_eq!(expand(&mesh, [0; 3]).len(), 48);
    edits = BoxelEdits::default();
    edits
        .place(
            [0; 3],
            &Shape::rectangular([16, 10, 16]).unwrap(),
            STONE,
            |_| Some(AIR),
        )
        .unwrap();
    edits
        .place(
            [0, 10, 0],
            &Shape::rectangular([16, 6, 16]).unwrap(),
            WOOD,
            |_| Some(AIR),
        )
        .unwrap();
    let mesh = check(&edits, &BTreeMap::new(), [0; 3]);
    assert_eq!(expand(&mesh, [0; 3]).len(), 384);
    assert!(mesh
        .fine
        .iter()
        .all(|q| !matches!(q.dir, 2 | 3) || q.plane[1] != 5));
}
#[test]
fn full_partial_contacts_and_carved_cavities_have_no_holes_or_hidden_faces() {
    let base = BTreeMap::from([([1, 0, 0], STONE), ([1, 1, 0], WOOD)]);
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [12, 0, 0],
            &Shape::rectangular([4, 10, 4]).unwrap(),
            WOOD,
            |p| Some(*base.get(&p).unwrap_or(&AIR)),
        )
        .unwrap();
    check(&edits, &base, [0; 3]);
    edits
        .erase([18, 4, 2], &Shape::rectangular([4, 10, 6]).unwrap(), |p| {
            Some(*base.get(&p).unwrap_or(&AIR))
        })
        .unwrap();
    check(&edits, &base, [0; 3]);
}
#[test]
fn borders_on_all_six_axes_and_negative_sections_match_oracle() {
    for axis in 0..3 {
        for sign in [-1, 1] {
            let mut edits = BoxelEdits::default();
            let mut origin = [2, 2, 2];
            origin[axis] = if sign < 0 { -2 } else { 510 };
            edits
                .place(
                    origin,
                    &Shape::rectangular([4, 10, 4]).unwrap(),
                    STONE,
                    |_| Some(AIR),
                )
                .unwrap();
            check(&edits, &BTreeMap::new(), [0; 3]);
            let mut neighbor = [0; 3];
            neighbor[axis] = sign;
            check(&edits, &BTreeMap::new(), neighbor);
        }
    }
}
#[test]
fn rotated_stairs_preserve_area_winding_and_fractional_encoding() {
    let mut shape = Shape::stairs();
    for _ in 0..4 {
        let mut edits = BoxelEdits::default();
        edits.place([0; 3], &shape, STONE, |_| Some(AIR)).unwrap();
        let mesh = check(&edits, &BTreeMap::new(), [0; 3]);
        let buffers = mesh.build_buffers(&vx_core::tex::TileMap::new()).unwrap();
        assert_eq!(
            buffers.verts.len(),
            (mesh.coarse.len() + mesh.fine.len()) * 4
        );
        assert_eq!(
            buffers.indices.len(),
            (mesh.coarse.len() + mesh.fine.len()) * 6
        );
        assert!(buffers
            .indices
            .iter()
            .all(|&i| (i as usize) < buffers.verts.len()));
        assert!(buffers.verts.iter().all(|v| v.0[0] & POSITION_FLAG != 0));
        for q in &mesh.fine {
            let c = corners(q);
            let a = c[0].map(i32::from);
            let b = c[1].map(i32::from);
            let d = c[2].map(i32::from);
            let u = std::array::from_fn::<_, 3, _>(|i| b[i] - a[i]);
            let v = std::array::from_fn::<_, 3, _>(|i| d[i] - a[i]);
            let cross = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            // La ruta fina usa winding horario visto desde fuera; legacy no cambia.
            let (x, y, z) = dir_offset(q.dir);
            assert!(cross[0] * x + cross[1] * y + cross[2] * z < 0);
        }
        shape = shape.rotated_y();
    }
}

#[test]
fn a_dense_checker_cell_keeps_all_microfaces_and_valid_buffers() {
    let mut boxes = Vec::new();
    for y in 0..8u8 {
        for z in 0..8u8 {
            for x in 0..8u8 {
                if (x + y + z).is_multiple_of(2) {
                    boxes
                        .push(vx_core::boxels::Cuboid::new([x * 2, y * 2, z * 2], [2; 3]).unwrap());
                }
            }
        }
    }
    let shape = Shape::new(boxes).unwrap();
    let mut edits = BoxelEdits::default();
    edits.place([0; 3], &shape, STONE, |_| Some(AIR)).unwrap();
    let mesh = check(&edits, &BTreeMap::new(), [0; 3]);
    assert_eq!(mesh.fine.len(), 256 * 6);
    let buffers = mesh.build_buffers(&vx_core::tex::TileMap::new()).unwrap();
    assert_eq!(buffers.verts.len(), 6144);
    assert_eq!(buffers.indices.len(), 9216);
    assert!(buffers
        .indices
        .iter()
        .all(|&i| (i as usize) < buffers.verts.len()));
    assert!(buffers
        .verts
        .iter()
        .all(|v| (v.0[0] & !POSITION_FLAG) <= 256 && v.0[1] <= 256 && v.0[2] <= 256));
}

fn next(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state >> 33
}

#[test]
fn single_box_path_and_grid_path_cover_exactly_the_same_surface() {
    let mut fine = 0;
    for seed in 1..=5u64 {
        let mut rng = seed.wrapping_mul(0x9E37_79B9);
        let mut base = BTreeMap::new();
        for _ in 0..8 {
            let cell = [
                (next(&mut rng) % 40) as i32 - 4,
                (next(&mut rng) % 5) as i32 - 1,
                (next(&mut rng) % 40) as i32 - 4,
            ];
            base.insert(
                cell,
                if next(&mut rng).is_multiple_of(2) {
                    STONE
                } else {
                    WOOD
                },
            );
        }
        let mut edits = BoxelEdits::default();
        for _ in 0..60 {
            let size = std::array::from_fn(|_| 2 + 2 * (next(&mut rng) % 8) as u8);
            let origin = std::array::from_fn(|_| 2 * (next(&mut rng) % 300) as i64 - 40);
            let shape = Shape::rectangular(size).unwrap();
            let loaded = |p: [i32; 3]| Some(*base.get(&p).unwrap_or(&AIR));
            // Las colisiones se rechazan sin dejar rastro: solo importa el estado final.
            let _ = match next(&mut rng) % 4 {
                0 => edits.erase(origin, &shape, loaded),
                1 => edits.place(origin, &shape, WOOD, loaded),
                _ => edits.place(origin, &shape, STONE, loaded),
            };
        }
        for coord in [[0, 0, 0], [1, 0, 0], [-1, 0, 0], [0, 0, 1], [0, -1, 0]] {
            for boxes in [true, false] {
                fine += check_mode(&edits, &base, coord, boxes).fine.len();
            }
        }
    }
    assert!(
        fine > 500,
        "el escenario aleatorio debe producir caras finas"
    );
}

#[test]
fn contiguous_cells_share_one_face_per_direction() {
    let slab = Shape::rectangular([16, 8, 16]).unwrap();
    let mut edits = BoxelEdits::default();
    for x in 0..4 {
        edits
            .place([x * 16, 0, 0], &slab, STONE, |_| Some(AIR))
            .unwrap();
    }
    let row = check(&edits, &BTreeMap::new(), [0; 3]);
    assert_eq!(row.fine.len(), 6);
    assert_eq!(row.fine.iter().find(|q| q.dir == 2).unwrap().size, [32, 8]);

    let mut floor = BoxelEdits::default();
    for x in 0..4 {
        for z in 0..4 {
            floor
                .place([x * 16, 0, z * 16], &slab, STONE, |_| Some(AIR))
                .unwrap();
        }
    }
    let mesh = check(&floor, &BTreeMap::new(), [0; 3]);
    assert_eq!(mesh.fine.len(), 6);
    assert_eq!(
        mesh.fine.iter().find(|q| q.dir == 2).unwrap().size,
        [32, 32]
    );
    // Cada cara fina sigue dentro del rango del vértice de 8 B.
    let buffers = mesh.build_buffers(&vx_core::tex::TileMap::new()).unwrap();
    assert!(buffers
        .verts
        .iter()
        .all(|v| (v.0[0] & !POSITION_FLAG) <= 256 && v.0[1] <= 256 && v.0[2] <= 256));
}

#[test]
fn cached_coarse_mesh_is_identical_and_follows_the_input() {
    let first = BTreeMap::from([([1, 0, 0], STONE), ([2, 3, 4], WOOD)]);
    let second = BTreeMap::from([([1, 0, 0], WOOD), ([5, 5, 5], STONE)]);
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [0; 3],
            &Shape::rectangular([4, 10, 4]).unwrap(),
            STONE,
            |_| Some(AIR),
        )
        .unwrap();
    let a = check(&edits, &first, [0; 3]);
    let again = check(&edits, &first, [0; 3]);
    assert_eq!(format!("{a:?}"), format!("{again:?}"));
    // Mismo coord con otro terreno: la entrada guardada no debe reutilizarse.
    check(&edits, &second, [0; 3]);
    let back = check(&edits, &first, [0; 3]);
    assert_eq!(format!("{a:?}"), format!("{back:?}"));
}
