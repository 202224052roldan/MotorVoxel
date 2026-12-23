//! Pruebas unitarias de la tabla de capas (F4-P1).
//!
//! Las tablas esperadas están **transcritas a mano** desde la especificación F4 (§2.5) y
//! no reutilizan las funciones que vigilan: si alguien cambia la asignación, el test dice
//! qué bloque y qué cara se movieron.

use super::noise::{fbm_tiled, sin_turns, value_tiled, worley_tiled, wrap};
use super::recipes;
use super::*;
use crate::{DIRT, GRASS, LEAVES, SAND, STONE, WATER, WOOD};
use std::collections::BTreeSet;

/// Columnas de identidad de §2.5: (id, nombre, set, tiles, base).
const ESPERADO_DEFS: [(BlockId, &str, TileSet, u16, u16); 43] = [
    (1, "piedra", TileSet::All, 1, 0),
    (2, "tierra", TileSet::All, 1, 1),
    (3, "hierba", TileSet::TopSideBottom, 2, 2),
    (4, "arena", TileSet::All, 1, 4),
    (5, "agua", TileSet::All, 1, 5),
    (6, "tronco", TileSet::Log, 2, 6),
    (7, "hojas", TileSet::All, 1, 8),
    (8, "tablones", TileSet::All, 1, 9),
    (9, "roca", TileSet::All, 1, 10),
    (10, "grava", TileSet::All, 1, 11),
    (11, "ladrillo", TileSet::All, 1, 12),
    (12, "vidrio", TileSet::All, 1, 13),
    (13, "mineral de oro", TileSet::All, 1, 14),
    (14, "nieve", TileSet::All, 1, 15),
    (15, "arenisca", TileSet::TopSideBottom, 2, 16),
    (16, "hierba alta", TileSet::All, 1, 18),
    // F13-P6a: materiales de bioma, añadidos al final (capas 19..54).
    (17, "hierba seca", TileSet::TopSideBottom, 2, 19),
    (18, "hierba de selva", TileSet::TopSideBottom, 2, 21),
    (19, "hierba fria", TileSet::TopSideBottom, 2, 23),
    (20, "hierba de pradera", TileSet::TopSideBottom, 2, 25),
    (21, "tierra roja", TileSet::All, 1, 27),
    (22, "arena roja", TileSet::All, 1, 28),
    (23, "roca roja", TileSet::All, 1, 29),
    (24, "estrato oxido", TileSet::All, 1, 30),
    (25, "estrato hueso", TileSet::All, 1, 31),
    (26, "hielo", TileSet::All, 1, 32),
    (27, "tronco de abedul", TileSet::Log, 2, 33),
    (28, "tronco de pino", TileSet::Log, 2, 35),
    (29, "tronco de selva", TileSet::Log, 2, 37),
    (30, "tronco de acacia", TileSet::Log, 2, 39),
    (31, "tronco de palmera", TileSet::Log, 2, 41),
    (32, "tronco muerto", TileSet::Log, 2, 43),
    (33, "hojas de abedul", TileSet::All, 1, 45),
    (34, "hojas de pino", TileSet::All, 1, 46),
    (35, "hojas de selva", TileSet::All, 1, 47),
    (36, "hojas de acacia", TileSet::All, 1, 48),
    (37, "hojas de palmera", TileSet::All, 1, 49),
    (38, "hojas de pantano", TileSet::All, 1, 50),
    (39, "cactus", TileSet::Log, 2, 51),
    (40, "caliza", TileSet::All, 1, 53),
    (41, "cristal", TileSet::All, 1, 54),
    // F9 criterio 4 (ADR-001): arcilla al final del catálogo (capa 55).
    (42, "arcilla", TileSet::All, 1, 55),
    // JG-11: antorcha al final (capa 56).
    (43, "antorcha", TileSet::All, 1, 56),
];

