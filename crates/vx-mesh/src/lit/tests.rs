//! Pruebas de la malla iluminada: muestreo de cielo, split de quads y F6.
//!
//! Se construyen secciones pequeñas con luz sintética (no se llama a vx-core::sky) para
//! aislar el muestreo del mesher. La integración con la propagación real se prueba en
//! voxelcraft/examples y en las pruebas de streamer/GPU.

use vx_core::boxels::{BoxelEdits, Shape};
use vx_core::light::{LightCell, LightSection};
use vx_core::mesh_input::Padded;
use vx_core::tex::{foliage as tile, TileMap};
use vx_core::{Section, AIR, STONE};

use super::*;
use crate::ao::AoHalo;

fn light_with(mut f: impl FnMut(usize, usize, usize) -> u8) -> LightSection {
    let mut light = LightSection::dark();
    for y in 0..SEC {
        for z in 0..SEC {
            for x in 0..SEC {
                let sky = f(x, y, z);
                light
                    .set(x, y, z, LightCell::new(sky, 0).expect("cielo válido"))
                    .expect("coordenada válida");
            }
        }
    }
    light
}

fn floor_section() -> Section {
    Section::from_fn(|_x, y, _z| if y == 0 { STONE } else { AIR })
}

fn padded_floor() -> Padded {
    Padded::isolated(&floor_section())
}

#[test]
fn sky_discontinuity_splits_the_merged_floor() {
    let padded = padded_floor();
    let halo = AoHalo::new();
    let light = light_with(|x, y, _z| if y == 1 && x < 16 { 15 } else { 0 });
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).expect("centro válido");
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    assert!(!mesh.coarse.is_empty());
    // Sin discontinuidad de luz, este suelo sería un único rectángulo 32x32 por plano;
    // con el corte de cielo debe haber más de un quad y ninguno oculta el corte.
    assert!(
        mesh.coarse.len() > 1,
        "la discontinuidad de cielo debe partir el quad: {}",
        mesh.coarse.len()
    );
    let mut saw_bright = false;
    let mut saw_dark = false;
    for quad in &mesh.coarse {
        if quad.dir != crate::DIR_POS_Y {
            continue;
        }
        if quad.sky.iter().all(|&sky| sky == 15) {
            saw_bright = true;
        }
        if quad.sky.iter().all(|&sky| sky == 0) {
            saw_dark = true;
        }
    }
    assert!(saw_bright && saw_dark);
}

#[test]
fn vertices_carry_sky_and_ao_and_f6_marks_fine_faces() {
    let padded = padded_floor();
    let halo = AoHalo::new();
    let light = light_with(|_x, y, _z| if y == 1 { 9 } else { 2 });
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).expect("centro válido");
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let map = TileMap::new();
    let buffers = mesh.build_buffers(&map).expect("buffers válidos");
    assert_eq!(buffers.indices.len() % 6, 0);
    assert!(buffers.verts.iter().any(|vertex| vertex.sky == 9));
    // La cara superior está abierta (AO=3) y su capa es la de piedra.
    let top: Vec<_> = buffers
        .verts
        .iter()
        .filter(|vertex| vertex.normal == crate::DIR_POS_Y)
        .collect();
    assert!(!top.is_empty());
    assert!(top.iter().all(|vertex| vertex.ao == AO_OPEN));
    assert!(top
        .iter()
        .all(|vertex| vertex.layer == map.layer(STONE, crate::DIR_POS_Y)));
    assert!(buffers
        .verts
        .iter()
        .all(|vertex| vertex.pos.iter().all(|&value| value <= 32)));

    // F6: una losa deja caras finas con la marca de posición en pos.x.
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [2 * 16, 2 * 16, 2 * 16],
            &Shape::rectangular([16, 8, 16]).expect("losa válida"),
            STONE,
            |_| Some(AIR),
        )
        .expect("colocación válida");
    let shapes = edits.snapshot([0, 0, 0]);
    let mut halo = AoHalo::new();
    halo.set_shape([0, 0, 0], shapes.expect("snapshot"))
        .unwrap();
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    assert!(!mesh.fine.is_empty(), "la losa debe generar caras finas");
    let buffers = mesh.build_buffers(&map).expect("buffers válidos");
    assert!(buffers
        .verts
        .iter()
        .any(|vertex| vertex.pos[0] & vx_core::boxels::POSITION_FLAG != 0));
}

#[test]
fn absent_light_sections_sample_as_zero_conservative() {
    // Sección llena aislada: la cara +X mira a una sección sin luz en el halo.
    let padded = Padded::isolated(&Section::uniform(STONE));
    let halo = AoHalo::new();
    let light = light_with(|_x, _y, _z| 15);
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).expect("centro válido");
    assert_eq!(lights.absent(), 26);
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let map = TileMap::new();
    let buffers = mesh.build_buffers(&map).expect("buffers válidos");
    let pos_x: Vec<_> = buffers
        .verts
        .iter()
        .filter(|vertex| vertex.normal == crate::DIR_POS_X)
        .collect();
    assert!(!pos_x.is_empty());
    assert!(
        pos_x.iter().all(|vertex| vertex.sky == 0),
        "una vecina de luz ausente no se inventa como cielo"
    );
    // En cambio, la cara mira al aire de su propia sección en el resto: no hay caras
    // interiores. La luz del centro sí se usa en las caras -X (halo de Padded es aire y
    // la celda fuera también es de la sección central? -X mira fuera de la sección).
    // Ninguna cara interna: las 6 caras exteriores usan vecinos de luz ausentes.
    assert!(buffers.verts.iter().all(|vertex| vertex.sky == 0));
}

#[test]
fn plants_keep_two_planes_with_open_ao_and_their_light() {
    // Suelo de piedra: la hierba decoraría el 12,5 % de las caras y la prueba dejaría
    // de aislar la planta explícita.
    let section = Section::from_fn(|x, y, z| {
        if y == 0 {
            STONE
        } else if (x, y, z) == (4, 1, 4) {
            tile::BLOCK
        } else {
            AIR
        }
    });
    let padded = Padded::isolated(&section);
    let halo = AoHalo::new();
    let light = light_with(|x, y, z| {
        if (x, y, z) == (4, 1, 4) {
            7
        } else if y == 1 {
            15
        } else {
            3
        }
    });
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).expect("centro válido");
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let plants: Vec<_> = mesh.plants.iter().filter(|plant| plant.sky == 7).collect();
    assert_eq!(
        plants.len(),
        2,
        "la planta explícita conserva sus dos planos"
    );
    let map = TileMap::new();
    let buffers = mesh.build_buffers(&map).expect("buffers válidos");
    let plant_verts: Vec<_> = buffers
        .verts
        .iter()
        .filter(|vertex| vertex.normal >= 6)
        .collect();
    assert_eq!(plant_verts.len(), 8);
    assert!(plant_verts.iter().all(|vertex| vertex.ao == AO_OPEN));
    assert!(plant_verts.iter().all(|vertex| vertex.sky == 7));
    assert!(plant_verts.iter().all(|vertex| vertex.layer == tile::LAYER));
}

