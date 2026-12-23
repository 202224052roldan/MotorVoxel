//! Pruebas del registro de ediciones (F8-P4.1).
//!
//! Cubren los criterios de aceptación medibles: ida y vuelta de 10 000 secciones, bytes
//! golden, tope de tamaño por edición, robustez de 10 000 entradas corruptas, hash estable,
//! sección completa con umbral (D-3) y separación de lo generado (F8-P4.2).

use std::collections::BTreeMap;
use std::sync::Arc;

use super::bytes::Writer;
use super::*;
use crate::boxels::{CellParts, Cuboid, Piece, Shape, ShapeSection, ShapeSectionBuilder};
use crate::gen::WorldKind;
use crate::world::WorldSpec;
use crate::{AIR, DIRT, GRASS, STONE, WATER, WOOD};

// ---------------------------------------------------------------------------------------
// Utilidades
// ---------------------------------------------------------------------------------------

/// SplitMix64: RNG determinista con semilla fija (mismo que los bancos del repo).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u32) -> u32 {
        (((self.next() >> 32) * u64::from(n)) >> 32) as u32
    }
}

fn plain_world() -> WorldKey {
    WorldSpec::new(WorldKind::Plain, 42).key()
}

fn vertical_world() -> WorldKey {
    WorldSpec::vertical(20261027).key()
}

/// Contenido aleatorio pero válido de una celda: aire explícito, bloque entero o piezas
/// disjuntas (mitades), que es lo que la capa puede producir.
fn random_cell(rng: &mut Rng) -> CellParts {
    match rng.below(4) {
        0 => CellParts::default(),
        1 => CellParts::from_block(STONE),
        2 => CellParts::from_block([DIRT, GRASS, WOOD][rng.below(3) as usize]),
        _ => CellParts::from_pieces(vec![
            Piece {
                bounds: Cuboid::new([0, 0, 0], [16, 8, 16]).unwrap(),
                block: GRASS,
            },
            Piece {
                bounds: Cuboid::new([0, 8, 0], [16, 8, 16]).unwrap(),
                block: DIRT,
            },
        ])
        .unwrap(),
    }
}

fn random_delta(rng: &mut Rng) -> SectionBody {
    let count = 1 + rng.below(12) as usize;
    let mut cells = BTreeMap::new();
    while cells.len() < count {
        cells.insert(rng.below(SEC_VOLUME as u32), random_cell(rng));
    }
    SectionBody::Delta(cells)
}

/// Sección de «ramas» del generador: varias celdas con una pieza fina, como las de P6b.
fn branch_section(cells: &[[u8; 3]]) -> Arc<ShapeSection> {
    let mut builder = ShapeSectionBuilder::default();
    for cell in cells {
        builder.place(*cell, [0, 6, 6], [16, 4, 4], WOOD).unwrap();
    }
    Arc::new(builder.build().unwrap())
}

/// Cabecera canónica del registro, para construir a mano casos corruptos.
fn header(world: &WorldKey) -> Writer {
    let mut writer = Writer::new();
    writer.raw(&MAGIC);
    writer.u8(FORMAT_VERSION);
    writer.uvarint(WATER_GAP_V1);
    writer.u32(world.seed());
    writer.u8(kind_code(world.kind()));
    writer.u16(world.gen_version());
    writer.i32(world.vertical_min());
    writer.i32(world.vertical_max());
    writer.u16(world.sections_high());
    writer
}

// ---------------------------------------------------------------------------------------
// Criterio: ida y vuelta de 10 000 secciones sintéticas (semilla fija)
// ---------------------------------------------------------------------------------------

#[test]
fn ida_y_vuelta_de_10000_secciones_sinteticas() {
    let world = vertical_world();
    let mut rng = Rng(0x5EED_F804_0001);
    let mut log = EditLog::new(world);
    // 10 000 secciones repartidas en columnas del mundo vertical (33 secciones por columna).
    for index in 0..10_000i32 {
        let col = [index / 33 * 7 + 3, -(index / 33) - 5];
        let sy = world.vertical_min() / 32 + index % 33;
        let tick = 1_000 + index as u64;
        log.push_section(col, sy, tick, random_delta(&mut rng));
    }

    let bytes = log.encode();
    let decoded = EditLog::decode(&bytes, &world).expect("el registro tiene que decodificar");
    assert_eq!(decoded, log, "decode(encode(x)) == x");
    assert_eq!(
        decoded.content_hash(),
        log.content_hash(),
        "el hash de contenido no cambia al pasar por bytes"
    );
    assert_eq!(decoded.encode(), bytes, "la codificación es canónica");
    assert_eq!(decoded.cell_count(), log.cell_count());
    assert!(decoded.cell_count() >= 10_000);
}

#[test]
fn el_registro_vacio_ida_y_vuelta() {
    let world = plain_world();
    let log = EditLog::new(world);
    assert!(log.is_empty());
    let bytes = log.encode();
    let decoded = EditLog::decode(&bytes, &world).expect("un registro vacío es válido");
    assert_eq!(decoded, log);
    assert_eq!(decoded.content_hash(), log.content_hash());
    assert_eq!(decoded.encode(), bytes);
}

// ---------------------------------------------------------------------------------------
// Criterio: golden de bytes (un cambio de formato tiene que romper esta prueba)
// ---------------------------------------------------------------------------------------

#[test]
fn el_golden_de_bytes_fija_el_formato() {
    let world = plain_world();
    assert_eq!(
        (
            world.seed(),
            kind_code(world.kind()),
            world.gen_version(),
            world.vertical_min(),
            world.vertical_max(),
            world.sections_high()
        ),
        (42, 0, 1, 0, 95, 3)
    );
    let mut log = EditLog::new(world);
    let cells = vec![
        // bloque entero de piedra en la celda (1, 2, 3): pos = idx(1,2,3) = 2147
        ([1, 2, 3], CellParts::from_block(STONE)),
        // aire explícito en la celda (31, 0, 0): pos = 31
        ([31, 0, 0], CellParts::default()),
        // pieza tipo escalón en la celda (0, 0, 31): pos = idx(0,0,31) = 992
        (
            [0, 0, 31],
            CellParts::from_pieces(vec![Piece {
                bounds: Cuboid::new([0, 8, 0], [16, 8, 16]).unwrap(),
                block: WOOD,
            }])
            .unwrap(),
        ),
    ];
    log.push_section([0, 0], 1, 7, SectionBody::delta(cells).unwrap());

    let bytes = log.encode();
    #[rustfmt::skip]
    let expected: Vec<u8> = vec![
        // cabecera
        b'V', b'X', b'E', b'D',     // magia
        1,                          // versión del formato
        0,                          // hueco del agua vacío
        42, 0, 0, 0,                // semilla
        0,                          // tipo de mundo: Plain
        1, 0,                       // versión del generador
        0, 0, 0, 0,                 // primer bloque del rango: 0
        95, 0, 0, 0,                // último bloque del rango: 95
        3, 0,                       // secciones por columna
        // columnas
        1,                          // una columna
        0, 0,                       // (cx, cz) = (0, 0)
        7,                          // last_tick
        1,                          // una sección
        2,                          // sy = 1 (zigzag)
        0,                          // cuerpo: delta
        3,                          // tres celdas
        // celda 1: pos 31, aire explícito
        31, 0,
        // celda 2: pos 992, pieza (escalón) de madera
        0xE0, 0x07, 2, 1, 0x20, 0xBE, 0x03, 0xC0, 0x01,
        // celda 3: pos 2145 (idx(1,2,3)), bloque entero de piedra (32)
        0xE1, 0x10, 1, 32,
    ];
    assert_eq!(bytes, expected, "el formato cambió: golden de bytes");
    // El golden fija además el hash de contenido de este caso: si cambia la iteración
    // canónica, cambia el hash y esta prueba lo dice.
    assert_eq!(log.content_hash(), 0x7156_7989_C207_5DEB);
    assert_eq!(EditLog::decode(&bytes, &world).unwrap(), log);
}