/// Columnas de caras de §2.5: (id, +Y, lateral, -Y).
const ESPERADO_CARAS: [(BlockId, u16, u16, u16); 43] = [
    (1, 0, 0, 0),
    (2, 1, 1, 1),
    (3, 2, 3, 1),
    (4, 4, 4, 4),
    (5, 5, 5, 5),
    (6, 6, 7, 6),
    (7, 8, 8, 8),
    (8, 9, 9, 9),
    (9, 10, 10, 10),
    (10, 11, 11, 11),
    (11, 12, 12, 12),
    (12, 13, 13, 13),
    (13, 14, 14, 14),
    (14, 15, 15, 15),
    (15, 16, 17, 16),
    (16, 18, 18, 18),
    (17, 19, 20, 1),
    (18, 21, 22, 1),
    (19, 23, 24, 1),
    (20, 25, 26, 1),
    (21, 27, 27, 27),
    (22, 28, 28, 28),
    (23, 29, 29, 29),
    (24, 30, 30, 30),
    (25, 31, 31, 31),
    (26, 32, 32, 32),
    (27, 33, 34, 33),
    (28, 35, 36, 35),
    (29, 37, 38, 37),
    (30, 39, 40, 39),
    (31, 41, 42, 41),
    (32, 43, 44, 43),
    (33, 45, 45, 45),
    (34, 46, 46, 46),
    (35, 47, 47, 47),
    (36, 48, 48, 48),
    (37, 49, 49, 49),
    (38, 50, 50, 50),
    (39, 51, 52, 51),
    (40, 53, 53, 53),
    (41, 54, 54, 54),
    (42, 55, 55, 55),
    (43, 56, 56, 56),
];

/// Todas las direcciones, en el orden del mesher.
const DIRECCIONES: [u8; 6] = [
    FACE_POS_X, FACE_NEG_X, FACE_POS_Y, FACE_NEG_Y, FACE_POS_Z, FACE_NEG_Z,
];
/// Las cuatro caras laterales.
const LATERALES: [u8; 4] = [FACE_POS_X, FACE_NEG_X, FACE_POS_Z, FACE_NEG_Z];

fn mapa() -> TileMap {
    TileMap::new()
}

/// Id del **material** con estado 0.
///
/// Las tablas de §2.5 de este archivo están transcritas como números de material (1 piedra,
/// 5 agua…), que es la identidad estable de F4. Desde F13-P5 el id lleva el material
/// desplazado cinco bits, así que hay que construirlo; los números de las tablas no cambian.
const fn id(material: BlockId) -> BlockId {
    block_id(material as u8, 0)
}

#[test]
fn la_tabla_reproduce_la_seccion_2_5() {
    let map = mapa();
    assert_eq!(
        map.defs().len(),
        ESPERADO_DEFS.len(),
        "la tabla debe tener el catálogo completo (43 materiales)"
    );
    assert_eq!(map.defs().len(), ESPERADO_CARAS.len());

    for (def, (block, nombre, set, tiles, base)) in map.defs().iter().zip(ESPERADO_DEFS.iter()) {
        assert_eq!(def.block, id(*block), "orden de registro inesperado");
        assert_eq!(def.name, *nombre);
        assert_eq!(def.set, *set, "{}: set incorrecto", nombre);
        assert_eq!(def.base, *base, "{}: base incorrecta", nombre);
        assert_eq!(
            def.tiles(),
            *tiles,
            "{}: número de tiles incorrecto",
            nombre
        );
        assert_eq!(def.end(), base + tiles, "{}: end incorrecto", nombre);
    }

    for (def, (block, pos_y, lateral, neg_y)) in map.defs().iter().zip(ESPERADO_CARAS.iter()) {
        assert_eq!(
            def.block,
            id(*block),
            "las dos tablas de §2.5 deben ir alineadas"
        );
        let nombre = def.name;
        assert_eq!(map.layer(id(*block), FACE_POS_Y), *pos_y, "{}: +Y", nombre);
        assert_eq!(map.layer(id(*block), FACE_NEG_Y), *neg_y, "{}: -Y", nombre);
        for dir in LATERALES {
            assert_eq!(
                map.layer(id(*block), dir),
                *lateral,
                "{}: lateral dir {}",
                nombre,
                dir
            );
        }
    }
}

#[test]
fn bases_sin_huecos_y_todo_dentro_de_cap() {
    let map = mapa();
    let mut siguiente = 0u16;
    for def in map.defs() {
        assert_eq!(def.base, siguiente, "{}: hueco antes de su base", def.name);
        assert!(def.end() <= CAP, "{}: se pasa de CAP", def.name);
        siguiente = def.end();
    }
    assert_eq!(siguiente, LAYERS, "la tabla ocupa exactamente LAYERS capas");
    assert_eq!(
        siguiente, 57,
        "19 capas de F4 + 36 de F13-P6a + 1 de F9 (arcilla) + 1 de JG-11 (antorcha)"
    );
    assert_eq!(map.layer_count(), LAYERS);
}

#[test]
fn todas_las_capas_del_catalogo_son_distintas_y_ninguna_se_colapsa() {
    let map = mapa();
    let mut vistos = BTreeSet::new();
    for (block, _, _, _, _) in ESPERADO_DEFS {
        for dir in DIRECCIONES {
            let capa = map.layer(id(block), dir);
            assert!(
                capa < LAYERS,
                "bloque {} dir {}: capa {} fuera de rango",
                block,
                dir,
                capa
            );
            vistos.insert(capa);
        }
    }
    assert_eq!(
        vistos.len(),
        usize::from(LAYERS),
        "las identidades no deben colapsar en menos capas"
    );
    let esperadas: BTreeSet<u16> = (0..LAYERS).collect();
    assert_eq!(
        vistos, esperadas,
        "la unión de capas usadas debe ser 0..LAYERS, sin huecos"
    );
}