#[test]
fn invalid_lit_quads_are_rejected_without_panicking() {
    let map = TileMap::new();
    let good = LitQuad {
        plane: [0, 0, 0],
        size: [1, 1],
        dir: crate::DIR_POS_Y,
        material: STONE,
        ao: [AO_OPEN; 4],
        sky: [15; 4],
        block: [0; 4],
    };
    let mut mesh = LitMesh {
        coarse: vec![good],
        ..LitMesh::default()
    };
    assert!(mesh.build_buffers(&map).is_ok());

    mesh.coarse[0].sky[0] = 16;
    assert!(matches!(
        mesh.build_buffers(&map),
        Err(AoError::QuadSky { sky: 16, .. })
    ));
    mesh.coarse[0].sky[0] = 15;
    mesh.coarse[0].ao[0] = 4;
    assert!(matches!(
        mesh.build_buffers(&map),
        Err(AoError::QuadAo { ao: 4, .. })
    ));
    mesh.coarse[0].ao[0] = 3;
    mesh.coarse[0].dir = 6;
    assert!(matches!(
        mesh.build_buffers(&map),
        Err(AoError::QuadDir { dir: 6, .. })
    ));
    mesh.coarse[0].dir = crate::DIR_POS_Y;
    mesh.coarse[0].size = [0, 1];
    assert!(matches!(
        mesh.build_buffers(&map),
        Err(AoError::QuadSize { .. })
    ));
    mesh.coarse[0].size = [1, 1];
    // Material 200: sin registro en el catálogo (F13-P6a llega hasta el 41).
    mesh.coarse[0].material = vx_core::block_id(200, 0);
    assert!(matches!(
        mesh.build_buffers(&map),
        Err(AoError::Layer { .. })
    ));
    mesh.coarse[0].material = STONE;
    mesh.coarse[0].block[1] = 16;
    assert!(matches!(
        mesh.build_buffers(&map),
        Err(AoError::QuadBlock { block: 16, .. })
    ));
}

#[test]
fn same_input_produces_identical_lit_meshes() {
    let padded = padded_floor();
    let halo = AoHalo::new();
    let light = light_with(|x, y, _z| if y == 1 { (x % 16) as u8 } else { 0 });
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).expect("centro válido");
    let first = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let second = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    assert_eq!(first, second);
    let map = TileMap::new();
    assert_eq!(
        first.build_buffers(&map).unwrap(),
        second.build_buffers(&map).unwrap()
    );
}

#[test]
fn light_halo_rejects_invalid_offsets_and_counts_slots() {
    let mut lights = LightHalo::new();
    let light = LightSection::dark();
    assert_eq!(
        lights.set([2, 0, 0], &light),
        Err(AoError::Offset([2, 0, 0]))
    );
    assert_eq!(lights.absent(), 27);
    lights.set([-1, 1, -1], &light).unwrap();
    assert_eq!(lights.present(), 1);
    assert_eq!(lights.absent(), 26);
}

#[test]
fn slab_top_face_samples_the_free_sky_locally_instead_of_its_opaque_cell() {
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [4 * 16, 4 * 16, 4 * 16],
            &Shape::rectangular([16, 8, 16]).expect("losa"),
            STONE,
            |_| Some(AIR),
        )
        .expect("colocación válida");
    let shape = edits.snapshot([0, 0, 0]).expect("forma central");
    let padded = Padded::isolated(&Section::uniform(AIR));
    let mut halo = AoHalo::new();
    halo.set_shape([0, 0, 0], shape).unwrap();
    // Luz sintética que imita la propagación conservadora: la celda de la losa es opaca
    // y vale 0; el resto del cielo abierto vale 15.
    let light = light_with(|x, y, z| if (x, y, z) == (4, 4, 4) { 0 } else { 15 });
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).unwrap();
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let top: Vec<_> = mesh
        .fine
        .iter()
        .filter(|quad| quad.dir == crate::DIR_POS_Y && quad.plane[1] == 4 * 8 + 4)
        .collect();
    assert!(!top.is_empty(), "falta la cara superior de la losa");
    for quad in top {
        assert_eq!(
            quad.sky, [15; 4],
            "la cara superior de una losa a cielo abierto no puede muestrear el 0 de su celda"
        );
    }
    let map = TileMap::new();
    let buffers = mesh.build_buffers(&map).expect("buffers");
    // El staging real (luego LitVertex) lleva el cielo alto en esa cara.
    let top_vertices: Vec<_> = buffers
        .verts
        .iter()
        .filter(|vertex| vertex.normal == crate::DIR_POS_Y && vertex.sky > 0)
        .collect();
    assert!(!top_vertices.is_empty());
}