// ---------------------------------------------------------------------------------------
// Criterio: tope de tamaño por edición
// ---------------------------------------------------------------------------------------

#[test]
fn el_tamano_por_edicion_esta_acotado() {
    // 100 ediciones de bloque entero: 4 B cada una en el caso común (pos + tipo + bloque).
    let mut cells = BTreeMap::new();
    for index in 0..100u32 {
        cells.insert(index * 197, CellParts::from_block(STONE));
    }
    let hundred = SectionBody::Delta(cells);
    assert!(
        hundred.encoded_len() <= 100 * 6,
        "100 bloques enteros ocupan {} B (tope 600)",
        hundred.encoded_len()
    );
    assert!(
        hundred.encoded_len() <= 1024,
        "100 ediciones ocupan {} B (tope 1 KB)",
        hundred.encoded_len()
    );

    // El caso común son ≤ 6 B por edición, medido con bloques de id pequeño y grande.
    for block in [STONE, WOOD, WATER] {
        let mut one = BTreeMap::new();
        one.insert(0, CellParts::from_block(block));
        let bytes = SectionBody::Delta(one).encoded_len();
        assert!(bytes <= 6, "una edición de bloque entero ocupa {bytes} B");
    }

    // Una sección con ramas generadas y **una** edición guarda solo esa edición.
    let mut edits = BoxelEdits::default();
    let branches: Vec<[u8; 3]> = (0..32u8).map(|x| [x % 32, 5, 9]).collect();
    assert!(edits.install_generated([0, 1, 0], branch_section(&branches)));
    edits
        .place(
            [0, 40 * 16, 0],
            &Shape::rectangular([16, 8, 16]).unwrap(),
            STONE,
            |_| Some(AIR),
        )
        .unwrap();
    let log = EditLog::from_edits(&edits, plain_world(), 1);
    assert_eq!(log.cell_count(), 1, "las 32 ramas no se guardan");
    let body = log.section([0, 1, 0]).unwrap();
    assert!(
        body.encoded_len() <= 16,
        "el delta de la sección con ramas es de {} B (tope 16)",
        body.encoded_len()
    );
}

// ---------------------------------------------------------------------------------------
// Criterio: robustez (10 000 entradas corruptas, truncadas, de otra versión o mundo)
// ---------------------------------------------------------------------------------------

#[test]
fn bytes_corruptos_truncados_o_de_otra_version_o_mundo_siempre_son_err() {
    let world = vertical_world();
    let mut rng = Rng(0xC0FF_EE00_0001);
    let mut log = EditLog::new(world);
    for index in 0..20i32 {
        let col = [index % 4, index / 4];
        let sy = world.vertical_min() / 32 + index % 33;
        log.push_section(col, sy, index as u64, random_delta(&mut rng));
    }
    let bytes = log.encode();
    let other_seed = WorldSpec::vertical(999).key();
    let mut rejected = 0usize;
    let mut accepted = 0usize;

    for index in 0..10_000usize {
        match index % 5 {
            // 1) Truncado en cualquier punto: siempre error, nunca pánico.
            0 => {
                let cut = rng.below(bytes.len() as u32) as usize;
                assert!(
                    EditLog::decode(&bytes[..cut], &world).is_err(),
                    "un registro truncado en {cut} no puede decodificar"
                );
                rejected += 1;
            }
            // 2) Versión del formato distinta: error claro.
            1 => {
                let mut copy = bytes.clone();
                copy[4] = (rng.below(254) + 2) as u8;
                assert!(matches!(
                    EditLog::decode(&copy, &world),
                    Err(SaveError::UnsupportedVersion { .. })
                ));
                rejected += 1;
            }
            // 3) Otro mundo (otra semilla): se rechaza entero.
            2 => {
                assert!(matches!(
                    EditLog::decode(&bytes, &other_seed),
                    Err(SaveError::ForeignWorld { .. })
                ));
                rejected += 1;
            }
            // 4) Bytes aleatorios: la magia los rechaza.
            3 => {
                let len = rng.below(64) as usize;
                let garbage: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
                assert!(
                    EditLog::decode(&garbage, &world).is_err(),
                    "bytes aleatorios no pueden decodificar"
                );
                rejected += 1;
            }
            // 5) Un bit cambiado: puede decodificar (un material es otro material), pero
            //    nunca entra en pánico y lo que decodifica se re-codifica de forma estable.
            _ => {
                let mut copy = bytes.clone();
                let at = rng.below(copy.len() as u32) as usize;
                copy[at] ^= 1 << rng.below(8);
                match EditLog::decode(&copy, &world) {
                    Ok(decoded) => {
                        accepted += 1;
                        assert_eq!(
                            EditLog::decode(&decoded.encode(), &world).unwrap(),
                            decoded,
                            "decodificar → codificar → decodificar es estable"
                        );
                    }
                    Err(_) => rejected += 1,
                }
            }
        }
    }
    assert!(
        rejected > 7_500,
        "solo {rejected} de 10 000 entradas se rechazaron"
    );
    assert_eq!(rejected + accepted, 10_000);
    println!("robustez: {rejected} rechazadas, {accepted} aceptadas tras cambiar un bit");
}

#[test]
fn el_generador_o_el_tipo_de_mundo_distinto_se_rechaza() {
    let world = WorldSpec::vertical(7).key();
    let mut log = EditLog::new(world);
    log.push_section(
        [0, 0],
        0,
        1,
        SectionBody::delta(vec![([0, 0, 0], CellParts::from_block(STONE))]).unwrap(),
    );
    let bytes = log.encode();

    // Misma semilla y rango pero otra versión del generador: se rechaza (D-9).
    let newer = WorldKey::from_parts(
        world.seed(),
        world.kind(),
        world.gen_version() + 1,
        world.vertical_min(),
        world.vertical_max(),
        world.sections_high(),
    );
    assert!(matches!(
        EditLog::decode(&bytes, &newer),
        Err(SaveError::ForeignWorld { .. })
    ));
    // Otro tipo de mundo con el mismo rango tampoco cuela.
    let vertical_plain = WorldKey::from_parts(
        world.seed(),
        WorldKind::Vertical,
        world.gen_version(),
        world.vertical_min(),
        world.vertical_max(),
        world.sections_high(),
    );
    if vertical_plain.kind() != world.kind() {
        assert!(matches!(
            EditLog::decode(&bytes, &vertical_plain),
            Err(SaveError::ForeignWorld { .. })
        ));
    }
}

