//! Pruebas del catálogo de biomas y del clima entero (F13-P6a).

use super::*;

#[test]
fn el_bioma_de_superficie_coincide_con_el_plan_generado() {
    use crate::gen::biomes::ColumnPlan;

    let seed = 20261027;
    let size = crate::SEC as i32;
    for kind in [WorldKind::VerticalBiomes, WorldKind::VerticalScenic] {
        // Bordes donde el relieve cambia la cota, costa, cuenca y terreno bajo el mar.
        for [x, z] in [[232i32, 512i32], [512, -176], [136, 80], [-64, 280], [0, 0]] {
            let (sx, sz) = (x.div_euclid(size), z.div_euclid(size));
            let plan = if kind == WorldKind::VerticalScenic {
                ColumnPlan::build_scenic(sx, sz, seed, None)
            } else {
                ColumnPlan::build(sx, sz, seed)
            };
            let expected = plan.world_biome_at(x.rem_euclid(size), z.rem_euclid(size));
            assert_eq!(surface_biome_at(kind, seed, [x, z]), Some(expected));
        }
    }
}

#[test]
fn find_biome_devuelve_la_muestra_mas_cercana_al_origen_dado() {
    const RADIUS: i32 = 256;
    let seed = 20261027;
    for (kind, origin, target) in [
        (
            WorldKind::VerticalBiomes,
            [504, 640],
            WorldBiome::Classic(BiomeId::Taiga),
        ),
        (
            WorldKind::VerticalScenic,
            [480, 160],
            WorldBiome::Scenic(ScenicBiome::SpireFields),
        ),
    ] {
        let offsets = (-RADIUS..=RADIUS).step_by(8);
        let expected = offsets
            .clone()
            .flat_map(|dx| offsets.clone().map(move |dz| (dx, dz)))
            .filter_map(|(dx, dz)| {
                let distance_sq = dx * dx + dz * dz;
                let point = [origin[0] + dx, origin[1] + dz];
                (distance_sq <= RADIUS * RADIUS
                    && surface_biome_at(kind, seed, point) == Some(target))
                .then_some((distance_sq, point))
            })
            .min()
            .unwrap_or_else(|| {
                let sample = find_biome(kind, seed, target, origin, 8192);
                panic!("sin muestra {target:?} cerca de {origin:?}; find_biome(8192)={sample:?}")
            });
        assert!(expected.0 > 0);
        assert_eq!(
            find_biome(kind, seed, target, origin, RADIUS),
            Some(expected.1)
        );
        assert_eq!(find_biome(kind, seed, target, origin, 0), None);
        assert_eq!(
            find_biome(kind, seed, target, expected.1, 0),
            Some(expected.1)
        );
    }
}

#[test]
fn find_biome_rechaza_biomas_ajenos_al_mundo_y_radios_invalidos() {
    let kind = WorldKind::VerticalBiomes;
    let seed = 20261027;
    let meadow = WorldBiome::Classic(BiomeId::Meadow);
    assert_eq!(find_biome(kind, seed, meadow, [0, 0], -1), None);
    assert_eq!(find_biome(kind, seed, meadow, [i32::MAX, 0], 32), None);
    assert_eq!(
        find_biome(WorldKind::Vertical, seed, meadow, [0, 0], 32),
        None
    );
    for target in [
        WorldBiome::Scenic(ScenicBiome::ArchCoast),
        WorldBiome::Classic(BiomeId::CaveLimestone),
    ] {
        assert_eq!(find_biome(kind, seed, target, [0, 0], 32), None);
    }
}
use std::collections::BTreeSet;

#[test]
fn el_catalogo_es_cerrado_y_estable() {
    assert_eq!(BiomeId::COUNT, 14);
    let mut ids = BTreeSet::new();
    for (index, biome) in BiomeId::ALL.iter().enumerate() {
        assert_eq!(biome.as_u8() as usize, index);
        assert_eq!(BiomeId::from_u8(biome.as_u8()), Some(*biome));
        assert!(ids.insert(biome.as_u8()));
        assert!(!biome.name().is_empty());
    }
    assert_eq!(BiomeId::from_u8(14), None);
    // 12 de superficie + 2 subterráneos (D13-7 opción A).
    let underground = BiomeId::ALL.iter().filter(|b| b.is_underground()).count();
    assert_eq!(underground, 2);
    assert_eq!(BiomeId::COUNT - underground, 12);
}

#[test]
fn el_clima_es_determinista_y_cambia_con_la_posicion() {
    for seed in [20261027u32, 7] {
        for &(x, z) in &[(0, 0), (-1000, 500), (12_345, -67_890)] {
            let a = climate_at(seed, x, z);
            assert_eq!(a, climate_at(seed, x, z));
        }
    }
    // Dos columnas lejanas no comparten clima exacto (si no, el clima no existiría).
    let a = climate_at(20261027, 0, 0);
    let b = climate_at(20261027, 4096, 4096);
    assert!(a != b, "el clima no varía en 4 096 bloques");
    // El clima satura en los polos (se acota a 0..=65535 a propósito: una región polar es
    // fría entera), así que se comprueba que hay **de todo**: valores intermedios, fríos y
    // cálidos. Un clima que nunca sale del centro haría un mundo de un solo bioma.
    let mut lows = 0;
    let mut highs = 0;
    let mut middle = 0;
    for i in 0..400 {
        let climate = climate_at(20261027, i * 37, i * 91);
        if climate.temperature < 16_384 {
            lows += 1;
        } else if climate.temperature > 49_152 {
            highs += 1;
        } else {
            middle += 1;
        }
    }
    assert!(
        lows > 10 && highs > 10 && middle > 10,
        "el clima no cubre frío, templado y calor: {lows}/{middle}/{highs}"
    );
}