#[test]
fn filtered_slab_top_face_reads_the_immediate_water_not_a_distant_max() {
    use std::sync::Arc;

    use vx_core::sky::{propagate, SkyColumnSource};
    use vx_core::WATER;

    // Fixture de la revisión: agua en y=5..=12 en las nueve columnas y losa 16x8x16 en
    // la mitad inferior de (16,4,16). La propagación real deja 7 en el agua próxima y 14
    // en la lejana; la cara superior de la losa debe leer el exterior inmediato (7), no
    // el máximo de un corredor de celdas (14).
    let section = Arc::new(Section::from_fn(|_x, y, _z| {
        if (5..=12).contains(&y) {
            WATER
        } else {
            AIR
        }
    }));
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [16 * 16, 4 * 16, 16 * 16],
            &Shape::rectangular([16, 8, 16]).expect("losa"),
            STONE,
            |_| Some(AIR),
        )
        .expect("colocación válida");
    let shape = edits.snapshot([0, 0, 0]).expect("forma central");
    let mut source = SkyColumnSource::new(32).expect("altura");
    for dz in -1..=1i8 {
        for dx in -1..=1i8 {
            let shapes = if dx == 0 && dz == 0 {
                vec![Some(shape.clone())]
            } else {
                vec![None]
            };
            source
                .set_column([dx, dz], vec![section.clone()], shapes)
                .expect("columna");
        }
    }
    let field = propagate(&source).expect("propagación");
    let near = field.sections[0].get(16, 5, 16).unwrap().sky();
    let far = field.sections[0].get(16, 12, 16).unwrap().sky();
    assert_eq!(near, 7, "agua cercana");
    assert_eq!(far, 14, "agua lejana");

    let mut halo = AoHalo::new();
    halo.set_shape([0, 0, 0], shape).expect("forma");
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &field.sections[0]).expect("luz");
    let mesh = mesh_lit(&Padded::isolated(&section), [0, 0, 0], &halo, &lights);
    let top: Vec<_> = mesh
        .fine
        .iter()
        .filter(|quad| quad.dir == crate::DIR_POS_Y && quad.plane[1] == 4 * 8 + 4)
        .collect();
    assert!(!top.is_empty(), "falta la cara superior de la losa");
    for quad in top {
        assert!(
            quad.sky.iter().all(|value| *value <= near),
            "la losa bajo agua no puede saltarse el filtro: {:?} (agua inmediata {near}, lejana {far})",
            quad.sky
        );
        assert!(
            quad.sky.contains(&near),
            "la cara debe leer el agua inmediata, no quedar negra: {:?}",
            quad.sky
        );
    }
}

#[test]
fn partial_cell_does_not_take_max_sky_from_a_distant_cell() {
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [4 * 16, 4 * 16, 4 * 16],
            &Shape::rectangular([16, 8, 16]).expect("losa"),
            STONE,
            |_| Some(AIR),
        )
        .expect("colocación válida");
    let shape = edits.snapshot([0, 0, 0]).expect("forma");
    let padded = Padded::isolated(&Section::uniform(AIR));
    let mut halo = AoHalo::new();
    halo.set_shape([0, 0, 0], shape).unwrap();
    // La celda inmediata sobre la losa vale 5; más arriba vale 15. La formulación
    // anterior recorría hasta 8 celdas y tomaba el máximo; ahora debe quedarse con 5.
    let light = light_with(|_x, y, _z| match y {
        4 | 5 => 5,
        0..=3 => 0,
        _ => 15,
    });
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).unwrap();
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let top: Vec<_> = mesh
        .fine
        .iter()
        .filter(|quad| quad.dir == crate::DIR_POS_Y && quad.plane[1] == 4 * 8 + 4)
        .collect();
    assert!(!top.is_empty());
    for quad in top {
        assert_eq!(
            quad.sky, [5; 4],
            "no se puede tomar el 15 de una celda lejana saltándose la distancia"
        );
    }
}

#[test]
fn sealed_cavity_inside_one_partial_cell_receives_no_sky() {
    use std::sync::Arc;
    use vx_core::sky::{propagate, SkyColumnSource};

    // Seis piezas cierran una cavidad dentro de (4,4,4). Consultar directamente la
    // celda gruesa superior saltaría el techo fino y daría cielo 15 en su interior.
    let mut edits = BoxelEdits::default();
    for (origin, size) in [
        ([64, 64, 64], [16, 4, 16]),
        ([64, 76, 64], [16, 4, 16]),
        ([64, 68, 64], [2, 8, 16]),
        ([78, 68, 64], [2, 8, 16]),
        ([66, 68, 64], [12, 8, 2]),
        ([66, 68, 78], [12, 8, 2]),
    ] {
        edits
            .place(origin, &Shape::rectangular(size).unwrap(), STONE, |_| {
                Some(AIR)
            })
            .unwrap();
    }
    let shape = edits.snapshot([0, 0, 0]).unwrap();
    let air = Arc::new(Section::uniform(AIR));
    let mut source = SkyColumnSource::new(32).unwrap();
    for dx in -1..=1i8 {
        for dz in -1..=1i8 {
            let parts = (dx == 0 && dz == 0).then(|| shape.clone());
            source
                .set_column([dx, dz], vec![air.clone()], vec![parts])
                .unwrap();
        }
    }
    let field = propagate(&source).unwrap();
    assert_eq!(field.sections[0].get(4, 5, 4).unwrap().sky(), 15);
    let mut halo = AoHalo::new();
    halo.set_shape([0, 0, 0], shape).unwrap();
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &field.sections[0]).unwrap();
    let mesh = mesh_lit(&Padded::isolated(&air), [0, 0, 0], &halo, &lights);
    let interior: Vec<_> = mesh
        .fine
        .iter()
        .filter(|quad| {
            quad.dir == crate::DIR_POS_Y
                && quad.plane[1] == 34
                && u32::from(quad.plane[0]) * 2 <= 73
                && (u32::from(quad.plane[0]) + u32::from(quad.size[0])) * 2 > 73
                && u32::from(quad.plane[2]) * 2 <= 73
                && (u32::from(quad.plane[2]) + u32::from(quad.size[1])) * 2 > 73
        })
        .collect();
    assert!(
        !interior.is_empty(),
        "falta la cara interior que cubre el centro"
    );
    for quad in interior {
        assert_eq!(quad.sky, [0; 4], "el techo fino cierra la cavidad");
    }
}

#[test]
fn partial_cell_does_not_tunnel_through_another_piece() {
    let mut edits = BoxelEdits::default();
    let slab = Shape::rectangular([16, 8, 16]).expect("losa");
    // Losa inferior en (4,4,4) y otra pieza justo encima, en la mitad inferior de (4,5,4).
    edits
        .place([4 * 16, 4 * 16, 4 * 16], &slab, STONE, |_| Some(AIR))
        .expect("losa inferior");
    edits
        .place([4 * 16, 5 * 16, 4 * 16], &slab, STONE, |_| Some(AIR))
        .expect("pieza superior");
    let shape = edits.snapshot([0, 0, 0]).expect("forma");
    let padded = Padded::isolated(&Section::uniform(AIR));
    let mut halo = AoHalo::new();
    halo.set_shape([0, 0, 0], shape).unwrap();
    let light = light_with(|_x, y, _z| if y >= 6 { 15 } else { 0 });
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).unwrap();
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let top: Vec<_> = mesh
        .fine
        .iter()
        .filter(|quad| quad.dir == crate::DIR_POS_Y && quad.plane[1] == 4 * 8 + 4)
        .collect();
    assert!(!top.is_empty());
    for quad in top {
        assert_eq!(
            quad.sky, [0; 4],
            "no se atraviesa otra pieza para recuperar cielo lejano"
        );
    }
}