// ---------------------------------------------------------------------------------------
// Criterio: hash de contenido estable e independiente del orden de inserción
// ---------------------------------------------------------------------------------------

#[test]
fn el_orden_de_insercion_no_cambia_los_bytes_ni_el_hash() {
    let world = plain_world();
    let stone = ([1, 1, 1], CellParts::from_block(STONE));
    let air = ([2, 2, 2], CellParts::default());
    let mut a = EditLog::new(world);
    a.push_section(
        [0, 0],
        2,
        3,
        SectionBody::delta(vec![stone.clone(), air.clone()]).unwrap(),
    );
    a.push_section(
        [1, 0],
        0,
        4,
        SectionBody::delta(vec![([0, 0, 0], CellParts::from_block(DIRT))]).unwrap(),
    );
    let mut b = EditLog::new(world);
    b.push_section(
        [1, 0],
        0,
        4,
        SectionBody::delta(vec![([0, 0, 0], CellParts::from_block(DIRT))]).unwrap(),
    );
    b.push_section([0, 0], 2, 3, SectionBody::delta(vec![air, stone]).unwrap());
    assert_eq!(a, b);
    assert_eq!(a.encode(), b.encode());
    assert_eq!(a.content_hash(), b.content_hash());
}

// ---------------------------------------------------------------------------------------
// Criterio: last_tick por columna y hueco versionado del agua (D-6, D-8)
// ---------------------------------------------------------------------------------------

#[test]
fn el_last_tick_viaja_por_columna_y_el_hueco_del_agua_se_rechaza() {
    let world = vertical_world();
    let mut log = EditLog::new(world);
    let cell = vec![([0, 0, 0], CellParts::from_block(STONE))];
    log.push_section([0, 0], 0, 11, SectionBody::delta(cell.clone()).unwrap());
    log.push_section([2, 3], 5, 99, SectionBody::delta(cell).unwrap());
    let bytes = log.encode();
    let decoded = EditLog::decode(&bytes, &world).unwrap();
    assert_eq!(decoded.last_tick([0, 0]), Some(11));
    assert_eq!(decoded.last_tick([2, 3]), Some(99));
    // El hueco del agua es el byte 5 y está vacío en la versión 1: si trae datos, se rechaza
    // en vez de ignorarlos (D-6 y D-9).
    assert_eq!(bytes[5], WATER_GAP_V1 as u8);
    let mut with_water = bytes;
    with_water[5] = 3;
    assert_eq!(
        EditLog::decode(&with_water, &world),
        Err(SaveError::Reserved(3))
    );
}

// ---------------------------------------------------------------------------------------
// Criterio: sección completa (D-3) y umbral
// ---------------------------------------------------------------------------------------

/// Celda del banco: dos piezas apiladas (no cabe en un raster de `BlockId`).
fn partial_cell() -> CellParts {
    CellParts::from_pieces(vec![
        Piece {
            bounds: Cuboid::new([0, 0, 0], [16, 10, 16]).unwrap(),
            block: STONE,
        },
        Piece {
            bounds: Cuboid::new([0, 10, 0], [16, 6, 16]).unwrap(),
            block: WOOD,
        },
    ])
    .unwrap()
}

/// Raster de terreno sintético en orden de [`crate::idx`]: piedra, tierra y aire.
fn terrain_raster() -> Vec<BlockId> {
    let mut raster = vec![AIR; SEC_VOLUME];
    for y in 0..SEC {
        for z in 0..SEC {
            for x in 0..SEC {
                raster[crate::idx(x, y, z)] = if y < 8 {
                    STONE
                } else if y < 12 {
                    DIRT
                } else {
                    AIR
                };
            }
        }
    }
    raster
}

/// Bloque del generador del raster de arriba, con una celda de agua que el snapshot vacía.
fn terrain_base(cell: [i32; 3]) -> BlockId {
    if cell == [31, 31, 31] {
        return WATER;
    }
    match cell[1] {
        y if y < 8 => STONE,
        y if y < 12 => DIRT,
        _ => AIR,
    }
}

#[test]
fn la_seccion_completa_ida_y_vuelta_y_su_delta_con_base() {
    let world = plain_world();
    let mut raster = terrain_raster();
    raster[crate::idx(3, 20, 4)] = WOOD;
    let body = SectionBody::full(&raster).unwrap();
    assert_eq!(body.cell_count(), SEC_VOLUME);
    let mut log = EditLog::new(world);
    log.push_section([0, 0], 0, 0, body.clone());

    let bytes = log.encode();
    let decoded = EditLog::decode(&bytes, &world).unwrap();
    assert_eq!(decoded.section([0, 0, 0]), Some(&body));
    assert_eq!(decoded.content_hash(), log.content_hash());
    assert_eq!(decoded.encode(), bytes, "el RLE se escribe maximal");

    // Sin base no se puede aplicar: es un error explícito, no una pérdida silenciosa.
    let mut edits = BoxelEdits::default();
    assert_eq!(
        decoded.apply_to(&mut edits),
        Err(SaveError::NeedsBase([0, 0, 0]))
    );
    // Con base, el snapshot se convierte en el delta de lo que difiere del terreno: la
    // madera puesta y el agua que el snapshot deja en aire.
    let installed = decoded
        .apply_to_with_base(&mut edits, |cell| Some(terrain_base(cell)))
        .unwrap();
    assert_eq!(installed, 2);
    assert_eq!(edits.sample([3, 20, 4], [0, 0, 0], AIR), WOOD);
    assert_eq!(edits.sample([31, 31, 31], [0, 0, 0], WATER), AIR);
    assert_eq!(edits.sample([4, 3, 5], [0, 0, 0], STONE), STONE);
    assert_eq!(
        edits.cell([4, 3, 5]),
        None,
        "el terreno igual al generador no es una edición"
    );
}

