//! Medición del relieve y del tamaño de los biomas (G0 de ADR-011).
//!
//! Recorre un cuadrado centrado en el origen, con una muestra cada `PASO` bloques, para los dos
//! mundos verticales (`VerticalBiomes` = Clásico y `VerticalScenic` = Paisaje), y muestra:
//!
//! - **Tierra:** porcentaje del área con superficie por encima del nivel del mar, y reparto de
//!   la tierra por altura sobre el mar.
//! - **Llano:** muestra de tierra cuyo desnivel máximo con los 4 vecinos (a `PASO` bloques) es
//!   `<= PASO / 8` (pendiente 1:8) **y** cuyo relieve local en una ventana de 5 × 5 muestras
//!   (`max - min`) es `<= 8` bloques.
//! - **Suave:** no llana y con desnivel con los vecinos `<= PASO / 2` (pendiente 1:2).
//! - **Empinado:** el resto (pendiente mayor que 1:2). Se mide en el interior de la rejilla
//!   (se descartan 2 muestras de borde).
//! - **Llanura típica:** tamaño medio, ponderado por área, de la zona llana contigua
//!   (4-vecinos) en la que cae un punto al azar: `sum(a^2) / sum(a)` en km².
//! - **Parche de bioma:** componente conexa (4-vecinos) de muestras con el mismo bioma de
//!   superficie (`surface_biome_at`). Se informa del número de parches, la mediana, el parche
//!   típico ponderado por área y el porcentaje de parches menores de 0,05 km². Además, el
//!   informe por bioma (ordenado por área y, a igualdad, por nombre).
//! - **Relieve natural alto:** porcentaje del área con `natural_ground > mar + 120`.
//!
//! Uso (todos los argumentos son opcionales y posicionales):
//!
//! ```text
//! cargo run --release -p vx-core --example terreno_medida -- [LADO_BLOQUES] [PASO] [SEMILLA]
//! ```
//!
//! Valores por defecto: lado 16384, paso 16, semilla 20261027.

use vx_core::gen::biome::{surface_biome_at, BiomeId, WorldBiome};
use vx_core::gen::biomes::natural_ground;
use vx_core::gen::{surface_height, WorldKind};

const DEFAULT_SIDE: i32 = 16384;
const DEFAULT_STEP: i32 = 16;
const DEFAULT_SEED: u32 = 20261027;
const SEA: i32 = vx_core::gen::biome::SEA_LEVEL;

/// Lee el argumento opcional `index`; si falta usa `default`, si no parsea o no cumple
/// `valid` termina con un mensaje claro.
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
            eprintln!("Uso: terreno_medida [LADO_BLOQUES] [PASO] [SEMILLA]");
            std::process::exit(2);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let side: i32 = arg_or(&args, 0, "LADO_BLOQUES", DEFAULT_SIDE, |&v| v > 0);
    let step: i32 = arg_or(&args, 1, "PASO", DEFAULT_STEP, |&v| v > 0);
    let seed: u32 = arg_or(&args, 2, "SEMILLA", DEFAULT_SEED, |_| true);
    if side / step < 5 {
        eprintln!("El lado ({side}) debe contener al menos 5 muestras con el paso {step}.");
        std::process::exit(2);
    }
    for kind in [WorldKind::VerticalBiomes, WorldKind::VerticalScenic] {
        measure(kind, side, step, seed);
    }
}