#[test]
fn erased_partial_cell_is_air_for_the_sampler() {
    let mut edits = BoxelEdits::default();
    let slab = Shape::rectangular([16, 8, 16]).expect("losa");
    edits
        .place([4 * 16, 16, 4 * 16], &slab, STONE, |_| Some(AIR))
        .expect("colocación");
    edits
        .erase([4 * 16, 16, 4 * 16], &slab, |_| Some(AIR))
        .expect("borrado");
    let padded = Padded::isolated(&floor_section());
    let mut halo = AoHalo::new();
    if let Some(shape) = edits.snapshot([0, 0, 0]) {
        halo.set_shape([0, 0, 0], shape).unwrap();
    }
    let light = light_with(|_x, _y, _z| 15);
    let mut lights = LightHalo::new();
    for dz in -1..=1i8 {
        for dy in -1..=1i8 {
            for dx in -1..=1i8 {
                lights.set([dx, dy, dz], &light).unwrap();
            }
        }
    }
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    // La celda borrada no aporta geometría; el suelo vecino se remalla fino por estar
    // afectado, siempre en el plano de su cara superior (y=8) y a cielo abierto.
    assert!(
        mesh.fine
            .iter()
            .all(|quad| quad.material == STONE && quad.plane[1] <= 8),
        "la celda borrada no puede dejar geometría por encima del suelo: {:?}",
        mesh.fine
            .iter()
            .map(|quad| (quad.material, quad.plane, quad.dir))
            .collect::<Vec<_>>()
    );
    for quad in mesh
        .coarse
        .iter()
        .chain(mesh.fine.iter())
        .filter(|quad| quad.dir == crate::DIR_POS_Y)
    {
        assert_eq!(
            quad.sky, [15; 4],
            "el borrado es aire para el muestreo: plane={:?} dir={} material={}",
            quad.plane, quad.dir, quad.material
        );
    }
}

#[test]
fn two_walls_do_not_average_a_bright_diagonal_corner() {
    // Suelo sólido en y=0; dos paredes en celdas laterales del vértice (2,1,1); la celda
    // diagonal (2,1,1) es aire con cielo 15. Promediar el diagonal sería una filtración
    // a través de dos paredes: el vértice debe quedar oscuro (0, no 15/4).
    let section = Section::from_fn(|x, y, z| {
        if y == 0 || (x, y, z) == (2, 1, 0) || (x, y, z) == (1, 1, 1) {
            STONE
        } else {
            AIR
        }
    });
    let padded = Padded::isolated(&section);
    let halo = AoHalo::new();
    let light = light_with(|x, y, z| if (x, y, z) == (2, 1, 1) { 15 } else { 0 });
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).unwrap();
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    // El vértice (2,1,1) lo comparten cuatro celdas del suelo; solo se juzga la cara de
    // la celda (1,0,0), que es la que tiene el diagonal tapado por las dos paredes. Las
    // otras caras pueden tocar el aire luminoso legítimamente.
    assert_eq!(
        top_corner_sky(&mesh, [1, 0], [2, 1]),
        Some(0),
        "el diagonal luminoso tras dos paredes no puede filtrarse"
    );

    // Variante con losa: una pared parcial también cierra la esquina y no debe filtrar.
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [32, 16, 0],
            &Shape::rectangular([16, 8, 16]).expect("losa"),
            STONE,
            |_| Some(AIR),
        )
        .expect("colocación válida");
    let shape = edits.snapshot([0, 0, 0]).expect("forma");
    let section = Section::from_fn(|x, y, z| {
        if y == 0 || (x, y, z) == (1, 1, 1) {
            STONE
        } else {
            AIR
        }
    });
    let padded = Padded::isolated(&section);
    let mut halo = AoHalo::new();
    halo.set_shape([0, 0, 0], shape).unwrap();
    let light = light_with(|x, y, z| if (x, y, z) == (2, 1, 1) { 15 } else { 0 });
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).unwrap();
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    assert_eq!(
        top_corner_sky(&mesh, [1, 0], [2, 1]),
        Some(0),
        "la losa lateral tampoco puede dejar pasar el diagonal"
    );
}

/// Cielo de la esquina (corner) de la cara +Y de la celda de suelo indicada, buscando el
/// quad que la contiene. Devuelve None si el quad se fusionó de forma que la esquina deja
/// de ser un vértice exacto (la prueba no lo espera con luces distintas alrededor).
fn top_corner_sky(mesh: &LitMesh, cell: [u16; 2], corner: [u16; 2]) -> Option<u8> {
    for quad in &mesh.coarse {
        if quad.dir != crate::DIR_POS_Y {
            continue;
        }
        let inside = u32::from(cell[0]) >= u32::from(quad.plane[0])
            && u32::from(cell[0]) < u32::from(quad.plane[0]) + u32::from(quad.size[0])
            && u32::from(cell[1]) >= u32::from(quad.plane[2])
            && u32::from(cell[1]) < u32::from(quad.plane[2]) + u32::from(quad.size[1]);
        if !inside {
            continue;
        }
        if quad.plane[0] + quad.size[0] == corner[0] && quad.plane[2] + quad.size[1] == corner[1] {
            // corner_pattern de +Y: el índice 2 es (max u, max v).
            return Some(quad.sky[2]);
        }
    }
    None
}

// ---------------------------------------------------------------------------------------

// ---------------------------------------------------------------------------------------
// F7-P5: canal de bloque en el mesher
// ---------------------------------------------------------------------------------------

/// Sección de luz con los dos canales sintéticos (sin llamar a la propagación real).
fn light_with_channels(
    mut sky: impl FnMut(usize, usize, usize) -> u8,
    mut block: impl FnMut(usize, usize, usize) -> u8,
) -> LightSection {
    let mut light = LightSection::dark();
    for y in 0..SEC {
        for z in 0..SEC {
            for x in 0..SEC {
                light
                    .set(
                        x,
                        y,
                        z,
                        LightCell::new(sky(x, y, z), block(x, y, z)).expect("canales válidos"),
                    )
                    .expect("coordenada válida");
            }
        }
    }
    light
}

