//! Variante cutout de hierba alta; el catálogo opaco de P1–P3 no cambia.
use super::{noise::h01, recipes, TileId, LAYERS, TILE};

/// Id (material 16, estado 0) ya registrado por TileMap para la hierba alta.
///
/// F13-P5 desplaza el material cinco bits dentro del id; el número de material (16) no
/// cambia porque es la identidad del catálogo F4.
pub const BLOCK: crate::BlockId = crate::block_id(16, 0);
/// Capa auxiliar de render, después de las identidades estables del catálogo.
/// No modifica la capa 18 ni ocupa una identidad de TileMap.
pub const LAYER: u16 = LAYERS;

/// Conserva el color de las briznas de P2 y elimina su fondo mediante alfa.
/// Los texeles transparentes reciben el color de la punta de su columna para que
/// el promedio de mips no introduzca el fondo oscuro en la silueta.
pub fn render_cutout(material_seed: u64) -> Vec<u8> {
    let seed = recipes::seed_for(material_seed, TileId::TallGrass);
    render_cutout_with_recipe_seed(seed)
}

/// Variante para recarga: recibe la semilla ya mezclada de la receta, igual que
/// `recipes::render_layer`. Así la capa opaca y su silueta alfa usan la misma variante.
pub fn render_cutout_with_recipe_seed(seed: u64) -> Vec<u8> {
    let mut image = recipes::render_layer(TileId::TallGrass, seed);
    for x in 0..TILE {
        let top = TILE as f32 - (8.0 + 22.0 * h01(x as i32, 0, seed ^ 0x44));
        let tip = ((top.ceil() as u32 * TILE + x) * 4) as usize;
        let color = [image[tip], image[tip + 1], image[tip + 2]];
        for y in 0..TILE {
            if (y as f32) < top {
                let pixel = ((y * TILE + x) * 4) as usize;
                image[pixel..pixel + 3].copy_from_slice(&color);
                image[pixel + 3] = 0;
            }
        }
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tex::{mips::TileMips, render_tile_id, TileMap};

    #[test]
    fn variante_cutout_sigue_la_semilla_de_la_receta_sin_cambiar_el_arranque() {
        let map = TileMap::new();
        let def = map.def(BLOCK).unwrap();
        let seed = recipes::seed_for(def.seed, TileId::TallGrass);
        assert_eq!(
            render_cutout(def.seed),
            render_cutout_with_recipe_seed(seed)
        );
        let variant = seed ^ super::super::noise::splitmix64(7);
        let image = render_cutout_with_recipe_seed(variant);
        assert_ne!(image, render_cutout(def.seed));
        assert_eq!(image, render_cutout_with_recipe_seed(variant));
        let opaque = recipes::render_layer(TileId::TallGrass, variant);
        for (pixel, reference) in image.chunks_exact(4).zip(opaque.chunks_exact(4)) {
            if pixel[3] == 255 {
                assert_eq!(pixel, reference);
            }
        }
    }

    #[test]
    fn cutout_conserva_catalogo_color_y_determinismo() {
        let map = TileMap::new();
        let def = map.def(BLOCK).unwrap();
        let old = render_tile_id(def, TileId::TallGrass).unwrap();
        let image = render_cutout(def.seed);
        assert_eq!(image, render_cutout(def.seed));
        assert_eq!(map.layer(BLOCK, 2), 18);
        assert_eq!(map.layer_count(), LAYERS);
        assert_eq!(LAYER, LAYERS);
        let mut transparent = 0;
        let mut opaque = 0;
        for (legacy, pixel) in old.chunks_exact(4).zip(image.chunks_exact(4)) {
            assert_eq!(legacy[3], 255);
            match pixel[3] {
                0 => transparent += 1,
                255 => {
                    opaque += 1;
                    assert_eq!(pixel, legacy);
                }
                _ => panic!("alfa base no binario"),
            }
        }
        assert!(transparent > 100 && opaque > 100);
        let chain = TileMips::from_base(&image).unwrap();
        assert_eq!(chain.base(), image);
        assert_eq!(chain.byte_len(), 5460);
        assert!(chain
            .level(1)
            .chunks_exact(4)
            .any(|p| p[3] > 0 && p[3] < 255));
    }
}