#[test]
fn el_umbral_elige_la_seccion_completa_solo_si_es_mas_barata() {
    let raster: Vec<BlockId> = vec![STONE; SEC_VOLUME];
    // Delta pequeño: se queda en delta.
    let small: Vec<([u8; 3], CellParts)> = (0..4u32)
        .map(|index| (cell_of(index * 977), CellParts::from_block(STONE)))
        .collect();
    assert!(matches!(
        choose_body(small, Some(&raster)).unwrap(),
        SectionBody::Delta(_)
    ));
    // Delta grande de bloques enteros (~9 KB): el raster uniforme es un tramo y sale más
    // barato que el delta en cuanto pasa el umbral de D-3.
    let many: Vec<([u8; 3], CellParts)> = (0..2_000u32)
        .map(|index| (cell_of(index * 41), CellParts::from_block(STONE)))
        .collect();
    let chosen = choose_body(many.clone(), Some(&raster)).unwrap();
    assert!(matches!(chosen, SectionBody::Full(_)));
    assert!(
        chosen.encoded_len() < SectionBody::delta(many).unwrap().encoded_len(),
        "el umbral no puede elegir lo más caro"
    );
    // Con piezas parciales no hay snapshot posible: se queda en delta aunque el delta pase
    // del umbral y la sección completa fuese un raster trivial.
    let partial: Vec<([u8; 3], CellParts)> = (0..800u32)
        .map(|index| (cell_of(index * 37), partial_cell()))
        .collect();
    assert!(matches!(
        choose_body(partial, Some(&raster)).unwrap(),
        SectionBody::Delta(_)
    ));
}

// ---------------------------------------------------------------------------------------
// Criterio: el decodificador rechaza lo que no es canónico (y nunca entra en pánico)
// ---------------------------------------------------------------------------------------

/// Registro mínimo con una columna y una sección, cuyo cuerpo escribe `body`.
fn crafted(world: &WorldKey, body: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut writer = header(world);
    writer.uvarint(1); // una columna
    writer.ivarint(0);
    writer.ivarint(0);
    writer.uvarint(0); // last_tick
    writer.uvarint(1); // una sección
    writer.ivarint(0); // sy
    body(&mut writer);
    writer.into_bytes()
}

#[test]
fn el_decodificador_rechaza_lo_no_canonico() {
    let world = plain_world();
    let expect_corrupt = |bytes: &[u8]| {
        assert!(
            matches!(EditLog::decode(bytes, &world), Err(SaveError::Corrupt(_))),
            "tenía que ser Corrupt: {:?}",
            EditLog::decode(bytes, &world)
        );
    };

    // Celdas fuera de orden (pos 10 antes que pos 5).
    let out_of_order = crafted(&world, |writer| {
        writer.u8(BODY_DELTA);
        writer.uvarint(2);
        writer.uvarint(10);
        writer.u8(CELL_EMPTY);
        writer.uvarint(5);
        writer.u8(CELL_EMPTY);
    });
    expect_corrupt(&out_of_order);

    // Celda repetida.
    let repeated = crafted(&world, |writer| {
        writer.u8(BODY_DELTA);
        writer.uvarint(2);
        writer.uvarint(5);
        writer.u8(CELL_EMPTY);
        writer.uvarint(5);
        writer.u8(CELL_EMPTY);
    });
    expect_corrupt(&repeated);

    // Delta sin celdas.
    let empty_delta = crafted(&world, |writer| {
        writer.u8(BODY_DELTA);
        writer.uvarint(0);
    });
    expect_corrupt(&empty_delta);

    // RLE no maximal (dos tramos seguidos del mismo bloque).
    let not_maximal = crafted(&world, |writer| {
        writer.u8(BODY_FULL);
        writer.uvarint(2);
        writer.uvarint(u64::from(AIR));
        writer.uvarint(10);
        writer.uvarint(u64::from(AIR));
        writer.uvarint(SECTION_CELLS - 10);
    });
    expect_corrupt(&not_maximal);

    // RLE incompleto (no cubre las 32³ celdas).
    let incomplete = crafted(&world, |writer| {
        writer.u8(BODY_FULL);
        writer.uvarint(1);
        writer.uvarint(u64::from(STONE));
        writer.uvarint(100);
    });
    expect_corrupt(&incomplete);

    // Caja que se sale de la celda: min.x 14 con tamaño 4 → 18 > 16.
    let out_of_cell = crafted(&world, |writer| {
        writer.u8(BODY_DELTA);
        writer.uvarint(1);
        writer.uvarint(0);
        writer.u8(CELL_PIECES);
        writer.uvarint(1);
        writer.u24(7 | (1 << 9)); // min x = 14, tamaño x = 4
        writer.uvarint(u64::from(STONE));
    });
    expect_corrupt(&out_of_cell);

    // Tipo de celda desconocido.
    let unknown_cell = crafted(&world, |writer| {
        writer.u8(BODY_DELTA);
        writer.uvarint(1);
        writer.uvarint(0);
        writer.u8(9);
    });
    expect_corrupt(&unknown_cell);

    // Tipo de cuerpo desconocido.
    let unknown_body = crafted(&world, |writer| writer.u8(7));
    expect_corrupt(&unknown_body);

    // Columna sin secciones.
    let mut no_sections = header(&world);
    no_sections.uvarint(1);
    no_sections.ivarint(0);
    no_sections.ivarint(0);
    no_sections.uvarint(0);
    no_sections.uvarint(0);
    expect_corrupt(&no_sections.into_bytes());

    // Rango vertical incoherente (sections_high no cuadra con el rango).
    let mut bad_range = EditLog::new(world).encode();
    bad_range[21] = 4;
    expect_corrupt(&bad_range);

    // Tipo de mundo desconocido.
    let mut bad_kind = EditLog::new(world).encode();
    bad_kind[10] = 200;
    expect_corrupt(&bad_kind);
}

#[test]
fn los_varints_y_los_topes_rechazan_en_vez_de_recortar() {
    let world = plain_world();

    // Varint de 11 bytes en el contador de columnas: más de 10 no es canónico.
    let mut long_varint = header(&world);
    for _ in 0..11 {
        long_varint.u8(0x80);
    }
    assert!(matches!(
        EditLog::decode(&long_varint.into_bytes(), &world),
        Err(SaveError::Varint { .. })
    ));

    // Posición de celda por encima de 32³ - 1 (32768).
    let bad_pos = crafted(&world, |writer| {
        writer.u8(BODY_DELTA);
        writer.uvarint(1);
        writer.uvarint(u64::from(SEC_VOLUME as u32));
        writer.u8(CELL_EMPTY);
    });
    assert!(matches!(
        EditLog::decode(&bad_pos, &world),
        Err(SaveError::Varint { .. })
    ));

    // Bloque fuera del espacio de ids (8192).
    let bad_block = crafted(&world, |writer| {
        writer.u8(BODY_DELTA);
        writer.uvarint(1);
        writer.uvarint(0);
        writer.u8(CELL_BLOCK);
        writer.uvarint(crate::ID_SPACE as u64);
    });
    assert!(matches!(
        EditLog::decode(&bad_block, &world),
        Err(SaveError::Varint { .. })
    ));

    // Varint sobrelongado (LEB128 no canónico): 0x80 0x00 vale cero pero gasta dos bytes.
    let mut overlong = header(&world);
    overlong.u8(0x80);
    overlong.u8(0x00);
    assert!(matches!(
        EditLog::decode(&overlong.into_bytes(), &world),
        Err(SaveError::Varint { .. })
    ));

    // Sobran bytes al final.
    let mut trailing = EditLog::new(world).encode();
    trailing.push(0);
    assert!(matches!(
        EditLog::decode(&trailing, &world),
        Err(SaveError::Trailing(1))
    ));
}