#[test]
fn a_block_light_discontinuity_splits_the_merged_floor_and_reaches_the_vertices() {
    let padded = padded_floor();
    let halo = AoHalo::new();
    // Cielo uniforme: sin discontinuidad de bloque el suelo superior sería UN rectángulo
    // 32x32. Con la mitad iluminada por una fuente, la fusión debe partir el tramo.
    let uniform = light_with_channels(|_, _, _| 15, |_, _, _| 0);
    // Halo completo: sin las vecinas, el borde de la sección muestrea 0 (política
    // conservadora) y el suelo ya se partiría por AO/borde aunque no hubiera luz distinta.
    let mut lights = LightHalo::new();
    for dz in -1..=1i8 {
        for dy in -1..=1i8 {
            for dx in -1..=1i8 {
                lights.set([dx, dy, dz], &uniform).expect("halo");
            }
        }
    }
    let plain = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let plain_top = plain
        .coarse
        .iter()
        .filter(|quad| quad.dir == crate::DIR_POS_Y)
        .count();
    assert_eq!(
        plain_top, 1,
        "sin discontinuidad debe fusionarse en un quad"
    );

    let split = light_with_channels(
        |_, _, _| 15,
        |x, y, _| {
            if y == 1 && x >= 16 {
                15
            } else {
                0
            }
        },
    );
    let mut lights = LightHalo::new();
    for dz in -1..=1i8 {
        for dy in -1..=1i8 {
            for dx in -1..=1i8 {
                lights.set([dx, dy, dz], &split).expect("halo");
            }
        }
    }
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let top: Vec<_> = mesh
        .coarse
        .iter()
        .filter(|quad| quad.dir == crate::DIR_POS_Y)
        .collect();
    assert!(
        top.len() > 1,
        "la discontinuidad de bloque debe partir el quad"
    );
    let mut saw_lit = false;
    let mut saw_dark = false;
    for quad in &top {
        if quad.block.iter().all(|value| *value == 15) {
            saw_lit = true;
        }
        if quad.block.iter().all(|value| *value == 0) {
            saw_dark = true;
        }
        assert!(
            quad.sky.iter().all(|value| *value == 15),
            "el canal de cielo debe seguir a 15: {:?}",
            quad.sky
        );
    }
    assert!(saw_lit && saw_dark, "faltan tramos con y sin luz de bloque");

    let map = TileMap::new();
    let buffers = mesh.build_buffers(&map).expect("buffers");
    let bright: Vec<_> = buffers
        .verts
        .iter()
        .filter(|vertex| vertex.normal == crate::DIR_POS_Y && vertex.block == 15)
        .collect();
    assert!(
        !bright.is_empty(),
        "los vértices deben llevar el canal block"
    );
    // La esquina que toca las dos celdas promedia el nivel (0 y 15 → 8): es la misma
    // regla entera que el cielo, no un máximo ni un valor inventado.
    assert!(
        buffers
            .verts
            .iter()
            .any(|vertex| vertex.normal == crate::DIR_POS_Y && vertex.block == 8),
        "la esquina compartida debe promediar los dos niveles"
    );
}

#[test]
fn slab_top_face_reads_the_immediate_block_light_not_its_opaque_cell() {
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [4 * 16, 4 * 16, 4 * 16],
            &Shape::rectangular([16, 8, 16]).expect("losa"),
            STONE,
            |_| Some(AIR),
        )
        .expect("colocación válida");
    let shape = edits.snapshot([0, 0, 0]).expect("forma central");
    let padded = Padded::isolated(&Section::uniform(AIR));
    let mut halo = AoHalo::new();
    halo.set_shape([0, 0, 0], shape).unwrap();
    // La celda de la losa es opaca y su nibble vale 0; el aire que la rodea recibiría 14
    // de una fuente cercana. La cara debe leer ese 14, no el 0 de su propia celda.
    let light = light_with_channels(
        |_, _, _| 0,
        |x, y, z| {
            if (x, y, z) == (4, 4, 4) {
                0
            } else {
                14
            }
        },
    );
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).unwrap();
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let top: Vec<_> = mesh
        .fine
        .iter()
        .filter(|quad| quad.dir == crate::DIR_POS_Y && quad.plane[1] == 4 * 8 + 4)
        .collect();
    assert!(!top.is_empty(), "falta la cara superior de la losa");
    for quad in top {
        assert_eq!(
            quad.block, [14; 4],
            "la cara superior de la losa debe leer la luz de bloque inmediata"
        );
    }
}

#[test]
fn partial_cell_does_not_take_a_distant_block_light_maximum() {
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [4 * 16, 4 * 16, 4 * 16],
            &Shape::rectangular([16, 8, 16]).expect("losa"),
            STONE,
            |_| Some(AIR),
        )
        .expect("colocación válida");
    let shape = edits.snapshot([0, 0, 0]).expect("forma");
    let padded = Padded::isolated(&Section::uniform(AIR));
    let mut halo = AoHalo::new();
    halo.set_shape([0, 0, 0], shape).unwrap();
    // Inmediato 5; a partir de y=6 hay 15. Un máximo sobre un corredor devolvería 15.
    let light = light_with_channels(
        |_, _, _| 0,
        |_x, y, _z| match y {
            4 | 5 => 5,
            0..=3 => 0,
            _ => 15,
        },
    );
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).unwrap();
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let top: Vec<_> = mesh
        .fine
        .iter()
        .filter(|quad| quad.dir == crate::DIR_POS_Y && quad.plane[1] == 4 * 8 + 4)
        .collect();
    assert!(!top.is_empty());
    for quad in top {
        assert_eq!(
            quad.block, [5; 4],
            "no se puede tomar el máximo lejano saltándose la distancia"
        );
    }
}