#[test]
fn los_alias_de_capa_son_los_de_la_tabla() {
    let map = mapa();
    // Hierba -Y comparte la capa de tierra (1), no una capa propia.
    assert_eq!(map.layer(GRASS, FACE_NEG_Y), 1);
    assert_eq!(map.layer(GRASS, FACE_NEG_Y), map.layer(DIRT, FACE_POS_Y));
    // Arenisca +Y y -Y comparten la 16; el lateral es la 17.
    assert_eq!(map.layer(id(15), FACE_POS_Y), 16);
    assert_eq!(map.layer(id(15), FACE_NEG_Y), 16);
    assert_eq!(map.layer(id(15), FACE_POS_X), 17);
    // Tronco: testas en ±Y (6), corteza en laterales (7).
    assert_eq!(map.layer(id(6), FACE_POS_Y), 6);
    assert_eq!(map.layer(id(6), FACE_NEG_Y), 6);
    assert_eq!(map.layer(id(6), FACE_POS_Z), 7);
}

#[test]
fn biyeccion_entre_baldosas_y_capas() {
    let map = mapa();
    assert_eq!(TileId::COUNT, usize::from(LAYERS));
    for (indice, &tile) in TileId::ALL.iter().enumerate() {
        assert_eq!(tile.as_index(), indice);
        assert_eq!(TileId::from_index(indice), Some(tile));
        assert_eq!(
            map.layer_of(tile),
            Some(indice as u16),
            "{tile:?} debe ocupar su propio índice de capa"
        );
    }
    assert_eq!(TileId::from_index(TileId::COUNT), None);

    let capas: Vec<(u16, TileId)> = map.tiles().collect();
    assert_eq!(capas.len(), usize::from(LAYERS));
    for (indice, (capa, tile)) in capas.iter().enumerate() {
        assert_eq!(*capa, indice as u16);
        assert_eq!(*tile, TileId::ALL[indice]);
    }
}

#[test]
fn cada_material_responde_en_las_seis_caras() {
    let map = mapa();
    for (block, nombre, _, _, _) in ESPERADO_DEFS {
        assert!(
            map.is_registered(id(block)),
            "{}: debería estar registrado",
            nombre
        );
        let def = map.def(id(block)).expect("registrado");
        assert_eq!(def.name, nombre);
        for dir in DIRECCIONES {
            let capa = map.try_layer(id(block), dir).expect("cara registrada");
            assert!(capa < LAYERS);
            assert_eq!(map.layer(id(block), dir), capa);
        }
    }
}

#[test]
fn los_ids_existentes_siguen_apuntando_a_su_material() {
    let map = mapa();
    // Estos ids ya existían en vx-core antes de F4: la tabla no puede renumerarlos.
    assert_eq!(map.layer(STONE, FACE_POS_Y), 0);
    assert_eq!(map.layer(DIRT, FACE_NEG_Z), 1);
    assert_eq!(map.layer(GRASS, FACE_POS_Y), 2);
    assert_eq!(map.layer(GRASS, FACE_NEG_Z), 3);
    assert_eq!(map.layer(SAND, FACE_POS_X), 4);
    assert_eq!(map.layer(WATER, FACE_POS_X), 5);
    assert_eq!(map.layer(WOOD, FACE_POS_Y), 6);
    assert_eq!(map.layer(WOOD, FACE_POS_X), 7);
    assert_eq!(map.layer(LEAVES, FACE_NEG_X), 8);
}

#[test]
fn fuera_del_catalogo_es_seguro_y_esta_documentado() {
    let map = mapa();
    // Aire y bloques aún no registrados: ni pánico ni capa fuera del array.
    for block in [crate::AIR, id(100), id(200), 8191, u16::MAX] {
        assert!(!map.is_registered(block));
        assert_eq!(map.def(block), None);
        assert_eq!(map.try_layer(block, FACE_POS_Y), None);
        for dir in DIRECCIONES {
            assert_eq!(map.layer(block, dir), FALLBACK_LAYER);
        }
    }
    // Direcciones fuera de 0..6 (el vértice usa 3 bits: 6 y 7 existen como patrón).
    for dir in [FACE_COUNT, 6, 7, 255] {
        assert_eq!(map.try_layer(STONE, dir), None);
        assert_eq!(map.layer(STONE, dir), FALLBACK_LAYER);
    }
}