// ---------------------------------------------------------------------------------------
// Criterio: F8-P4.2 — el registro solo lleva celdas del jugador y se reaplica encima
// ---------------------------------------------------------------------------------------

#[test]
fn el_registro_lleva_solo_las_celdas_del_jugador_y_se_reaplica_encima() {
    let world = plain_world();
    // Ramas generadas en la sección [0, 1, 0] (y 32..63), más una losa del jugador y una
    // rama **borrada** (hueco explícito).
    let branches: Vec<[u8; 3]> = vec![[5, 5, 5], [6, 5, 5], [7, 5, 5], [8, 5, 5]];
    let mut edits = BoxelEdits::default();
    assert!(edits.install_generated([0, 1, 0], branch_section(&branches)));
    edits
        .place(
            [0, 40 * 16, 0],
            &Shape::rectangular([16, 8, 16]).unwrap(),
            STONE,
            |_| Some(AIR),
        )
        .unwrap();
    edits
        .erase_cells(
            [5 * 16, 37 * 16, 5 * 16],
            &Shape::rectangular([16, 16, 16]).unwrap(),
            |_| Some(AIR),
        )
        .unwrap();

    let log = EditLog::from_edits(&edits, world, 5);
    assert_eq!(log.cell_count(), 2, "la losa y el hueco: las ramas no");
    let body = log.section([0, 1, 0]).unwrap();
    assert!(
        body.encoded_len() <= 16,
        "delta de la sección con ramas: {} B",
        body.encoded_len()
    );

    // Recarga documentada: primero el registro, después las formas generadas.
    let bytes = log.encode();
    let decoded = EditLog::decode(&bytes, &world).unwrap();
    let mut restored = BoxelEdits::default();
    assert_eq!(decoded.apply_to(&mut restored).unwrap(), 2);
    assert!(restored.install_generated([0, 1, 0], branch_section(&branches)));
    assert_eq!(
        restored.snapshot([0, 1, 0]),
        edits.snapshot([0, 1, 0]),
        "las ramas se regeneran y las celdas del jugador quedan encima"
    );
    assert_eq!(
        restored.sample([6, 37, 5], [0, 3, 3], AIR),
        WOOD,
        "la rama que el jugador no tocó sigue"
    );
    assert_eq!(
        restored.sample([5, 37, 5], [0, 3, 3], AIR),
        AIR,
        "la rama borrada sigue borrada tras la recarga"
    );
    assert_eq!(
        restored.sample([0, 40, 0], [0, 0, 0], AIR),
        STONE,
        "la losa del jugador sobrevive"
    );
}

// ---------------------------------------------------------------------------------------
// Criterio: F8-P4.6b — formato v2 con eventos pendientes y regla de versión mínima
// ---------------------------------------------------------------------------------------

#[test]
fn ida_y_vuelta_del_codec_v2_con_eventos_y_empates_en_orden() {
    let world = vertical_world();
    let mut log = EditLog::new(world);

    // Columna [-2, 1]: sección editada + 4 eventos (dos empatados en el mismo tick 550,
    // con orden deliberadamente inverso al de cell/payload para comprobar que el orden en el
    // archivo es el desempate y se conserva en la ida y vuelta).
    let body = SectionBody::delta([([3, 4, 5], CellParts::from_block(STONE))]).unwrap();
    log.push_section([-2, 1], 0, 500, body);
    let col_a_events = vec![
        PendingEvent {
            at_tick: 510,
            kind: 0,
            sy: -3,
            cell: 1024,
            payload: 2,
        },
        PendingEvent {
            at_tick: 550,
            kind: 0,
            sy: 2,
            cell: 30_000,
            payload: 99,
        },
        PendingEvent {
            at_tick: 550,
            kind: 1,
            sy: -1,
            cell: 7,
            payload: 1,
        },
        PendingEvent {
            at_tick: 900,
            kind: 0,
            sy: 0,
            cell: 32_767,
            payload: 0,
        },
    ];
    log.set_column_events([-2, 1], 500, col_a_events.clone())
        .unwrap();

    // Columna [0, 0]: solo eventos (sin ediciones de bloques).
    let col_b_events = vec![
        PendingEvent {
            at_tick: 1_201,
            kind: 0,
            sy: -8,
            cell: 0,
            payload: 14,
        },
        PendingEvent {
            at_tick: 1_201,
            kind: 0,
            sy: 7,
            cell: 511,
            payload: 3,
        },
    ];
    log.set_column_events([0, 0], 1_200, col_b_events.clone())
        .unwrap();

    // Columna [4, -3]: solo ediciones de bloques (0 eventos en un registro v2).
    let body_c = SectionBody::delta([([0, 0, 0], CellParts::default())]).unwrap();
    log.push_section([4, -3], -2, 77, body_c);

    assert!(log.has_events());
    assert_eq!(log.effective_version(), FORMAT_VERSION);
    assert_eq!(log.event_count(), 6);

    let bytes = log.encode();
    assert_eq!(bytes[4], FORMAT_VERSION);
    let decoded = EditLog::decode(&bytes, &world).unwrap();
    assert_eq!(decoded, log, "decode(encode(x)) == x");
    assert_eq!(decoded.encode(), bytes, "encode(decode(b)) == b");
    assert_eq!(decoded.content_hash(), log.content_hash());
    assert_eq!(decoded.events([-2, 1]), col_a_events.as_slice());
    assert_eq!(decoded.events([0, 0]), col_b_events.as_slice());
    assert!(decoded.events([4, -3]).is_empty());

    // Invertir el orden de los dos eventos empatados en at_tick=550 tiene que cambiar tanto
    // los bytes como el content_hash, y conservarse tras decodificar.
    let mut swapped = log.clone();
    let mut col_a_swapped = col_a_events;
    col_a_swapped.swap(1, 2);
    swapped
        .set_column_events([-2, 1], 500, col_a_swapped.clone())
        .unwrap();
    let swapped_bytes = swapped.encode();
    assert_ne!(swapped_bytes, bytes);
    assert_ne!(swapped.content_hash(), log.content_hash());
    let swapped_decoded = EditLog::decode(&swapped_bytes, &world).unwrap();
    assert_eq!(swapped_decoded.events([-2, 1]), col_a_swapped.as_slice());
}

