//! El mundo con Paisaje usa la misma generación por secciones, guardado y red de F9.

use vx_core::gen::biome::{world_biome_at, ScenicBiome, WorldBiome};
use vx_core::gen::biomes::ColumnPlan;
use vx_core::gen::hydro::grid::GridParams;
use vx_core::gen::hydro::network::{NetworkParams, FP_SCALE};
use vx_core::gen::{generate_section_with, HydroLayer, RiverNetwork, WorldKind};
use vx_core::save::EditLog;
use vx_core::world::WorldSpec;
use vx_core::{AIR, SEC, WATER};

const SEED: u32 = 20261027;
const KIND: WorldKind = WorldKind::VerticalScenic;
const SIDE: i32 = SEC as i32;

#[test]
fn los_seis_biomas_aparecen_en_el_mismo_mundo_y_en_el_plan_de_columnas() {
    let catalog: Vec<_> = WorldBiome::catalog(KIND).collect();
    assert_eq!(catalog.len(), 20);
    assert_eq!(WorldBiome::catalog(WorldKind::VerticalBiomes).count(), 14);
    let mut seen = [false; 6];
    for sz in -100..=100 {
        for sx in -100..=100 {
            let [x, z] = [sx * SIDE + 16, sz * SIDE + 16];
            let WorldBiome::Scenic(biome) = world_biome_at(KIND, SEED, x, 450, z) else {
                continue;
            };
            let index = biome as usize - ScenicBiome::ArchCoast as usize;
            if seen[index] {
                continue;
            }
            let plan = ColumnPlan::build_scenic(sx, sz, SEED, None);
            assert_eq!(plan.world_biome_at(16, 16), WorldBiome::Scenic(biome));
            let east = ColumnPlan::build_scenic(sx + 1, sz, SEED, None);
            for lz in 0..SIDE {
                for lx in SIDE - 1..=SIDE {
                    assert_eq!(
                        (plan.ground_at(lx, lz), plan.water_at(lx, lz)),
                        (east.ground_at(lx - SIDE, lz), east.water_at(lx - SIDE, lz)),
                        "costura en {biome:?} ({sx},{sz})"
                    );
                }
            }
            seen[index] = true;
            if seen.iter().all(|&found| found) {
                return;
            }
        }
    }
    panic!("biomas sin generar: {seen:?}");
}

#[test]
fn los_rios_cruzan_paisaje_con_fondo_solido_y_sin_subir_aguas_abajo() {
    let params = NetworkParams {
        grid: GridParams {
            cell: 64,
            size: 128,
        },
        ..NetworkParams::default()
    };
    let single = RiverNetwork::bake_with_threads(KIND, SEED, params, 1);
    let parallel = RiverNetwork::bake_with_threads(KIND, SEED, params, 4);
    assert_eq!(single.hash(), parallel.hash());
    assert!(single.stats().live_rivers > 0, "red vacía");
    let mut verified = 0;
    for point in single.live_points() {
        if let Some(next) = point.downstream {
            assert!(point.water >= single.live_points()[next as usize].water);
        }
        let [x, z] = [
            point.x_fp.div_euclid(FP_SCALE),
            point.z_fp.div_euclid(FP_SCALE),
        ];
        if verified >= 8 || !matches!(world_biome_at(KIND, SEED, x, 450, z), WorldBiome::Scenic(_))
        {
            continue;
        }
        let Some(sample) = single.river_at(x, z) else {
            continue;
        };
        let (sx, sz) = (x.div_euclid(SIDE), z.div_euclid(SIDE));
        let (lx, lz) = (x.rem_euclid(SIDE), z.rem_euclid(SIDE));
        let plan = ColumnPlan::build_scenic(sx, sz, SEED, Some(&single));
        let ground = plan.ground_at(lx, lz);
        assert!(ground <= sample.bed);
        assert!(plan.water_at(lx, lz) >= sample.water);
        let sy = ground.div_euclid(SIDE);
        let direct = generate_section_with(KIND, sx, sy, sz, SEED, Some(&single));
        let floor = direct.get(lx as usize, ground.rem_euclid(SIDE) as usize, lz as usize);
        assert_ne!(floor, AIR, "el cauce no puede tener aire debajo del agua");
        assert_ne!(floor, WATER, "el fondo del cauce debe ser sólido");
        assert_eq!(
            direct.get(lx as usize, ground.rem_euclid(SIDE) as usize, lz as usize),
            plan.section(sy)
                .get(lx as usize, ground.rem_euclid(SIDE) as usize, lz as usize)
        );
        verified += 1;
    }
    assert_eq!(verified, 8, "faltan cauces de prueba en biomas de Paisaje");
    let original = WorldSpec::with_hydro(WorldKind::VerticalBiomes, SEED, Some(&single)).key();
    let scenic = WorldSpec::with_hydro(KIND, SEED, Some(&single)).key();
    assert_ne!(original.gen_version(), scenic.gen_version());
    let bytes = EditLog::new(scenic).encode();
    assert!(EditLog::decode(&bytes, &scenic).is_ok());
    assert!(EditLog::decode(&bytes, &original).is_err());
}
