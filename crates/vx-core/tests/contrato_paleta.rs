//! CONTRATO DE LA PALETA Y DEL MUNDO — no se toca al optimizar.
//!
//! Congela:
//!  1. El bitpacking (roundtrip para todos los anchos usados).
//!  2. La semántica de Section (from_raw/get, sección uniforme barata).
//!  3. La GENERACIÓN determinista: el hash de los bloques generados por mundo y altura.
//!
//! Si el punto 3 falla, el mundo cambió: eso no es una optimización, es otra cosa.

use vx_core::gen::{generate_section, WorldKind};
use vx_core::PackedIndices;
use vx_core::{Section, AIR, SEC_VOLUME};

fn hash_bloques(s: &Section) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                h ^= s.get(x, y, z) as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    h
}

#[test]
fn el_bitpacking_devuelve_lo_que_guarda() {
    for width in [1u32, 2, 4, 8, 16] {
        let len = 997usize;
        let mask = (1u32 << width) - 1;
        let mut p = PackedIndices::new(width, len);
        let mut esperado = Vec::with_capacity(len);
        for i in 0..len {
            let v = ((i as u32).wrapping_mul(2654435761) >> 7) & mask;
            p.set(i, v);
            esperado.push(v);
        }
        for (i, &valor) in esperado.iter().enumerate() {
            assert_eq!(p.get(i), valor, "width={width} i={i}");
        }
        // El tamaño es exactamente lo esperado: no se puede "optimizar" inflando la memoria.
        let bits = width as usize * len;
        assert_eq!(p.byte_size(), bits.div_ceil(64) * 8, "width={width}");
    }
}

#[test]
fn una_seccion_uniforme_cuesta_solo_la_paleta() {
    let s = Section::uniform(1); // piedra
    assert_eq!(
        s.bits_per_index(),
        0,
        "una sección uniforme no debe tener índices"
    );
    assert!(
        s.byte_size() <= 16,
        "sección uniforme demasiado grande: {} B",
        s.byte_size()
    );
    assert_eq!(s.get(0, 0, 0), 1);
    assert_eq!(s.get(31, 31, 31), 1);
}

#[test]
fn from_raw_y_get_son_inversos() {
    let mut raw = vec![AIR; SEC_VOLUME];
    for (i, b) in raw.iter_mut().enumerate() {
        // 5 materiales distintos para forzar paleta de 4 bits
        *b = ((i * 7 + i / 13) % 5) as u16 + 1;
    }
    let s = Section::from_raw(&raw);
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                let i = (y << 10) | (z << 5) | x;
                assert_eq!(s.get(x, y, z), raw[i], "celda ({x},{y},{z})");
            }
        }
    }
    assert_eq!(s.bits_per_index(), 4, "5 materiales -> 4 bits");
}

/// (mundo, sy) -> hash de bloques generados. Si esto cambia, el mundo cambió.
///
/// **Regenerado en F13-P5** (PR [EXCEPCION] con autorización del dueño, AGENTS §5) con
/// 'cargo run --release -p vx-core --example golden_mundo'.
///
/// Por qué cambia: el id pasó a ser 'material << 5 | estado' (D13-1). El **mundo es el
/// mismo**: el hash por material con el ejemplo da los valores anteriores, y
/// 'crates/vx-core/tests/f13_p5_estado_id.rs' lo demuestra de forma independiente
/// (material 0xcfa622a4001a0f37, 0x8f6955bf94ec2325, 0x7c2c886156967c99,
/// 0x99745acc0f626cb2, 0x8cf65349c9af5121, 0xb4ab3b24fe714779). Lo que cambia es el valor
/// del id, que es lo que este contrato congela. Plain/sy=2 no cambia porque es una sección
/// vacía (id 0 = material 0 en las dos codificaciones).
const GOLDEN_MUNDO: &[((&str, i32), u64)] = &[
    (("Plain", 1), 0xe6769511a8a82025),
    (("Plain", 2), 0x8f6955bf94ec2325),
    (("Caves", 1), 0x86f89d9c91631ba5),
    (("Caves", 2), 0x538306d380fee185),
    (("City", 1), 0xcfd9b70faf5dd325),
    (("City", 2), 0xd8602b3835c15625),
];

fn kind(name: &str) -> WorldKind {
    match name {
        "Plain" => WorldKind::Plain,
        "Caves" => WorldKind::Caves,
        "City" => WorldKind::City,
        _ => unreachable!(),
    }
}

#[test]
fn la_generacion_es_estable_y_reproducible() {
    for &((name, sy), esperado) in GOLDEN_MUNDO {
        let a = generate_section(kind(name), 0, sy, 0, 20261027);
        let b = generate_section(kind(name), 0, sy, 0, 20261027);
        let ha = hash_bloques(&a);
        assert_eq!(
            ha,
            hash_bloques(&b),
            "{name}/sy={sy}: la generación no es determinista"
        );
        assert_eq!(
            ha, esperado,
            "{name}/sy={sy}: el mundo cambió (hash {ha:#018x})"
        );
    }
}