#[test]
fn sealed_cavity_inside_one_partial_cell_receives_no_block_light() {
    // La misma cavidad sellada por seis piezas de P4, ahora con el canal de bloque: la
    // celda gruesa exterior tiene 15, pero el techo fino corta el trayecto.
    let mut edits = BoxelEdits::default();
    for (origin, size) in [
        ([64, 64, 64], [16, 4, 16]),
        ([64, 76, 64], [16, 4, 16]),
        ([64, 68, 64], [2, 8, 16]),
        ([78, 68, 64], [2, 8, 16]),
        ([66, 68, 64], [12, 8, 2]),
        ([66, 68, 78], [12, 8, 2]),
    ] {
        edits
            .place(origin, &Shape::rectangular(size).unwrap(), STONE, |_| {
                Some(AIR)
            })
            .unwrap();
    }
    let shape = edits.snapshot([0, 0, 0]).unwrap();
    let padded = Padded::isolated(&Section::uniform(AIR));
    let mut halo = AoHalo::new();
    halo.set_shape([0, 0, 0], shape).unwrap();
    let light = light_with_channels(|_, _, _| 0, |_x, y, _z| if y >= 5 { 15 } else { 0 });
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).unwrap();
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let interior: Vec<_> = mesh
        .fine
        .iter()
        .filter(|quad| {
            quad.dir == crate::DIR_POS_Y
                && quad.plane[1] == 34
                && u32::from(quad.plane[0]) * 2 <= 73
                && (u32::from(quad.plane[0]) + u32::from(quad.size[0])) * 2 > 73
                && u32::from(quad.plane[2]) * 2 <= 73
                && (u32::from(quad.plane[2]) + u32::from(quad.size[1])) * 2 > 73
        })
        .collect();
    assert!(
        !interior.is_empty(),
        "falta la cara interior que cubre el centro"
    );
    for quad in interior {
        assert_eq!(
            quad.block, [0; 4],
            "una cavidad sellada dentro de una celda no recibe luz de bloque"
        );
    }
}

#[test]
fn chisel_lights_connected_walls_including_bends_and_one_micro_wide_holes() {
    let mut edits = BoxelEdits::default();
    // Una perforación de lado a lado, otra con un codo y una burbuja que solo toca
    // la segunda por una arista. Todas dentro del mismo bloque opaco.
    for (offset, size) in [
        ([0, 2, 2], [16, 2, 2]),
        ([0, 8, 8], [10, 2, 2]),
        ([8, 8, 10], [2, 2, 4]),
        ([10, 10, 12], [2, 2, 2]),
    ] {
        edits
            .erase(
                offset.map(|v| v + 64),
                &Shape::rectangular(size).unwrap(),
                |_| Some(STONE),
            )
            .unwrap();
    }
    let mut halo = AoHalo::new();
    halo.set_shape([0; 3], edits.snapshot([0; 3]).unwrap())
        .unwrap();
    let padded = Padded::isolated(&Section::uniform(AIR));
    let mut light = LightSection::dark();
    light.set(3, 4, 4, LightCell::new(9, 11).unwrap()).unwrap();
    light.set(5, 4, 4, LightCell::new(12, 3).unwrap()).unwrap();
    let mut lights = LightHalo::new();
    lights.set([0; 3], &light).unwrap();
    for mode in [AoMode::Full, AoMode::Flat] {
        let mesh = mesh_lit_with_ao(&padded, [0; 3], &halo, &lights, mode);
        let mut areas = [0; 3];
        for q in &mesh.fine {
            let normal = usize::from(q.dir / 2);
            if matches!(q.plane[normal], 32 | 40) {
                continue;
            }
            let mut air = q.plane;
            air[normal] -= u16::from(!q.dir.is_multiple_of(2));
            let (hole, sky, block) = if air[1] == 33 {
                (0, 12, 11)
            } else if air == [37, 37, 38] {
                (2, 0, 0)
            } else {
                (1, 9, 11)
            };
            areas[hole] += q.area();
            assert_eq!((q.sky, q.block), ([sky; 4], [block; 4]), "{mode:?} {q:?}");
        }
        assert_eq!(areas, [32, 29, 6]);
    }
}

#[test]
fn chiseled_cells_share_only_face_connected_air() {
    // El conducto gira en el bloque superior. La segunda entrada al inferior
    // solo toca la primera por una arista y debe seguir a oscuras.
    let mut edits = BoxelEdits::default();
    for (origin, size) in [
        ([64, 86, 70], [8, 2, 2]),
        ([70, 80, 70], [2, 6, 2]),
        ([70, 78, 70], [2, 2, 2]),
        ([72, 78, 72], [2, 2, 2]),
        ([72, 80, 72], [2, 4, 2]),
    ] {
        edits
            .erase(origin, &Shape::rectangular(size).unwrap(), |_| Some(STONE))
            .unwrap();
    }
    let mut halo = AoHalo::new();
    halo.set_shape([0; 3], edits.snapshot([0; 3]).unwrap())
        .unwrap();
    let padded = Padded::isolated(&Section::uniform(AIR));
    let mut light = LightSection::dark();
    light.set(3, 5, 4, LightCell::new(9, 12).unwrap()).unwrap();
    let mut lights = LightHalo::new();
    lights.set([0; 3], &light).unwrap();
    for mode in [AoMode::Full, AoMode::Flat] {
        let mesh = mesh_lit_with_ao(&padded, [0; 3], &halo, &lights, mode);
        for (pos, sky, block) in [(35, 9, 12), (36, 0, 0)] {
            let mut area = 0;
            for face in &mesh.fine {
                let mut air = face.plane;
                air[usize::from(face.dir / 2)] -= u16::from(!face.dir.is_multiple_of(2));
                if air == [pos, 39, pos] {
                    assert_eq!(
                        (face.sky, face.block),
                        ([sky; 4], [block; 4]),
                        "{mode:?} {face:?}"
                    );
                    area += face.area();
                }
            }
            assert_eq!(area, 5, "faltan paredes o el fondo en {pos}");
        }
    }
}

#[test]
fn cavity_on_a_section_boundary_only_uses_uncovered_openings_in_the_halo() {
    // La pared de x=31 ve el fondo de un túnel en la primera celda de la sección
    // +X. La luz entra desde arriba, y un tapón fino puede cerrar esa única boca.
    let padded = Padded::isolated(&Section::from_fn(|x, y, z| {
        if (x, y, z) == (31, 4, 4) {
            STONE
        } else {
            AIR
        }
    }));
    let mut edits = BoxelEdits::default();
    for (origin, size) in [([512, 70, 70], [10, 2, 2]), ([520, 72, 70], [2, 8, 2])] {
        edits
            .erase(origin, &Shape::rectangular(size).unwrap(), |_| Some(STONE))
            .unwrap();
    }
    let mut light = LightSection::dark();
    light.set(0, 5, 4, LightCell::new(8, 13).unwrap()).unwrap();
    let mut lights = LightHalo::new();
    for (loaded, closed, expected) in [
        (false, false, (0, 0)),
        (true, false, (8, 13)),
        (true, true, (0, 0)),
    ] {
        if loaded {
            lights.set([1, 0, 0], &light).unwrap();
        }
        if closed {
            edits
                .place(
                    [520, 80, 70],
                    &Shape::rectangular([2; 3]).unwrap(),
                    STONE,
                    |_| Some(AIR),
                )
                .unwrap();
        }
        let mut halo = AoHalo::new();
        halo.set_shape([1, 0, 0], edits.snapshot([1, 0, 0]).unwrap())
            .unwrap();
        let mesh = mesh_lit(&padded, [0; 3], &halo, &lights);
        let face = mesh
            .fine
            .iter()
            .find(|q| q.dir == crate::DIR_POS_X)
            .unwrap();
        assert_eq!((face.plane, face.size), ([256, 35, 35], [1, 1]));
        assert_eq!((face.sky, face.block), ([expected.0; 4], [expected.1; 4]));
    }
}

