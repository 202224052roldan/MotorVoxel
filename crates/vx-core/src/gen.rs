//! Generación determinista de terreno.
//!
//! Sin crates externos y sin estado global: dadas las mismas coordenadas y semilla, la
//! sección se reproduce sin depender del orden de los workers. Paisaje usa funciones
//! de punto flotante cuya igualdad entre plataformas aún no se ha verificado.

use std::sync::Arc;

use crate::boxels::ShapeSection;
use crate::{Section, AIR, DIRT, GRASS, SAND, SEC, STONE, WATER, WOOD};

pub mod biome;
pub mod hydro;
pub mod scenic;
pub mod strata;

/// Reexporta la capa de hidrografía opcional (F13-P7) para que el resto del motor la
/// nombre como `gen::HydroLayer` sin depender de que viva en un submódulo.
pub use hydro::{ChannelStub, HydroId, HydroLayer, RiverNetwork, RiverSample};

/// Mundo «Vertical» (F13-P2): el relieve de Paisaje reescalado a -256..+799.
///
/// Se reexporta aquí para que el resto del motor lo nombre como `gen::vertical` y no
/// dependa de que viva dentro de `scenic` (es hijo suyo solo para reutilizar sus
/// funciones privadas de relieve, decisión de F13-P2).
pub use scenic::vertical;

/// Mundo «Vertical con biomas» (F13-P6a): el rango de P2 con clima, materiales y árboles.
pub use scenic::biomes;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldKind {
    /// Llanura con colinas suaves y agua: muchas superficies planas (el mejor caso del greedy).
    Plain,
    /// Terreno alto con cuevas: caras ocultas y geometría irregular.
    Caves,
    /// Ciudad: suelo plano + edificios huecos de paredes verticales (el peor caso de fusión).
    City,
    /// Paisaje: costas acantiladas, mesetas, agujas, lagos y árboles en 256 bloques de alto
    /// (ver [`scenic`]).
    Scenic,
    /// Vertical (F13-P2): Paisaje reescalado al rango -256..+799 (33 secciones, `sy` de
    /// -8 a 24), con fondo de roca no minable en -256, nivel del mar re-centrado en 384,
    /// cuevas 3D hasta el fondo y `gen_version` propio. El modo de referencia
    /// se puede cargar con `--vertical-reference` (ver [`vertical`]).
    ///
    /// **No** lleva contenido de biomas: su contrato de P2 congela 24 hashes
    /// (`crates/vx-core/tests/contrato_mundo_vertical.rs`). El contenido vive en
    /// [`WorldKind::VerticalBiomes`].
    Vertical,
    /// Vertical con biomas (F13-P6a): **el mismo rango y relieve** que [`WorldKind::Vertical`]
    /// más clima entero, modificador de relieve por familia, materiales de bioma, cuevas
    /// calizas/profundas con estalactitas y cristales, y árboles de bloque completo.
    ///
    /// `gen_version` **3**. Disponible con `--vertical-classic` en esta rama. El catálogo
    /// de F13 es [`biome::BiomeId`].
    VerticalBiomes,
    /// Mundo vertical con los seis biomas de Paisaje y su propio versionado (`--vertical`).
    VerticalScenic,
}

impl WorldKind {
    /// Secciones verticales que tiene una columna de este mundo (número, no rango).
    pub const fn sections_high(self) -> i32 {
        match self {
            WorldKind::Scenic => scenic::SECTIONS_HIGH,
            WorldKind::Vertical | WorldKind::VerticalBiomes | WorldKind::VerticalScenic => {
                vertical::SECTIONS_HIGH
            }
            _ => 3,
        }
    }

    /// Primera sección vertical de una columna (0 salvo en el mundo vertical, -8).
    pub const fn sy_min(self) -> i32 {
        match self {
            WorldKind::Vertical | WorldKind::VerticalBiomes | WorldKind::VerticalScenic => {
                vertical::SY_MIN
            }
            _ => 0,
        }
    }

