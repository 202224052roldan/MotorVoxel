//! Escaneo de semillas por bioma: para cada bioma de superficie, qué semillas lo dejan
//! dominando la zona que ve la cámara del juego.
//!
//! La cámara orbita a `0,9 · radio · 32` bloques del origen y el streaming llega `radio`
//! columnas más allá, así que con el radio por defecto (6) la zona es un círculo de unas 11
//! columnas alrededor del origen. Sirve para medir el rendimiento en cada bioma con
//! `voxelcraft --vertical --seed N`.
//!
//! ```text
//! cargo run --release -p vx-core --example biomas_scan -- [RADIO_COLUMNAS] [SEMILLAS]
//! ```

use vx_core::gen::biome::{biome_at, BiomeId};
use vx_core::gen::{surface_height, WorldKind};

const SEED_POR_DEFECTO: u32 = 20261027;

fn reparto(seed: u32, radio: i32) -> [u32; BiomeId::COUNT] {
    let mut cuenta = [0u32; BiomeId::COUNT];
    for cz in -radio..=radio {
        for cx in -radio..=radio {
            if cx * cx + cz * cz > radio * radio {
                continue;
            }
            let (x, z) = (cx * 32 + 16, cz * 32 + 16);
            let y = surface_height(WorldKind::VerticalBiomes, x, z, seed);
            let bioma = biome_at(WorldKind::VerticalBiomes, seed, x, y, z);
            cuenta[bioma.as_u8() as usize] += 1;
        }
    }
    cuenta
}

fn main() {
    let mut args = std::env::args().skip(1);
    let radio: i32 = args.next().and_then(|v| v.parse().ok()).unwrap_or(11);
    let semillas: u32 = args.next().and_then(|v| v.parse().ok()).unwrap_or(400);
    let total: u32 = reparto(SEED_POR_DEFECTO, radio).iter().sum();

    let fila = |seed: u32, cuenta: &[u32; BiomeId::COUNT]| {
        let mut partes: Vec<(u32, &str)> = BiomeId::ALL
            .iter()
            .filter(|b| b.is_surface() && cuenta[b.as_u8() as usize] > 0)
            .map(|b| (cuenta[b.as_u8() as usize], b.name()))
            .collect();
        partes.sort_by_key(|a| std::cmp::Reverse(a.0));
        let texto: Vec<String> = partes
            .iter()
            .take(4)
            .map(|(n, nombre)| format!("{nombre} {:.0} %", *n as f64 * 100.0 / total as f64))
            .collect();
        format!("semilla {seed:>9}: {}", texto.join(", "))
    };

    println!("[scan] radio {radio} columnas ({total} columnas), {semillas} semillas");
    println!(
        "{}",
        fila(SEED_POR_DEFECTO, &reparto(SEED_POR_DEFECTO, radio))
    );

    let todas: Vec<(u32, [u32; BiomeId::COUNT])> =
        (1..=semillas).map(|s| (s, reparto(s, radio))).collect();
    for bioma in BiomeId::ALL.iter().filter(|b| b.is_surface()) {
        let i = bioma.as_u8() as usize;
        let mut orden: Vec<&(u32, [u32; BiomeId::COUNT])> = todas.iter().collect();
        orden.sort_by(|a, b| b.1[i].cmp(&a.1[i]).then(a.0.cmp(&b.0)));
        println!("\n[{}] mejores semillas:", bioma.name());
        for (seed, cuenta) in orden.iter().take(3) {
            println!(
                "  {:>5.1} % -> {}",
                cuenta[i] as f64 * 100.0 / total as f64,
                fila(*seed, cuenta)
            );
        }
    }
}
