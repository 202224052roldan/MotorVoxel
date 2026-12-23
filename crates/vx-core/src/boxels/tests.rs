use super::*;
use crate::{STONE, WATER, WOOD};

#[test]
fn even_sizes_and_origins_are_required() {
    for size in [0, 1, 3, 5, 15, 17, 254, 255] {
        assert!(Shape::rectangular([size, 2, 2]).is_err());
    }
    for size in (2..=16).step_by(2) {
        let s = Shape::rectangular([size, 10, 4]).unwrap();
        assert_eq!(s.size(), [size, 10, 4]);
    }
    assert!(Cuboid::new([1, 0, 0], [2; 3]).is_err());
    assert!(Cuboid::new([14, 0, 0], [4, 2, 2]).is_err());
    let mut world = BoxelEdits::default();
    let shape = Shape::rectangular([2; 3]).unwrap();
    assert_eq!(
        world.place([1, 0, 0], &shape, STONE, |_| Some(AIR)),
        Err(ShapeError::Bounds)
    );
    for b in [AIR, WATER, foliage::BLOCK] {
        assert_eq!(
            world.place([0; 3], &shape, b, |_| Some(AIR)),
            Err(ShapeError::Material)
        );
    }
    assert!(world.is_empty());
}

#[test]
fn complementary_pieces_fill_a_cell_without_overlap() {
    let mut world = BoxelEdits::default();
    world
        .place(
            [0; 3],
            &Shape::rectangular([16, 10, 16]).unwrap(),
            STONE,
            |_| Some(AIR),
        )
        .unwrap();
    world
        .place(
            [0, 10, 0],
            &Shape::rectangular([16, 6, 16]).unwrap(),
            WOOD,
            |_| Some(AIR),
        )
        .unwrap();
    for y in 0..8 {
        for z in 0..8 {
            for x in 0..8 {
                assert_eq!(
                    world.sample([0; 3], [x, y, z], AIR),
                    if y < 5 { STONE } else { WOOD }
                );
            }
        }
    }
    let before = world.snapshot([0; 3]).unwrap();
    assert_eq!(
        world.place([0; 3], &Shape::rectangular([2; 3]).unwrap(), STONE, |_| {
            Some(AIR)
        }),
        Err(ShapeError::Overlap)
    );
    assert_eq!(world.snapshot([0; 3]).unwrap(), before);
}

#[test]
fn cross_section_placement_is_atomic_and_snapshots_are_immutable() {
    let mut world = BoxelEdits::default();
    let shape = Shape::rectangular([4, 10, 4]).unwrap();
    // x=-2..2 en unidades 1/16: cruza la frontera mundial x=0.
    assert_eq!(
        world.place([-2, 0, 0], &shape, STONE, |p| if p[0] >= 0 {
            None
        } else {
            Some(AIR)
        }),
        Err(ShapeError::Unloaded)
    );
    assert!(world.is_empty());
    let changed = world
        .place([-2, 0, 0], &shape, STONE, |_| Some(AIR))
        .unwrap();
    assert_eq!(changed, vec![[-1, 0, 0], [0, 0, 0]]);
    let snapshot = world.snapshot([-1, 0, 0]).unwrap();
    assert_eq!(snapshot.get([31, 0, 0]).unwrap().at([7, 4, 1]), STONE);
    assert_eq!(world.sample([0; 3], [0, 4, 1], AIR), STONE);
    assert_eq!(world.sample([0; 3], [1, 4, 1], AIR), AIR);
    world.erase([-2, 0, 0], &shape, |_| Some(AIR)).unwrap();
    assert_eq!(world.sample([-1, 0, 0], [7, 4, 1], AIR), AIR);
    assert_eq!(snapshot.get([31, 0, 0]).unwrap().at([7, 4, 1]), STONE);
}

#[test]
fn carving_and_refilling_preserve_every_other_microcell() {
    let mut world = BoxelEdits::default();
    let cut = Shape::rectangular([4, 10, 6]).unwrap();
    world.erase([2, 4, 6], &cut, |_| Some(STONE)).unwrap();
    for y in 0..8 {
        for z in 0..8 {
            for x in 0..8 {
                let hole = (1..3).contains(&x) && (2..7).contains(&y) && (3..6).contains(&z);
                assert_eq!(
                    world.sample([0; 3], [x, y, z], STONE),
                    if hole { AIR } else { STONE }
                );
            }
        }
    }
    world.place([2, 4, 6], &cut, WOOD, |_| Some(STONE)).unwrap();
    let cell = world.cell([0; 3]).unwrap();
    assert_eq!(
        cell.pieces()
            .iter()
            .map(|p| u32::from(p.bounds.volume()))
            .sum::<u32>(),
        4096
    );
    for (i, p) in cell.pieces().iter().enumerate() {
        assert!(cell.pieces()[..i]
            .iter()
            .all(|q| !p.bounds.overlaps(q.bounds)));
    }
}

