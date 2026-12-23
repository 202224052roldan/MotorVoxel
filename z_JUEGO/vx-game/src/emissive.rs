//! Qué materiales del juego brillan con su propio color (texturas emisivas).
//!
//! Es una capa **aditiva** sobre la iluminación: la luz de bloque y las luces móviles
//! siguen igual. Esto solo decide qué caras conservan su color a oscuras:
//!
//! * el **cristal** de las cavernas profundas brilla siempre, más en sus facetas claras
//!   (es decorado: no ilumina lo que lo rodea);
//! * las **vetas de oro** brillan solo con `--blocklight`, que es cuando el mineral de oro
//!   es la lámpara del juego (emite luz de bloque 15). Así la fuente de luz se ve
//!   encendida; la piedra que rodea las vetas no brilla.
//!
//! `--no-emissive` lo apaga. Solo tiene efecto con `--atmosphere`.

use std::collections::BTreeSet;

use vx_core::tex::TileMap;
use vx_core::BlockId;
use vx_render::emissive::{EmissiveError, EmissiveLayer, EmissiveMask, EmissiveTable};

/// Brillo del cristal: gradual con la luma lineal del texel (0,25..0,7), hasta el 80 % del
/// albedo. Las facetas claras y los destellos brillan del todo y las oscuras apenas. Con
/// toda la textura encendida, la caverna profunda (casi entera de cristal) quedaba como un
/// relleno plano; solo con los destellos quedaba negra y salpicada. Así se lee la forma.
pub const CRYSTAL_GLOW: EmissiveLayer = EmissiveLayer {
    strength: 0.8,
    mask: EmissiveMask::Luma {
        low: 0.25,
        high: 0.7,
    },
};

/// Brillo de las vetas de oro: solo los texeles saturados (el amarillo sobre la piedra
/// gris), a pleno albedo.
pub const GOLD_GLOW: EmissiveLayer = EmissiveLayer {
    strength: 1.0,
    mask: EmissiveMask::Saturation {
        low: 0.15,
        high: 0.35,
    },
};

/// Materiales que brillan, con su nombre para el log.
pub fn materials(blocklight: bool) -> Vec<(BlockId, &'static str, EmissiveLayer)> {
    let mut out = vec![(vx_core::CRYSTAL, "cristal", CRYSTAL_GLOW)];
    if blocklight {
        out.push((vx_core::GOLD_ORE, "vetas de oro (lámpara)", GOLD_GLOW));
    }
    out
}

/// Tabla de brillo por capa: cada material aporta todas las capas de sus seis caras.
/// Devuelve también los nombres, en el mismo orden que `materials`.
pub fn table(blocklight: bool) -> Result<(EmissiveTable, Vec<&'static str>), EmissiveError> {
    let map = TileMap::new();
    let materials = materials(blocklight);
    let mut rows = Vec::new();
    let mut names = Vec::with_capacity(materials.len());
    for (block, name, glow) in materials {
        let layers: BTreeSet<u16> = (0..6u8)
            .filter_map(|dir| map.try_layer(block, dir))
            .collect();
        rows.extend(layers.into_iter().map(|layer| (layer, glow)));
        names.push(name);
    }
    Ok((EmissiveTable::new(rows)?, names))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layers_of(block: BlockId) -> BTreeSet<u16> {
        let map = TileMap::new();
        (0..6u8)
            .filter_map(|dir| map.try_layer(block, dir))
            .collect()
    }

    #[test]
    fn el_cristal_brilla_siempre_y_el_oro_solo_como_lampara() {
        let (plain, names) = table(false).expect("tabla sin lámpara");
        assert_eq!(names, ["cristal"]);
        let crystal = layers_of(vx_core::CRYSTAL);
        assert!(!crystal.is_empty());
        assert!(plain
            .rows()
            .iter()
            .all(|(layer, _)| crystal.contains(layer)));
        assert_eq!(plain.len(), crystal.len());

        let (lamp, names) = table(true).expect("tabla con lámpara");
        assert_eq!(names.len(), 2);
        let gold = layers_of(vx_core::GOLD_ORE);
        for layer in &gold {
            let row = lamp.rows().iter().find(|(l, _)| l == layer);
            assert_eq!(row.map(|(_, glow)| *glow), Some(GOLD_GLOW));
        }
        assert_eq!(lamp.len(), crystal.len() + gold.len());
    }

    #[test]
    fn ningun_material_del_paisaje_brilla() {
        // La tabla no puede encender por error la piedra, la hierba ni el agua.
        let (lamp, _) = table(true).expect("tabla");
        for block in [
            vx_core::STONE,
            vx_core::GRASS,
            vx_core::WATER,
            vx_core::SAND,
        ] {
            for layer in layers_of(block) {
                assert!(
                    lamp.rows().iter().all(|(l, _)| *l != layer),
                    "la capa {layer} del bloque {block} no debe brillar"
                );
            }
        }
    }
}