#[test]
fn desfases_de_tileset_segun_la_formula() {
    for dir in DIRECCIONES {
        assert_eq!(TileSet::All.offset(dir), 0);
        let log = TileSet::Log.offset(dir);
        let tsb = TileSet::TopSideBottom.offset(dir);
        match dir {
            FACE_POS_Y | FACE_NEG_Y => {
                assert_eq!(log, 0);
            }
            _ => assert_eq!(log, 1),
        }
        match dir {
            FACE_POS_Y => assert_eq!(tsb, 0),
            FACE_NEG_Y => assert_eq!(tsb, 2),
            _ => assert_eq!(tsb, 1),
        }
    }
}

#[test]
fn constantes_de_la_spec() {
    assert_eq!(TILE, 32);
    assert_eq!(MIPS, 6);
    assert_eq!(CAP, 256);
    assert_eq!(MAX_LAYERS, 8192);
    assert_eq!(MAX_BLOCKS, 8192);
    assert_eq!(FACE_COUNT, 6);
    assert_eq!(FALLBACK_LAYER, 0);
    assert_eq!(TileId::COUNT, usize::from(LAYERS));
}

#[test]
fn semillas_estables_y_distintas_por_material() {
    let a = mapa();
    let b = mapa();
    let sa: Vec<u64> = a.defs().iter().map(|d| d.seed).collect();
    let sb: Vec<u64> = b.defs().iter().map(|d| d.seed).collect();
    assert_eq!(
        sa, sb,
        "las semillas deben ser estables entre construcciones"
    );
    let distintas: BTreeSet<u64> = sa.iter().copied().collect();
    assert_eq!(
        distintas.len(),
        sa.len(),
        "cada material necesita su semilla"
    );
}

#[test]
fn default_equivale_a_registrar_la_tabla() {
    let por_defecto = TileMap::default();
    let explicito = mapa();
    assert_eq!(por_defecto.defs().len(), explicito.defs().len());
    assert_eq!(por_defecto.layer(GRASS, FACE_POS_Y), 2);
    assert_eq!(por_defecto.tiles().count(), usize::from(LAYERS));
}

#[test]
fn la_cadena_de_mips_cubre_el_tile() {
    // 6 niveles sobre un tile de 32: 32 -> 16 -> 8 -> 4 -> 2 -> 1 (spec §2.1).
    assert_eq!(TILE >> (MIPS - 1), 1, "el último mip debe ser 1 texel");
    assert_eq!(
        (TILE * TILE * 4) as usize,
        4096,
        "el tile RGBA8 debe medir 32*32*4 bytes"
    );
}

// ---------------------------------------------------------------------------
// P2: recetas, ruido y determinismo
// ---------------------------------------------------------------------------

/// Hash FNV-1a de 64 bits sobre los bytes de una capa.
fn hash64(bytes: &[u8]) -> u64 {
    let mut hash = 0xCBF2_9CE4_8422_2325u64;
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01B3);
    }
    hash
}

/// Colores distintos (RGBA) de una imagen.
fn distinct_colors(image: &[u8]) -> usize {
    let mut colors = BTreeSet::new();
    for pixel in image.chunks_exact(4) {
        colors.insert([pixel[0], pixel[1], pixel[2], pixel[3]]);
    }
    colors.len()
}

/// ¿El píxel es verde? (canal G muy por encima del R; sirve para separar hierba de tierra)
fn is_green(pixel: &[u8]) -> bool {
    pixel[1] as i32 > pixel[0] as i32 + 10
}

/// Familia de receta esperada por material de §2.5 (transcrita a mano, independiente).
/// Materiales del catálogo (números de §2.5) con su familia de receta.
const FAMILIAS: [(u8, Recipe); 43] = [
    (1, Recipe::Stone),
    (2, Recipe::Dirt),
    (3, Recipe::Grass),
    (4, Recipe::Sand),
    (5, Recipe::Water),
    (6, Recipe::Log),
    (7, Recipe::Leaves),
    (8, Recipe::Planks),
    (9, Recipe::Rock),
    (10, Recipe::Gravel),
    (11, Recipe::Brick),
    (12, Recipe::Glass),
    (13, Recipe::GoldOre),
    (14, Recipe::Snow),
    (15, Recipe::Sandstone),
    (16, Recipe::TallGrass),
    (17, Recipe::GrassDry),
    (18, Recipe::GrassJungle),
    (19, Recipe::GrassCold),
    (20, Recipe::GrassMeadow),
    (21, Recipe::DirtRed),
    (22, Recipe::SandRed),
    (23, Recipe::RockRed),
    (24, Recipe::StrataRust),
    (25, Recipe::StrataPale),
    (26, Recipe::Ice),
    (27, Recipe::LogBirch),
    (28, Recipe::LogPine),
    (29, Recipe::LogJungle),
    (30, Recipe::LogAcacia),
    (31, Recipe::LogPalm),
    (32, Recipe::LogDead),
    (33, Recipe::LeavesBirch),
    (34, Recipe::LeavesPine),
    (35, Recipe::LeavesJungle),
    (36, Recipe::LeavesAcacia),
    (37, Recipe::LeavesPalm),
    (38, Recipe::LeavesSwamp),
    (39, Recipe::Cactus),
    (40, Recipe::Limestone),
    (41, Recipe::Crystal),
    (42, Recipe::Clay),
    (43, Recipe::Torch),
];

