//! CONTRATO DE BIOMAS (F13-P6a) — **archivo nuevo**.
//!
//! Congela el catálogo de biomas y `biome_at` sobre una rejilla fija de **64×64×33** muestras
//! (incluye `y` negativa) para las semillas del proyecto, y fija con pruebas independientes
//! las propiedades que la spec §8.2 exige: determinismo en dos corridas, entre hilos y sin
//! depender del orden de carga; cobertura de los 14 biomas; parches de tamaño razonable;
//! transiciones sin escalón de altura; y que los **mundos existentes no cambian**.
//!
//! **No edita ningún contrato existente** (AGENTS §4.1): `contrato_paleta`,
//! `contrato_mesher`, `contrato_vertices`, `contrato_ids_por_seccion` y
//! `contrato_mundo_vertical` siguen congelando su comportamiento y sus goldens no se tocan.
//!
//! Los goldens se generan con el ejemplo oficial y **no se editan a mano**:
//!
//! ```text
//! cargo run --release -p vx-core --example golden_biomas
//! ```
//!
//! Si cambia el clima, el catálogo o la clasificación, este archivo falla: es el aviso de que
//! el mundo cambió y hay que subir `gen_version` (WorldKind::VerticalBiomes usa 9, ADR-011 G2) y
//! regenerar el golden con el ejemplo, **no "arreglar" el test**.

use std::collections::{BTreeMap, BTreeSet};

use vx_core::gen::biome::{self, BiomeId};
use vx_core::gen::biomes::ColumnPlan;
use vx_core::gen::{self, vertical, WorldKind};

/// Ancho de la rejilla de muestreo (x).
const GRID_X: i32 = 64;
/// Alto de la rejilla de muestreo (y): 33 muestras separadas 32 bloques, de -256 a 768.
const GRID_Y: i32 = 33;
/// Fondo de la rejilla de muestreo (z).
const GRID_Z: i32 = 64;