#[test]
fn cutting_or_covering_the_floor_preserves_the_wall_shadow() {
    // El muro ocupa todo el borde -Z. Las esquinas de la cara del suelo pasan
    // de cielo 8 a 15 y de AO 1 a 3. El interior debe seguir ese mismo plano.
    let padded = Padded::isolated(&Section::from_fn(|_, y, z| {
        if y == 4 || (y == 5 && z == 3) {
            STONE
        } else {
            AIR
        }
    }));
    let light = light_with_channels(
        |_, y, z| if y == 5 && z != 3 { 15 } else { 0 },
        |_, y, z| if y == 5 && z != 3 { 11 } else { 0 },
    );
    let mut lights = LightHalo::new();
    lights.set([0; 3], &light).unwrap();
    for edit in ["cincel", "poste", "reponer"] {
        let mut edits = BoxelEdits::default();
        match edit {
            "cincel" => {
                edits
                    .erase([72, 78, 72], &Shape::rectangular([2; 3]).unwrap(), |_| {
                        Some(STONE)
                    })
                    .unwrap();
            }
            "poste" => {
                edits
                    .place(
                        [70, 80, 70],
                        &Shape::rectangular([4, 10, 4]).unwrap(),
                        STONE,
                        |_| Some(AIR),
                    )
                    .unwrap();
            }
            _ => {
                edits
                    .place(
                        [64; 3],
                        &Shape::rectangular([16; 3]).unwrap(),
                        STONE,
                        |_| Some(AIR),
                    )
                    .unwrap();
            }
        }
        let mut halo = AoHalo::new();
        halo.set_shape([0; 3], edits.snapshot([0; 3]).unwrap())
            .unwrap();
        let mesh = mesh_lit(&padded, [0; 3], &halo, &lights);
        let mut area = 0;
        for q in &mesh.fine {
            if q.dir != crate::DIR_POS_Y
                || q.plane[1] != 40
                || !(32..40).contains(&q.plane[0])
                || !(32..40).contains(&q.plane[2])
            {
                continue;
            }
            area += q.area();
            for (i, (_, dv)) in ao::corner_pattern(q.dir).into_iter().enumerate() {
                let v = q.plane[2] - 32 + if dv > 0 { q.size[1] } else { 0 };
                assert_eq!(q.sky[i], (8 + 7 * v / 8) as u8, "{edit} {q:?}");
                assert_eq!(q.block[i], (6 + 5 * v / 8) as u8, "{edit} {q:?}");
                assert!(q.ao[i] <= (1 + 2 * v / 8) as u8, "{edit} {q:?}");
            }
        }
        assert_eq!(
            area,
            match edit {
                "cincel" => 63,
                "poste" => 60,
                _ => 64,
            }
        );
    }
}

#[test]
fn clipped_faces_preserve_both_diagonals_and_fractional_light_in_all_directions() {
    for dir in 0..6 {
        let (u, v) = ao::tangent_axes(dir);
        for flipped in [false, true] {
            let peak = if flipped { [0, 1, 0, 1] } else { [1, 0, 1, 0] };
            let surface = surface::Surface {
                ao: peak.map(|n| n * 3),
                sky: peak.map(|n| n * 15),
                block: peak.map(|n| (1 - n) * 9),
            };
            let mut plane = [24; 3];
            plane[u] += 1;
            plane[v] += 2;
            let mut mesh = LitMesh::default();
            surface.emit(
                &mut mesh,
                LitQuad {
                    plane,
                    size: [6, 4],
                    dir,
                    material: STONE,
                    ao: [AO_OPEN; 4],
                    sky: [0; 4],
                    block: [0; 4],
                },
            );
            assert_eq!(mesh.fine.iter().map(LitQuad::area).sum::<u32>(), 24);
            let buffers = mesh.build_buffers(&TileMap::new()).unwrap();
            let side = |vertex: &LitVertexCpu| {
                let pos = vertex.pos.map(|p| (p & !POSITION_FLAG) as i32 - 24);
                if flipped {
                    pos[u] + pos[v] - 8
                } else {
                    pos[u] - pos[v]
                }
            };
            for vertex in &buffers.verts {
                let distance = side(vertex).unsigned_abs() as u16;
                let eighths =
                    |n: u8, shift: u32| 8 * u16::from(n) + ((vertex.fractions >> shift) & 7);
                assert_eq!(eighths(vertex.sky, 0), (8 - distance) * 15);
                assert_eq!(eighths(vertex.block, 3), distance * 9);
                assert_eq!(eighths(vertex.ao, 6), (8 - distance) * 3);
            }
            for tri in buffers.indices.chunks_exact(3) {
                let mut sides = tri.iter().map(|i| side(&buffers.verts[*i as usize]));
                assert!(sides.clone().all(|d| d >= 0) || sides.all(|d| d <= 0));
            }
        }
    }
}

#[test]
fn placed_emitter_keeps_the_peak_of_the_adjacent_air_on_its_face() {
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [80; 3],
            &Shape::rectangular([16; 3]).unwrap(),
            vx_core::GOLD_ORE,
            |_| Some(AIR),
        )
        .unwrap();
    let mut halo = AoHalo::new();
    halo.set_shape([0; 3], edits.snapshot([0; 3]).unwrap())
        .unwrap();
    let light = light_with_channels(
        |_, _, _| 0,
        |x, y, z| 15usize.saturating_sub(x.abs_diff(5) + y.abs_diff(5) + z.abs_diff(5)) as u8,
    );
    let mut lights = LightHalo::new();
    lights.set([0; 3], &light).unwrap();
    let mesh = mesh_lit(
        &Padded::isolated(&Section::uniform(AIR)),
        [0; 3],
        &halo,
        &lights,
    );
    for dir in 0..6 {
        let peak = mesh
            .fine
            .iter()
            .filter(|q| q.dir == dir)
            .flat_map(|q| q.block)
            .max();
        assert_eq!(peak, Some(14), "cara {dir}");
    }
}