#[test]
fn el_bioma_no_depende_del_hilo_ni_del_orden() {
    let seed = 20261027;
    let sample = |i: i32| biome_at(WorldKind::VerticalBiomes, seed, i * 3, 400 + i, i * 7);
    let serie: Vec<BiomeId> = (0..2000).map(sample).collect();
    // Ocho hilos con tramos disjuntos, en orden inverso.
    let mut threads: Vec<Vec<BiomeId>> = vec![Vec::new(); 8];
    std::thread::scope(|scope| {
        for (index, slot) in threads.iter_mut().enumerate() {
            scope.spawn(move || {
                let mut out = Vec::with_capacity(250);
                for i in (0..2000i32).rev().skip(index).step_by(8) {
                    out.push(sample(i));
                }
                *slot = out;
            });
        }
    });
    let mut assembled: Vec<(i32, BiomeId)> = Vec::new();
    for (index, chunk) in threads.iter().enumerate() {
        for (n, biome) in chunk.iter().enumerate() {
            assembled.push(((1999 - index - n * 8) as i32, *biome));
        }
    }
    assembled.sort_by_key(|(i, _)| *i);
    for (i, biome) in &assembled {
        assert_eq!(*biome, serie[*i as usize], "i={i}");
    }
}

#[test]
fn las_bandas_subterraneas_son_las_de_la_spec() {
    let seed = 20261027;
    for y in [-253, -100, -1, 0, 63] {
        assert_eq!(
            biome_at(WorldKind::VerticalBiomes, seed, 0, y, 0),
            BiomeId::DeepCavern,
            "y={y}"
        );
    }
    for y in [64, 100, 200, 319] {
        assert_eq!(
            biome_at(WorldKind::VerticalBiomes, seed, 0, y, 0),
            BiomeId::CaveLimestone,
            "y={y}"
        );
    }
    for y in [320, 384, 500, 640, 799] {
        assert!(biome_at(WorldKind::VerticalBiomes, seed, 0, y, 0).is_surface());
    }
    // Los mundos clásicos también son totales (el catálogo no depende del modo).
    for y in [0, 20, 44, 95] {
        let biome = biome_at(WorldKind::Plain, seed, 4, y, 9);
        assert!(biome.is_underground() || biome.is_surface());
    }
}

#[test]
fn la_altura_decide_oceano_costa_montana_y_pantano() {
    let seed = 20261027;
    let t = |y: i32| biome_at(WorldKind::VerticalBiomes, seed, 777, y, -321);
    assert_eq!(t(SEA_LEVEL - 20), BiomeId::Ocean);
    assert_eq!(t(SEA_LEVEL), BiomeId::Coast);
    assert_eq!(t(ALPINE_MIN + 40), BiomeId::Alpine);
    // Por encima de la línea de nieve siempre es alta montaña (cualquier clima).
    for x in [-500, 0, 700] {
        assert_eq!(
            biome_at(WorldKind::VerticalBiomes, seed, x, 700, 250),
            BiomeId::Alpine
        );
    }
}

#[test]
fn los_biomas_de_superficie_cubren_una_region_grande() {
    // Una región de 4 096 × 4 096 columnas a alturas de clima debe contener buena parte del
    // catálogo: si no, el clima no está haciendo su trabajo y el mundo sería monótono.
    let mut seen = BTreeSet::new();
    for j in 0..64 {
        for i in 0..64 {
            let x = i * 64 - 2048;
            let z = j * 64 - 2048;
            let altitude = 400 + ((i + j) % 4) * 40;
            let biome = biome_at(WorldKind::VerticalBiomes, 20261027, x, altitude, z);
            if biome.is_surface() {
                seen.insert(biome);
            }
        }
    }
    assert!(
        seen.len() >= 7,
        "solo {} biomas de superficie en 4 096² columnas: {seen:?}",
        seen.len()
    );
    // Los dos subterráneos también aparecen en el catálogo.
    let mut underground = BTreeSet::new();
    for y in [-200, -50, 0, 100, 250] {
        underground.insert(biome_at(WorldKind::VerticalBiomes, 20261027, 12, y, 34));
    }
    assert_eq!(
        underground.len(),
        2,
        "faltan biomas subterráneos: {underground:?}"
    );
}

#[test]
fn las_fronteras_son_organicas_y_no_una_recta() {
    // En una frontera vertical de clima, las columnas cambian de bioma a alturas distintas:
    // si la frontera fuera una recta, todas las columnas de una fila caerían igual.
    let seed = 20261027;
    let mut first_change = Vec::new();
    for z in 0..40 {
        let base_biome = biome_at(WorldKind::VerticalBiomes, seed, -4096, 420, z * 12);
        for x in (-4096..4096).step_by(4) {
            if biome_at(WorldKind::VerticalBiomes, seed, x, 420, z * 12) != base_biome {
                first_change.push(x);
                break;
            }
        }
    }
    assert!(
        first_change.len() >= 20,
        "no se encontraron fronteras en el transecto"
    );
    let unique: BTreeSet<i32> = first_change.iter().copied().collect();
    assert!(
        unique.len() > 5,
        "la frontera es una recta: {} posiciones distintas",
        unique.len()
    );
}