#[test]
fn cada_material_declara_su_familia_de_receta() {
    let map = mapa();
    for (material, family) in FAMILIAS {
        let def = map.def(block_id(material, 0)).expect("material registrado");
        assert_eq!(def.recipe, family, "{}: familia de receta", def.name);
        for &tile in def.layers {
            assert_eq!(
                recipes::family_of(tile),
                family,
                "{tile:?} no pertenece a la familia de {}",
                def.name
            );
        }
    }
}

#[test]
fn la_antorcha_tiene_palo_de_madera_y_llama_calida() {
    let map = mapa();
    let def = map.def(crate::TORCH).expect("antorcha registrada");
    let image = render_tile(def);
    let pixels: Vec<&[u8]> = image.chunks_exact(4).collect();
    assert!(
        pixels.iter().any(|pixel| pixel[0] > 200 && pixel[1] > 100),
        "la llama debe tener texeles cálidos y claros"
    );
    assert!(
        pixels.iter().any(|pixel| pixel[0] < 140 && pixel[1] < 110),
        "el palo debe tener madera oscura"
    );
    assert_eq!(image, render_tile(def), "la antorcha es determinista");
}

#[test]
fn render_tile_devuelve_la_primera_capa_propia() {
    let map = mapa();
    for def in map.defs() {
        let first = def.layers[0];
        assert_eq!(
            render_tile(def),
            render_tile_id(def, first).expect("primera capa propia"),
            "{}: render_tile debe ser la primera capa",
            def.name
        );
    }
    // En hierba, la lateral NO es la primera capa: son imágenes distintas.
    let grass = map.def(GRASS).expect("hierba registrada");
    let side = render_tile_id(grass, TileId::GrassSide).expect("lateral de hierba");
    assert_ne!(
        render_tile(grass),
        side,
        "hierba +Y y lateral son distintas"
    );
}

#[test]
fn render_tile_id_rechaza_identidades_ajenas() {
    let map = mapa();
    let grass = map.def(GRASS).expect("hierba registrada");
    let error = render_tile_id(grass, TileId::Dirt).expect_err("la tierra no es capa de hierba");
    assert_eq!(
        error,
        NotInMaterial {
            block: GRASS,
            tile: TileId::Dirt
        }
    );
    assert!(error.to_string().contains("Dirt"));
    assert!(render_tile_id(grass, TileId::Stone).is_err());

    // El alias de -Y se resuelve en el mapa, no convierte a la tierra en capa de hierba.
    assert_eq!(map.layer(GRASS, FACE_NEG_Y), map.layer(DIRT, FACE_POS_Y));
    assert!(render_tile_id(grass, TileId::Dirt).is_err());

    // Todas las identidades propias sí se aceptan.
    for &tile in grass.layers {
        assert!(render_tile_id(grass, tile).is_ok(), "{tile:?}");
    }
}

#[test]
fn todas_las_capas_tienen_imagen_propia_y_opaca() {
    let map = mapa();
    let images = render_all(&map);
    assert_eq!(images.len(), usize::from(LAYERS));
    assert_eq!(
        images.byte_len(),
        usize::from(LAYERS) * (TILE * TILE * 4) as usize
    );

    let mut hashes = BTreeSet::new();
    for (layer, image) in images.layers() {
        let tile = TileId::ALL[layer as usize];
        assert_eq!(image.len(), (TILE * TILE * 4) as usize, "{tile:?}: tamaño");
        assert_eq!(map.layer_of(tile), Some(layer), "{tile:?}: capa");
        assert!(
            image.chunks_exact(4).all(|pixel| pixel[3] == 255),
            "{tile:?}: alfa distinto de 255"
        );
        assert!(distinct_colors(image) >= 2, "{tile:?}: la imagen es plana");
        assert!(
            !image
                .chunks_exact(4)
                .any(|pixel| pixel[0] == 255 && pixel[1] == 0 && pixel[2] == 255),
            "{tile:?}: sigue apareciendo el magenta provisional"
        );
        hashes.insert(hash64(image));
    }
    assert_eq!(
        hashes.len(),
        usize::from(LAYERS),
        "dos identidades comparten exactamente la misma imagen"
    );
}

