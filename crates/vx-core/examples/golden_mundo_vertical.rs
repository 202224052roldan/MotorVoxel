//! Imprime los hashes del mundo Vertical para congelarlos en \`contrato_mundo_vertical\`.
//!
//! Uso (desde la raíz del repo):
//!
//! \`\`\`text
//! cargo run --release -p vx-core --example golden_mundo_vertical
//! \`\`\`
//!
//! Imprime una línea por caso con el hash del id (lo que congela el contrato) y el hash
//! por material (documentación: demuestra que el estado 0 del id no cambia nada). También
//! resume rango, fondo, superficie y materiales para que el contrato pueda citarlo.
use vx_core::gen::vertical::{
    self, ColumnPlan, BEDROCK_LAYERS, MAX_TERRAIN, MAX_Y, MIN_Y, SEA_LEVEL, SECTIONS_HIGH, SY_MAX,
    SY_MIN,
};
use vx_core::gen::{generate_section, WorldKind};
use vx_core::{material_of, Section, AIR, ROCK, SEC};

fn hash_bloques(s: &Section, solo_material: bool) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for y in 0..SEC {
        for z in 0..SEC {
            for x in 0..SEC {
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
    println!("// rango: sy {SY_MIN}..={SY_MAX} ({SECTIONS_HIGH} secciones), y {MIN_Y}..={MAX_Y}");
    println!(
        "// nivel del mar {SEA_LEVEL}, relieve 32..={MAX_TERRAIN}, fondo no minable en {MIN_Y}..={}",
        MIN_Y + BEDROCK_LAYERS - 1
    );
    println!("// semilla | sx | sz | sy | hash del id | hash por material");
    // Columnas elegidas por su relieve: (0,0) es tierra media (suelo ~340), (-15,14) es la
    // superficie más baja del muestreo (océano, ~89) y (-4,24) la más alta (~779).
    let cases: &[(u32, i32, i32, &[i32])] = &[
        (20261027, 0, 0, &[-8, -1, 7, 10, 12, 24]),
        (20261027, -15, 14, &[-8, 2, 3, 24]),
        (20261027, -4, 24, &[23, 24]),
        (7, 0, 0, &[-8, -1, 7, 10, 12, 24]),
        (7, -15, 14, &[-8, 2, 3, 24]),
        (7, -4, 24, &[23, 24]),
    ];
    for &(seed, sx, sz, sies) in cases {
        for &sy in sies {
            let s = generate_section(WorldKind::Vertical, sx, sy, sz, seed);
            println!(
                "    ({seed}, {sx}, {sz}, {sy}, {:#018x}), // material {:#018x}",
                hash_bloques(&s, false),
                hash_bloques(&s, true)
            );
        }
    }

    // Resumen verificable de las propiedades que congela el contrato.
    println!("--- propiedades ---");
    let seed = 20261027u32;
    let mut materials: Vec<u8> = Vec::new();
    let mut min_ground = i32::MAX;
    let mut max_ground = i32::MIN;
    let mut air_below_neg = 0usize;
    let mut bedrock_ok = true;
    let mut air_above_ok = true;
    let mut non_uniform = 0usize;
    let mut total = 0usize;
    for &(sx, sz) in &[
        (0i32, 0i32),
        (3, -5),
        (-9, 14),
        (17, 2),
        (-21, -13),
        (-15, 14),
        (-4, 24),
    ] {
        let plan = ColumnPlan::build(sx, sz, seed);
        for lz in [0, 8, 16, 24, 31] {
            for lx in [0, 8, 16, 24, 31] {
                min_ground = min_ground.min(plan.ground_at(lx, lz));
                max_ground = max_ground.max(plan.ground_at(lx, lz));
            }
        }
        for i in 0..SECTIONS_HIGH {
            let sy = vertical::SY_MIN + i;
            let s = plan.section(sy);
            total += 1;
            if !s.is_uniform() {
                non_uniform += 1;
            }
            for &b in s.palette() {
                let m = material_of(b);
                if !materials.contains(&m) {
                    materials.push(m);
                }
            }
            for y in 0..SEC {
                for z in 0..SEC {
                    for x in 0..SEC {
                        let b = s.get(x, y, z);
                        let wy = sy * SEC as i32 + y as i32;
                        if b == AIR && wy < -64 {
                            air_below_neg += 1;
                        }
                        if wy == MIN_Y && b != ROCK {
                            bedrock_ok = false;
                        }
                        if wy > MAX_TERRAIN && b != AIR {
                            air_above_ok = false;
                        }
                    }
                }
            }
        }
    }
    println!("superficie: min {min_ground} max {max_ground}");
    println!(
        "materiales distintos: {} -> {:?}",
        materials.len(),
        materials
    );
    println!("secciones no uniformes: {non_uniform}/{total}");
    println!("celdas de aire bajo y=-64: {air_below_neg}");
    println!(
        "fondo ROCK en {MIN_Y}: {bedrock_ok}; aire por encima de {MAX_TERRAIN}: {air_above_ok}"
    );
}
