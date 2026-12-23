//! Contención del agua de `VerticalScenic`: ninguna celda de agua por encima del mar queda
//! pegada a aire a cielo abierto, ni con aire justo debajo. Se muestrean los seis biomas de
//! Paisaje (zonas con lago) y los ríos que los cruzan, con la red de F9 aplicada.

use std::collections::BTreeMap;

use vx_core::gen::biome::{world_biome_at, ScenicBiome, WorldBiome};
use vx_core::gen::biomes::ColumnPlan;
use vx_core::gen::hydro::grid::GridParams;
use vx_core::gen::hydro::network::{NetworkParams, FP_SCALE, RIVER_THRESHOLD};
use vx_core::gen::{self, HydroLayer, RiverNetwork, WorldKind};
use vx_core::{material_id, Section, AIR, WATER};

const SEED: u32 = 20261027;
const KIND: WorldKind = WorldKind::VerticalScenic;
/// Columnas de secciones por etiqueta (seis biomas de zona y seis de río).
const SAMPLES_PER_LABEL: usize = 3;
/// Secciones donde el revisor midió muros de agua en `c9ce34a`: se vigilan siempre, además de
/// la muestra general.
const KNOWN: [(&str, i32, i32); 5] = [
    ("zona/pilares flotantes", 51, -114),
    ("zona/mesetas escalonadas", 36, -112),
    ("zona/región de cuencas", 57, -117),
    ("rio/pilares flotantes", -59, 57),
    ("rio/costa de farallones", -205, -106),
];
/// Alto máximo sobre el mar que se recorre (el lago más alto queda muy por debajo).
const SKY: i32 = 400;
const SIDES: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

/// Columnas generadas bajo demanda, para no pagar los vecinos que no se consultan.
struct World<'a> {
    net: &'a RiverNetwork,
    columns: BTreeMap<(i32, i32), Vec<Section>>,
}

impl World<'_> {
    fn get(&mut self, x: i32, y: i32, z: i32) -> u16 {
        let net = self.net;
        let column = self
            .columns
            .entry((x.div_euclid(32), z.div_euclid(32)))
            .or_insert_with(|| {
                gen::generate_column_with(KIND, x.div_euclid(32), z.div_euclid(32), SEED, Some(net))
            });
        let index = y.div_euclid(32) - KIND.sy_min();
        if index < 0 || index as usize >= column.len() {
            return material_id(AIR) as u16;
        }
        material_id(column[index as usize].get(
            x.rem_euclid(32) as usize,
            y.rem_euclid(32) as usize,
            z.rem_euclid(32) as usize,
        )) as u16
    }
}

#[derive(Default)]
struct Tally {
    columns: usize,
    water: usize,
    open: usize,
    air_below: usize,
    examples: Vec<String>,
}

/// ¿Tiene la sección alguna columna con agua por encima del mar?
fn has_lake(sx: i32, sz: i32) -> bool {
    let plan = ColumnPlan::build_scenic(sx, sz, SEED, None);
    (0..32).any(|lz| (0..32).any(|lx| plan.water_at(lx, lz) > KIND.sea_level()))
}

/// Muestras `(etiqueta, sx, sz)`: ríos vivos sobre el mar y zonas de cada bioma de Paisaje.
fn samples(net: &RiverNetwork) -> Vec<(String, i32, i32)> {
    let sea = KIND.sea_level();
    let mut taken: Vec<(String, i32, i32)> = Vec::new();
    let mut per: BTreeMap<String, usize> = BTreeMap::new();
    for (label, sx, sz) in KNOWN {
        taken.push((label.to_string(), sx, sz));
        *per.entry(label.to_string()).or_default() += 1;
    }
    let mut push = |label: String, sx: i32, sz: i32, taken: &mut Vec<(String, i32, i32)>| {
        let n = per.entry(label.clone()).or_default();
        if *n < SAMPLES_PER_LABEL && !taken.iter().any(|t| (t.1, t.2) == (sx, sz)) {
            *n += 1;
            taken.push((label, sx, sz));
        }
    };
    for p in net.live_points() {
        let (x, z) = (p.x_fp.div_euclid(FP_SCALE), p.z_fp.div_euclid(FP_SCALE));
        if p.water <= sea + 1 {
            continue;
        }
        let label = match world_biome_at(KIND, SEED, x, 450, z) {
            WorldBiome::Scenic(b) => format!("rio/{}", b.name()),
            WorldBiome::Classic(_) => "rio/clasico".to_string(),
        };
        push(label, x.div_euclid(32), z.div_euclid(32), &mut taken);
    }
    for sz in -120..=120 {
        for sx in -120..=120 {
            if let WorldBiome::Scenic(b) =
                world_biome_at(KIND, SEED, sx * 32 + 16, 450, sz * 32 + 16)
            {
                // Los biomas con lago solo cuentan donde la sección tiene agua sobre el mar.
                let lakes = matches!(
                    b,
                    ScenicBiome::TerracedPlateaus
                        | ScenicBiome::LakeBasins
                        | ScenicBiome::FloatingPillars
                );
                if lakes && !has_lake(sx, sz) {
                    continue;
                }
                push(format!("zona/{}", b.name()), sx, sz, &mut taken);
            }
        }
    }
    taken
}

