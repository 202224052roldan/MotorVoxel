//! Variante artística opt-in de ocho materiales, adaptada del vocabulario de Minefast:
//! terrones, estratos, matas, ondulaciones y fibras. Implementación Rust propia a 32²,
//! con el ruido periódico del motor; no pretende reproducir los píxeles del C++ a 16².
//! La receta clásica y las identidades del catálogo permanecen disponibles.

use super::noise::{fbm_tiled, fract, sin_turns, value_tiled, worley_tiled};
use super::{TileId, TILE};

/// Ocho materiales existentes: piedra, tierra, hierba, arena, tronco, hojas, grava, arenisca.
/// Sus caras propias ocupan once capas; la cara inferior de hierba sigue usando tierra.
pub const TILES: [TileId; 11] = [
    TileId::Stone,
    TileId::Dirt,
    TileId::GrassTop,
    TileId::GrassSide,
    TileId::Sand,
    TileId::LogTop,
    TileId::LogSide,
    TileId::Leaves,
    TileId::Gravel,
    TileId::SandstoneTop,
    TileId::SandstoneSide,
];

fn ramp(dark: [u8; 3], light: [u8; 3], tone: f32) -> [u8; 4] {
    let q = (tone.clamp(0.0, 1.0) * 7.0).round() / 7.0;
    let mut color = [0, 0, 0, 255];
    for channel in 0..3 {
        color[channel] = (dark[channel] as f32 + (light[channel] as f32 - dark[channel] as f32) * q)
            .round() as u8;
    }
    color
}

fn paint(tile: TileId, u: f32, v: f32, seed: u64) -> [u8; 4] {
    let grain = fbm_tiled(u, v, 4, 4, 3, seed);
    let cell = worley_tiled(u, v, 6, 6, seed ^ 0x4345_4c4c);
    match tile {
        TileId::Stone => {
            let strata = fract(v * 5.0 + grain * 0.45);
            let fracture = if strata < 0.10 { -0.25 } else { 0.0 };
            ramp(
                [78, 80, 88],
                [172, 169, 158],
                0.25 + grain * 0.55 + fracture,
            )
        }
        TileId::Dirt => ramp(
            [96, 58, 42],
            [190, 150, 102],
            0.82 - cell * 0.65 + (grain - 0.5) * 0.25,
        ),
        TileId::GrassTop => {
            let blades = sin_turns(u * 8.0 + grain * 0.6).abs();
            ramp(
                [54, 110, 72],
                [156, 210, 92],
                0.70 - cell * 0.45 + blades * 0.20,
            )
        }
        TileId::GrassSide => {
            let band = (5.0 + value_tiled(u, 0.0, 8, 1, seed) * 6.0) / TILE as f32;
            if v < band {
                paint(TileId::GrassTop, u, v, seed)
            } else {
                paint(TileId::Dirt, u, v, seed)
            }
        }
        TileId::Sand => {
            let ripple = sin_turns(v * 8.0 + grain * 0.5);
            ramp(
                [182, 170, 130],
                [228, 222, 190],
                0.55 + ripple * 0.12 + (grain - 0.5) * 0.25,
            )
        }
        TileId::LogSide => {
            let fiber = fbm_tiled(u, v, 12, 2, 2, seed);
            let grooves = sin_turns(u * 7.0 + fiber * 0.4).abs();
            ramp(
                [110, 76, 44],
                [208, 170, 108],
                0.18 + fiber * 0.55 + grooves * 0.18,
            )
        }
        TileId::LogTop => {
            let dx = u - 0.5;
            let dy = v - 0.5;
            let radius = (dx * dx + dy * dy).sqrt();
            let rings = sin_turns(radius * 9.0 + grain * 0.25).abs();
            let edge = if dx.abs().max(dy.abs()) > 0.44 {
                -0.25
            } else {
                0.0
            };
            ramp(
                [106, 74, 42],
                [198, 158, 98],
                0.25 + rings * 0.40 + grain * 0.20 + edge,
            )
        }
        TileId::Leaves => ramp(
            [34, 74, 42],
            [150, 198, 94],
            0.76 - cell * 0.65 + grain * 0.15,
        ),
        TileId::Gravel => ramp(
            [87, 85, 83],
            [167, 163, 150],
            0.85 - cell * 0.85 + grain * 0.15,
        ),
        TileId::SandstoneTop => ramp(
            [159, 137, 93],
            [226, 209, 163],
            0.72 - cell * 0.35 + grain * 0.15,
        ),
        TileId::SandstoneSide => {
            let band = fract(v * 4.0 + grain * 0.18);
            ramp(
                [159, 137, 93],
                [226, 209, 163],
                0.30 + band * 0.45 + grain * 0.15,
            )
        }
        _ => unreachable!("paint solo recibe identidades seleccionadas por render_layer"),
    }
}

/// Genera una variante para las once capas seleccionadas. `None` conserva la receta clásica.
pub fn render_layer(tile: TileId, seed: u64) -> Option<Vec<u8>> {
    if !TILES.contains(&tile) {
        return None;
    }
    let mut image = Vec::with_capacity((TILE * TILE * 4) as usize);
    for y in 0..TILE {
        for x in 0..TILE {
            let u = (x as f32 + 0.5) / TILE as f32;
            let v = (y as f32 + 0.5) / TILE as f32;
            image.extend_from_slice(&paint(tile, u, v, seed));
        }
    }
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn eight_materials_have_distinct_deterministic_opaque_variants() {
        let map = super::super::TileMap::new();
        let mut blocks = HashSet::new();
        let mut images = HashSet::new();
        for tile in TILES {
            blocks.insert(map.def_of_tile(tile).unwrap().block);
            let image = render_layer(tile, 42).unwrap();
            assert_eq!(image.len(), 4096);
            assert!(image.chunks_exact(4).all(|p| p[3] == 255));
            assert!(image.chunks_exact(4).collect::<HashSet<_>>().len() >= 3);
            assert_eq!(image, render_layer(tile, 42).unwrap());
            assert_ne!(image, render_layer(tile, 43).unwrap());
            assert!(
                images.insert(image),
                "las identidades no se deduplican por color"
            );
        }
        assert_eq!(blocks.len(), 8);
        assert!(render_layer(TileId::TallGrass, 42).is_none());
        assert!(render_layer(TileId::Water, 42).is_none());
    }
}