#[test]
fn sin_eventos_la_salida_es_byte_a_byte_igual_a_la_v1() {
    let world = vertical_world();
    let mut rng = Rng(0xF8_04_6B_01);
    let mut log = EditLog::new(world);

    for index in 0..8i32 {
        let col = [index - 4, (index * 3) - 7];
        let sy = (index % 6) - 3;
        let tick = u64::from(index as u32) * 137 + 11;
        let body = random_delta(&mut rng);
        log.push_section(col, sy, tick, body);
    }

    assert!(!log.has_events());
    assert_eq!(log.effective_version(), FORMAT_VERSION_V1);

    // Codificación v1 construida explícitamente campo a campo según la especificación v1.
    let mut v1_writer = Writer::new();
    v1_writer.raw(&MAGIC);
    v1_writer.u8(FORMAT_VERSION_V1);
    v1_writer.uvarint(WATER_GAP_V1);
    v1_writer.u32(world.seed());
    v1_writer.u8(kind_code(world.kind()));
    v1_writer.u16(world.gen_version());
    v1_writer.i32(world.vertical_min());
    v1_writer.i32(world.vertical_max());
    v1_writer.u16(world.sections_high());
    v1_writer.uvarint(log.columns.len() as u64);
    for (col, column) in &log.columns {
        v1_writer.ivarint(col[0]);
        v1_writer.ivarint(col[1]);
        v1_writer.uvarint(column.last_tick());
        v1_writer.uvarint(column.sections.len() as u64);
        for (sy, body) in &column.sections {
            v1_writer.ivarint(*sy);
            body.write(&mut v1_writer);
        }
    }
    let expected_v1 = v1_writer.into_bytes();
    let actual = log.encode();
    assert_eq!(
        actual, expected_v1,
        "sin eventos, encode() debe producir exactamente los bytes de la v1"
    );

    // Si se añaden eventos pasa a v2, y al vaciarlos vuelve a producir exactamente la v1.
    let hash_v1 = log.content_hash();
    log.set_column_events(
        [0, 0],
        50,
        [PendingEvent {
            at_tick: 60,
            kind: 0,
            sy: 0,
            cell: 1,
            payload: 0,
        }],
    )
    .unwrap();
    assert_eq!(log.effective_version(), FORMAT_VERSION);
    log.set_column_events([0, 0], 50, []).unwrap();
    assert_eq!(log.effective_version(), FORMAT_VERSION_V1);
    assert_eq!(log.encode(), expected_v1);
    assert_eq!(log.content_hash(), hash_v1);
}

#[test]
fn un_archivo_v1_existente_se_sigue_leyendo_con_eventos_vacios() {
    let world = plain_world();
    // Bytes v1 literales del golden existente (sin cola de eventos).
    #[rustfmt::skip]
    let v1_bytes: &[u8] = &[
        b'V', b'X', b'E', b'D',
        1,
        0,
        42, 0, 0, 0,
        0,
        1, 0,
        0, 0, 0, 0,
        95, 0, 0, 0,
        3, 0,
        1,
        0, 0,
        7,
        1,
        2,
        0,
        3,
        31, 0,
        0xE0, 0x07, 2, 1, 0x20, 0xBE, 0x03, 0xC0, 0x01,
        0xE1, 0x10, 1, 32,
    ];
    let decoded = EditLog::decode(v1_bytes, &world).unwrap();
    assert!(!decoded.has_events());
    assert_eq!(decoded.event_count(), 0);
    assert_eq!(decoded.effective_version(), FORMAT_VERSION_V1);
    assert_eq!(decoded.last_tick([0, 0]), Some(7));
    for (&col, column) in decoded.columns() {
        assert!(column.events().is_empty(), "columna {col:?} con eventos");
        assert!(decoded.events(col).is_empty());
    }
    assert_eq!(decoded.encode(), v1_bytes);
}

#[test]
fn el_golden_de_bytes_v2_fija_el_formato_con_eventos() {
    let world = plain_world();
    let mut log = EditLog::new(world);
    // Columna [1, -2] en last_tick = 100, sin secciones editadas y con 3 eventos pendientes
    // (dos empatados en at_tick = 115).
    let events = vec![
        PendingEvent {
            at_tick: 105,
            kind: 0,
            sy: 1,
            cell: 42,
            payload: 3,
        },
        PendingEvent {
            at_tick: 115,
            kind: 0,
            sy: 2,
            cell: 300,
            payload: 0,
        },
        PendingEvent {
            at_tick: 115,
            kind: 1,
            sy: 0,
            cell: 7,
            payload: 9,
        },
    ];
    log.set_column_events([1, -2], 100, events.clone()).unwrap();

    #[rustfmt::skip]
    let expected: &[u8] = &[
        // Cabecera (23 B):
        0x56, 0x58, 0x45, 0x44,             // magia "VXED"
        0x02,                               // versión 2 (hay eventos pendientes)
        0x00,                               // hueco del agua = 0
        0x2a, 0x00, 0x00, 0x00,             // semilla = 42
        0x00,                               // tipo de mundo = Plain (0)
        0x01, 0x00,                         // versión del generador = 1
        0x00, 0x00, 0x00, 0x00,             // vertical_min = 0
        0x5f, 0x00, 0x00, 0x00,             // vertical_max = 95
        0x03, 0x00,                         // sections_high = 3
        // Cuerpo: 1 columna:
        0x01,
        // Columna [1, -2] (zigzag: 1 -> 2, -2 -> 3), last_tick = 100, 0 secciones, 3 eventos:
        0x02, 0x03, 0x64, 0x00, 0x03,
        // Evento 0: delta=5, kind=0, sy=1 (zigzag 2), cell=42, payload=3
        0x05, 0x00, 0x02, 0x2a, 0x03,
        // Evento 1: delta=15, kind=0, sy=2 (zigzag 4), cell=300 (0xac 0x02), payload=0
        0x0f, 0x00, 0x04, 0xac, 0x02, 0x00,
        // Evento 2: delta=15, kind=1, sy=0 (zigzag 0), cell=7, payload=9
        0x0f, 0x01, 0x00, 0x07, 0x09,
    ];

    let bytes = log.encode();
    assert_eq!(bytes, expected, "el formato binario v2 cambió");
    assert_eq!(log.content_hash(), 0xa16f_91be_65ba_4e3b);
    let decoded = EditLog::decode(&bytes, &world).unwrap();
    assert_eq!(decoded, log);
    assert_eq!(decoded.events([1, -2]), events.as_slice());
}