    /// Última sección vertical de una columna (inclusive).
    pub const fn sy_max(self) -> i32 {
        self.sy_min() + self.sections_high() - 1
    }

    /// ¿Es un mundo de **rango vertical** (33 secciones, `sy` de -8 a 24)?
    ///
    /// Incluye el vertical de P2 y el vertical con biomas de P6a: comparten rango, fondo,
    /// nivel del mar y definición de "explorable". El contenido es lo que cambia.
    pub const fn is_vertical(self) -> bool {
        matches!(
            self,
            WorldKind::Vertical | WorldKind::VerticalBiomes | WorldKind::VerticalScenic
        )
    }

    /// ¿Es el mundo de biomas de F13-P6a?
    pub const fn is_biomes(self) -> bool {
        matches!(self, WorldKind::VerticalBiomes | WorldKind::VerticalScenic)
    }

    /// Primer bloque del mundo de una columna (0 salvo en el vertical, -256).
    pub const fn min_y(self) -> i32 {
        self.sy_min() * SEC as i32
    }

    /// Último bloque del mundo de una columna (inclusive).
    pub const fn max_y(self) -> i32 {
        (self.sy_max() + 1) * SEC as i32 - 1
    }

    /// Nivel del mar de este mundo: **una sola fuente** para la generación y para el agua.
    ///
    /// 40 en los mundos clásicos ([SEA_LEVEL]), el de Paisaje ([scenic::SEA_LEVEL], 62) y
    /// 384 en los verticales ([vertical::SEA_LEVEL], re-centrado en F13-P2).
    /// [crate::world::WorldSpec] lo publica con `sea_level()`; el generador y la futura
    /// capa de agua de F9 deben preguntarlo **aquí** en vez de repetir las constantes.
    pub const fn sea_level(self) -> i32 {
        match self {
            WorldKind::Scenic => scenic::SEA_LEVEL,
            WorldKind::Vertical | WorldKind::VerticalBiomes | WorldKind::VerticalScenic => {
                vertical::SEA_LEVEL
            }
            _ => SEA_LEVEL,
        }
    }

    /// Última capa no minable del fondo, si el mundo tiene fondo (solo el vertical).
    ///
    /// El motor no tenía fondo: en los mundos clásicos y en Paisaje el generador es
    /// infinito hacia abajo (el mundo cargado termina antes). El vertical sí define un
    /// fondo sólido de [`vertical::BEDROCK_LAYERS`] capas que no se puede editar; la
    /// edición F6 lo consulta con `BoxelEdits::with_floor`.
    pub const fn unbreakable_floor(self) -> Option<i32> {
        match self {
            WorldKind::Vertical | WorldKind::VerticalBiomes | WorldKind::VerticalScenic => {
                Some(vertical::MIN_Y + vertical::BEDROCK_LAYERS - 1)
            }
            _ => None,
        }
    }
}