/// Hash FNV-1a de la rejilla de `biome_at` (misma familia que los demás contratos).
fn grid_hash(kind: WorldKind, seed: u32) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for k in 0..GRID_Y {
        let y = vertical::MIN_Y + k * 32;
        for j in 0..GRID_Z {
            for i in 0..GRID_X {
                let biome = biome::biome_at(kind, seed, i - 32, y, j - 32);
                hash ^= u64::from(biome.as_u8());
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    hash
}

/// (mundo, semilla) -> hash de la rejilla de biomas. Regenerado con `golden_biomas`.
///
/// `Vertical` y `VerticalBiomes` comparten **la función de bioma** a propósito (el catálogo
/// depende del clima y de la banda de altura, no del contenido del mundo); lo que cambia entre
/// ellos es la generación, y eso lo vigilan `contrato_mundo_vertical` y la última prueba de
/// este archivo.
const GOLDEN: &[(WorldKind, u32, u64)] = &[
    (WorldKind::VerticalBiomes, 20261027, 0xdbaf_9655_82d3_a325),
    (WorldKind::VerticalBiomes, 7, 0x9c19_ee96_8d96_6325),
    (WorldKind::Vertical, 20261027, 0xdbaf_9655_82d3_a325),
    (WorldKind::Plain, 20261027, 0x4614_dceb_43e1_8325),
];

#[test]
fn el_catalogo_de_biomas_es_el_de_la_decision_d13_7() {
    assert_eq!(BiomeId::COUNT, 14, "10-12 de superficie + 2 subterráneos");
    let underground = BiomeId::ALL.iter().filter(|b| b.is_underground()).count();
    assert_eq!(underground, 2);
    assert_eq!(BiomeId::COUNT - underground, 12);
    // Ids estables (el orden es parte del contrato: es lo que se hashea).
    for (index, biome) in BiomeId::ALL.iter().enumerate() {
        assert_eq!(biome.as_u8() as usize, index);
        assert_eq!(BiomeId::from_u8(biome.as_u8()), Some(*biome));
    }
    assert_eq!(BiomeId::Meadow.as_u8(), 0);
    assert_eq!(BiomeId::Ocean.as_u8(), 11);
    assert_eq!(BiomeId::CaveLimestone.as_u8(), 12);
    assert_eq!(BiomeId::DeepCavern.as_u8(), 13);
    // El mundo de biomas usa el rango de P2 y una versión de generación propia.
    assert_eq!(WorldKind::VerticalBiomes.sections_high(), 33);
    assert_eq!(WorldKind::VerticalBiomes.sy_min(), vertical::SY_MIN);
    assert_eq!(WorldKind::VerticalBiomes.min_y(), vertical::MIN_Y);
    assert_eq!(WorldKind::VerticalBiomes.max_y(), vertical::MAX_Y);
    assert_eq!(
        vx_core::world::gen_version_of(WorldKind::VerticalBiomes),
        vx_core::world::GEN_VERSION_BIOMES
    );
    assert_ne!(
        vx_core::world::GEN_VERSION_BIOMES,
        vx_core::world::GEN_VERSION_VERTICAL
    );
}

#[test]
fn los_hashes_de_biomas_son_estables() {
    for &(kind, seed, esperado) in GOLDEN {
        assert_eq!(
            grid_hash(kind, seed),
            esperado,
            "el bioma cambió en {kind:?} seed={seed}"
        );
    }
}

#[test]
fn el_bioma_no_depende_del_orden_de_lectura_ni_de_la_seccion() {
    // Mismo resultado leyendo la rejilla en orden natural, en orden invertido y "por
    // secciones" (bloques de 32), que es como la recorre el streamer.
    let seed = 20261027;
    let sample =
        |x: i32, y: i32, z: i32| biome::biome_at(WorldKind::VerticalBiomes, seed, x, y, z).as_u8();
    let mut natural = Vec::new();
    for k in 0..GRID_Y {
        for j in 0..GRID_Z {
            for i in 0..GRID_X {
                natural.push(sample(i - 32, vertical::MIN_Y + k * 32, j - 32));
            }
        }
    }
    let mut inverted = vec![0u8; natural.len()];
    for k in (0..GRID_Y).rev() {
        for j in (0..GRID_Z).rev() {
            for i in (0..GRID_X).rev() {
                let index = (k * GRID_Z * GRID_X + j * GRID_X + i) as usize;
                inverted[index] = sample(i - 32, vertical::MIN_Y + k * 32, j - 32);
            }
        }
    }
    assert_eq!(natural, inverted);
    // Por secciones: recorrer x/z en bloques de 32 (como el streamer) da el mismo resultado.
    let mut by_section = vec![0u8; natural.len()];
    for k in 0..GRID_Y {
        for sz in 0..GRID_Z / 32 {
            for sx in 0..GRID_X / 32 {
                for lz in 0..32 {
                    for lx in 0..32 {
                        let (i, j) = (sx * 32 + lx, sz * 32 + lz);
                        by_section[(k * GRID_Z * GRID_X + j * GRID_X + i) as usize] =
                            sample(i - 32, vertical::MIN_Y + k * 32, j - 32);
                    }
                }
            }
        }
    }
    assert_eq!(
        natural, by_section,
        "el bioma no puede depender del tamaño de banda"
    );
}

#[test]
fn el_bioma_es_igual_en_ocho_hilos_y_en_dos_corridas() {
    let seed = 20261027;
    let count = (GRID_X * GRID_Z * 8) as usize;
    let sample = |n: usize| -> u8 {
        let i = (n as i32) % GRID_X;
        let j = ((n as i32) / GRID_X) % GRID_Z;
        let layer = (n as i32) / (GRID_X * GRID_Z);
        biome::biome_at(
            WorldKind::VerticalBiomes,
            seed,
            i - 32,
            vertical::MIN_Y + layer * 37,
            j - 32,
        )
        .as_u8()
    };
    let serial: Vec<u8> = (0..count).map(sample).collect();
    let serial_again: Vec<u8> = (0..count).map(sample).collect();
    assert_eq!(serial, serial_again, "dos corridas distintas");
    let mut parallel = vec![0u8; count];
    std::thread::scope(|scope| {
        for (index, chunk) in parallel.chunks_mut(count.div_ceil(8)).enumerate() {
            let base = index * chunk.len();
            scope.spawn(move || {
                for (offset, slot) in chunk.iter_mut().enumerate() {
                    *slot = sample(base + offset);
                }
            });
        }
    });
    assert_eq!(serial, parallel, "el bioma depende del hilo");
}

#[test]
fn los_catorce_biomas_aparecen_en_las_semillas_de_prueba() {
    for seed in [20261027u32, 7, 424242] {
        let mut seen = BTreeSet::new();
        for i in 0..4000i32 {
            // x, z e y derivan de i con multiplicadores coprimos para que el muestreo no
            // siga una recta en el plano del clima (si no, no cubriría el catálogo).
            let y = vertical::MIN_Y + (i * 213) % (vertical::MAX_Y - vertical::MIN_Y);
            let x = (i.wrapping_mul(7919)) % 30_000 - 15_000;
            let z = (i.wrapping_mul(104_729)) % 30_000 - 15_000;
            let biome = biome::biome_at(WorldKind::VerticalBiomes, seed, x, y, z);
            seen.insert(biome);
        }
        assert_eq!(
            seen.len(),
            BiomeId::COUNT,
            "seed {seed}: faltan biomas: {:?}",
            BiomeId::ALL
                .iter()
                .filter(|b| !seen.contains(b))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn los_parches_son_grandes_y_no_hay_ruido_por_columna() {
    // Rejilla de 512 × 512 muestras con paso 12 (cubre 6 144 × 6 144 columnas a altura de clima,
    // escalado al clima v2 por ADR-011 §3.2): el bioma **primario** forma parches grandes y el
    // área dominada por parches diminutos (fronteras) es pequeña.
    const N: usize = 512;
    const STEP: i32 = 12;
    let seed = 20261027;
    let mut labels = vec![0u8; N * N];
    let mut counts: BTreeMap<u8, usize> = BTreeMap::new();
    for j in 0..N {
        for i in 0..N {
            let biome = biome::biome_at(
                WorldKind::VerticalBiomes,
                seed,
                (i as i32 - N as i32 / 2) * STEP,
                420,
                (j as i32 - N as i32 / 2) * STEP,
            );
            labels[j * N + i] = biome.as_u8();
            *counts.entry(biome.as_u8()).or_default() += 1;
        }
    }
    assert!(
        counts.len() >= 6,
        "solo {} biomas a altura de clima: {counts:?}",
        counts.len()
    );
    // Ningún bioma de clima puede tapar casi todo el mapa (mundo monótono).
    let biggest = *counts.values().max().expect("hay biomas");
    assert!(
        biggest * 100 < N * N * 85,
        "un bioma ocupa el {} % de la ventana de 512 columnas",
        biggest * 100 / (N * N)
    );

    // Parches por inundación (4-vecindad).
    let mut seen = vec![false; labels.len()];
    let mut sizes = Vec::new();
    for start in 0..labels.len() {
        if seen[start] {
            continue;
        }
        let label = labels[start];
        let mut stack = vec![start];
        seen[start] = true;
        let mut size = 0usize;
        while let Some(pos) = stack.pop() {
            size += 1;
            let (x, y) = (pos % N, pos / N);
            for (dx, dy) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
                let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                if !(0..N as i32).contains(&nx) || !(0..N as i32).contains(&ny) {
                    continue;
                }
                let at = ny as usize * N + nx as usize;
                if !seen[at] && labels[at] == label {
                    seen[at] = true;
                    stack.push(at);
                }
            }
        }
        sizes.push(size);
    }
    sizes.sort_unstable();
    let largest = *sizes.last().expect("hay parches");
    assert!(
        largest >= 2_000,
        "el parche mayor mide {largest} columnas (demasiado fragmentado)"
    );
    let tiny_area: usize = sizes.iter().filter(|size| **size < 16).sum();
    assert!(
        tiny_area * 100 <= N * N * 8,
        "el {} % del área está en parches de < 16 columnas (moteado)",
        tiny_area * 100 / (N * N)
    );
}

#[test]
fn las_transiciones_no_dan_escalones_de_altura() {
    // El relieve de biomas es continuo: a lo largo de filas que cruzan fronteras de bioma, el
    // salto de altura entre columnas contiguas se mantiene pequeño en casi todos los pasos
    // (los acantilados heredados de Paisaje son la excepción declarada).
    let seed = 20261027;
    let mut deltas: Vec<i32> = Vec::new();
    for sz in [-9i32, -4, 0, 3, 8] {
        let plan = ColumnPlan::build(0, sz, seed);
        let heights: Vec<i32> = (0..32).map(|lx| plan.ground_at(lx, 16)).collect();
        for pair in heights.windows(2) {
            deltas.push((pair[1] - pair[0]).abs());
        }
    }
    deltas.sort_unstable();
    let steps = deltas.len();
    assert!(steps > 100);
    let percentile = |p: usize| deltas[(steps - 1) * p / 100];
    let worst = *deltas.last().expect("hay pasos");
    // La mediana y el p95 son pequeños: el bioma no levanta escalones. El máximo puede ser
    // un acantilado de Paisaje o una terraza de badlands (9 bloques a propósito).
    assert!(
        percentile(50) <= 4,
        "mediana de salto {} bloques",
        percentile(50)
    );
    assert!(
        percentile(95) <= 10,
        "p95 de salto {} bloques",
        percentile(95)
    );
    assert!(worst <= 26, "salto máximo {worst} bloques");
}

#[test]
fn los_mundos_existentes_no_cambian() {
    // F13-P6a solo añade contenido en un `WorldKind` nuevo: los hashes de los mundos que ya
    // existían se comprueban contra `contrato_paleta`/`contrato_mundo_vertical` (protegidos).
    // Aquí se comprueba que `Vertical` y `VerticalBiomes` **no generan lo mismo** (misma
    // función de bioma, distinto contenido) y que el vertical de P2 no usa materiales nuevos.
    let hash_section = |kind: WorldKind| -> u64 {
        let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
        for sy in [7, 10, 12, -8, 2] {
            let section = gen::generate_section(kind, 2, sy, 3, 20261027);
            for y in 0..vx_core::SEC {
                for z in 0..vx_core::SEC {
                    for x in 0..vx_core::SEC {
                        hash ^= u64::from(section.get(x, y, z));
                        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                    }
                }
            }
        }
        hash
    };
    assert_ne!(
        hash_section(WorldKind::Vertical),
        hash_section(WorldKind::VerticalBiomes),
        "el mundo de biomas no puede ser byte a byte el de P2"
    );
    let mut materials = BTreeSet::new();
    for sy in vertical::SY_MIN..=vertical::SY_MAX {
        let section = gen::generate_section(WorldKind::Vertical, 2, sy, 3, 20261027);
        for &id in section.palette() {
            materials.insert(vx_core::material_of(id));
        }
    }
    for material in [17u8, 18, 19, 20, 21, 29, 40, 41] {
        assert!(
            !materials.contains(&material),
            "el mundo Vertical de P2 usa el material de bioma {material}"
        );
    }
}
