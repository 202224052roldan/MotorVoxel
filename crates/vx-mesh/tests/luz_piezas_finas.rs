//! Luz sobre piezas F6 finas (ramas, postes, marcos) frente a piezas que tapan una cara
//! (losas, muros, escalones), con propagación real de cielo y de bloque y la malla
//! iluminada. Incluye escenas bajo el agua.
//!
//! La regla que se comprueba (`CellParts::blocks_light`): una celda con piezas solo es
//! opaca si cubre la proyección 8×8 completa en algún eje. Una pieza fina filtra un nivel,
//! igual que las hojas y el agua, y guarda su propia luz: no proyecta la sombra de un
//! bloque entero ni deja vértices negros en sus caras ni en las vecinas.

use std::sync::Arc;

use vx_core::block_light::{self, EmissionTable};
use vx_core::boxels::{BoxelEdits, CellParts, Shape, ShapeSection};
use vx_core::light::LightSection;
use vx_core::mesh_input::Padded;
use vx_core::sky::{self, SkyColumnSource, PARTIAL_COST};
use vx_core::{BlockId, Section, AIR, GOLD_ORE, LEAVES, SEC, STONE, WATER, WOOD};
use vx_mesh::ao::AoHalo;
use vx_mesh::lit::{mesh_lit, LightHalo, LitMesh, LitQuad};
use vx_mesh::DIR_POS_Y;

/// Coloca una caja dentro de una celda: `offset` y `size` en dieciseisavos (pares).
fn put(
    edits: &mut BoxelEdits,
    cell: [i32; 3],
    offset: [u8; 3],
    size: [u8; 3],
    block: BlockId,
    base: BlockId,
) {
    let origin = std::array::from_fn(|i| i64::from(cell[i]) * 16 + i64::from(offset[i]));
    edits
        .place(
            origin,
            &Shape::rectangular(size).expect("medidas válidas"),
            block,
            |_| Some(base),
        )
        .expect("colocación válida");
}

/// Rama horizontal en X de sección 4×4 (1/4 de bloque), centrada en la celda.
fn branch_x(edits: &mut BoxelEdits, cells: impl IntoIterator<Item = [i32; 3]>, base: BlockId) {
    for cell in cells {
        put(edits, cell, [0, 6, 6], [16, 4, 4], WOOD, base);
    }
}

/// Caja dentro de una celda: `(offset, size)` en dieciseisavos.
type Caja = ([u8; 3], [u8; 3]);

/// Celda resultante de colocar varias cajas en la celda (4,4,4) sobre aire.
fn cell_with(boxes: &[Caja]) -> CellParts {
    let mut edits = BoxelEdits::default();
    for &(offset, size) in boxes {
        put(&mut edits, [4, 4, 4], offset, size, STONE, AIR);
    }
    edits
        .snapshot([0, 0, 0])
        .expect("hay ediciones")
        .get([4, 4, 4])
        .expect("celda editada")
        .clone()
}

struct Scene {
    section: Arc<Section>,
    shape: Option<Arc<ShapeSection>>,
    source: SkyColumnSource,
}

/// Una sección de altura; las nueve columnas comparten terreno y solo la central lleva
/// las ediciones (las vecinas son el mismo mundo sin piezas).
fn scene(fill: impl Fn(usize, usize, usize) -> BlockId, edits: &BoxelEdits) -> Scene {
    let section = Arc::new(Section::from_fn(fill));
    let shape = edits.snapshot([0, 0, 0]);
    let mut source = SkyColumnSource::new(SEC).expect("altura válida");
    for dx in -1..=1i8 {
        for dz in -1..=1i8 {
            let parts = if dx == 0 && dz == 0 {
                shape.clone()
            } else {
                None
            };
            source
                .set_column([dx, dz], vec![section.clone()], vec![parts])
                .expect("columna válida");
        }
    }
    Scene {
        section,
        shape,
        source,
    }
}

fn sky_field(scene: &Scene) -> LightSection {
    sky::propagate(&scene.source)
        .expect("propagación válida")
        .sections
        .remove(0)
}

fn sky_at(light: &LightSection, [x, y, z]: [usize; 3]) -> u8 {
    light.get(x, y, z).expect("coordenada válida").sky()
}