#[test]
fn la_generacion_es_determinista() {
    let map = mapa();
    let first = render_all(&map);
    let second_map = mapa();
    let second = render_all(&second_map);
    assert_eq!(
        first, second,
        "dos tablas iguales deben dar los mismos bytes"
    );

    for def in map.defs() {
        for &tile in def.layers {
            let seed = recipes::seed_for(def.seed, tile);
            assert_eq!(
                recipes::render_layer(tile, seed),
                recipes::render_layer(tile, seed),
                "{tile:?}: la receta no es pura"
            );
        }
    }
}

#[test]
fn tres_hilos_dan_exactamente_los_mismos_bytes() {
    let map = mapa();
    let sequential = render_all(&map);
    for threads in [2, 3, 7, 19] {
        let parallel = render_all_threads(&map, threads);
        assert_eq!(parallel, sequential, "con {threads} hilos");
    }
    let hashes: BTreeSet<u64> = sequential
        .layers()
        .map(|(_, image)| hash64(image))
        .collect();
    assert_eq!(hashes.len(), usize::from(LAYERS));
}

#[test]
fn el_orden_de_capa_se_conserva() {
    let map = mapa();
    let images = render_all_threads(&map, 3);
    for (layer, image) in images.layers() {
        let tile = TileId::ALL[layer as usize];
        let def = map
            .def_of_tile(tile)
            .expect("toda identidad tiene material dueño");
        assert!(def.layers.contains(&tile));
        assert_eq!(images.layer(layer), image);
    }
}

#[test]
fn la_banda_de_la_hierba_lateral_es_irregular_continua_y_superior() {
    let map = mapa();
    let grass = map.def(GRASS).expect("hierba registrada");
    let image = render_tile_id(grass, TileId::GrassSide).expect("lateral de hierba");
    let size = TILE as usize;
    let is_green_at = |x: usize, y: usize| {
        let offset = (y * size + x) * 4;
        is_green(&image[offset..offset + 4])
    };

    let green_rows: Vec<i32> = (0..size)
        .map(|x| (0..size).filter(|&y| is_green_at(x, y)).count() as i32)
        .collect();

    // 1) Borde irregular: varias alturas y un recorrido visible (no 8 filas rectas).
    let distintas: BTreeSet<i32> = green_rows.iter().copied().collect();
    assert!(
        distintas.len() >= 4,
        "el borde debe tener varias alturas: {green_rows:?}"
    );
    let lowest = *green_rows.iter().min().expect("hay columnas");
    let highest = *green_rows.iter().max().expect("hay columnas");
    assert!(
        (3..=13).contains(&lowest) && (3..=13).contains(&highest),
        "la banda verde se sale del rango esperado: {green_rows:?}"
    );
    assert!(
        highest - lowest >= 3,
        "el borde es demasiado plano: {green_rows:?}"
    );

    // 2) Continuidad lateral entre columnas contiguas, incluido el tileo 31 -> 0.
    for x in 0..size {
        let next = (x + 1) % size;
        assert!(
            (green_rows[x] - green_rows[next]).abs() <= 2,
            "salto de banda entre las columnas {x} y {next}: {green_rows:?}"
        );
    }

    // 3) El verde ocupa la parte superior: en cada columna, las filas verdes son un
    //    prefijo (no hay verde intercalado debajo de tierra).
    for x in 0..size {
        let mut gap = false;
        for y in 0..size {
            if is_green_at(x, y) {
                assert!(!gap, "verde intercalado en la columna {x}, fila {y}");
            } else {
                gap = true;
            }
        }
    }
}