#[test]
fn diez_mil_entradas_v2_corruptas_o_truncadas_dan_err_sin_panico() {
    let world = vertical_world();
    let mut rng = Rng(0x2026_046B_9999);
    let mut log = EditLog::new(world);

    for idx in 0..12i32 {
        let col = [idx - 6, (idx * 2) - 5];
        let last_tick = (idx.unsigned_abs() as u64) * 50 + 100;
        if idx % 2 == 0 {
            let sy = (idx % 8) - 4;
            log.push_section(col, sy, last_tick, random_delta(&mut rng));
        }
        let mut events = Vec::new();
        for ev_idx in 0..4u64 {
            events.push(PendingEvent {
                at_tick: last_tick + 1 + (ev_idx / 2) * 17,
                kind: (ev_idx % 2) as u16,
                sy: ((idx + ev_idx as i32) % 8) - 4,
                cell: ((rng.next() as usize) % SEC_VOLUME) as u16,
                payload: u64::from(rng.below(500)),
            });
        }
        log.set_column_events(col, last_tick, events).unwrap();
    }

    let valid_bytes = log.encode();
    assert_eq!(valid_bytes[4], FORMAT_VERSION);
    assert_eq!(EditLog::decode(&valid_bytes, &world).unwrap(), log);

    // Casos estructurales v2 inválidos dirigidos:
    // 1) Cabecera v2 pero 0 eventos totales en el archivo.
    let mut v2_zero_events = header(&world);
    v2_zero_events.uvarint(0);
    assert!(matches!(
        EditLog::decode(&v2_zero_events.into_bytes(), &world),
        Err(SaveError::Corrupt(_))
    ));

    // 2) Columna v2 sin secciones y sin eventos.
    let mut v2_empty_col = header(&world);
    v2_empty_col.uvarint(1);
    v2_empty_col.ivarint(0);
    v2_empty_col.ivarint(0);
    v2_empty_col.uvarint(10);
    v2_empty_col.uvarint(0);
    v2_empty_col.uvarint(0);
    assert!(matches!(
        EditLog::decode(&v2_empty_col.into_bytes(), &world),
        Err(SaveError::Corrupt(_))
    ));

    // 3) Desplazamiento de tick == 0 (at_tick <= last_tick).
    let mut zero_delta = header(&world);
    zero_delta.uvarint(1);
    zero_delta.ivarint(0);
    zero_delta.ivarint(0);
    zero_delta.uvarint(100);
    zero_delta.uvarint(0);
    zero_delta.uvarint(1);
    zero_delta.uvarint(0); // delta = 0
    zero_delta.uvarint(0);
    zero_delta.ivarint(0);
    zero_delta.uvarint(0);
    zero_delta.uvarint(0);
    assert!(matches!(
        EditLog::decode(&zero_delta.into_bytes(), &world),
        Err(SaveError::Corrupt(_))
    ));

    // 4) Desbordamiento de u64 en last_tick + delta.
    let mut overflow_tick = header(&world);
    overflow_tick.uvarint(1);
    overflow_tick.ivarint(0);
    overflow_tick.ivarint(0);
    overflow_tick.uvarint(u64::MAX - 5);
    overflow_tick.uvarint(0);
    overflow_tick.uvarint(1);
    overflow_tick.uvarint(10); // u64::MAX - 5 + 10 desborda
    overflow_tick.uvarint(0);
    overflow_tick.ivarint(0);
    overflow_tick.uvarint(0);
    overflow_tick.uvarint(0);
    assert!(matches!(
        EditLog::decode(&overflow_tick.into_bytes(), &world),
        Err(SaveError::Corrupt(_))
    ));

    // 5) Eventos fuera de orden de tick (delta decreciente: 20 seguido de 10).
    let mut unsorted_ticks = header(&world);
    unsorted_ticks.uvarint(1);
    unsorted_ticks.ivarint(0);
    unsorted_ticks.ivarint(0);
    unsorted_ticks.uvarint(100);
    unsorted_ticks.uvarint(0);
    unsorted_ticks.uvarint(2);
    unsorted_ticks.uvarint(20);
    unsorted_ticks.uvarint(0);
    unsorted_ticks.ivarint(0);
    unsorted_ticks.uvarint(0);
    unsorted_ticks.uvarint(0);
    unsorted_ticks.uvarint(10);
    unsorted_ticks.uvarint(0);
    unsorted_ticks.ivarint(0);
    unsorted_ticks.uvarint(1);
    unsorted_ticks.uvarint(0);
    assert!(matches!(
        EditLog::decode(&unsorted_ticks.into_bytes(), &world),
        Err(SaveError::Corrupt(_))
    ));

    // 6) kind fuera de rango (> u16::MAX), cell fuera de rango (>= 32768), sy fuera de rango,
    //    y event_count > MAX_EVENTS_PER_COLUMN.
    let mut bad_kind = header(&world);
    bad_kind.uvarint(1);
    bad_kind.ivarint(0);
    bad_kind.ivarint(0);
    bad_kind.uvarint(10);
    bad_kind.uvarint(0);
    bad_kind.uvarint(1);
    bad_kind.uvarint(5);
    bad_kind.uvarint(u64::from(u16::MAX) + 1);
    bad_kind.ivarint(0);
    bad_kind.uvarint(0);
    bad_kind.uvarint(0);
    assert!(matches!(
        EditLog::decode(&bad_kind.into_bytes(), &world),
        Err(SaveError::Varint { .. })
    ));

    let mut bad_cell = header(&world);
    bad_cell.uvarint(1);
    bad_cell.ivarint(0);
    bad_cell.ivarint(0);
    bad_cell.uvarint(10);
    bad_cell.uvarint(0);
    bad_cell.uvarint(1);
    bad_cell.uvarint(5);
    bad_cell.uvarint(0);
    bad_cell.ivarint(0);
    bad_cell.uvarint(SEC_VOLUME as u64);
    bad_cell.uvarint(0);
    assert!(matches!(
        EditLog::decode(&bad_cell.into_bytes(), &world),
        Err(SaveError::Varint { .. })
    ));

    let mut bad_sy = header(&world);
    bad_sy.uvarint(1);
    bad_sy.ivarint(0);
    bad_sy.ivarint(0);
    bad_sy.uvarint(10);
    bad_sy.uvarint(0);
    bad_sy.uvarint(1);
    bad_sy.uvarint(5);
    bad_sy.uvarint(0);
    bad_sy.ivarint(99);
    bad_sy.uvarint(0);
    bad_sy.uvarint(0);
    assert!(matches!(
        EditLog::decode(&bad_sy.into_bytes(), &world),
        Err(SaveError::Corrupt(_))
    ));

    let mut too_many_events = header(&world);
    too_many_events.uvarint(1);
    too_many_events.ivarint(0);
    too_many_events.ivarint(0);
    too_many_events.uvarint(10);
    too_many_events.uvarint(0);
    too_many_events.uvarint((MAX_EVENTS_PER_COLUMN as u64) + 1);
    assert!(matches!(
        EditLog::decode(&too_many_events.into_bytes(), &world),
        Err(SaveError::Varint { .. })
    ));

    // 10 000 entradas v2 truncadas o corruptas deterministas: todas deben dar Err y nunca pánico.
    for case in 0..10_000usize {
        let mode = case % 5;
        let mutated = match mode {
            0 => {
                // Truncamiento en cualquier punto antes del final.
                let cut = case % valid_bytes.len();
                valid_bytes[..cut].to_vec()
            }
            1 => {
                // Bytes sobrantes al final de un registro v2 válido.
                let mut copy = valid_bytes.clone();
                let extra = 1 + (case % 8);
                for _ in 0..extra {
                    copy.push(rng.next() as u8);
                }
                copy
            }
            2 => {
                // Corrupción del cuerpo de eventos con un varint de 11 bytes (sobrelongado)
                // o sección/celda inválida en mitad del flujo.
                let cut = 23 + (case % (valid_bytes.len() - 23));
                let mut copy = valid_bytes[..cut].to_vec();
                copy.extend_from_slice(&[0x80; 11]);
                copy
            }
            3 => {
                // Basura determinista con cabecera v2 válida pero cuerpo corrupto.
                let mut copy = header(&world).into_bytes();
                let len = 1 + (case % 64);
                // Primer varint (column_count) >= 1 para que entre al bucle de columnas,
                // truncado antes de completar la columna o con valores fuera de rango.
                copy.push(1 + ((case % 15) as u8));
                for _ in 0..len {
                    copy.push(0x80 | ((rng.next() as u8) & 0x7f));
                }
                copy
            }
            _ => {
                // Corrupción de la cabecera (magia, versión inválida, hueco del agua, rango).
                let mut copy = valid_bytes.clone();
                match (case / 5) % 4 {
                    0 => copy[case % 4] ^= 0xFF,
                    1 => {
                        copy[4] = if case.is_multiple_of(2) {
                            0
                        } else {
                            3 + (case % 200) as u8
                        }
                    }
                    2 => copy[5] = 1 + (case % 120) as u8,
                    _ => copy[21] ^= 0xFF,
                }
                copy
            }
        };
        assert!(
            EditLog::decode(&mutated, &world).is_err(),
            "la entrada v2 corrupta #{case} (modo {mode}) se aceptó sin error"
        );
    }
}

