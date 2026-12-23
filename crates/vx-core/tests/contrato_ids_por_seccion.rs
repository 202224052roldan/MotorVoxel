//! CONTRATO DE IDS DISTINTOS POR SECCIÓN (F13-P5, spec §7.3).
//!
//! El estado dentro del id multiplica los valores posibles: 256 materiales x 32 estados.
//! La paleta por sección saturaba en 8 bits y el mesher indexa con una tabla de 256
//! entradas, así que una sección con más de 256 ids distintos se habría corrompido en
//! silencio. Este archivo fija dos cosas:
//!
//! 1. **El mundo generado no pasa de 256 ids distintos por sección** (de hecho no pasa de
//!    256 *materiales*, porque hoy todos los ids llevan estado 0). Si algún día un generador
//!    lo rompe, esto falla aquí y no en la GPU.
//! 2. **Por encima de 256 el formato sube el ancho del índice en vez de mentir**: 9 bits
//!    para 257..=512 (36 864 B de índices frente a 32 768, +12,5 %), y la descompresión del
//!    mesher cae al camino general cuando la paleta no cabe en su tabla directa.

use vx_core::gen::{generate_section, WorldKind};
use vx_core::mesh_input::Padded;
use vx_core::{
    bits_for, material_id, material_of, state_of, BlockId, Section, AIR, LUT_ENTRIES,
    MATERIAL_COUNT, SEC_VOLUME,
};

/// Índices empaquetados de una sección de 32³ con un ancho dado, en bytes.
fn index_bytes(width: u32) -> usize {
    let bits = width as usize * SEC_VOLUME;
    bits.div_ceil(64) * 8
}

fn worlds() -> [WorldKind; 4] {
    [
        WorldKind::Plain,
        WorldKind::Caves,
        WorldKind::City,
        WorldKind::Scenic,
    ]
}

/// Secciones por columna de cada mundo (lo que hoy genera el motor).
fn sections_high(kind: WorldKind) -> i32 {
    match kind {
        WorldKind::Scenic => 8,
        _ => 3,
    }
}

#[test]
fn el_mundo_generado_no_pasa_de_256_ids_distintos_por_seccion() {
    let mut peor = 0usize;
    let mut peor_sitio = String::new();
    for kind in worlds() {
        for sy in 0..sections_high(kind) {
            for (sx, sz) in [(0, 0), (3, -2), (-9, 14), (17, 25)] {
                let s = generate_section(kind, sx, sy, sz, 20261027);
                let distintos = s.distinct_ids();
                assert!(
                    distintos <= LUT_ENTRIES,
                    "{kind:?} ({sx},{sy},{sz}): {distintos} ids distintos por sección (> {LUT_ENTRIES})"
                );
                assert!(
                    s.palette_fits_lut(),
                    "{kind:?} ({sx},{sy},{sz}): la paleta no cabe en la tabla del mesher"
                );
                // Hoy el mundo generado lleva estado 0: los ids distintos son materiales.
                for &id in s.palette() {
                    assert_eq!(state_of(id), 0, "{kind:?}: estado en el mundo generado");
                }
                assert!(distintos <= MATERIAL_COUNT, "hay más ids que materiales");
                if distintos > peor {
                    peor = distintos;
                    peor_sitio = format!("{kind:?} ({sx},{sy},{sz})");
                }
            }
        }
    }
    println!("[f13-p5] peor sección generada: {peor} ids distintos ({peor_sitio})");
    assert!(peor > 0, "ninguna sección generada tuvo contenido");
}

#[test]
fn con_estado_cero_el_tope_lo_pone_el_espacio_de_materiales() {
    // Con estado 0, ids distintos == materiales distintos, y como mucho hay 256.
    for material in 0..MATERIAL_COUNT as u8 {
        assert_eq!(material_of(vx_core::block_id(material, 0)), material);
    }
    assert_eq!(MATERIAL_COUNT, 256);
    assert_eq!(bits_for(MATERIAL_COUNT), 8);
}

#[test]
fn una_seccion_de_256_ids_sigue_en_ocho_bits() {
    // Frontera exacta: 256 valores distintos caben en 8 bits (0..=255).
    let mut raw = vec![AIR; SEC_VOLUME];
    for (i, b) in raw.iter_mut().enumerate() {
        *b = vx_core::block_id((i % MATERIAL_COUNT) as u8, 0);
    }
    let s = Section::from_raw(&raw);
    assert_eq!(s.distinct_ids(), 256);
    assert_eq!(s.bits_per_index(), 8);
    assert!(s.palette_fits_lut());
    assert_eq!(s.byte_size(), 256 * 2 + index_bytes(8));
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                let i = (y << 10) | (z << 5) | x;
                assert_eq!(s.get(x, y, z), raw[i], "({x},{y},{z})");
            }
        }
    }
}

