//! Tabla de estratos horizontales de los mundos verticales (F13).
//!
//! El terreno cercano pinta los acantilados con **bandas horizontales de roca** que solo
//! dependen de la altura y de la semilla: [`StrataTable::at`] devuelve el material del bloque
//! `y` sin mirar la columna. El generador usa esa tabla para rellenar la roca por filas
//! (`gen::scenic::vertical` y `gen::scenic::biomes`), y el render del **horizonte** necesita
//! los mismos números para que la unión con el anillo ×4 no cambie de estilo.
//!
//! Las tablas se construyen aquí y solo aquí: los dos `ColumnPlan` verticales y el
//! `MacroColumnPlan` del ×2/×4 las piden a [`strata_for`] en vez de repetir el bucle, así
//! que no hay dos fuentes de verdad que se puedan desincronizar.
//!
//! Reglas que no se rompen:
//!
//! * **Deterministas**: enteros y un hash sin estado global. Misma semilla -> misma tabla,
//!   en cualquier hilo y en cualquier plataforma (no hay `f32` en la ruta).
//! * **Sin cambios de generación**: el orden de las bandas, su grosor (2..=7 bloques) y las
//!   sales son los del generador original; mover esto un byte rompería los contratos.
//! * **Por debajo de [`StrataTable::FLOOR`]** (0) la roca es piedra uniforme: es el
//!   basamento del mundo y no lleva estratos de color.
//! * La tabla cubre del suelo al techo del relieve ([`vertical::MAX_TERRAIN`]) más el
//!   sobrante de la última banda. El índice se recorta al final de la tabla, igual que hacía
//!   el generador con `len - 1`.

use super::scenic::{rnd, vertical, S_STRATA};
use super::{mix, WorldKind};
use crate::{BlockId, GRAVEL, LIMESTONE, ROCK, SANDSTONE, STONE};

/// Sal de las bandas del mundo con biomas (la que usaba `biomes::build_strata`).
const S_BIOME_STRATA: u32 = 0x5EED_0005;

/// Grosor mínimo de una banda, en bloques.
pub const MIN_BAND: i32 = 2;
/// Grosor máximo de una banda, en bloques.
pub const MAX_BAND: i32 = 7;

/// Material por altura de los estratos horizontales.
///
/// La tabla empieza en [`StrataTable::FLOOR`] y avanza un bloque por entrada. Es inmutable y
/// se comparte por referencia: construirla cuesta un puñado de hashes (una vez por mundo).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StrataTable {
    materials: Box<[BlockId]>,
}

impl StrataTable {
    /// Altura del primer bloque con estrato propio; por debajo, piedra.
    pub const FLOOR: i32 = 0;

    /// Material del bloque `y`.
    ///
    /// Por debajo del suelo devuelve piedra; por encima del final de la tabla repite la
    /// última banda (el sobrante que dejó el generador), como su propio recorte a `len - 1`.
    #[inline]
    pub fn at(&self, y: i32) -> BlockId {
        if y < Self::FLOOR {
            return STONE;
        }
        let index = (y - Self::FLOOR) as usize;
        self.materials[index.min(self.materials.len() - 1)]
    }

    /// Material del bloque `y` **sin** el criterio de suelo: recorta a `0..len`, que es lo
    /// que hace el generador con biomas al rellenar sus filas.
    #[inline]
    pub fn band(&self, y: i32) -> BlockId {
        let last = self.materials.len() as i32 - 1;
        self.materials[y.clamp(0, last) as usize]
    }

    /// Materiales de la tabla, uno por bloque desde [`StrataTable::FLOOR`].
    #[inline]
    pub fn materials(&self) -> &[BlockId] {
        &self.materials
    }

    /// Número de bloques con estrato propio.
    #[inline]
    pub fn len(&self) -> usize {
        self.materials.len()
    }

    /// ¿La tabla está vacía? Nunca: siempre cubre el relieve del mundo vertical.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.materials.is_empty()
    }
}

/// Tabla de estratos del mundo, o `None` si el mundo no tiene estratos por altura.
///
/// Solo los mundos verticales los tienen: los clásicos y Paisaje rellenan la roca con su
/// propio criterio (vetas, mesas, agujas) y no hay una banda horizontal que reproducir.
pub fn strata_for(kind: WorldKind, seed: u32) -> Option<StrataTable> {
    match kind {
        WorldKind::Vertical => Some(vertical_bands(seed)),
        WorldKind::VerticalBiomes | WorldKind::VerticalScenic => Some(biome_bands(seed)),
        WorldKind::Plain | WorldKind::Caves | WorldKind::City | WorldKind::Scenic => None,
    }
}

/// Bloques que cubre la tabla como mínimo: del suelo al techo del relieve más 24 de margen.
///
/// El margen es el del generador original (la tabla se rellenaba por bandas completas y la
/// última puede pasarse del techo). Se conserva tal cual para no mover ni un material.
const fn minimum_len() -> usize {
    (vertical::MAX_TERRAIN - StrataTable::FLOOR + 24) as usize
}