fn block_at(light: &LightSection, [x, y, z]: [usize; 3]) -> u8 {
    light.get(x, y, z).expect("coordenada válida").block()
}

fn mesh(scene: &Scene, light: &LightSection) -> LitMesh {
    let padded = Padded::isolated(&scene.section);
    let mut halo = AoHalo::new();
    if let Some(shape) = &scene.shape {
        halo.set_shape([0, 0, 0], shape.clone())
            .expect("forma válida");
    }
    let mut lights = LightHalo::new();
    lights.set([0, 0, 0], light).expect("luz válida");
    mesh_lit(&padded, [0, 0, 0], &halo, &lights)
}

/// Quads finos (piezas F6) de un material.
fn fine_of(mesh: &LitMesh, material: BlockId) -> Vec<LitQuad> {
    mesh.fine
        .iter()
        .filter(|quad| quad.material == material)
        .copied()
        .collect()
}

/// Igualdad de dos campos de cielo en toda la sección.
fn assert_same_sky(a: &LightSection, b: &LightSection, what: &str) {
    for y in 0..SEC {
        for z in 0..SEC {
            for x in 0..SEC {
                assert_eq!(
                    sky_at(a, [x, y, z]),
                    sky_at(b, [x, y, z]),
                    "{what}: diferencia en ({x},{y},{z})"
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// El predicado por proyección, con formas de varios tamaños
// ---------------------------------------------------------------------------------------

#[test]
fn solo_las_piezas_que_tapan_una_cara_entera_cortan_la_luz() {
    let casos: &[(&str, &[Caja], bool)] = &[
        ("cubo lleno", &[([0, 0, 0], [16, 16, 16])], true),
        ("losa inferior", &[([0, 0, 0], [16, 8, 16])], true),
        ("losa fina de 1/8", &[([0, 14, 0], [16, 2, 16])], true),
        ("muro vertical en X", &[([0, 0, 0], [2, 16, 16])], true),
        ("media pared en Z", &[([0, 0, 0], [16, 16, 8])], true),
        (
            "dos medias losas escalonadas tapan el cielo entre las dos",
            &[([0, 0, 0], [16, 8, 8]), ([0, 8, 8], [16, 8, 8])],
            true,
        ),
        ("rama en X de 4×4", &[([0, 6, 6], [16, 4, 4])], false),
        ("rama en Z de 4×4", &[([6, 6, 0], [4, 4, 16])], false),
        ("rama gruesa en X de 8×8", &[([0, 4, 4], [16, 8, 8])], false),
        ("poste de 4×4", &[([6, 0, 6], [4, 16, 4])], false),
        ("pilar de 8×8", &[([4, 0, 4], [8, 16, 8])], false),
        ("cuarto de bloque", &[([0, 0, 0], [8, 8, 8])], false),
        ("dado de 1/8", &[([6, 6, 6], [2, 2, 2])], false),
        (
            "cruz (rama en X atravesada por un poste)",
            &[
                ([0, 6, 6], [16, 4, 4]),
                ([6, 0, 6], [4, 6, 4]),
                ([6, 10, 6], [4, 6, 4]),
            ],
            false,
        ),
        (
            "marco de ventana",
            &[
                ([0, 0, 6], [16, 2, 2]),
                ([0, 14, 6], [16, 2, 2]),
                ([0, 2, 6], [2, 12, 2]),
                ([14, 2, 6], [2, 12, 2]),
            ],
            false,
        ),
        (
            "cavidad sellada",
            &[
                ([0, 0, 0], [16, 4, 16]),
                ([0, 12, 0], [16, 4, 16]),
                ([0, 4, 0], [2, 8, 16]),
                ([14, 4, 0], [2, 8, 16]),
                ([2, 4, 0], [12, 8, 2]),
                ([2, 4, 14], [12, 8, 2]),
            ],
            true,
        ),
    ];
    for (name, boxes, opaque) in casos {
        assert_eq!(cell_with(boxes).blocks_light(), *opaque, "{name}");
    }
    let mut edits = BoxelEdits::default();
    edits
        .place([64, 64, 64], &Shape::stairs(), STONE, |_| Some(AIR))
        .expect("escalón válido");
    let stairs = edits.snapshot([0, 0, 0]).unwrap();
    assert!(
        stairs.get([4, 4, 4]).unwrap().blocks_light(),
        "el escalón tapa el cielo"
    );
    assert!(!CellParts::default().blocks_light(), "un borrado es aire");
    assert_eq!(
        sky::partial_cost(&cell_with(&[([0, 6, 6], [16, 4, 4])])),
        PARTIAL_COST
    );
}

// ---------------------------------------------------------------------------------------
// Propagación de cielo
// ---------------------------------------------------------------------------------------

fn ground(_x: usize, y: usize, _z: usize) -> BlockId {
    if y == 0 {
        STONE
    } else {
        AIR
    }
}

/// Copa de hojas 9×5×9 en (12..21, 16..21, 12..21) sobre suelo.
fn canopy(x: usize, y: usize, z: usize) -> BlockId {
    if y == 0 {
        STONE
    } else if (12..21).contains(&x) && (16..21).contains(&y) && (12..21).contains(&z) {
        LEAVES
    } else {
        AIR
    }
}

fn branch_cells() -> impl Iterator<Item = [i32; 3]> {
    (12..21).map(|x| [x, 18, 16])
}

#[test]
fn una_rama_fina_dentro_de_la_copa_filtra_exactamente_como_hojas() {
    // Las hojas son sólidas para F6: el estampado vacía la celda y deja solo la rama.
    let mut edits = BoxelEdits::default();
    branch_x(&mut edits, branch_cells(), AIR);
    let thin = sky_field(&scene(canopy, &edits));

    let is_branch = |x: usize, y: usize, z: usize| (12..21).contains(&x) && y == 18 && z == 16;
    let as_leaves = sky_field(&scene(canopy, &BoxelEdits::default()));
    assert_same_sky(&thin, &as_leaves, "rama fina vs hojas");

    // Lo que hacía la política anterior: la rama como madera opaca. Debajo de la copa la
    // rama fina deja estrictamente más luz.
    let as_wood = sky_field(&scene(
        |x, y, z| {
            if is_branch(x, y, z) {
                WOOD
            } else {
                canopy(x, y, z)
            }
        },
        &BoxelEdits::default(),
    ));
    assert!(sky_at(&thin, [16, 17, 16]) > sky_at(&as_wood, [16, 17, 16]));
    assert!(sky_at(&thin, [16, 18, 16]) > 0, "la rama guarda su luz");
    for x in 12..21 {
        assert!(sky_at(&thin, [x, 17, 16]) >= sky_at(&as_wood, [x, 17, 16]));
    }
}

#[test]
fn una_rama_al_aire_libre_no_proyecta_sombra_de_bloque_hasta_el_suelo() {
    let mut edits = BoxelEdits::default();
    branch_x(&mut edits, (10..22).map(|x| [x, 20, 16]), AIR);
    let light = sky_field(&scene(ground, &edits));
    for x in 10..22 {
        assert_eq!(sky_at(&light, [x, 20, 16]), 15 - PARTIAL_COST, "rama");
        for y in 1..20 {
            assert_eq!(
                sky_at(&light, [x, y, 16]),
                15 - PARTIAL_COST,
                "bajo la rama en ({x},{y})"
            );
        }
    }
}

#[test]
fn las_losas_siguen_tapando_el_cielo_como_un_bloque() {
    let mut slabs = BoxelEdits::default();
    for z in 10..22 {
        for x in 10..22 {
            put(&mut slabs, [x, 20, z], [0, 0, 0], [16, 8, 16], STONE, AIR);
        }
    }
    let slab = sky_field(&scene(ground, &slabs));
    let full = sky_field(&scene(
        |x, y, z| {
            if y == 20 && (10..22).contains(&x) && (10..22).contains(&z) {
                STONE
            } else {
                ground(x, y, z)
            }
        },
        &BoxelEdits::default(),
    ));
    assert_same_sky(&slab, &full, "techo de losas vs bloques");
    assert!(sky_at(&slab, [16, 10, 16]) < 15);
}

// ---------------------------------------------------------------------------------------
// Malla iluminada: sin vértices negros en las ramas ni en lo que tocan
// ---------------------------------------------------------------------------------------

fn assert_no_black_vertex(quads: &[LitQuad], what: &str) {
    assert!(!quads.is_empty(), "{what}: no hay caras");
    for quad in quads {
        assert!(
            quad.sky.iter().all(|&sky| sky > 0),
            "{what}: vértice negro en {quad:?}"
        );
    }
}

#[test]
fn una_rama_unida_a_un_tronco_no_tiene_caras_negras() {
    // Tronco de bloques llenos en x=10 y rama fina que sale de él en y=12.
    let trunk = |x: usize, y: usize, z: usize| {
        if x == 10 && z == 16 && (1..16).contains(&y) {
            WOOD
        } else {
            ground(x, y, z)
        }
    };
    let mut edits = BoxelEdits::default();
    branch_x(&mut edits, (11..20).map(|x| [x, 12, 16]), AIR);
    let scene = scene(trunk, &edits);
    let light = sky_field(&scene);
    let mesh = mesh(&scene, &light);
    let quads = fine_of(&mesh, WOOD);
    assert_no_black_vertex(&quads, "rama con tronco");
    for quad in &quads {
        // El vértice pegado al tronco promedia con la pared llena (como cualquier bloque
        // contra un muro): como mucho la mitad de la luz, nunca negro.
        assert!(quad.sky.iter().all(|&sky| sky >= 7), "{quad:?}");
    }
    for quad in quads
        .iter()
        .filter(|quad| quad.dir == DIR_POS_Y && quad.plane[0] >= 12 * 8)
    {
        let mean = quad.sky.iter().map(|&s| u32::from(s)).sum::<u32>() / 4;
        assert!(
            mean >= 13,
            "la cara de arriba de la rama ve el cielo: {quad:?}"
        );
    }
}

#[test]
fn una_rama_en_diagonal_no_se_ennegrece_entre_celdas_parciales() {
    // Escalera de celdas parciales: cada tramo sube un bloque y toca al anterior.
    let mut edits = BoxelEdits::default();
    for step in 0..6 {
        put(
            &mut edits,
            [10 + step, 8 + step, 16],
            [0, 6, 6],
            [16, 10, 4],
            WOOD,
            AIR,
        );
    }
    let scene = scene(ground, &edits);
    let light = sky_field(&scene);
    assert_no_black_vertex(&fine_of(&mesh(&scene, &light), WOOD), "rama en diagonal");
}

#[test]
fn un_tronco_caido_no_mancha_el_suelo_que_lo_rodea() {
    let mut edits = BoxelEdits::default();
    // Tronco fino tumbado sobre el suelo (rama de 8×8 apoyada en y=1).
    for x in 10..22 {
        put(&mut edits, [x, 1, 16], [0, 0, 4], [16, 8, 8], WOOD, AIR);
    }
    let scene = scene(ground, &edits);
    let light = sky_field(&scene);
    let mesh = mesh(&scene, &light);
    let floor: Vec<_> = mesh
        .coarse
        .iter()
        .filter(|quad| quad.dir == DIR_POS_Y && quad.material == STONE)
        .copied()
        .filter(|quad| {
            let z0 = u32::from(quad.plane[2]);
            let z1 = z0 + u32::from(quad.size[1]);
            z0 <= 17 && z1 >= 15
        })
        .collect();
    assert_no_black_vertex(&floor, "suelo junto al tronco caído");
    assert_no_black_vertex(&fine_of(&mesh, WOOD), "tronco caído");
}

// ---------------------------------------------------------------------------------------
// Bajo el agua
// ---------------------------------------------------------------------------------------

/// Lago: suelo en y=0, agua en 1..=20, aire encima.
fn lake(_x: usize, y: usize, _z: usize) -> BlockId {
    match y {
        0 => STONE,
        1..=20 => WATER,
        _ => AIR,
    }
}

#[test]
fn una_rama_sumergida_filtra_como_el_agua_que_desplaza() {
    let mut edits = BoxelEdits::default();
    branch_x(&mut edits, (12..21).map(|x| [x, 10, 16]), WATER);
    let thin = sky_field(&scene(lake, &edits));
    let water = sky_field(&scene(lake, &BoxelEdits::default()));
    assert_same_sky(&thin, &water, "rama sumergida vs agua");
    // 11 celdas de agua (20..=10) restan 11 al cielo directo.
    assert_eq!(sky_at(&thin, [16, 10, 16]), 4);
    assert_eq!(sky_at(&thin, [16, 20, 16]), 14);
}

#[test]
fn una_rama_sumergida_recibe_la_luz_del_agua_y_no_queda_negra() {
    let mut edits = BoxelEdits::default();
    // Cerca de la superficie, donde el agua aún deja bastante luz.
    branch_x(&mut edits, (12..21).map(|x| [x, 17, 16]), WATER);
    let scene = scene(lake, &edits);
    let light = sky_field(&scene);
    let quads = fine_of(&mesh(&scene, &light), WOOD);
    assert_no_black_vertex(&quads, "rama sumergida");
    // La luz del agua a esa profundidad es 15 - 4 = 11 (celdas 20..=17); las caras leen
    // la luz del agua que las rodea, sin recuperar cielo de la superficie.
    let water_level = sky_at(&light, [16, 17, 15]);
    assert_eq!(water_level, 11);
    for quad in &quads {
        for &sky in &quad.sky {
            assert!(
                (water_level - 2..=water_level + 1).contains(&sky),
                "cielo {sky} fuera de la luz del agua {water_level}: {quad:?}"
            );
        }
    }
}

#[test]
fn una_losa_sumergida_sigue_haciendo_sombra_bajo_el_agua() {
    let mut edits = BoxelEdits::default();
    for z in 12..21 {
        for x in 12..21 {
            put(&mut edits, [x, 15, z], [0, 8, 0], [16, 8, 16], STONE, WATER);
        }
    }
    let shaded = sky_field(&scene(lake, &edits));
    let open = sky_field(&scene(lake, &BoxelEdits::default()));
    assert!(
        sky_at(&shaded, [16, 10, 16]) < sky_at(&open, [16, 10, 16]),
        "bajo la plataforma de losas hay menos luz que en agua abierta"
    );
}

// ---------------------------------------------------------------------------------------
// Luz de bloque: el mismo predicado en el otro canal
// ---------------------------------------------------------------------------------------

fn cave(x: usize, y: usize, z: usize) -> BlockId {
    // Galería cerrada (sin cielo) de 3 de alto en y=4..=6 y z=15..=17.
    if (4..=6).contains(&y) && (15..=17).contains(&z) && (2..30).contains(&x) {
        if x == 8 && y == 5 && z == 16 {
            GOLD_ORE
        } else {
            AIR
        }
    } else {
        STONE
    }
}

fn block_field(scene: &Scene) -> LightSection {
    let table = EmissionTable::new([(GOLD_ORE, 15)]).expect("tabla válida");
    block_light::propagate(&scene.source, &table)
        .expect("propagación válida")
        .sections
        .remove(0)
}

#[test]
fn la_luz_de_una_lampara_atraviesa_un_poste_y_no_un_muro() {
    let mut post = BoxelEdits::default();
    let mut wall = BoxelEdits::default();
    for y in 4..=6 {
        for z in 15..=17 {
            put(&mut wall, [10, y, z], [0, 0, 0], [2, 16, 16], STONE, AIR);
        }
    }
    put(&mut post, [10, 5, 16], [6, 0, 6], [4, 16, 4], WOOD, AIR);
    let through_post = block_field(&scene(cave, &post));
    let through_leaves = block_field(&scene(
        |x, y, z| {
            if [x, y, z] == [10, 5, 16] {
                LEAVES
            } else {
                cave(x, y, z)
            }
        },
        &BoxelEdits::default(),
    ));
    let behind_wall = block_field(&scene(cave, &wall));
    for x in 9..14 {
        assert_eq!(
            block_at(&through_post, [x, 5, 16]),
            block_at(&through_leaves, [x, 5, 16]),
            "poste vs hojas en x={x}"
        );
    }
    assert!(
        block_at(&through_post, [10, 5, 16]) > 0,
        "el poste se ilumina"
    );
    assert_eq!(
        block_at(&behind_wall, [12, 5, 16]),
        0,
        "un muro que cierra la galería corta la lámpara"
    );
}
