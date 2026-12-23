//! Regiones de Paisaje del mundo vertical, evaluadas por coordenada sin estado compartido.
//!
//! Cada región tiene un margen de transición y las estructuras caben en su celda. El
//! muestreo para hidrología y generación comparte el suelo y el agua de cada columna.

use super::super::{rnd, smoothstep, terrace, value_noise3, S_ARCH};
use super::trees::Species;
use super::{natural_ground, ScenicBiome, SEA_LEVEL};
use crate::gen::{fbm2, hash2};
use crate::{BlockId, DIRT, DIRT_RED, GRASS_JUNGLE, GRASS_MEADOW, ROCK, SAND, SANDSTONE, STONE};

const REGION: i32 = 256;
const REGION_SALT: u32 = 0x5EED_0060;
const PILLAR_SALT: u32 = 0x5EED_0061;
const LAKE_SALT: u32 = 0x5EED_0062;
/// El centro cae en 112..=143 de una celda de 256: con 112 el disco llega justo al borde.
const REGION_RADIUS: i32 = 112;
/// Dentro de este radio la región tiene toda su fuerza; de ahí al borde se funde.
const REGION_CORE: f32 = 80.0;

#[derive(Clone, Copy)]
pub(super) struct Region {
    pub(super) biome: ScenicBiome,
    hash: u32,
    distance_sq: f32,
    lake: Option<Lake>,
    weight: f32,
}