/// Bandas del mundo «Vertical» de P2: piedra, arenisca, roca y grava.
fn vertical_bands(seed: u32) -> StrataTable {
    let mut materials = Vec::with_capacity(minimum_len());
    let mut band = 0u32;
    while materials.len() < minimum_len() {
        let h = mix(band ^ seed ^ S_STRATA);
        let thick = band_thickness(h);
        let m = rnd(h, 1);
        let material = if m < 0.5 {
            STONE
        } else if m < 0.72 {
            SANDSTONE
        } else if m < 0.9 {
            ROCK
        } else {
            GRAVEL
        };
        for _ in 0..thick {
            materials.push(material);
        }
        band += 1;
    }
    StrataTable {
        materials: materials.into_boxed_slice(),
    }
}

/// Bandas del mundo con biomas: caliza en la banda de cuevas y roca oscura al fondo.
///
/// Es la misma secuencia que usaba `biomes::build_strata`: el material cambia con la altura
/// de la banda (fondo, cuevas, superficie) además del hash.
fn biome_bands(seed: u32) -> StrataTable {
    let mut materials = Vec::with_capacity(minimum_len());
    let mut band = 0u32;
    let mut y = StrataTable::FLOOR;
    while materials.len() < minimum_len() {
        let h = mix(band ^ seed ^ S_BIOME_STRATA);
        let thick = band_thickness(h);
        let m = rnd(h, 1);
        let material = if y < super::biome::DEEP_TOP {
            if m < 0.55 {
                STONE
            } else if m < 0.85 {
                ROCK
            } else {
                GRAVEL
            }
        } else if y < super::biome::CAVE_TOP {
            if m < 0.62 {
                LIMESTONE
            } else if m < 0.9 {
                STONE
            } else {
                ROCK
            }
        } else if m < 0.5 {
            STONE
        } else if m < 0.72 {
            SANDSTONE
        } else if m < 0.9 {
            ROCK
        } else {
            GRAVEL
        };
        for _ in 0..thick {
            materials.push(material);
        }
        y += thick as i32;
        band += 1;
    }
    StrataTable {
        materials: materials.into_boxed_slice(),
    }
}

/// Grosor de una banda a partir del hash: entre [`MIN_BAND`] y [`MAX_BAND`] bloques.
#[inline]
const fn band_thickness(h: u32) -> usize {
    2 + (h % 6) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEEDS: [u32; 4] = [20261027, 7, 0xDEAD_BEEF, 1];

    #[test]
    fn la_tabla_es_determinista_y_cubre_el_relieve() {
        for seed in SEEDS {
            for kind in [WorldKind::Vertical, WorldKind::VerticalBiomes] {
                let a = strata_for(kind, seed).expect("mundo vertical");
                let b = strata_for(kind, seed).expect("mundo vertical");
                assert_eq!(a, b, "misma semilla, misma tabla ({kind:?})");
                assert!(
                    a.len() >= minimum_len(),
                    "la tabla cubre el relieve: {} >= {}",
                    a.len(),
                    minimum_len()
                );
                assert!(
                    a.len() <= minimum_len() + MAX_BAND as usize,
                    "el sobrante de la última banda está acotado: {}",
                    a.len()
                );
            }
        }
    }

    #[test]
    fn la_tabla_solo_lleva_materiales_de_roca_y_bandas_de_2_a_7() {
        for seed in SEEDS {
            let table = strata_for(WorldKind::Vertical, seed).expect("mundo vertical");
            let mut run = 0usize;
            let mut previous = None;
            for &material in table.materials() {
                assert!(
                    [STONE, SANDSTONE, ROCK, GRAVEL].contains(&material),
                    "material inesperado en los estratos: {material}"
                );
                if Some(material) == previous {
                    run += 1;
                } else {
                    if previous.is_some() {
                        assert!(
                            run >= MIN_BAND as usize,
                            "banda de {run} bloques, mínimo {MIN_BAND}"
                        );
                    }
                    previous = Some(material);
                    run = 1;
                }
            }
        }
    }

    #[test]
    fn por_debajo_del_suelo_la_roca_es_piedra() {
        let table = strata_for(WorldKind::Vertical, 20261027).expect("mundo vertical");
        for y in [-1, -2, -128, vertical::MIN_Y] {
            assert_eq!(table.at(y), STONE, "y = {y}");
        }
        assert_eq!(
            table.band(-1),
            table.materials()[0],
            "el generador con biomas recorta a la primera banda"
        );
    }

    #[test]
    fn el_final_de_la_tabla_repite_la_ultima_banda() {
        let table = strata_for(WorldKind::Vertical, 20261027).expect("mundo vertical");
        let top = table.len() as i32 + StrataTable::FLOOR + 100;
        assert_eq!(
            table.at(top),
            *table.materials().last().expect("tabla no vacía")
        );
    }
}