#[test]
fn rotations_and_atomic_stairs_keep_rectangular_geometry() {
    let offset = Shape::new(vec![Cuboid::new([4, 2, 6], [6, 10, 4]).unwrap()]).unwrap();
    assert_eq!(offset.size(), [6, 10, 4]);
    assert_eq!(offset.boxes()[0].min(), [0; 3]);
    assert_eq!(
        offset,
        offset.rotated_y().rotated_y().rotated_y().rotated_y()
    );
    let shape = Shape::stairs();
    let rotated = shape.rotated_y().rotated_y().rotated_y().rotated_y();
    assert_eq!(shape, rotated);
    assert_eq!(
        shape
            .boxes()
            .iter()
            .map(|b| u32::from(b.volume()))
            .sum::<u32>(),
        3072
    );
    let mut world = BoxelEdits::default();
    // La caja de arriba colisiona en una celda distinta; la inferior tampoco se aplica.
    assert_eq!(
        world.place([0, 8, 0], &shape, STONE, |p| Some(if p[1] == 1 {
            WOOD
        } else {
            AIR
        })),
        Err(ShapeError::Overlap)
    );
    assert!(world.is_empty());
    assert_eq!(
        Shape::new(vec![Cuboid::new([0; 3], [4; 3]).unwrap(); 2]),
        Err(ShapeError::Overlap)
    );
}

#[test]
fn coordinate_extremes_and_construction_order_are_deterministic() {
    let shape = Shape::rectangular([2; 3]).unwrap();
    let mut world = BoxelEdits::default();
    assert_eq!(
        world.place([i64::MAX - 1, 0, 0], &shape, STONE, |_| Some(AIR)),
        Err(ShapeError::Coordinate)
    );
    assert_eq!(
        world.place([i64::MIN, 0, 0], &shape, STONE, |_| Some(AIR)),
        Err(ShapeError::Coordinate)
    );
    assert!(world.is_empty());
    let mut other = BoxelEdits::default();
    for x in [0, 2, 4, 6] {
        world
            .place([x, 0, 0], &shape, STONE, |_| Some(AIR))
            .unwrap();
    }
    for x in [6, 4, 2, 0] {
        other
            .place([x, 0, 0], &shape, STONE, |_| Some(AIR))
            .unwrap();
    }
    assert_eq!(world.snapshot([0; 3]), other.snapshot([0; 3]));
}

/// Todos los intervalos pares (mínimo, tamaño) posibles dentro de 0..16 en un eje.
fn every_interval() -> Vec<(u8, u8)> {
    (2..=16u8)
        .step_by(2)
        .flat_map(|size| (0..=16 - size).step_by(2).map(move |min| (min, size)))
        .collect()
}

#[test]
fn carving_any_box_and_refilling_it_drops_the_edit_storage() {
    let intervals = every_interval();
    assert_eq!(intervals.len(), 36);
    for &(mx, sx) in &intervals {
        for &(my, sy) in &intervals {
            for &(mz, sz) in &intervals {
                let mut world = BoxelEdits::default();
                let cut = Shape::rectangular([sx, sy, sz]).unwrap();
                let origin = [mx, my, mz].map(i64::from);
                world.erase(origin, &cut, |_| Some(STONE)).unwrap();
                assert!(!world.is_empty());
                world.place(origin, &cut, STONE, |_| Some(STONE)).unwrap();
                assert!(
                    world.is_empty(),
                    "la celda debía volver al terreno: {mx},{my},{mz} {sx},{sy},{sz}"
                );
            }
        }
    }
}

#[test]
fn cell_contents_do_not_depend_on_the_order_of_edits() {
    let small = Shape::rectangular([4; 3]).unwrap();
    let mut a = BoxelEdits::default();
    a.erase([0; 3], &small, |_| Some(STONE)).unwrap();
    a.erase([8; 3], &small, |_| Some(STONE)).unwrap();
    let mut b = BoxelEdits::default();
    b.erase([8; 3], &small, |_| Some(STONE)).unwrap();
    b.erase([0; 3], &small, |_| Some(STONE)).unwrap();
    assert_eq!(a.snapshot([0; 3]), b.snapshot([0; 3]));

    // Dos mitades del mismo material se unen en una sola caja, aunque el terreno sea aire.
    let half = Shape::rectangular([8, 16, 16]).unwrap();
    let mut world = BoxelEdits::default();
    world.place([0; 3], &half, WOOD, |_| Some(AIR)).unwrap();
    world.place([8, 0, 0], &half, WOOD, |_| Some(AIR)).unwrap();
    let pieces = world.cell([0; 3]).unwrap().pieces();
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].bounds.size(), [16; 3]);
    // Materiales distintos no se mezclan.
    world.erase([8, 0, 0], &half, |_| Some(AIR)).unwrap();
    world.place([8, 0, 0], &half, STONE, |_| Some(AIR)).unwrap();
    assert_eq!(world.cell([0; 3]).unwrap().pieces().len(), 2);
}

#[test]
fn erasing_air_reports_no_section_and_stores_nothing() {
    let shape = Shape::rectangular([4; 3]).unwrap();
    let mut world = BoxelEdits::default();
    assert_eq!(world.erase([0; 3], &shape, |_| Some(AIR)), Ok(vec![]));
    assert!(world.is_empty());
    assert_eq!(
        world.place([0; 3], &shape, STONE, |_| Some(AIR)),
        Ok(vec![[0; 3]])
    );
    assert_eq!(world.erase([0; 3], &shape, |_| Some(AIR)), Ok(vec![[0; 3]]));
    // Sobre aire el hueco vaciado queda explícito (contenido editado, sin piezas).
    assert_eq!(world.sample([0; 3], [0; 3], STONE), AIR);
    // Sobre agua, un aire explícito quita el agua: sigue siendo una edición real.
    world.erase([0; 3], &shape, |_| Some(WATER)).unwrap();
    assert!(world.cell([0; 3]).is_some());
    assert_eq!(world.sample([0; 3], [0; 3], WATER), AIR);
}
