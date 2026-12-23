//! Golden del contrato de biomas (F13-P6a).
//!
//! Imprime los hashes de `biome_at` sobre la rejilla **64×64×33** que congela
//! `crates/vx-core/tests/contrato_biomas.rs` (x, z ∈ -32..31; 33 alturas de -256 a 768, con
//! `y` negativa) para las semillas del proyecto, más los mundos de control. **No se edita a
//! mano**: se ejecuta y se pega la salida.
//!
//! ```text
//! cargo run --release -p vx-core --example golden_biomas
//! ```

use vx_core::gen::biome::{self, BiomeId};
use vx_core::gen::{vertical, WorldKind};

const SEEDS: [u32; 2] = [20261027, 7];

fn grid_hash(kind: WorldKind, seed: u32) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for k in 0..33 {
        let y = vertical::MIN_Y + k * 32;
        for j in 0..64 {
            for i in 0..64 {
                let biome = biome::biome_at(kind, seed, i - 32, y, j - 32);
                hash ^= u64::from(biome.as_u8());
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    hash
}

fn main() {
    println!("// (mundo, semilla, hash de la rejilla 64x64x33 de biome_at)");
    println!("const GOLDEN: &[(WorldKind, u32, u64)] = &[");
    for seed in SEEDS {
        println!(
            "    (WorldKind::VerticalBiomes, {seed}, 0x{:016x}),",
            grid_hash(WorldKind::VerticalBiomes, seed)
        );
    }
    for kind in [
        WorldKind::Vertical,
        WorldKind::Plain,
        WorldKind::Caves,
        WorldKind::Scenic,
    ] {
        println!(
            "    ({kind:?}, 20261027, 0x{:016x}),",
            grid_hash(kind, 20261027)
        );
    }
    println!("];");
    println!();
    println!("// Reparto de biomas a altura de clima (informativo, no es contrato):");
    let mut counts = std::collections::BTreeMap::new();
    for j in 0..256 {
        for i in 0..256 {
            let biome = biome::biome_at(
                WorldKind::VerticalBiomes,
                20261027,
                i * 16 - 2048,
                420,
                j * 16 - 2048,
            );
            *counts.entry(biome.name()).or_insert(0usize) += 1;
        }
    }
    let total: usize = counts.values().sum();
    let mut ordered: Vec<_> = counts.iter().collect();
    ordered.sort_by_key(|(_, count)| std::cmp::Reverse(**count));
    for (name, count) in ordered {
        println!(
            "//   {name:<20} {:>5.1} %",
            100.0 * *count as f64 / total as f64
        );
    }
    println!("// biomas del catálogo: {}", BiomeId::COUNT);
}