/// La plataforma y el litoral se eligen por el terreno base. Las cubetas eligen un
/// centro global para que el fondo, la lámina y la ribera tengan la misma huella.
pub(super) fn region_at(x: i32, z: i32, seed: u32, ground: f32) -> Option<Region> {
    let h = hash2(
        x.div_euclid(REGION),
        z.div_euclid(REGION),
        seed ^ REGION_SALT,
    );
    let local_x = x.rem_euclid(REGION);
    let local_z = z.rem_euclid(REGION);
    let dx = local_x - (112 + (h & 31) as i32);
    let dz = local_z - (112 + ((h >> 5) & 31) as i32);
    let distance_sq = dx * dx + dz * dz;
    if distance_sq >= REGION_RADIUS * REGION_RADIUS {
        return None;
    }

    let distance_sq = distance_sq as f32;
    // Toda celda tiene un bioma de interior; que aparezca depende de la cota del terreno.
    let inland = match (h >> 11) & 3 {
        0 => ScenicBiome::TerracedPlateaus,
        1 => ScenicBiome::SpireFields,
        2 => ScenicBiome::LakeBasins,
        _ => ScenicBiome::FloatingPillars,
    };
    let lake = Lake::at(inland, x - dx, z - dz, seed, distance_sq);
    let coast_altitude = ground as i32 - SEA_LEVEL;
    let coast_delta = coast_altitude as f32;
    let (biome, shore_weight) = if lake.is_some() {
        // La ribera pertenece a la misma región aun donde cruza una ladera baja.
        (inland, 1.0)
    } else if (-2..22).contains(&coast_altitude) && h & (1 << 10) == 0 {
        (
            ScenicBiome::ArchCoast,
            smoothstep(-2.0, 2.0, coast_delta) * smoothstep(22.0, 12.0, coast_delta),
        )
    } else if (-36..-2).contains(&coast_altitude) && h & (1 << 10) != 0 {
        (
            ScenicBiome::SeaStackCoast,
            smoothstep(-36.0, -21.0, coast_delta) * smoothstep(-2.0, -5.0, coast_delta),
        )
    } else if (20..140).contains(&coast_altitude) {
        (
            inland,
            smoothstep(20.0, 34.0, coast_delta) * smoothstep(140.0, 110.0, coast_delta),
        )
    } else {
        return None;
    };

    let weight = shore_weight
        * smoothstep(
            (REGION_RADIUS * REGION_RADIUS) as f32,
            REGION_CORE * REGION_CORE,
            distance_sq,
        );
    Some(Region {
        biome,
        hash: h,
        distance_sq,
        lake,
        weight,
    })
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Features {
    pub(crate) arch: bool,
    pub(crate) needle: bool,
    pub(crate) streak: bool,
    pub(crate) floating: Option<[i32; 2]>,
}

impl Region {
    /// ¿Esta región tiene lago? Solo entonces su agua puede quedar junto a una columna vecina.
    pub(super) fn has_lake(self) -> bool {
        self.lake.is_some()
    }

    pub(super) fn shape(
        self,
        x: i32,
        z: i32,
        seed: u32,
        mut ground: f32,
        mut water: i32,
    ) -> (f32, i32, Features) {
        let mut feature = Features::default();
        match self.biome {
            ScenicBiome::ArchCoast => {
                let cliff = terrace(ground + 12.0, 8.0, 0.24);
                ground += (cliff - ground) * self.weight;
                feature.arch = self.weight > 0.5 && ground > (SEA_LEVEL + 7) as f32;
            }
            ScenicBiome::TerracedPlateaus => {
                let field = fbm2(x as f32 * 0.016, z as f32 * 0.016, seed ^ LAKE_SALT, 3);
                let terrace_height = ground + terrace(12.0 + 45.0 * field, 12.0, 0.17);
                ground += (terrace_height - ground) * self.weight;
            }
            ScenicBiome::SpireFields => {
                if let Some((face, streak)) = pillar(x, z, seed, 40, 16.0) {
                    ground += face * self.weight * (36.0 + 35.0 * rnd(self.hash, 1));
                    feature.needle = face * self.weight > 0.12;
                    feature.streak = streak;
                }
            }
            ScenicBiome::SeaStackCoast => {
                if let Some((face, _)) = pillar(x, z, seed, 24, 9.0) {
                    let top = SEA_LEVEL as f32 + 8.0 + 12.0 * rnd(self.hash, 2);
                    ground += (top - ground).max(0.0) * smoothstep(0.0, 0.65, face) * self.weight;
                }
            }
            ScenicBiome::LakeBasins => {}
            ScenicBiome::FloatingPillars => {
                // El volumen aéreo se estampa al rellenar secciones. La cota de drenaje
                // sigue siendo la del suelo bajo el pilar en cada columna.
                if self.weight > 0.45 {
                    if let Some((face, _)) = pillar(x, z, seed, 48, 12.0) {
                        let mid = SEA_LEVEL + 122 + (self.hash % 24) as i32;
                        let hang = (36.0 * face) as i32;
                        feature.floating = Some([mid - hang, mid + (5.0 * face) as i32]);
                    }
                }
            }
        }
        if let Some(lake) = self.lake {
            (ground, water) = lake.apply(ground, water, self.distance_sq);
        }
        (ground, water, feature)
    }
}

#[derive(Clone, Copy)]
struct Lake {
    level: i32,
    radius: f32,
}

impl Lake {
    /// La ribera entera se genera con la misma cota que el centro. El margen
    /// cae a cero antes de salir de la región y se funde con la ladera.
    const RIM: f32 = 4.0;
    const MARGIN: f32 = 18.0;

    fn at(biome: ScenicBiome, x: i32, z: i32, seed: u32, distance_sq: f32) -> Option<Self> {
        let (radius, offset) = match biome {
            ScenicBiome::TerracedPlateaus => (28.0, 25),
            ScenicBiome::LakeBasins => (47.0, -6),
            _ => return None,
        };
        if distance_sq >= (radius + Self::MARGIN) * (radius + Self::MARGIN) {
            return None;
        }
        let center = natural_ground(x, z, seed) as i32;
        if !(SEA_LEVEL + 37..SEA_LEVEL + 105).contains(&center) {
            return None;
        }
        Some(Self {
            level: center + offset,
            radius,
        })
    }

    fn apply(self, ground: f32, water: i32, distance_sq: f32) -> (f32, i32) {
        let radius_sq = self.radius * self.radius;
        if distance_sq < radius_sq {
            let depth = 2.0 + 11.0 * (1.0 - distance_sq / radius_sq);
            return (self.level as f32 - depth, self.level);
        }
        let rim = self.radius + Self::RIM;
        let outer = self.radius + Self::MARGIN;
        let weight = smoothstep(outer * outer, rim * rim, distance_sq);
        let cap = (self.level + 1).max(water) as f32;
        (ground + (cap - ground).max(0.0) * weight, water)
    }
}

/// Candidato por celda. El radio máximo y el desplazamiento dejan un margen al borde,
/// por lo que basta un candidato por muestra, sin recorrer las celdas vecinas.
fn pillar(x: i32, z: i32, seed: u32, cell: i32, radius: f32) -> Option<(f32, bool)> {
    let h = hash2(x.div_euclid(cell), z.div_euclid(cell), seed ^ PILLAR_SALT);
    if h & 3 == 0 {
        return None;
    }
    let cx = cell / 2 - 2 + ((h >> 2) % 5) as i32;
    let cz = cell / 2 - 2 + ((h >> 5) % 5) as i32;
    let dx = (x.rem_euclid(cell) - cx).abs();
    let dz = (z.rem_euclid(cell) - cz).abs();
    let distance_sq = (dx * dx + dz * dz) as f32;
    if distance_sq >= radius * radius {
        return None;
    }
    let edge = 1.0 - distance_sq / (radius * radius);
    // Ochantes enteros: se obtienen estrías sin depender del seno/coseno de la plataforma.
    let angle = 128 * dx.min(dz) / dx.max(dz).max(1);
    let rib = 128 - 2 * (angle - 64).abs();
    Some((edge * edge * (0.86 + 0.14 * rib as f32 / 128.0), rib > 96))
}

pub(crate) fn marine_arch(x: i32, y: i32, z: i32, seed: u32) -> bool {
    let fade = 1.0 - (y - SEA_LEVEL - 3).abs() as f32 / 10.0;
    fade > 0.5
        && value_noise3(
            x as f32 / 9.0,
            y as f32 / 6.0,
            z as f32 / 9.0,
            seed ^ S_ARCH,
        ) * fade
            > 0.5
}

pub(super) fn surface_material(
    biome: ScenicBiome,
    ground: i32,
    water: i32,
) -> (BlockId, BlockId, i32) {
    match biome {
        ScenicBiome::ArchCoast => (SANDSTONE, ROCK, 2),
        ScenicBiome::TerracedPlateaus => (DIRT_RED, SANDSTONE, 2),
        ScenicBiome::SpireFields => (ROCK, STONE, 1),
        ScenicBiome::SeaStackCoast => (ROCK, ROCK, 0),
        ScenicBiome::LakeBasins if ground <= water + 2 => (SAND, SAND, 2),
        ScenicBiome::LakeBasins => (GRASS_MEADOW, DIRT, 3),
        ScenicBiome::FloatingPillars => (GRASS_JUNGLE, DIRT, 3),
    }
}

pub(crate) fn tree_density(biome: ScenicBiome) -> f32 {
    match biome {
        ScenicBiome::ArchCoast => 0.04,
        ScenicBiome::TerracedPlateaus => 0.07,
        ScenicBiome::SpireFields => 0.02,
        ScenicBiome::SeaStackCoast => 0.0,
        ScenicBiome::LakeBasins => 0.36,
        ScenicBiome::FloatingPillars => 0.26,
    }
}

pub(crate) fn species(biome: ScenicBiome) -> Species {
    match biome {
        ScenicBiome::ArchCoast | ScenicBiome::SeaStackCoast => Species::Palm,
        ScenicBiome::TerracedPlateaus | ScenicBiome::SpireFields => Species::Shrub,
        ScenicBiome::LakeBasins => Species::Birch,
        ScenicBiome::FloatingPillars => Species::Acacia,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn las_seis_regiones_generan_su_rasgo_distintivo() {
        let seed = 20261027;
        let mut seen = [false; 6];
        for z in (-8192..8192).step_by(17) {
            for x in (-8192..8192).step_by(17) {
                let base = natural_ground(x, z, seed);
                let Some(region) = region_at(x, z, seed, base) else {
                    continue;
                };
                let index = region.biome as usize - ScenicBiome::ArchCoast as usize;
                if seen[index] {
                    continue;
                }
                let (ground, water, shape) = region.shape(x, z, seed, base, SEA_LEVEL);
                seen[index] = match region.biome {
                    ScenicBiome::ArchCoast => {
                        shape.arch
                            && (SEA_LEVEL - 3..=SEA_LEVEL + 12)
                                .any(|y| y <= ground as i32 - 3 && marine_arch(x, y, z, seed))
                    }
                    ScenicBiome::TerracedPlateaus | ScenicBiome::LakeBasins => {
                        water > SEA_LEVEL && ground < water as f32
                    }
                    ScenicBiome::SpireFields => shape.needle && ground > base + 12.0,
                    ScenicBiome::SeaStackCoast => {
                        base < SEA_LEVEL as f32 && ground > SEA_LEVEL as f32
                    }
                    ScenicBiome::FloatingPillars => shape
                        .floating
                        .is_some_and(|[lo, hi]| lo > ground as i32 + 8 && hi > lo),
                };
                if seen.iter().all(|&value| value) {
                    return;
                }
            }
        }
        panic!("regiones sin su rasgo distintivo: {seen:?}");
    }

    #[test]
    fn la_ribera_contiene_el_agua_hasta_el_borde_de_la_cuenca() {
        let lake = Lake {
            level: 430,
            radius: 47.0,
        };
        for z in -47..47 {
            for x in -47..47 {
                let d = (x * x + z * z) as f32;
                let (ground, water) = lake.apply(390.0, SEA_LEVEL, d);
                if ground >= water as f32 || water != lake.level {
                    continue;
                }
                for (dx, dz) in [(1, 0), (0, 1), (-1, 0), (0, -1)] {
                    let neighbor = ((x + dx) * (x + dx) + (z + dz) * (z + dz)) as f32;
                    let (ground, water) = lake.apply(390.0, SEA_LEVEL, neighbor);
                    assert!(water >= lake.level || ground >= lake.level as f32);
                }
            }
        }
    }
}
