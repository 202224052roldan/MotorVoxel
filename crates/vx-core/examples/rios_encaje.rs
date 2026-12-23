//! Cuánto queda el agua de los ríos por debajo (o por encima) del suelo natural (G0 de ADR-011).
//!
//! Hornea la red de ríos (`RiverNetwork::bake`) de cada mundo vertical (Clásico y Paisaje) y
//! recorre un cuadrado centrado en el origen con una muestra cada `PASO` bloques. Solo cuentan
//! las muestras de **cauce** (`water - bed >= 1`). Para cada una compara la lámina de agua con:
//!
//! - **En el eje:** el suelo natural (`surface_height`) en el propio punto.
//! - **Orilla más baja a 32:** el suelo natural más bajo de los 4 puntos a 32 bloques
//!   (+x, -x, +z, -z). Si es menor que la lámina, el río va «colgado» de una ladera.
//!
//! La diferencia `suelo - lámina` se reparte en bandas: por encima del suelo (< 0), a ras
//! (0..3), algo encajado (4..10), garganta (11..25), cañón (26..45) y cañón profundo (> 45).
//!
//! Uso (todos los argumentos son opcionales y posicionales):
//!
//! ```text
//! cargo run --release -p vx-core --example rios_encaje -- [LADO_BLOQUES] [PASO] [SEMILLA]
//! ```
//!
//! Valores por defecto: lado 16384, paso 4, semilla 20261027.

use vx_core::gen::biome::{surface_biome_at, BiomeId, WorldBiome};
use vx_core::gen::hydro::network::{NetworkParams, RiverNetwork, MIN_SOURCE_ELEV};
use vx_core::gen::{surface_height, HydroLayer, WorldKind};

const DEFAULT_SIDE: i32 = 16384;
const DEFAULT_STEP: i32 = 4;
const DEFAULT_SEED: u32 = 20261027;
/// Distancia al eje para medir la orilla.
const BANK_OFFSET: i32 = 32;

/// Bandas de (suelo natural - lámina): límite inferior, superior (ambos incluidos) y nombre.
const BANDS: [(i32, i32, &str); 6] = [
    (i32::MIN, -1, "por encima del suelo"),
    (0, 3, "a ras (0..3)"),
    (4, 10, "algo encajado (4..10)"),
    (11, 25, "garganta (11..25)"),
    (26, 45, "cañón (26..45)"),
    (46, i32::MAX, "cañón profundo (>45)"),
];

/// Índice de la banda que contiene `d` (las bandas cubren todo `i32`).
fn band_of(d: i32) -> usize {
    BANDS
        .iter()
        .position(|b| d >= b.0 && d <= b.1)
        .unwrap_or(BANDS.len() - 1)
}