#[test]
fn el_ladrillo_que_cruza_el_borde_comparte_identidad() {
    let map = mapa();
    let brick = map.def_of_tile(TileId::Brick).expect("ladrillo registrado");
    let image = render_tile_id(brick, TileId::Brick).expect("capa de ladrillo");
    let size = TILE as usize;
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let offset = (y * size + x) * 4;
        [
            image[offset],
            image[offset + 1],
            image[offset + 2],
            image[offset + 3],
        ]
    };

    // Regresión exacta del ladrillo que cruza el borde (hilada desplazada, y = 12):
    // con la identidad de columna envuelta, x = 31 cae en el ladrillo x = [0..8).
    assert_eq!(
        pixel(31, 12),
        [164, 70, 58, 255],
        "la columna 31 no coincide con su mitad del ladrillo"
    );
    assert_eq!(pixel(0, 12), [164, 70, 58, 255]);
    // Mortero: x = 8 y x = 24 en la hilada desplazada (el ladrillo cruza el tile).
    assert_eq!(pixel(8, 12), [158, 149, 135, 255]);
    assert_eq!(pixel(24, 12), [158, 149, 135, 255]);

    // Las dos mitades del ladrillo comparten el tono dominante. No se exige igualdad
    // pixel a pixel: el grano local puede variar dentro del mismo ladrillo.
    let dominant = |columns: &[usize]| -> [u8; 4] {
        let mut counts = std::collections::BTreeMap::new();
        for &x in columns {
            let color = pixel(x, 12);
            if color == [158, 149, 135, 255] {
                continue;
            }
            *counts.entry(color).or_insert(0usize) += 1;
        }
        counts
            .into_iter()
            .max_by_key(|&(_, count)| count)
            .map(|(color, _)| color)
            .expect("la mitad tiene ladrillo")
    };
    let izquierda = dominant(&[0, 1, 2, 3, 4, 5, 6, 7]);
    let derecha = dominant(&[25, 26, 27, 28, 29, 30, 31]);
    assert_eq!(
        izquierda, derecha,
        "las dos mitades del ladrillo que cruza el borde deben compartir identidad"
    );
}

#[test]
fn las_semillas_por_identidad_son_estables_y_distintas() {
    let map = mapa();
    let seed_of = |tile: TileId| {
        let def = map.def_of_tile(tile).expect("material dueño");
        recipes::seed_for(def.seed, tile)
    };
    let first: Vec<u64> = TileId::ALL.iter().copied().map(seed_of).collect();
    let second: Vec<u64> = TileId::ALL.iter().copied().map(seed_of).collect();
    assert_eq!(first, second, "las semillas deben ser estables");
    let distintas: BTreeSet<u64> = first.iter().copied().collect();
    assert_eq!(
        distintas.len(),
        usize::from(LAYERS),
        "una semilla por identidad"
    );
}

#[test]
fn el_wrap_envuelve_los_indices_negativos() {
    assert_eq!(wrap(-1, 6), 5);
    assert_eq!(wrap(-7, 6), 5);
    assert_eq!(wrap(0, 1), 0);
    assert_eq!(wrap(6, 6), 0);
    assert_eq!(wrap(13, 6), 1);
}

#[test]
fn el_value_noise_es_periodico_en_ambos_ejes() {
    // Tolerancia de 1e-4: el desplazamiento de una vuelta entera introduce redondeo de
    // punto flotante, pero está muy por debajo de un escalón de paleta (~0.2).
    for period in [1, 2, 4, 6, 8, 16, 32] {
        for &(u, v) in &[(0.13f32, 0.71f32), (0.5, 0.25), (0.91, 0.05)] {
            let base = value_tiled(u, v, period, period, 0xDEAD_BEEF);
            for (du, dv) in [(1.0f32, 0.0f32), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                let shifted = value_tiled(u + du, v + dv, period, period, 0xDEAD_BEEF);
                assert!(
                    (shifted - base).abs() < 1e-4,
                    "periodo {period}: {base} vs {shifted} en ({du}, {dv})"
                );
            }
        }
    }
    // En las coordenadas enteras el desplazamiento es exacto (misma celda envuelta).
    for period in [1, 6, 32] {
        assert_eq!(
            value_tiled(0.0, 0.0, period, period, 7),
            value_tiled(1.0, 0.0, period, period, 7)
        );
        assert_eq!(
            value_tiled(0.0, 0.0, period, period, 7),
            value_tiled(-1.0, 0.0, period, period, 7)
        );
    }
}

#[test]
fn el_fbm_es_periodico_y_acepta_coordenadas_negativas() {
    for period in [2, 4, 6] {
        for octaves in [1u32, 2, 3] {
            let base = fbm_tiled(0.31, 0.77, period, period, octaves, 0x1234_5678);
            assert!(
                (fbm_tiled(1.31, 0.77, period, period, octaves, 0x1234_5678) - base).abs() < 1e-3,
                "periodo {period}, {octaves} octavas (+u)"
            );
            assert!(
                (fbm_tiled(-0.69, 0.77, period, period, octaves, 0x1234_5678) - base).abs() < 1e-3,
                "periodo {period}, {octaves} octavas (-u)"
            );
            assert!(
                (fbm_tiled(0.31, -0.23, period, period, octaves, 0x1234_5678) - base).abs() < 1e-3,
                "periodo {period}, {octaves} octavas (-v)"
            );
        }
    }
}

