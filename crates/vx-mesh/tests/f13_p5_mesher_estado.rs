//! F13-P5 — el mesher trabaja por **material**: el conjunto de caras es el mismo de antes.
//!
//! Cuando el id era el número de material, 'contrato_mesher' congelaba el hash de las caras
//! unitarias incluyendo ese número. Al meter el estado en el id el valor del id cambia (el
//! contrato se regenera), así que aquí queda la **prueba independiente** de que lo que se
//! dibuja es idéntico: los hashes de abajo están transcritos a mano desde 'contrato_mesher'
//! en la base 9119431 y se reproducen mapeando cada id a su material.
//!
//! También se comprueba que un estado != 0 en agua u hojas no añade ni quita caras: el
//! mesher enmascara el estado antes de decidir opacidad, fusión y capa.

use vx_core::gen::{generate_section, WorldKind};
use vx_core::mesh_input::Padded;
use vx_core::{block_id, material_of, state_of, Section, LEAVES, WATER};
use vx_mesh::{mesh_binary, mesh_greedy, mesh_naive, total_area, Quad};

/// Expansión a caras unitarias, independiente del mesher: (x, y, z, dir, **material**).
fn caras_unitarias(quads: &[Quad]) -> Vec<(u8, u8, u8, u8, u8)> {
    let mut out = Vec::new();
    for q in quads {
        for v in 0..q.h as u16 {
            for u in 0..q.w as u16 {
                let (x, y, z) = match q.dir {
                    0 | 1 => (q.x, q.y + v as u8, q.z + u as u8),
                    2 | 3 => (q.x + u as u8, q.y, q.z + v as u8),
                    _ => (q.x + u as u8, q.y + v as u8, q.z),
                };
                out.push((x, y, z, q.dir, material_of(q.block)));
            }
        }
    }
    out
}

fn hash_materiales(quads: &[Quad]) -> u64 {
    let mut v = caras_unitarias(quads);
    v.sort_unstable();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (x, y, z, d, m) in v {
        for byte in [x, y, z, d] {
            h ^= byte as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= m as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// (mundo, sy) -> (hash de caras por material, área). Valores **anteriores** a F13-P5.
const GOLDEN_ANTES: &[((&str, i32), u64, u64)] = &[
    (("Plain", 1), 0x1281dafbc72249bc, 4182),
    (("Plain", 2), 0xcbf29ce484222325, 0),
    (("Caves", 1), 0x01dc68e0b45224fb, 8644),
    (("Caves", 2), 0x0a48fb38215edede, 2670),
    (("City", 1), 0x5a52f2e77c820e1d, 9744),
    (("City", 2), 0xf293672847ee265d, 10072),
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
fn las_caras_por_material_son_las_mismas_de_antes() {
    for &((name, sy), hash, area) in GOLDEN_ANTES {
        let s = generate_section(kind(name), 0, sy, 0, 20261027);
        let p = Padded::isolated(&s);
        for (nombre, quads) in [
            ("greedy", mesh_greedy(&p)),
            ("binary", mesh_binary(&p)),
            ("naive", mesh_naive(&p)),
        ] {
            assert_eq!(
                hash_materiales(&quads),
                hash,
                "{name}/sy={sy} {nombre}: las caras cambiaron de material"
            );
            assert_eq!(
                total_area(&quads),
                area,
                "{name}/sy={sy} {nombre}: el área cambió"
            );
        }
    }
}

#[test]
fn el_mesher_entrega_ids_con_estado_cero_y_material_intacto() {
    let s = generate_section(WorldKind::Caves, 0, 1, 0, 20261027);
    let p = Padded::isolated(&s);
    let quads = mesh_greedy(&p);
    assert!(!quads.is_empty());
    for q in &quads {
        assert_eq!(state_of(q.block), 0, "el mesher no propaga estados");
        // El id del quad es exactamente el id del material que hay en la sección.
        assert_eq!(q.block, block_id(material_of(q.block), 0));
    }
}

/// Reconstruye la sección poniendo un estado a las celdas del material indicado.
fn con_estado(s: &Section, material: u16, estado: u8) -> Section {
    Section::from_fn(|x, y, z| {
        let b = s.get(x, y, z);
        if u16::from(material_of(b)) == material {
            block_id(material as u8, estado)
        } else {
            b
        }
    })
}

/// Sección sintética con suelo, un charco de agua y una hoja: los dos materiales de
/// filtrado del motor están garantizados (en el mundo generado depende de la columna).
fn seccion_de_prueba() -> Section {
    Section::from_fn(|x, y, z| {
        if y < 8 {
            vx_core::STONE
        } else if y < 12 && x < 16 {
            vx_core::WATER
        } else if (x, y, z) == (20, 14, 20) {
            LEAVES
        } else {
            vx_core::AIR
        }
    })
}

#[test]
fn un_estado_en_agua_u_hojas_no_cambia_ni_una_cara() {
    let s = seccion_de_prueba();
    let base = Padded::isolated(&s);
    let referencia = hash_materiales(&mesh_greedy(&base));
    let area = total_area(&mesh_greedy(&base));
    // Estados distintos en los dos materiales de filtrado del motor.
    let con_agua = con_estado(&s, 5, 9);
    let con_hojas = con_estado(&s, 7, 3);
    for (nombre, otra) in [("agua", con_agua), ("hojas", con_hojas)] {
        let p = Padded::isolated(&otra);
        for (mesher, quads) in [
            ("greedy", mesh_greedy(&p)),
            ("binary", mesh_binary(&p)),
            ("naive", mesh_naive(&p)),
        ] {
            assert_eq!(
                hash_materiales(&quads),
                referencia,
                "{nombre}/{mesher}: el estado cambió las caras"
            );
            assert_eq!(
                total_area(&quads),
                area,
                "{nombre}/{mesher}: el área cambió"
            );
        }
    }
    // La prueba tiene sentido solo si esos materiales aparecen en la sección.
    assert!(
        s.palette().iter().any(|&b| material_of(b) == 5),
        "la sección de prueba no tiene agua"
    );
    assert!(
        s.palette().iter().any(|&b| material_of(b) == 7),
        "la sección de prueba no tiene hojas"
    );
}

#[test]
fn el_agua_y_las_hojas_con_estado_siguen_siendo_no_opacas() {
    // La fusión greedy no debe tratar un id con estado como material nuevo, pero tampoco
    // debe colar agua como cara: la opacidad la decide el material.
    assert!(!vx_core::is_opaque(block_id(5, 15)));
    assert!(!vx_core::is_opaque(block_id(0, 3)));
    assert!(vx_core::is_opaque(block_id(1, 31)));
    assert_eq!(WATER, block_id(5, 0));
    assert_eq!(LEAVES, block_id(7, 0));
}