/// Sección con `materiales x estados` ids distintos, ciclados por la rejilla.
fn seccion_con_estados(materiales: u8, estados: u8) -> (Vec<BlockId>, Section) {
    let mut raw = vec![AIR; SEC_VOLUME];
    let periodo = materiales as usize * estados as usize;
    for (i, b) in raw.iter_mut().enumerate() {
        let k = i % periodo;
        *b = vx_core::block_id(
            (k % materiales as usize) as u8 + 1,
            (k / materiales as usize) as u8,
        );
    }
    let s = Section::from_raw(&raw);
    (raw, s)
}

#[test]
fn una_seccion_de_mas_de_256_ids_sube_el_indice_y_no_corrompe_nada() {
    // 129 materiales x 2 estados = 258 ids distintos: por encima del tope de 8 bits.
    let (raw, s) = seccion_con_estados(129, 2);
    assert_eq!(s.distinct_ids(), 258);
    assert_eq!(s.bits_per_index(), 9, "257..=512 ids exigen 9 bits");
    assert!(!s.palette_fits_lut());
    // El coste documentado: 9 bits son 36 864 B de índices frente a 32 768 (+12,5 %).
    assert_eq!(index_bytes(9), 36_864);
    assert_eq!(index_bytes(8), 32_768);
    assert_eq!(s.byte_size(), 258 * 2 + 36_864);
    // Y el dato es exacto: la ampliación no pierde ni mezcla ids.
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                let i = (y << 10) | (z << 5) | x;
                assert_eq!(s.get(x, y, z), raw[i], "({x},{y},{z}) tras 9 bits");
            }
        }
    }
}

#[test]
fn el_mesher_deshace_una_paleta_de_mas_de_256_sin_tabla_directa() {
    // El halo del mesher usa una tabla de 256 entradas; con 258 ids cae al camino general
    // y aun así tiene que devolver exactamente el material de cada celda.
    let (raw, s) = seccion_con_estados(129, 2);
    let p = Padded::isolated(&s);
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                let i = (y << 10) | (z << 5) | x;
                assert_eq!(
                    p.at(x as i32, y as i32, z as i32),
                    material_id(raw[i]),
                    "({x},{y},{z}): el halo no enmascara el estado"
                );
            }
        }
    }
    // El halo de la sección normal (estado 0, paleta <= 256) sigue yendo por la tabla.
    let normal = generate_section(WorldKind::Plain, 0, 1, 0, 20261027);
    let q = Padded::isolated(&normal);
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                assert_eq!(q.at(x as i32, y as i32, z as i32), normal.get(x, y, z));
            }
        }
    }
}

#[test]
fn el_mismo_material_con_dos_estados_sigue_siendo_correcto() {
    // Dos ids del mismo material en la misma sección: la tabla directa por material deja de
    // ser exacta y el empaquetado cae al camino general; el dato tiene que salir igual.
    let mut raw = vec![AIR; SEC_VOLUME];
    for (i, b) in raw.iter_mut().enumerate() {
        *b = if i % 7 == 0 {
            vx_core::block_id(1, 9)
        } else if i < SEC_VOLUME / 2 {
            vx_core::block_id(1, 0)
        } else {
            AIR
        };
    }
    let s = Section::from_raw(&raw);
    assert_eq!(s.distinct_ids(), 3, "aire + piedra + piedra gastada");
    assert_eq!(s.bits_per_index(), 2);
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                let i = (y << 10) | (z << 5) | x;
                assert_eq!(s.get(x, y, z), raw[i], "({x},{y},{z}) con dos estados");
            }
        }
    }
    // Un material con un único estado (aunque sea != 0) sigue por el camino barato: la
    // sección uniforme no guarda índices.
    let uniforme = Section::uniform(vx_core::block_id(1, 5));
    assert!(uniforme.is_uniform());
    assert_eq!(uniforme.get(3, 4, 5), vx_core::block_id(1, 5));
    assert_eq!(uniforme.byte_size(), 2);
}

#[test]
fn bits_for_es_la_tabla_documentada() {
    for (n, esperado) in [
        (0usize, 0u32),
        (1, 0),
        (2, 1),
        (3, 2),
        (4, 2),
        (5, 4),
        (16, 4),
        (17, 8),
        (256, 8),
        (257, 9),
        (512, 9),
        (513, 10),
        (1024, 10),
        (8192, 13),
    ] {
        assert_eq!(bits_for(n), esperado, "bits_for({n})");
    }
}