#[test]
fn plants_carry_the_block_channel_of_their_cell() {
    let section = Section::from_fn(|x, y, z| {
        if y == 0 {
            STONE
        } else if (x, y, z) == (4, 1, 4) {
            vx_core::tex::foliage::BLOCK
        } else {
            AIR
        }
    });
    let padded = Padded::isolated(&section);
    let halo = AoHalo::new();
    let light = light_with_channels(
        |_, _, _| 15,
        |x, y, z| {
            if (x, y, z) == (4, 1, 4) {
                11
            } else {
                0
            }
        },
    );
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).unwrap();
    let mesh = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    assert_eq!(mesh.plants.len(), 2, "dos planos cruzados por planta");
    assert!(mesh.plants.iter().all(|plant| plant.block == 11));
    assert!(mesh.plants.iter().all(|plant| plant.sky == 15));
    let map = TileMap::new();
    let buffers = mesh.build_buffers(&map).expect("buffers");
    let plant_vertices: Vec<_> = buffers
        .verts
        .iter()
        .filter(|vertex| vertex.normal >= 6)
        .collect();
    assert_eq!(plant_vertices.len(), 8);
    assert!(plant_vertices.iter().all(|vertex| vertex.block == 11));
}

#[test]
fn flat_ao_reduces_triangles_on_occluded_terrain_and_keeps_sky_light_per_cell() {
    // Suelo en y=0 con muros/pilares en y=1 para generar AO variado (0..=3) y corte de luz
    // en x=24 más un foco de luz de bloque en (2..6, 1, 2..6).
    let section = Section::from_fn(|x, y, z| {
        if y == 0 || (y == 1 && ((x == 8 && z % 4 < 2) || (x == 16 && z.is_multiple_of(3)))) {
            STONE
        } else {
            AIR
        }
    });
    let padded = Padded::isolated(&section);
    let halo = AoHalo::new();
    let light = light_with_channels(
        |x, y, _| {
            if y >= 1 {
                if x < 24 {
                    15
                } else {
                    6
                }
            } else {
                0
            }
        },
        |x, y, z| {
            if y == 1 && (2..6).contains(&x) && (2..6).contains(&z) {
                12
            } else {
                0
            }
        },
    );
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).expect("centro válido");

    let full = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let flat = mesh_lit_flat_ao(&padded, [0, 0, 0], &halo, &lights);
    assert!(
        flat.quad_count() < full.quad_count(),
        "con AO variado, flat ({}) debe emitir menos quads que full ({})",
        flat.quad_count(),
        full.quad_count()
    );

    let map = TileMap::new();
    let buffers = flat.build_buffers(&map).expect("buffers flat válidos");
    assert!(!buffers.verts.is_empty());
    assert!(
        buffers.verts.iter().all(|v| v.ao == AO_OPEN),
        "todos los vértices en modo Flat deben llevar ao = {AO_OPEN}"
    );

    // Misma superficie cubierta en +Y y luz de cielo/bloque exacta por cada celda cubierta.
    let area_y = |mesh: &LitMesh| -> u32 {
        mesh.coarse
            .iter()
            .filter(|q| q.dir == crate::DIR_POS_Y)
            .map(LitQuad::area)
            .sum()
    };
    assert_eq!(area_y(&flat), area_y(&full));

    for quad in flat.coarse.iter().filter(|q| q.dir == crate::DIR_POS_Y) {
        assert_eq!(quad.ao, [AO_OPEN; 4]);
        assert!(uniform(&quad.sky), "cada quad flat conserva cielo uniforme");
        assert!(
            uniform(&quad.block),
            "cada quad flat conserva bloque uniforme"
        );
        let y = i32::from(quad.plane[1]) + 1;
        for dz in 0..quad.size[1] {
            for dx in 0..quad.size[0] {
                let cell = [
                    i32::from(quad.plane[0] + dx),
                    y,
                    i32::from(quad.plane[2] + dz),
                ];
                assert_eq!(
                    quad.sky[0],
                    lights.sky_at(cell),
                    "luz de cielo distinta en celda {cell:?}"
                );
                assert_eq!(
                    quad.block[0],
                    lights.block_at(cell),
                    "luz de bloque distinta en celda {cell:?}"
                );
            }
        }
    }
}

#[test]
fn flat_ao_matches_full_mesh_when_section_has_no_occlusion() {
    let padded = padded_floor();
    let halo = AoHalo::new();
    let light = light_with(|_, _, _| 9);
    let mut lights = LightHalo::new();
    for dz in -1..=1i8 {
        for dy in -1..=1i8 {
            for dx in -1..=1i8 {
                lights.set([dx, dy, dz], &light).expect("halo completo");
            }
        }
    }

    let full = mesh_lit(&padded, [0, 0, 0], &halo, &lights);
    let flat = mesh_lit_flat_ao(&padded, [0, 0, 0], &halo, &lights);
    assert_eq!(
        flat, full,
        "sin oclusión y con luz uniforme, full y flat deben producir exactamente la misma malla"
    );
}

#[test]
fn flat_ao_keeps_fine_pieces_and_plants_with_open_ao() {
    let section = Section::from_fn(|x, y, z| {
        if y == 0 {
            STONE
        } else if (x, y, z) == (6, 1, 6) {
            tile::BLOCK
        } else {
            AIR
        }
    });
    let padded = Padded::isolated(&section);
    let mut edits = BoxelEdits::default();
    edits
        .place(
            [2 * 16, 16, 2 * 16],
            &Shape::rectangular([16, 8, 16]).expect("losa"),
            STONE,
            |_| Some(AIR),
        )
        .expect("colocación");
    let mut halo = AoHalo::new();
    halo.set_shape([0, 0, 0], edits.snapshot([0, 0, 0]).expect("snapshot"))
        .expect("shape");
    let light = light_with(|_, y, _| if y >= 1 { 13 } else { 0 });
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], &light).expect("centro");

    let mesh = mesh_lit_flat_ao(&padded, [0, 0, 0], &halo, &lights);
    assert!(!mesh.fine.is_empty(), "las piezas F6 se conservan en Flat");
    assert!(!mesh.plants.is_empty(), "las plantas se conservan en Flat");
    let buffers = mesh.build_buffers(&TileMap::new()).expect("buffers");
    assert!(buffers.verts.iter().all(|v| v.ao == AO_OPEN));
    assert!(buffers.verts.iter().any(|v| v.sky == 13));
}