fn scan(world: &mut World, net: &RiverNetwork, sx: i32, sz: i32, tally: &mut Tally) {
    let sea = KIND.sea_level();
    let (water, air) = (material_id(WATER) as u16, material_id(AIR) as u16);
    tally.columns += 1;
    for lz in 0..32 {
        for lx in 0..32 {
            let (x, z) = (sx * 32 + lx, sz * 32 + lz);
            for y in sea + 1..sea + SKY {
                if world.get(x, y, z) != water {
                    continue;
                }
                tally.water += 1;
                let mut problem = None;
                if world.get(x, y - 1, z) == air {
                    tally.air_below += 1;
                    problem = Some("aire debajo");
                }
                for (dx, dz) in SIDES {
                    if world.get(x + dx, y, z + dz) != air {
                        continue;
                    }
                    // Un vecino de cauce con lámina más baja es un escalón del río, no una fuga.
                    if net.river_at(x + dx, z + dz).is_some_and(|n| y > n.water) {
                        continue;
                    }
                    // Con techo sólido sobre el aire vecino es una cueva, no un derrame visible.
                    if (y + 1..y + 40).all(|yy| world.get(x + dx, yy, z + dz) == air) {
                        tally.open += 1;
                        problem = Some("aire al lado a cielo abierto");
                        break;
                    }
                }
                if let Some(kind) = problem {
                    if tally.examples.len() < 4 {
                        tally.examples.push(format!("({x},{y},{z}) {kind}"));
                    }
                }
            }
        }
    }
}

#[test]
fn el_agua_sobre_el_mar_queda_contenida_en_los_seis_biomas_y_en_sus_rios() {
    let net = RiverNetwork::bake(
        KIND,
        SEED,
        NetworkParams {
            grid: GridParams {
                cell: 64,
                size: 256,
            },
            threshold: RIVER_THRESHOLD,
            ..NetworkParams::default()
        },
    );
    let samples = samples(&net);
    let mut world = World {
        net: &net,
        columns: BTreeMap::new(),
    };
    let mut tallies: BTreeMap<String, Tally> = BTreeMap::new();
    for (label, sx, sz) in &samples {
        scan(
            &mut world,
            &net,
            *sx,
            *sz,
            tallies.entry(label.clone()).or_default(),
        );
    }

    // La muestra cubre los seis biomas, en zona y en río, y no es vacía donde hay lagos.
    for biome in ["costa de arcos", "mesetas escalonadas", "campos de agujas"]
        .into_iter()
        .chain([
            "costa de farallones",
            "región de cuencas",
            "pilares flotantes",
        ])
    {
        for prefix in ["zona", "rio"] {
            assert!(
                tallies.contains_key(&format!("{prefix}/{biome}")),
                "sin muestra de {prefix}/{biome}"
            );
        }
    }
    for biome in [
        "mesetas escalonadas",
        "región de cuencas",
        "pilares flotantes",
    ] {
        assert!(
            tallies[&format!("zona/{biome}")].water > 0,
            "zona/{biome} sin agua sobre el mar: la prueba no mide nada"
        );
    }

    let mut report = String::new();
    for (label, t) in &tallies {
        println!(
            "{label:<34} columnas={:>2} agua_sobre_mar={:>6} abiertas={:>4} aire_debajo={:>3}",
            t.columns, t.water, t.open, t.air_below
        );
        if t.open + t.air_below > 0 {
            report += &format!("{label}: {} {:?}\n", t.open + t.air_below, t.examples);
        }
    }
    assert!(report.is_empty(), "agua sin contener:\n{report}");
}
