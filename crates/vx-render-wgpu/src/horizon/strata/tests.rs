//! Pruebas CPU de los materiales del horizonte.
//!
//! Lo que se comprueba aquí, con números: que el color de un estrato en el horizonte es el
//! **mismo** color medio del atlas que pinta el anillo ×4 de ese material con la misma luz,
//! que el índice de la tabla GPU es el material del generador para cada altura y que las
//! ramas de pendiente y nieve reparten como dice el shader.

use super::{
    atlas_tints, distant_light, mean_color, rock_amount, GpuStrata, MAX_MATERIALS, ROCK_FLAT,
    ROCK_STEEP, SNOW_FLAT, SNOW_LEVEL, STRATA_WIDTH,
};
use crate::texture_source::TextureSource;
use vx_core::gen::biome::SNOW_LINE;
use vx_core::gen::strata::{strata_for, StrataTable};
use vx_core::gen::WorldKind;
use vx_core::tex::mips::TileMipImages;
use vx_core::tex::{TileMap, FACE_POS_X};
use vx_core::BlockIdExt;

const SEED: u32 = 20261027;

/// sRGB -> lineal en f64: referencia independiente de `super::srgb_to_linear`.
fn srgb_reference(byte: u8) -> f64 {
    let value = f64::from(byte) / 255.0;
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Media lineal de una capa del atlas, en f64 y sin pasar por las funciones del módulo.
fn mean_reference(images: &TileMipImages, layer: u16) -> [f64; 3] {
    let base = images.layer(layer).base();
    let mut sum = [0.0f64; 3];
    let mut texels = 0.0f64;
    for texel in base.chunks_exact(4) {
        for (channel, slot) in sum.iter_mut().enumerate() {
            *slot += srgb_reference(texel[channel]);
        }
        texels += 1.0;
    }
    sum.map(|value| value / texels)
}

fn atlas() -> (TileMap, TileMipImages) {
    let map = TileMap::new();
    let images = TextureSource::Classic
        .catalog(&map)
        .expect("el catálogo clásico se genera en CPU");
    (map, images)
}

fn cerca(actual: [f32; 3], esperado: [f64; 3], tolerancia: f64, what: &str) {
    for channel in 0..3 {
        let delta = (f64::from(actual[channel]) - esperado[channel]).abs();
        assert!(
            delta <= tolerancia,
            "{what}: canal {channel} = {} y se esperaba {} (delta {delta})",
            actual[channel],
            esperado[channel]
        );
    }
}

/// Primera altura de la tabla con ese material, en coordenadas del mundo.
fn height_of(table: &StrataTable, material: vx_core::BlockId) -> f32 {
    let index = (0..table.len())
        .find(|&i| table.at(i as i32).same_material(material))
        .expect("el material está en la tabla");
    index as f32 + StrataTable::FLOOR as f32
}

#[test]
fn el_color_de_cada_estrato_es_la_media_lineal_de_su_capa_del_atlas() {
    let (map, images) = atlas();
    let tints = atlas_tints(&images, &map).expect("tintes del atlas");
    let table = strata_for(WorldKind::VerticalBiomes, SEED).expect("mundo vertical");
    let strata = GpuStrata::new(&table, &tints).expect("tabla para la GPU");
    assert!(!strata.slots.is_empty());
    for &(material, color) in &strata.slots {
        let layer = map.layer(material, FACE_POS_X);
        cerca(
            color,
            mean_reference(&images, layer),
            1.0e-6,
            &format!("media del atlas de {material}"),
        );
    }
}

#[test]
fn la_media_de_una_capa_es_la_referencia_en_f64() {
    let (map, images) = atlas();
    for (layer, tile) in map.tiles() {
        cerca(
            mean_color(&images, layer),
            mean_reference(&images, layer),
            1.0e-6,
            &format!("media de {tile:?}"),
        );
    }
}

/// Coherencia con el anillo ×4: el bloque del mismo material, visto de lejos, se pinta
/// `texel · sky_lighting(1, sun)`; el horizonte pinta `color_medio · distant_light(sun)`.
#[test]
fn el_estrato_del_horizonte_coincide_con_el_bloque_x4_con_la_misma_luz() {
    let (map, images) = atlas();
    let tints = atlas_tints(&images, &map).expect("tintes del atlas");
    for kind in [WorldKind::Vertical, WorldKind::VerticalBiomes] {
        let table = strata_for(kind, SEED).expect("mundo vertical");
        let strata = GpuStrata::new(&table, &tints).expect("tabla para la GPU");
        for &(material, _) in &strata.slots {
            let layer = map.layer(material, FACE_POS_X);
            let x4 = mean_reference(&images, layer);
            let y = height_of(&table, material);
            for (daylight, light_color, sun) in [
                ([1.0, 1.0, 1.0], [1.0, 1.0, 1.0], 0.62),
                // Atardecer: el cielo y la luz directa van tintados.
                ([0.35, 0.30, 0.42], [1.0, 0.55, 0.30], 0.18),
                // Noche: solo queda la luz del cielo.
                ([0.06, 0.08, 0.14], [0.2, 0.25, 0.4], 0.0),
            ] {
                let light = distant_light(daylight, light_color, sun);
                let horizonte: [f32; 3] = std::array::from_fn(|c| strata.color_at(y)[c] * light[c]);
                // El ×4 hace exactamente lo mismo con el texel, y una luz constante conmuta
                // con la media: el valor esperado es la media por la luz.
                let esperado: [f64; 3] = std::array::from_fn(|c| {
                    x4[c]
                        * (0.55 * f64::from(daylight[c])
                            + 0.45 * f64::from(sun) * f64::from(light_color[c]))
                });
                cerca(
                    horizonte,
                    esperado,
                    1.0e-5,
                    &format!("{material} en {kind:?} con sol {sun}"),
                );
            }
        }
    }
}

#[test]
fn el_indice_de_la_tabla_es_el_material_del_generador_en_cada_altura() {
    let (map, images) = atlas();
    let tints = atlas_tints(&images, &map).expect("tintes del atlas");
    let table = strata_for(WorldKind::Vertical, SEED).expect("mundo vertical");
    let strata = GpuStrata::new(&table, &tints).expect("tabla para la GPU");
    assert_eq!(strata.width, STRATA_WIDTH);
    assert!(
        strata.slots.len() <= MAX_MATERIALS,
        "la tabla cabe en el uniform"
    );
    for y in 0..table.len() {
        cerca(
            strata.color_at(y as f32),
            tints.of(table.at(y as i32)).map(f64::from),
            1.0e-6,
            &format!("altura {y}"),
        );
    }
    // Por debajo del suelo de la tabla el índice se recorta al primer estrato, igual que
    // en el shader. En los mundos verticales no se dibuja nada ahí (el relieve empieza en
    // MIN_TERRAIN = 32), así que no hay diferencia visible con la piedra del generador.
    let below = StrataTable::FLOOR as f32 - 5.0;
    assert_eq!(strata.color_at(below), strata.color_at(0.0));
}

#[test]
fn la_pared_es_roca_y_el_llano_es_bioma() {
    let (map, images) = atlas();
    let tints = atlas_tints(&images, &map).expect("tintes del atlas");
    let table = strata_for(WorldKind::Vertical, SEED).expect("mundo vertical");
    let strata = GpuStrata::new(&table, &tints).expect("tabla para la GPU");
    let grass = [0.20, 0.35, 0.10];
    assert_eq!(rock_amount(0.05), 1.0, "una pared es roca entera");
    assert_eq!(rock_amount(1.0), 0.0, "un llano no lleva roca");
    assert_eq!(rock_amount(ROCK_STEEP), 1.0);
    assert_eq!(rock_amount(ROCK_FLAT), 0.0);
    assert!(
        rock_amount(0.2) > rock_amount(0.4),
        "la mezcla es monótona con la pendiente"
    );
    cerca(
        strata.surface_tint(grass, 400.0, 0.05),
        strata.color_at(400.0).map(f64::from),
        1.0e-6,
        "pared: color del estrato",
    );
    cerca(
        strata.surface_tint(grass, 400.0, 1.0),
        grass.map(f64::from),
        1.0e-6,
        "llano: color del bioma",
    );
}

#[test]
fn la_nieve_solo_se_posa_en_cotas_altas_y_planas() {
    let (map, images) = atlas();
    let tints = atlas_tints(&images, &map).expect("tintes del atlas");
    let table = strata_for(WorldKind::Vertical, SEED).expect("mundo vertical");
    let strata = GpuStrata::new(&table, &tints).expect("tabla para la GPU");
    let high = SNOW_LINE as f32 + 100.0;
    let low = SNOW_LINE as f32 - 200.0;
    assert_eq!(strata.snow_amount(high, 1.0), 1.0);
    assert_eq!(strata.snow_amount(high, SNOW_FLAT), 0.0, "pared: sin nieve");
    assert_eq!(strata.snow_amount(low, 1.0), 0.0, "cota baja: sin nieve");
    assert_eq!(strata.snow_amount(high, SNOW_LEVEL), 1.0);
    let snow = strata.snow;
    cerca(
        strata.surface_tint([0.2, 0.3, 0.1], high, 1.0),
        [f64::from(snow[0]), f64::from(snow[1]), f64::from(snow[2])],
        1.0e-6,
        "cumbre nevada",
    );
}

#[test]
fn sin_estratos_el_horizonte_conserva_el_color_del_bioma() {
    let strata = GpuStrata::flat();
    assert_eq!(strata.strength, 0.0);
    let grass = [0.20, 0.35, 0.10];
    for (y, normal) in [(400.0, 0.05), (SNOW_LINE as f32 + 120.0, 1.0), (0.0, 0.9)] {
        cerca(
            strata.surface_tint(grass, y, normal),
            grass.map(f64::from),
            1.0e-6,
            "mundo sin estratos",
        );
    }
    assert_eq!(strata.snow_amount(SNOW_LINE as f32 + 120.0, 1.0), 0.0);
}

/// La paleta de materiales del uniform es fija: ocho `vec4` (128 B) y el índice en `u8`.
#[test]
fn la_paleta_de_materiales_cabe_en_el_uniform() {
    let tints = super::AtlasTints {
        stone: [0.1, 0.1, 0.1],
        sandstone: [0.2, 0.2, 0.2],
        rock: [0.3, 0.3, 0.3],
        gravel: [0.4, 0.4, 0.4],
        limestone: [0.5, 0.5, 0.5],
        snow: [1.0, 1.0, 1.0],
    };
    let table = strata_for(WorldKind::Vertical, 3).expect("mundo vertical");
    let strata = GpuStrata::new(&table, &tints).expect("tabla para la GPU");
    // La paleta del uniform es de ocho vec4 (128 B), no de un color por altura.
    let palette_bytes = strata.materials.len() * core::mem::size_of::<[f32; 4]>();
    assert_eq!(strata.materials.len(), MAX_MATERIALS);
    assert!(palette_bytes <= 128, "la paleta ocupa {palette_bytes} B");
    for y in [0.0f32, 100.0, 400.0, 780.0] {
        assert_eq!(strata.color_at(y).len(), 3);
    }
}