/// Hash entero barato (sin multiplicaciones de punto flotante).
#[inline(always)]
fn mix(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

#[inline(always)]
pub(crate) fn hash2(x: i32, z: i32, seed: u32) -> u32 {
    mix((x as u32).wrapping_mul(0x9E37_79B1) ^ (z as u32).wrapping_mul(0x85EB_CA77) ^ seed)
}

#[inline(always)]
fn hash3(x: i32, y: i32, z: i32, seed: u32) -> u32 {
    mix((x as u32).wrapping_mul(0x9E37_79B1)
        ^ (y as u32).wrapping_mul(0xC2B2_AE3D)
        ^ (z as u32).wrapping_mul(0x85EB_CA77)
        ^ seed)
}

/// Valor pseudoaleatorio en [0,1) para una celda de la rejilla.
#[inline(always)]
fn rand01(x: i32, z: i32, seed: u32) -> f32 {
    (hash2(x, z, seed) >> 8) as f32 / 16_777_216.0
}

#[inline(always)]
fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// Ruido de valor 2D con interpolación suave.
pub fn value_noise2(x: f32, z: f32, seed: u32) -> f32 {
    let x0 = x.floor();
    let z0 = z.floor();
    let fx = smooth(x - x0);
    let fz = smooth(z - z0);
    let (xi, zi) = (x0 as i32, z0 as i32);
    let a = rand01(xi, zi, seed);
    let b = rand01(xi + 1, zi, seed);
    let c = rand01(xi, zi + 1, seed);
    let d = rand01(xi + 1, zi + 1, seed);
    let ab = a + (b - a) * fx;
    let cd = c + (d - c) * fx;
    ab + (cd - ab) * fz
}

/// fBm (varias octavas de ruido de valor).
pub fn fbm2(x: f32, z: f32, seed: u32, octaves: u32) -> f32 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let mut freq = 1.0;
    let mut norm = 0.0;
    for o in 0..octaves {
        sum += value_noise2(x * freq, z * freq, seed.wrapping_add(o * 7919)) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    sum / norm
}

/// Nivel del mar de los mundos clásicos (Plain, Caves, City) en bloques.
///
/// Se expone desde F13-P2 para que [`crate::world::WorldSpec`] pueda publicar el nivel del
/// mar de cada mundo sin repetir la constante (Paisaje tiene la suya en [`scenic::SEA_LEVEL`]
/// y el vertical en [`vertical::SEA_LEVEL`]).
pub const SEA_LEVEL: i32 = 40;
const BASE_HEIGHT: i32 = 44;

/// Altura del terreno en coordenadas globales de bloque.
/// En Paisaje es la altura base aproximada, sin los rasgos celulares ni los árboles.
/// Para consultar el terreno completo se usa la sección generada.
pub fn height_at(kind: WorldKind, x: i32, z: i32, seed: u32) -> i32 {
    match kind {
        WorldKind::Plain => {
            let h = fbm2(x as f32 * 0.012, z as f32 * 0.012, seed, 4);
            BASE_HEIGHT + (h * 18.0) as i32 - 6
        }
        WorldKind::Caves => {
            let h = fbm2(x as f32 * 0.009, z as f32 * 0.009, seed, 5);
            BASE_HEIGHT + 10 + (h * 26.0) as i32
        }
        WorldKind::City => BASE_HEIGHT,
        WorldKind::Scenic => scenic::base_height(x, z, seed),
        WorldKind::Vertical => vertical::base_height(x, z, seed),
        // DEM propio del mundo de biomas (relieve natural + modificador por familia), el
        // mismo que usa el plan: el LOD y el terreno no se separan (spec §8.4).
        WorldKind::VerticalBiomes => biomes::surface_height(x, z, seed),
        WorldKind::VerticalScenic => biomes::scenic_surface_height(x, z, seed),
    }
}

/// Altura de la **superficie** del terreno en coordenadas de bloque: el DEM de entrada del
/// priority-flood de F9 (spec-agua-y-clima §3.1 y spec-mundo-vertical §9).
///
/// Es exactamente [`height_at`], pero con nombre y **contrato propios**: la hidrología
/// debe llamar aquí, y la precisión de cada mundo está declarada en vez de heredada de un
/// comentario. No cambia un byte de la generación: es el mismo mapa de alturas que ya usan
/// los mundos clásicos y el que usan Paisaje (`scenic::base_height`), `Vertical`
/// (`vertical::base_height`) y `VerticalBiomes` (`biomes::surface_height`).
///
/// | Mundo | Precisión | Qué falta y cota |
/// |---|---|---|
/// | `Plain` | **exacta** | es el último bloque sólido de la columna (38..=55) |
/// | `Caves` | **exacta** | las cuevas solo tallan por debajo de `h - 2` (54..=79) |
/// | `City` | aproximada | nivel de calle (44); los edificios suben hasta 73 y la calle se rellena hasta el tope del mundo (95), así que no hay DEM útil |
/// | `Scenic` | aproximada | relieve base sin rasgos celulares (agujas, farallones, mesetas, lagos) ni árboles; 32..=255 |
/// | `Vertical` | aproximada | base de Paisaje re-centrada, sin rasgos, sin pilares ni cuevas; 32..=780 |
/// | `VerticalBiomes` | aproximada | relieve natural + modificador de familia, sin lagos de cuenca, sin la relajación de pendiente y sin cuevas; 32..=780 |
///
/// Los tests `tests/f13_p7_drenaje.rs` miden esa precisión por mundo: donde es exacta, el
/// valor coincide con el bloque sólido más alto de la columna generada. Donde es aproximada
/// se declara una **cota**: en `VerticalBiomes` el DEM se separa del suelo generado como
/// mucho 32 bloques (el caso peor es una columna dentro de un lago de cuenca, que baja el
/// suelo hasta ~15 bloques y no está en la función de altura); medido: máximo **1 bloque**
/// de diferencia en 24 576 columnas medidas.
pub fn surface_height(kind: WorldKind, x: i32, z: i32, seed: u32) -> i32 {
    height_at(kind, x, z, seed)
}

/// ¿Hay edificio en esta celda de 16×16? Devuelve la altura del techo (0 = no hay).
fn building_at(x: i32, z: i32, seed: u32) -> i32 {
    let cx = x.div_euclid(16);
    let cz = z.div_euclid(16);
    let city_seed = seed ^ 0xC17_0000u32;
    let h = hash2(cx, cz, city_seed);
    if h.is_multiple_of(3) {
        return 0; // calle
    }
    let lx = x.rem_euclid(16);
    let lz = z.rem_euclid(16);
    if !(2..14).contains(&lx) || !(2..14).contains(&lz) {
        return 0; // acera
    }
    BASE_HEIGHT + 6 + (h % 24) as i32
}

/// Rejilla de ruido 3D precalculada para cuevas: se muestrea en una retícula de 8 bloques
/// (5×5×5 por sección) y luego se interpola trilinealmente. Sin esto, la generación
/// calculaba 8 hashes **por vóxel** y costaba 5,5 ms por sección en lugar de ~0,2 ms.
struct CaveLattice {
    values: [[[f32; 5]; 5]; 5],
}

impl CaveLattice {
    fn build(sx: i32, sy: i32, sz: i32, seed: u32) -> Self {
        let mut values = [[[0.0f32; 5]; 5]; 5];
        for (iy, vy) in values.iter_mut().enumerate() {
            for (iz, vz) in vy.iter_mut().enumerate() {
                for (ix, cell) in vz.iter_mut().enumerate() {
                    let gx = sx * SEC as i32 + ix as i32 * 8;
                    let gy = sy * SEC as i32 + iy as i32 * 8;
                    let gz = sz * SEC as i32 + iz as i32 * 8;
                    *cell = (hash3(gx, gy, gz, seed ^ 0xCAFE) >> 8) as f32 / 16_777_216.0;
                }
            }
        }
        Self { values }
    }

    #[inline]
    fn sample(&self, lx: usize, ly: usize, lz: usize) -> f32 {
        // La retícula arranca en el origen de la sección. Sus coordenadas
        // locales producen los mismos índices y fracciones que dividir el
        // desplazamiento global por ocho, sin pisos de punto flotante.
        const STEP: usize = 8;
        let axis = |local: usize| (local / STEP, smooth((local % STEP) as f32 / STEP as f32));
        let (ix, tx) = axis(lx);
        let (iy, ty) = axis(ly);
        let (iz, tz) = axis(lz);
        let v = &self.values;
        let c00 = v[iy][iz][ix] + (v[iy][iz][ix + 1] - v[iy][iz][ix]) * tx;
        let c10 = v[iy][iz + 1][ix] + (v[iy][iz + 1][ix + 1] - v[iy][iz + 1][ix]) * tx;
        let c01 = v[iy + 1][iz][ix] + (v[iy + 1][iz][ix + 1] - v[iy + 1][iz][ix]) * tx;
        let c11 = v[iy + 1][iz + 1][ix] + (v[iy + 1][iz + 1][ix + 1] - v[iy + 1][iz + 1][ix]) * tx;
        let c0 = c00 + (c10 - c00) * tz;
        let c1 = c01 + (c11 - c01) * tz;
        c0 + (c1 - c0) * ty
    }
}

/// Genera una sección completa en coordenadas de sección.
///
/// En el mundo vertical cualquier `sy` de -8 a 24 se genera con el mismo plan de columna
/// que `generate_column` (la clave de sección es `[i32; 3]` y el mesher trabaja en
/// coordenadas locales, así que las secciones negativas no necesitan nada especial).
///
/// Es [`generate_section_with`] sin capa de hidrografía: mismo camino y mismos bytes.
pub fn generate_section(kind: WorldKind, sx: i32, sy: i32, sz: i32, seed: u32) -> Section {
    generate_section_with(kind, sx, sy, sz, seed, None)
}

/// Igual que [`generate_section`] con una **capa de hidrografía** opcional (F13-P7).
///
/// El tallado del cauce existe en los modos verticales con biomas
/// (`gen::biomes::ColumnPlan::build_with`): es el único que tiene un sitio donde aplicarlo
/// entre el relieve y los árboles. En los demás mundos la capa **se ignora** a propósito
/// (la generación de Paisaje y de `Vertical` está congelada por sus contratos, y los
/// clásicos no tienen cauce): pasar `Some` ahí da exactamente el mismo mundo que `None`.
///
/// Con `None` la salida es **byte a byte** la de siempre (lo comprueba
/// `tests/f13_p7_drenaje.rs`).
pub fn generate_section_with(
    kind: WorldKind,
    sx: i32,
    sy: i32,
    sz: i32,
    seed: u32,
    hydro: Option<&dyn HydroLayer>,
) -> Section {
    if kind == WorldKind::Scenic {
        return scenic::ColumnPlan::build(sx, sz, seed).section(sy);
    }
    if kind == WorldKind::Vertical {
        return vertical::ColumnPlan::build(sx, sz, seed).section(sy);
    }
    if kind.is_biomes() {
        return biomes::ColumnPlan::build_for(kind, sx, sz, seed, hydro).section(sy);
    }
    // Mundos clásicos: no hay punto de tallado, la capa se ignora (ver el doc de arriba).
    let base_y = sy * SEC as i32;

    // 1) Mapa de alturas por COLUMNA (32×32), no por vóxel: 1024 evaluaciones en vez de 32768.
    let mut heights = [[0i32; SEC]; SEC];
    let mut roofs = [[0i32; SEC]; SEC];
    for z in 0..SEC {
        for x in 0..SEC {
            let gx = sx * SEC as i32 + x as i32;
            let gz = sz * SEC as i32 + z as i32;
            heights[z][x] = height_at(kind, gx, gz, seed);
            if kind == WorldKind::City {
                roofs[z][x] = building_at(gx, gz, seed);
            }
        }
    }

    // 2) Campo de cuevas precalculado una vez por sección.
    let caves = if kind == WorldKind::Caves {
        Some(CaveLattice::build(sx, sy, sz, seed))
    } else {
        None
    };

    Section::from_fn(|lx, ly, lz| {
        let x = sx * SEC as i32 + lx as i32;
        let y = base_y + ly as i32;
        let z = sz * SEC as i32 + lz as i32;

        match kind {
            WorldKind::City => {
                let roof = roofs[lz][lx];
                if roof == 0 {
                    // suelo de calle
                    if y < BASE_HEIGHT - 2 {
                        STONE
                    } else {
                        SAND
                    }
                } else if y < BASE_HEIGHT - 2 {
                    STONE
                } else if y == BASE_HEIGHT - 1 {
                    SAND
                } else if y >= roof {
                    AIR
                } else {
                    // paredes y techo
                    let lx = x.rem_euclid(16);
                    let lz = z.rem_euclid(16);
                    if y == roof - 1 || lx == 2 || lx == 13 || lz == 2 || lz == 13 {
                        STONE
                    } else {
                        AIR
                    }
                }
            }
            _ => {
                let h = heights[lz][lx];
                if y > h {
                    if y <= SEA_LEVEL {
                        WATER
                    } else {
                        AIR
                    }
                } else {
                    // cuevas solo bajo la superficie
                    let is_cave = match &caves {
                        Some(c) if y < h - 2 && y > 4 => c.sample(lx, ly, lz) > 0.63,
                        _ => false,
                    };
                    if is_cave {
                        AIR
                    } else if y >= h - 1 {
                        if h <= SEA_LEVEL + 1 {
                            SAND
                        } else {
                            GRASS
                        }
                    } else if y >= h - 4 {
                        DIRT
                    } else if (hash3(x, y, z, seed) & 0xFF) == 0 {
                        WOOD // veta rara, para romper la monotonía y probar variedad de paleta
                    } else {
                        STONE
                    }
                }
            }
        }
    })
}

/// Genera las `kind.sections_high()` secciones de una columna, de abajo arriba.
///
/// Idéntico a llamar a [`generate_section`] para cada `sy`, pero los mundos con trabajo 2D
/// caro (Paisaje y Vertical) lo calculan una sola vez por columna. El índice `i` de la
/// lista corresponde a `sy = kind.sy_min() + i` (0 para los mundos clásicos y Paisaje,
/// -8 para el vertical).
///
/// Es [`generate_column_with`] sin capa de hidrografía: mismo camino y mismos bytes.
pub fn generate_column(kind: WorldKind, sx: i32, sz: i32, seed: u32) -> Vec<Section> {
    generate_column_with(kind, sx, sz, seed, None)
}

/// P6b: la columna y sus **formas generadas** por sección (ramas finas y pie de los troncos
/// del mundo de biomas). Solo `VerticalBiomes` las produce; en el resto la lista de formas es
/// toda `None`. Los bloques son exactamente los de [`generate_column`].
pub fn generate_column_shaped(
    kind: WorldKind,
    sx: i32,
    sz: i32,
    seed: u32,
) -> (Vec<Section>, Vec<Option<Arc<ShapeSection>>>) {
    generate_column_shaped_with(kind, sx, sz, seed, None)
}

/// Igual que [`generate_column_shaped`] con una **capa de hidrografía** opcional (F9).
///
/// La capa se aplica en los modos verticales con biomas; en el resto se ignora y devuelve las
/// secciones de [`generate_column_with`] sin formas generadas. Con `None` es byte a byte
/// idéntica a [`generate_column_shaped`].
pub fn generate_column_shaped_with(
    kind: WorldKind,
    sx: i32,
    sz: i32,
    seed: u32,
    hydro: Option<&dyn HydroLayer>,
) -> (Vec<Section>, Vec<Option<Arc<ShapeSection>>>) {
    if kind.is_biomes() {
        let plan = biomes::ColumnPlan::build_for(kind, sx, sz, seed, hydro);
        (kind.sy_min()..=kind.sy_max())
            .map(|sy| plan.section_with_shapes(sy))
            .unzip()
    } else {
        let sections = generate_column_with(kind, sx, sz, seed, hydro);
        let shapes = vec![None; sections.len()];
        (sections, shapes)
    }
}

/// Igual que [`generate_column`] con una **capa de hidrografía** opcional (F13-P7).
///
/// La capa se aplica en los modos verticales con biomas; en el resto se ignora (ver
/// [`generate_section_with`]). El pool de generación comparte la red que hornea F9.
pub fn generate_column_with(
    kind: WorldKind,
    sx: i32,
    sz: i32,
    seed: u32,
    hydro: Option<&dyn HydroLayer>,
) -> Vec<Section> {
    match kind {
        WorldKind::Scenic => {
            let plan = scenic::ColumnPlan::build(sx, sz, seed);
            (kind.sy_min()..=kind.sy_max())
                .map(|sy| plan.section(sy))
                .collect()
        }
        WorldKind::Vertical => {
            let plan = vertical::ColumnPlan::build(sx, sz, seed);
            (kind.sy_min()..=kind.sy_max())
                .map(|sy| plan.section(sy))
                .collect()
        }
        WorldKind::VerticalBiomes | WorldKind::VerticalScenic => {
            let plan = biomes::ColumnPlan::build_for(kind, sx, sz, seed, hydro);
            (kind.sy_min()..=kind.sy_max())
                .map(|sy| plan.section(sy))
                .collect()
        }
        _ => (kind.sy_min()..=kind.sy_max())
            .map(|sy| generate_section_with(kind, sx, sy, sz, seed, hydro))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_sections_eq(a: &[Section], b: &[Section]) {
        assert_eq!(a.len(), b.len());
        for (sa, sb) in a.iter().zip(b.iter()) {
            for y in 0..SEC {
                for z in 0..SEC {
                    for x in 0..SEC {
                        assert_eq!(sa.get(x, y, z), sb.get(x, y, z));
                    }
                }
            }
        }
    }

    #[test]
    fn generate_column_shaped_with_none_equivale_a_sin_capa() {
        let seed = 20_261_027;
        for (kind, sx, sz) in [
            (WorldKind::VerticalBiomes, 0, 0),
            (WorldKind::VerticalBiomes, -1, 2),
            (WorldKind::Scenic, 1, -1),
            (WorldKind::Plain, 0, 0),
        ] {
            let (plain_sec, plain_shp) = generate_column_shaped(kind, sx, sz, seed);
            let (none_sec, none_shp) = generate_column_shaped_with(kind, sx, sz, seed, None);
            assert_sections_eq(&plain_sec, &none_sec);
            assert_eq!(plain_shp.len(), none_shp.len());
            for (pa, pb) in plain_shp.iter().zip(none_shp.iter()) {
                assert_eq!(
                    pa.as_ref().map(|s| s.as_ref()),
                    pb.as_ref().map(|s| s.as_ref())
                );
            }
        }
    }

    #[test]
    fn generate_column_shaped_with_aplica_hidro_solo_en_vertical_biomes() {
        let seed = 20_261_027;
        let stub = ChannelStub::new(seed);

        let (base_sec, _) =
            generate_column_shaped_with(WorldKind::VerticalBiomes, 0, 0, seed, None);
        let (hydro_sec, hydro_shp) =
            generate_column_shaped_with(WorldKind::VerticalBiomes, 0, 0, seed, Some(&stub));
        let direct_hydro = generate_column_with(WorldKind::VerticalBiomes, 0, 0, seed, Some(&stub));
        assert_sections_eq(&hydro_sec, &direct_hydro);
        assert_eq!(hydro_shp.len(), hydro_sec.len());

        let difiere = base_sec.iter().zip(hydro_sec.iter()).any(|(a, b)| {
            (0..SEC).any(|y| (0..SEC).any(|z| (0..SEC).any(|x| a.get(x, y, z) != b.get(x, y, z))))
        });
        assert!(
            difiere,
            "el canal de prueba debe modificar la columna (0, 0)"
        );

        // En mundos distintos de VerticalBiomes la capa se ignora.
        let (plain_none, plain_shp_none) =
            generate_column_shaped_with(WorldKind::Plain, 0, 0, seed, None);
        let (plain_stub, plain_shp_stub) =
            generate_column_shaped_with(WorldKind::Plain, 0, 0, seed, Some(&stub));
        assert_sections_eq(&plain_none, &plain_stub);
        assert!(plain_shp_none.iter().all(Option::is_none));
        assert!(plain_shp_stub.iter().all(Option::is_none));
    }
}