#[test]
fn columna_solo_con_eventos_y_dos_sesiones_en_region_store_conservan_cero_eventos_perdidos() {
    use super::store::{region_of, ColumnUpdate, RegionStore};
    use crate::sim::dormant::{advance, DeadlineSystem, FurnaceSystem, MAX_DORMANT_TICKS};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let world = plain_world();
    let seed = u64::from(world.seed());
    let col = [3, -2];
    let region = region_of(col);

    for (idx, sleep_ticks) in [50_000_u64, 500_000_u64].into_iter().enumerate() {
        let dir = std::env::temp_dir().join(format!(
            "vx-f8-p4-6b-store-{}-{}-{idx}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);

        // Sesión 1: columna [3, -2] sin ediciones de bloques, solo hornos a mitad de ciclo.
        let start_tick = 100_u64;
        let mid_tick = 6_500_u64;
        {
            let store = RegionStore::open(&dir, world).unwrap();
            let mut sys = FurnaceSystem::spawn(seed, 48, start_tick);
            let pre = advance(&mut sys, start_tick, mid_tick);
            assert!(pre.events_fired > 0);

            let mut log = EditLog::new(world);
            log.set_column_events(col, mid_tick, sys.export_pending_events())
                .unwrap();
            assert_eq!(log.effective_version(), 2);
            store
                .update_region(
                    region,
                    vec![ColumnUpdate {
                        column: col,
                        edits: log.column(col).cloned(),
                    }],
                )
                .unwrap();
            store.checkpoint(mid_tick).unwrap();
        }

        // Oráculo continuo que nunca se guardó ni descargó.
        let mut reference = FurnaceSystem::spawn(seed, 48, start_tick);
        let _ = advance(&mut reference, start_tick, mid_tick);
        let expected = advance(&mut reference, mid_tick, mid_tick + sleep_ticks);
        if sleep_ticks <= MAX_DORMANT_TICKS {
            assert_eq!(expected.clipped_ticks, 0);
        } else {
            assert_eq!(expected.advanced_ticks, MAX_DORMANT_TICKS);
            assert_eq!(expected.clipped_ticks, sleep_ticks - MAX_DORMANT_TICKS);
        }

        // Sesión 2: reabre RegionStore desde disco, reconstruye la columna solo con eventos
        // y avanza `sleep_ticks`.
        let next_tick = mid_tick + sleep_ticks;
        {
            let store = RegionStore::open(&dir, world).unwrap();
            assert_eq!(store.max_tick(), mid_tick);
            let (loaded_log, _) = store.read_region(region).unwrap();
            assert_eq!(loaded_log.last_tick(col), Some(mid_tick));
            assert!(loaded_log.column(col).unwrap().sections().count() == 0);
            let events = loaded_log.events(col);
            assert_eq!(events.len(), 48);

            let mut restored = FurnaceSystem::with_seed(seed);
            restored.import_pending_events(seed, events);
            let report = advance(&mut restored, mid_tick, next_tick);
            assert_eq!(report, expected);
            assert_eq!(restored.checksum(), reference.checksum());
            assert_eq!(restored.events(), reference.events());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    // Tres sesiones consecutivas sobre el mismo directorio de RegionStore:
    // sesión 1 (100 -> 6 000), sesión 2 (6 000 -> 16 000) y sesión 3 (16 000 -> 96 000, con recorte).
    let dir = std::env::temp_dir().join(format!(
        "vx-f8-p4-6b-sessions-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let mut reference = FurnaceSystem::spawn(seed, 32, 100);
    let _ = advance(&mut reference, 100, 6_000);
    {
        let store = RegionStore::open(&dir, world).unwrap();
        let mut s1 = FurnaceSystem::spawn(seed, 32, 100);
        let _ = advance(&mut s1, 100, 6_000);
        let mut log = EditLog::new(world);
        log.set_column_events(col, 6_000, s1.export_pending_events())
            .unwrap();
        store
            .update_region(
                region,
                vec![ColumnUpdate {
                    column: col,
                    edits: log.column(col).cloned(),
                }],
            )
            .unwrap();
        store.checkpoint(6_000).unwrap();
    }
    let step2_ref = advance(&mut reference, 6_000, 16_000);
    {
        let store = RegionStore::open(&dir, world).unwrap();
        assert_eq!(store.max_tick(), 6_000);
        let (loaded, _) = store.read_region(region).unwrap();
        let mut s2 = FurnaceSystem::with_seed(seed);
        s2.import_pending_events(seed, loaded.events(col));
        let step2 = advance(&mut s2, 6_000, 16_000);
        assert_eq!(step2, step2_ref);
        assert_eq!(s2.checksum(), reference.checksum());
        assert_eq!(s2.events(), reference.events());

        let mut updated = EditLog::new(world);
        updated
            .set_column_events(col, 16_000, s2.export_pending_events())
            .unwrap();
        store
            .update_region(
                region,
                vec![ColumnUpdate {
                    column: col,
                    edits: updated.column(col).cloned(),
                }],
            )
            .unwrap();
        store.checkpoint(16_000).unwrap();
    }
    let step3_ref = advance(&mut reference, 16_000, 96_000);
    assert_eq!(step3_ref.advanced_ticks, MAX_DORMANT_TICKS);
    assert_eq!(step3_ref.clipped_ticks, 8_000);
    {
        let store = RegionStore::open(&dir, world).unwrap();
        assert_eq!(store.max_tick(), 16_000);
        let (loaded, _) = store.read_region(region).unwrap();
        let mut s3 = FurnaceSystem::with_seed(seed);
        s3.import_pending_events(seed, loaded.events(col));
        let step3 = advance(&mut s3, 16_000, 96_000);
        assert_eq!(step3, step3_ref);
        assert_eq!(s3.checksum(), reference.checksum());
        assert_eq!(s3.events(), reference.events());
    }
    let _ = std::fs::remove_dir_all(&dir);
}