fn measure(kind: WorldKind, side: i32, step: i32, seed: u32) {
    let n = (side / step) as usize;
    let x0 = -side / 2;
    let mut h = vec![0i32; n * n];
    let mut nat = vec![0f32; n * n];
    let mut b = vec![0u16; n * n];
    // Biomas distintos en orden de aparición (son pocos: búsqueda lineal, sin HashMap).
    let mut biomes: Vec<WorldBiome> = Vec::new();
    for j in 0..n {
        for i in 0..n {
            let (x, z) = (x0 + i as i32 * step, x0 + j as i32 * step);
            h[j * n + i] = surface_height(kind, x, z, seed);
            nat[j * n + i] = natural_ground(x, z, seed);
            let wb = surface_biome_at(kind, seed, [x, z]).expect("vertical");
            let id = match biomes.iter().position(|&e| e == wb) {
                Some(id) => id,
                None => {
                    biomes.push(wb);
                    biomes.len() - 1
                }
            };
            b[j * n + i] = id as u16;
        }
    }
    println!("\n=== {kind:?}: {side}x{side} bloques, paso {step} ===");

    // 1) Altura sobre el mar (tierra).
    let land: Vec<i32> = h
        .iter()
        .copied()
        .filter(|&y| y > SEA)
        .map(|y| y - SEA)
        .collect();
    let total = h.len() as f64;
    println!("tierra {:.1} % del área", land.len() as f64 * 100.0 / total);
    let bins = [(0, 20), (20, 60), (60, 120), (120, 250), (250, 2000)];
    for (lo, hi) in bins {
        let c = land.iter().filter(|&&y| y > lo && y <= hi).count();
        println!(
            "  altura sobre el mar {lo:>3}..{hi:<4}: {:5.1} % de la tierra",
            c as f64 * 100.0 / land.len() as f64
        );
    }

    // 2) Pendiente y llanura.
    let mut flat = 0usize;
    let mut gentle = 0usize;
    let mut steep = 0usize;
    let mut land_n = 0usize;
    let mut flat_mask = vec![0u16; n * n];
    for j in 2..n - 2 {
        for i in 2..n - 2 {
            let y = h[j * n + i];
            if y <= SEA {
                continue;
            }
            land_n += 1;
            let d = [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .map(|&(di, dj)| {
                    (h[(j as i32 + dj) as usize * n + (i as i32 + di) as usize] - y).abs()
                })
                .max()
                .unwrap_or(0);
            let (mut lo, mut hi) = (i32::MAX, i32::MIN);
            for dj in -2..=2i32 {
                for di in -2..=2i32 {
                    let v = h[(j as i32 + dj) as usize * n + (i as i32 + di) as usize];
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
            if d * 8 <= step && hi - lo <= 8 {
                flat += 1;
                flat_mask[j * n + i] = 1;
            } else if d * 2 <= step {
                gentle += 1;
            } else {
                steep += 1;
            }
        }
    }
    let pct = |c: usize| c as f64 * 100.0 / land_n as f64;
    println!(
        "llano {:.1} % | suave {:.1} % | empinado (>1:2) {:.1} %  (de la tierra)",
        pct(flat),
        pct(gentle),
        pct(steep)
    );
    let (comps, _) = components(&flat_mask, n, |v| v == 1);
    report_patches("llanuras (zonas llanas contiguas)", &comps, step);

    // 3) Relieve natural alto.
    let mountains = nat.iter().filter(|&&g| g > (SEA + 120) as f32).count();
    println!(
        "relieve natural > mar+120: {:.1} % del área",
        mountains as f64 * 100.0 / total
    );

    // 4) Parches de bioma.
    let (comps, labels) = components(&b, n, |_| true);
    report_patches("parches de bioma (todos)", &comps, step);
    let climate_comps: Vec<usize> = comps
        .iter()
        .zip(labels.iter())
        .filter(|(_, &id)| {
            !matches!(
                biomes[id as usize],
                WorldBiome::Classic(BiomeId::Ocean | BiomeId::Coast)
            )
        })
        .map(|(&area, _)| area)
        .collect();
    report_patches(
        "parches climáticos (sin océano ni costa)",
        &climate_comps,
        step,
    );
    let mut per_biome = vec![(0usize, 0usize, 0f64); biomes.len()]; // (área, parches, sum(a²))
    for (&area, &id) in comps.iter().zip(labels.iter()) {
        let slot = &mut per_biome[id as usize];
        slot.0 += area;
        slot.1 += 1;
        slot.2 += (area as f64) * (area as f64);
    }
    let mut rows: Vec<(usize, usize, f64, &'static str)> = per_biome
        .iter()
        .zip(biomes.iter())
        .filter(|(e, _)| e.1 > 0)
        .map(|(e, wb)| (e.0, e.1, e.2 / e.0 as f64, wb.name()))
        .collect();
    // Por área descendente; a igualdad, por nombre (orden estable).
    rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.3.cmp(b.3)));
    let cell_km2 = (step as f64) * (step as f64) / 1.0e6;
    for (area, count, typ_cells, name) in rows {
        println!(
            "  {:<22} {:5.1} % del área, {:5} parches, parche medio {:6.3} km², típico {:6.2} km²",
            name,
            area as f64 * 100.0 / total,
            count,
            area as f64 * cell_km2 / count as f64,
            typ_cells * cell_km2
        );
    }
}

/// Componentes conexas (4-vecinos) de celdas con el mismo valor que cumplen `keep`.
/// Devuelve (área en celdas por componente, valor de la componente), en orden de barrido.
fn components(v: &[u16], n: usize, keep: impl Fn(u16) -> bool) -> (Vec<usize>, Vec<u16>) {
    let mut seen = vec![false; v.len()];
    let mut areas = Vec::new();
    let mut labels = Vec::new();
    let mut stack = Vec::new();
    for start in 0..v.len() {
        if seen[start] || !keep(v[start]) {
            continue;
        }
        let val = v[start];
        seen[start] = true;
        stack.push(start);
        let mut area = 0;
        while let Some(c) = stack.pop() {
            area += 1;
            let (i, j) = (c % n, c / n);
            let mut push = |k: usize| {
                if !seen[k] && v[k] == val {
                    seen[k] = true;
                    stack.push(k);
                }
            };
            if i > 0 {
                push(c - 1);
            }
            if i + 1 < n {
                push(c + 1);
            }
            if j > 0 {
                push(c - n);
            }
            if j + 1 < n {
                push(c + n);
            }
        }
        areas.push(area);
        labels.push(val);
    }
    (areas, labels)
}

/// Resumen de un conjunto de parches: número, mediana, tamaño típico ponderado y % pequeños.
fn report_patches(what: &str, areas: &[usize], step: i32) {
    if areas.is_empty() {
        println!("{what}: ninguno");
        return;
    }
    let cell_km2 = (step as f64) * (step as f64) / 1.0e6;
    let total: usize = areas.iter().sum();
    let mut sorted = areas.to_vec();
    sorted.sort_unstable();
    let median = sorted[sorted.len() / 2] as f64 * cell_km2;
    let weighted: f64 =
        areas.iter().map(|&a| (a * a) as f64).sum::<f64>() / total as f64 * cell_km2;
    let small = areas
        .iter()
        .filter(|&&a| (a as f64 * cell_km2) < 0.05)
        .count();
    println!(
        "{what}: {} parches, mediana {:.3} km², parche típico donde estás {:.2} km², {:.0} % son < 0,05 km²",
        areas.len(),
        median,
        weighted,
        small as f64 * 100.0 / areas.len() as f64
    );
}
