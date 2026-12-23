//! Imprime el contrato del mesher: el multiconjunto de caras unitarias cubiertas.
//! Sirve para congelar el comportamiento antes de optimizar.

use vx_core::gen::{generate_section, WorldKind};
use vx_core::mesh_input::Padded;
use vx_core::Section;
use vx_mesh::{mesh_binary, mesh_greedy, mesh_naive, Quad};

/// Expande un quad a caras unitarias (x, y, z, dir, bloque) **sin depender del mesher**:
/// así el test es una implementación independiente del código que vigila.
pub fn caras_unitarias(quads: &[Quad]) -> Vec<(u8, u8, u8, u8, u16)> {
    let mut out = Vec::new();
    for q in quads {
        for v in 0..q.h as u16 {
            for u in 0..q.w as u16 {
                let (x, y, z) = match q.dir {
                    0 | 1 => (q.x, q.y + v as u8, q.z + u as u8),
                    2 | 3 => (q.x + u as u8, q.y, q.z + v as u8),
                    _ => (q.x + u as u8, q.y + v as u8, q.z),
                };
                out.push((x, y, z, q.dir, q.block));
            }
        }
    }
    out
}

/// Hash de las caras con el id completo (lo que congela 'contrato_mesher').
pub fn hash_caras(quads: &[Quad]) -> u64 {
    let mut v = caras_unitarias(quads);
    v.sort_unstable();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325; // FNV-1a 64
    for (x, y, z, d, b) in v {
        for byte in [x, y, z, d] {
            h ^= byte as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Hash de las caras por **material**: es el que comparaba el contrato antes de F13-P5
/// (cuando el id era el número de material) y demuestra que no se perdió ni sobró ninguna
/// cara al meter el estado en el id. La prueba independiente vive en
/// 'crates/vx-mesh/tests/f13_p5_mesher_estado.rs'.
pub fn hash_caras_material(quads: &[Quad]) -> u64 {
    let mut v = caras_unitarias(quads);
    v.sort_unstable();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (x, y, z, d, b) in v {
        for byte in [x, y, z, d] {
            h ^= byte as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= vx_core::material_of(b) as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn main() {
    println!("// goldens generados con semilla 20261027");
    let worlds = [
        ("Plain", WorldKind::Plain),
        ("Caves", WorldKind::Caves),
        ("City", WorldKind::City),
    ];
    for (name, kind) in worlds {
        for sy in [1i32, 2] {
            let s: Section = generate_section(kind, 0, sy, 0, 20261027);
            let p = Padded::isolated(&s);
            let g = mesh_greedy(&p);
            let b = mesh_binary(&p);
            let n = mesh_naive(&p);
            println!(
                "    ((\"{name}\", {sy}), {:#018x}, {:#018x}, {:#018x}, {}), // greedy/binary/naive + area",
                hash_caras(&g),
                hash_caras(&b),
                hash_caras(&n),
                vx_mesh::total_area(&g)
            );
            println!(
                "    // material {:#018x} {:#018x} {:#018x} area {}",
                hash_caras_material(&g),
                hash_caras_material(&b),
                hash_caras_material(&n),
                vx_mesh::total_area(&g)
            );
        }
    }
}
