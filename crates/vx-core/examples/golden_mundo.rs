//! Imprime los hashes de generación para congelarlos en el contrato.
//!
//! Desde F13-P5 imprime **dos** hashes por caso: el del id (lo que congela
//! 'contrato_paleta', y que cambió al meter el estado en el id) y el del material
//! ('material_of'), que es el que se comparaba antes y demuestra que el mundo es el mismo.
//! La prueba independiente vive en 'crates/vx-core/tests/f13_p5_estado_id.rs'.
use vx_core::gen::{generate_section, WorldKind};
use vx_core::{material_of, Section};

fn hash_bloques(s: &Section, solo_material: bool) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                let id = s.get(x, y, z);
                let valor = if solo_material {
                    material_of(id) as u64
                } else {
                    id as u64
                };
                h ^= valor;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    h
}

fn main() {
    let worlds = [
        ("Plain", WorldKind::Plain),
        ("Caves", WorldKind::Caves),
        ("City", WorldKind::City),
    ];
    for (name, kind) in worlds {
        for sy in [1i32, 2] {
            let s = generate_section(kind, 0, sy, 0, 20261027);
            println!(
                "    ((\"{name}\", {sy}), {:#018x}), // material {:#018x}",
                hash_bloques(&s, false),
                hash_bloques(&s, true)
            );
        }
    }
}