#[test]
fn el_worley_es_periodico_incluido_el_periodo_seis() {
    // El período 6 es el que usan roca y grava (spec §4.3).
    for period in [4, 6, 8] {
        let base = worley_tiled(0.37, 0.61, period, period, 0xFEED);
        for (du, dv) in [(1.0f32, 0.0f32), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            let shifted = worley_tiled(0.37 + du, 0.61 + dv, period, period, 0xFEED);
            assert!(
                (base - shifted).abs() < 1e-3,
                "periodo {period}: {base} vs {shifted} en ({du}, {dv})"
            );
        }
        // Coordenadas negativas equivalen a su vuelta dentro del tile.
        assert!(
            (worley_tiled(-0.63, 0.61, period, period, 0xFEED) - base).abs() < 1e-3,
            "periodo {period}: coordenada negativa"
        );
    }
}

#[test]
fn el_seno_propio_es_determinista_y_periodico() {
    assert!(sin_turns(0.0).abs() < 1e-6);
    assert!((sin_turns(0.25) - 1.0).abs() < 1e-3);
    assert!(sin_turns(0.5).abs() < 1e-3);
    assert!((sin_turns(0.75) + 1.0).abs() < 1e-3);
    assert!((sin_turns(0.125) - core::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3);
    for t in [0.07f32, 0.3, 0.61, 0.99] {
        assert!((sin_turns(t + 1.0) - sin_turns(t)).abs() < 1e-5);
        assert!((sin_turns(t - 1.0) - sin_turns(t)).abs() < 1e-5);
    }
}

/// Benchmark manual de la generación completa (1 frente a 3 hilos).
///
/// No se ejecuta en CI: 'cargo test -p vx-core --release tex::tests::bench_generacion -- --ignored --nocapture'
#[test]
#[ignore = "benchmark manual: cargo test --release ... --ignored --nocapture"]
fn bench_generacion() {
    use std::hint::black_box;
    use std::time::Instant;

    let map = mapa();
    for _ in 0..3 {
        black_box(render_all_threads(&map, 3));
    }

    const REPETITIONS: usize = 9;
    let mut sequential = [0.0f64; REPETITIONS];
    let mut parallel = [0.0f64; REPETITIONS];
    for repetition in 0..REPETITIONS {
        let start = Instant::now();
        let one = render_all(&map);
        sequential[repetition] = start.elapsed().as_secs_f64() * 1e3;

        let start = Instant::now();
        let three = render_all_threads(&map, 3);
        parallel[repetition] = start.elapsed().as_secs_f64() * 1e3;

        assert_eq!(one, three, "1 y 3 hilos deben coincidir byte a byte");
        black_box(one);
    }
    sequential.sort_by(f64::total_cmp);
    parallel.sort_by(f64::total_cmp);
    let median = REPETITIONS / 2;
    println!(
        "[bench] 19 capas: 1 hilo mediana {:.3} ms (min {:.3}, max {:.3})",
        sequential[median],
        sequential[0],
        sequential[REPETITIONS - 1]
    );
    println!(
        "[bench] 19 capas: 3 hilos mediana {:.3} ms (min {:.3}, max {:.3})",
        parallel[median],
        parallel[0],
        parallel[REPETITIONS - 1]
    );
}

/// Volcado de las 19 capas para revisión visual, fuera del repositorio.
///
/// Uso: 'VOXEL_TEX_DUMP=<carpeta> cargo test -p vx-core --release tex::tests::dump_capas -- --ignored --nocapture'
#[test]
#[ignore = "volcado manual: VOXEL_TEX_DUMP=<carpeta> cargo test --release ... --ignored"]
fn dump_capas() {
    let Some(directory) = std::env::var_os("VOXEL_TEX_DUMP") else {
        eprintln!("VOXEL_TEX_DUMP no definido: no se vuelca nada");
        return;
    };
    let directory = std::path::PathBuf::from(directory);
    let map = mapa();
    let images = render_all(&map);
    std::fs::create_dir_all(&directory).expect("crear la carpeta de volcado");

    let mut manifest = String::from("layer\ttile\tmaterial\thash\n");
    for (layer, image) in images.layers() {
        let tile = TileId::ALL[layer as usize];
        let def = map.def_of_tile(tile).expect("material dueño");
        let file = directory.join(format!("{layer:02}_{tile:?}.rgba").to_lowercase());
        std::fs::write(&file, image).expect("escribir la capa");
        manifest.push_str(&format!(
            "{layer}\t{tile:?}\t{}\t{:016x}\n",
            def.name,
            hash64(image)
        ));
    }
    std::fs::write(directory.join("manifest.txt"), manifest).expect("escribir el manifiesto");
    println!("[dump] 19 capas en {}", directory.display());
}