/// Lee el argumento opcional `index`; si falta usa `default`, si no es válido termina con error.
fn arg_or<T: std::str::FromStr>(
    args: &[String],
    index: usize,
    name: &str,
    default: T,
    valid: impl Fn(&T) -> bool,
) -> T {
    let Some(raw) = args.get(index) else {
        return default;
    };
    match raw.parse::<T>() {
        Ok(v) if valid(&v) => v,
        _ => {
            eprintln!("Argumento {name} no válido: «{raw}»");
            eprintln!("Uso: rios_encaje [LADO_BLOQUES] [PASO] [SEMILLA]");
            std::process::exit(2);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let side: i32 = arg_or(&args, 0, "LADO_BLOQUES", DEFAULT_SIDE, |&v| v > 0);
    let step: i32 = arg_or(&args, 1, "PASO", DEFAULT_STEP, |&v| v > 0);
    let seed: u32 = arg_or(&args, 2, "SEMILLA", DEFAULT_SEED, |_| true);
    for kind in [WorldKind::VerticalBiomes, WorldKind::VerticalScenic] {
        measure(kind, side, step, seed);
    }
}

fn measure(kind: WorldKind, side: i32, step: i32, seed: u32) {
    let net = RiverNetwork::bake(kind, seed, NetworkParams::default());
    let stats = net.stats();
    println!("{kind:?}: longitud viva {:.2} % ({} / {} bl), {} ríos de {} con salida, {} bocas, {:.2} MiB",
        100.0 * stats.live_length as f64 / stats.traced_length.max(1) as f64,
        stats.live_length, stats.traced_length, stats.rivers_to_outlet, stats.live_rivers,
        stats.outlets_reached, stats.byte_size as f64 / (1024.0 * 1024.0));
    let mut widths = vec![0; stats.total_rivers + 1];
    let mut main = std::collections::BTreeSet::new();
    let mut incoming = vec![false; net.live_points().len()];
    let sea = kind.sea_level();
    let mut real_mouths = 0;
    for point in net.live_points() {
        widths[point.river as usize] = widths[point.river as usize].max(point.half_width);
        if let Some(next) = point.downstream {
            incoming[next as usize] = true;
        }
        if point.is_outlet {
            main.insert(point.river);
            if point.water == sea
                && surface_height(kind, point.x, point.z, seed) <= sea - 2
                && surface_biome_at(kind, seed, [point.x, point.z])
                    == Some(WorldBiome::Classic(BiomeId::Ocean))
            {
                real_mouths += 1;
            }
        }
    }
    for fork in net.forks() {
        incoming[fork.secondary as usize] = true;
    }
    let sources: Vec<_> = net
        .live_points()
        .iter()
        .zip(incoming)
        .filter_map(|(point, incoming)| (!incoming).then_some(point.water))
        .collect();
    let high_sources = sources
        .iter()
        .filter(|&&water| water >= sea + MIN_SOURCE_ELEV)
        .count();
    println!(
        "  salida marina {:.1} % ({real_mouths}/{}), cabeceras altas {:.1} % ({high_sources}/{})",
        100.0 * real_mouths as f64 / stats.outlets_reached.max(1) as f64,
        stats.outlets_reached,
        100.0 * high_sources as f64 / sources.len().max(1) as f64,
        sources.len(),
    );
    let classes = [
        widths.iter().filter(|&&hw| (2..=4).contains(&hw)).count(),
        widths.iter().filter(|&&hw| (5..=9).contains(&hw)).count(),
        widths.iter().filter(|&&hw| hw >= 10).count(),
    ];
    let forks = net
        .forks()
        .iter()
        .filter(|fork| fork.rejoin.is_some())
        .count();
    println!(
        "  clases {:.1}/{:.1}/{:.1} %, lagos {}/{} ({:.1} %), bifurcaciones {}, deltas {}, islotes {}",
        100.0 * classes[0] as f64 / stats.live_rivers.max(1) as f64,
        100.0 * classes[1] as f64 / stats.live_rivers.max(1) as f64,
        100.0 * classes[2] as f64 / stats.live_rivers.max(1) as f64,
        net.lakes().len(), main.len(), 100.0 * net.lakes().len() as f64 / main.len().max(1) as f64,
        forks, net.forks().len() - forks, net.islands().len().saturating_sub(forks)
    );
    println!(
        "  profundidad máxima del eje de cauce (sin lagos): {} bloques",
        net.live_points().iter().map(|p| p.depth).max().unwrap_or(0),
    );
    for min_width in [31, 21] {
        if let Some((point, water)) = net
            .live_points()
            .iter()
            .filter_map(|p| {
                if p.is_outlet || p.water <= sea || 2 * p.half_width + 1 < min_width {
                    return None;
                }
                let sample = net.river_at(p.x, p.z)?;
                let ground = surface_height(kind, p.x, p.z, seed);
                (sample.river == p.river && (0..=3).contains(&(ground - sample.water)))
                    .then_some((p, sample.water))
            })
            .min_by_key(|(p, _)| (i64::from(p.x).pow(2) + i64::from(p.z).pow(2), p.x, p.z))
        {
            println!(
                "  tramo a ras de {} bloques: tp {} {} {}",
                2 * point.half_width + 1,
                point.x,
                water + 2,
                point.z
            );
            break;
        }
    }
    let mut axis_bands = [0usize; BANDS.len()];
    let mut bank_bands = [0usize; BANDS.len()];
    let mut n = 0usize;
    let half = side / 2;
    let mut z = -half;
    while z < half {
        let mut x = -half;
        while x < half {
            if let Some(r) = net.river_at(x, z) {
                if (r.water - r.bed) >= 1 {
                    n += 1;
                    let ground = surface_height(kind, x, z, seed);
                    axis_bands[band_of(ground - r.water)] += 1;
                    let lowest_bank = [
                        (BANK_OFFSET, 0),
                        (-BANK_OFFSET, 0),
                        (0, BANK_OFFSET),
                        (0, -BANK_OFFSET),
                    ]
                    .iter()
                    .map(|&(dx, dz)| surface_height(kind, x + dx, z + dz, seed))
                    .min()
                    .unwrap_or(ground);
                    bank_bands[band_of(lowest_bank - r.water)] += 1;
                }
            }
            x += step;
        }
        z += step;
    }
    println!("\n=== {kind:?}: {side}x{side}, paso {step}: {n} muestras de cauce ===");
    println!(
        "{:<26} {:>10} {:>18}",
        "suelo natural - lámina", "en el eje", "orilla más baja a 32"
    );
    let denom = n.max(1) as f64;
    for (i, b) in BANDS.iter().enumerate() {
        println!(
            "{:<26} {:>9.2} % {:>17.2} %",
            b.2,
            axis_bands[i] as f64 * 100.0 / denom,
            bank_bands[i] as f64 * 100.0 / denom
        );
    }
}
