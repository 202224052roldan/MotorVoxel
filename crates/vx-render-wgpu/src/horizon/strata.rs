//! Materiales del terreno lejano: tabla de estratos de vx-core -> colores del atlas.
//!
//! El horizonte no tiene vóxeles: es una malla 2.5D de alturas, así que no puede pintar
//! estratos con bloques. Para que un acantilado lejano se lea como el cercano, el fragment
//! shader de `horizon.wgsl` elige el material por `world.y` con la **misma** tabla que el
//! generador y lo colorea con el color medio de la capa del atlas de ese bloque, que es lo
//! que se ve al mirar el anillo ×4 desde lejos.
//!
//! Qué viaja a la GPU (y por qué así):
//!
//! * Una textura 2D `R8Uint` de 256×4 con un **índice de material por altura**. Es una
//!   lectura entera por fragmento, sin filtrado, sin sampler y sin sorpresas de precisión;
//!   256 de ancho deja el índice como dos operaciones de bits (`& 255` y `>> 8`) y cabe en
//!   cualquier límite de GL (256² es el mínimo de GLES 3 para texturas 2D).
//! * Los colores en el uniform de la paleta, ya **lineales**: ocho `vec4` como mucho (128 B).
//!   No se guardan en la textura porque el atlas es sRGB y `textureLoad` sobre un formato
//!   sRGB no decodifica igual en todos los backends (GL lo hace al leer; otras APIs no), así
//!   que un color ahí sería ambiguo. En `f32` es exacto y coincide con el ×4.
//!
//! Los colores salen del atlas **que se acaba de subir** (recetas clásicas, `minefast` o un
//! pack de directorio), no de una tabla paralela: si el jugador cambia las texturas, el
//! horizonte cambia con ellas.

use vx_core::gen::biome::SNOW_LINE;
use vx_core::gen::strata::StrataTable;
use vx_core::tex::mips::TileMipImages;
use vx_core::tex::{TileId, TileMap};
use vx_core::{BlockId, BlockIdExt, GRAVEL, LIMESTONE, ROCK, SANDSTONE, STONE};
use vx_render::RenderError;

/// Materiales distintos que caben en el uniform. Hoy la tabla usa cinco (piedra,
/// arenisca, roca, grava y caliza); ocho deja margen sin pasar de 128 B.
pub(crate) const MAX_MATERIALS: usize = 8;

/// Ancho de la textura de estratos. El índice se parte en `i & 255` / `i >> 8`.
pub(crate) const STRATA_WIDTH: u32 = 256;

// Los umbrales y las funciones de reparto de abajo son el **espejo CPU** de horizon.wgsl:
// el shader lleva los mismos números y las pruebas comparan contra estas funciones. No se
// usan en producción (el reparto lo hace la GPU), así que solo se compilan para pruebas.

/// Pendiente a la que una pared ya es **roca** (`normal.y`, 1 = llano).
///
/// Sale de la regla del generador cercano: a partir de 3 bloques de desnivel por bloque
/// horizontal (`gen::scenic::vertical`, paso 3) la superficie es roca desnuda, y eso es
/// `1 / sqrt(1 + 3²) = 0,316`. Espejo de la constante del WGSL.
#[cfg(test)]
pub(crate) const ROCK_STEEP: f32 = 0.32;

/// Pendiente a la que la superficie ya es **llano** para el generador (2 bloques por bloque,
/// `1 / sqrt(1 + 2²) = 0,447`). Entre este valor y [`ROCK_STEEP`] el horizonte mezcla.
#[cfg(test)]
pub(crate) const ROCK_FLAT: f32 = 0.45;

/// Pendiente mínima para que la nieve se pose (`normal.y`): una pared nevada se ve como
/// roca, igual que en el terreno cercano, donde la pendiente rompe la nieve con piedra.
#[cfg(test)]
pub(crate) const SNOW_FLAT: f32 = 0.55;

/// Pendiente a la que la nieve cubre del todo.
#[cfg(test)]
pub(crate) const SNOW_LEVEL: f32 = 0.75;

/// Bloques por debajo de [`SNOW_LINE`] a los que ya puede empezar la nieve.
///
/// El generador no usa una cota recta: dos ruidos de baja frecuencia mueven la línea por
/// columna hasta ±35 bloques (y los neveros bajan a `SNOW_LINE - 90`). El horizonte no
/// puede leer ese ruido (costaría una lectura de textura de ruido por fragmento), así que
/// usa la ventana de la línea y deja que la mezcla suave la difumine.
pub(crate) const SNOW_TONGUE: f32 = 40.0;

/// Bloques por encima de [`SNOW_LINE`] a los que la nieve es plena.
pub(crate) const SNOW_FADE: f32 = 20.0;

/// Cota con la que se apaga la nieve: sin estratos (mundos no verticales) no hay alta
/// montaña que pintar de blanco, así que la ventana se va fuera de cualquier altura.
const SNOW_OFF: f32 = 1.0e9;

/// Colores medios (lineales) de las capas del atlas que usan los estratos y la nieve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AtlasTints {
    stone: [f32; 3],
    sandstone: [f32; 3],
    rock: [f32; 3],
    gravel: [f32; 3],
    limestone: [f32; 3],
    snow: [f32; 3],
}

impl AtlasTints {
    /// Color lineal de un material de roca. Un material sin entrada cae en piedra: es el
    /// basamento del mundo y el color de reserva del generador.
    pub(crate) fn of(&self, block: BlockId) -> [f32; 3] {
        if block.same_material(SANDSTONE) {
            self.sandstone
        } else if block.same_material(ROCK) {
            self.rock
        } else if block.same_material(GRAVEL) {
            self.gravel
        } else if block.same_material(LIMESTONE) {
            self.limestone
        } else {
            self.stone
        }
    }

    /// Color lineal de la nieve.
    pub(crate) fn snow(&self) -> [f32; 3] {
        self.snow
    }
}

/// EOTF de sRGB (IEC 61966-2-1) en `f32`: la misma curva que decodifica el hardware al
/// muestrear el atlas `Rgba8UnormSrgb`.
fn srgb_to_linear(byte: u8) -> f32 {
    let value = f32::from(byte) / 255.0;
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Color medio **lineal** de una capa del atlas (nivel 0, 32×32 texeles).
pub(crate) fn mean_color(images: &TileMipImages, layer: u16) -> [f32; 3] {
    let base = images.layer(layer).base();
    let texels = f64::from(base.len() as u32 / 4).max(1.0);
    let mut sum = [0.0f64; 3];
    for texel in base.chunks_exact(4) {
        for (channel, slot) in sum.iter_mut().enumerate() {
            *slot += f64::from(srgb_to_linear(texel[channel]));
        }
    }
    sum.map(|value| (value / texels) as f32)
}

/// Extrae del atlas los colores medios que necesita el horizonte.
pub(crate) fn atlas_tints(
    images: &TileMipImages,
    map: &TileMap,
) -> Result<AtlasTints, RenderError> {
    let mean = |tile: TileId| -> Result<[f32; 3], RenderError> {
        let layer = map.layer_of(tile).ok_or_else(|| {
            RenderError::Other(format!(
                "horizonte: la capa {tile:?} no está en el catálogo"
            ))
        })?;
        Ok(mean_color(images, layer))
    };
    Ok(AtlasTints {
        stone: mean(TileId::Stone)?,
        // Un acantilado enseña la cara lateral: la arenisca lleva estratos en el lateral.
        sandstone: mean(TileId::SandstoneSide)?,
        rock: mean(TileId::Rock)?,
        gravel: mean(TileId::Gravel)?,
        limestone: mean(TileId::Limestone)?,
        snow: mean(TileId::Snow)?,
    })
}

/// `smoothstep` de WGSL: 0 por debajo de `edge0`, 1 por encima de `edge1`.
#[cfg(test)]
pub(crate) fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let t = ((value - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fracción de roca por pendiente: 1 en pared, 0 en llano, mezcla entre los umbrales.
///
/// Espejo exacto de `rock_amount` de `horizon.wgsl`.
#[cfg(test)]
pub(crate) fn rock_amount(normal_y: f32) -> f32 {
    1.0 - smoothstep(ROCK_STEEP, ROCK_FLAT, normal_y)
}

/// Tabla de estratos y colores lista para la GPU.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GpuStrata {
    /// Ancho de la textura de índices (siempre [`STRATA_WIDTH`]).
    pub(crate) width: u32,
    /// Filas de la textura de índices.
    pub(crate) height: u32,
    /// Un índice de material por altura, desde [`StrataTable::FLOOR`].
    pub(crate) indices: Vec<u8>,
    /// Color lineal de cada material, en el orden de [`Self::slots`].
    pub(crate) materials: [[f32; 4]; MAX_MATERIALS],
    /// Material de cada índice y su color, para las pruebas y los registros.
    pub(crate) slots: Vec<(BlockId, [f32; 3])>,
    /// Suelo de la tabla en el mundo (`y` por debajo del cual todo es piedra).
    pub(crate) floor: f32,
    /// Color lineal de la nieve.
    pub(crate) snow: [f32; 4],
    /// Cota a la que empieza la nieve.
    pub(crate) snow_start: f32,
    /// Cota a la que la nieve es plena.
    pub(crate) snow_end: f32,
    /// 1 = el horizonte pinta estratos; 0 = solo color de bioma (mundo sin estratos).
    pub(crate) strength: f32,
}

impl GpuStrata {
    /// Construye la tabla GPU desde la del generador y los colores del atlas.
    pub(crate) fn new(table: &StrataTable, tints: &AtlasTints) -> Result<Self, RenderError> {
        let mut slots: Vec<BlockId> = Vec::new();
        for &material in table.materials() {
            if !slots.iter().any(|&known| known.same_material(material)) {
                slots.push(material);
            }
            if slots.len() > MAX_MATERIALS {
                return Err(RenderError::Other(format!(
                    "horizonte: la tabla de estratos usa más de {MAX_MATERIALS} materiales"
                )));
            }
        }
        if slots.is_empty() {
            return Err(RenderError::Other(
                "horizonte: la tabla de estratos está vacía".into(),
            ));
        }
        let mut materials = [[0.0f32; 4]; MAX_MATERIALS];
        for (slot, material) in slots.iter().enumerate() {
            let color = tints.of(*material);
            materials[slot] = [color[0], color[1], color[2], 1.0];
        }
        let mut indices = Vec::with_capacity(table.len());
        for &material in table.materials() {
            let slot = slots
                .iter()
                .position(|&known| known.same_material(material))
                .unwrap_or(0);
            indices.push(slot as u8);
        }
        let height = (indices.len() as u32).div_ceil(STRATA_WIDTH).max(1);
        indices.resize((height * STRATA_WIDTH) as usize, 0);
        let snow = tints.snow();
        Ok(Self {
            width: STRATA_WIDTH,
            height,
            indices,
            materials,
            slots: slots.into_iter().map(|m| (m, tints.of(m))).collect(),
            floor: StrataTable::FLOOR as f32,
            snow: [snow[0], snow[1], snow[2], 1.0],
            snow_start: SNOW_LINE as f32 - SNOW_TONGUE,
            snow_end: SNOW_LINE as f32 + SNOW_FADE,
            strength: 1.0,
        })
    }

    /// Horizonte sin estratos: el color del bioma manda y la nieve queda apagada.
    ///
    /// Es la ruta de los mundos clásicos y de Paisaje, donde la roca no se ordena en bandas
    /// horizontales y no hay cota de nieve.
    pub(crate) fn flat() -> Self {
        let mut materials = [[0.0f32; 4]; MAX_MATERIALS];
        materials[0] = [0.0, 0.0, 0.0, 1.0];
        Self {
            width: STRATA_WIDTH,
            height: 1,
            indices: vec![0; STRATA_WIDTH as usize],
            materials,
            slots: vec![(STONE, [0.0; 3])],
            floor: StrataTable::FLOOR as f32,
            snow: [0.0, 0.0, 0.0, 1.0],
            snow_start: SNOW_OFF,
            snow_end: SNOW_OFF + SNOW_TONGUE + SNOW_FADE,
            strength: 0.0,
        }
    }

    /// Índice de la tabla para una altura `y`, con el mismo recorte que el WGSL.
    ///
    /// Por debajo del suelo de la tabla devuelve el primer estrato (recorte del shader). En
    /// los mundos verticales el relieve no baja de `MIN_TERRAIN`, así que esa banda no se
    /// llega a pintar nunca.
    #[cfg(test)]
    pub(crate) fn index_at(&self, y: f32) -> usize {
        let last = (self.indices.len() - 1) as f32;
        (y - self.floor).floor().clamp(0.0, last) as usize
    }

    /// Color lineal del estrato de la altura `y` (sin luz). Espejo del WGSL.
    #[cfg(test)]
    pub(crate) fn color_at(&self, y: f32) -> [f32; 3] {
        let slot = usize::from(self.indices[self.index_at(y)]);
        let color = self.materials[slot];
        [color[0], color[1], color[2]]
    }

    /// Fracción de nieve por altura y pendiente. Espejo del WGSL.
    #[cfg(test)]
    pub(crate) fn snow_amount(&self, y: f32, normal_y: f32) -> f32 {
        smoothstep(self.snow_start, self.snow_end, y) * smoothstep(SNOW_FLAT, SNOW_LEVEL, normal_y)
    }

    /// Color lineal de la superficie lejana: roca por pendiente, nieve por altura y, en el
    /// resto, color del bioma. Espejo de `surface_tint` del WGSL.
    #[cfg(test)]
    pub(crate) fn surface_tint(&self, biome: [f32; 3], y: f32, normal_y: f32) -> [f32; 3] {
        let rock = rock_amount(normal_y) * self.strength;
        let mut color = biome;
        if rock > 0.0 {
            let stratum = self.color_at(y);
            for (channel, slot) in color.iter_mut().enumerate() {
                *slot = biome[channel] + (stratum[channel] - biome[channel]) * rock;
            }
        }
        let snow = self.snow_amount(y, normal_y);
        if snow > 0.0 {
            for (channel, slot) in color.iter_mut().enumerate() {
                *slot += (self.snow[channel] - *slot) * snow;
            }
        }
        color
    }
}

/// Luz de la ruta lejana: `0,55 · cielo + 0,45 · sol · color de la luz`.
///
/// Es `sky_lighting(1, sun)` de `atmosphere_common.wgsl` con la curva de cielo a 1 (el
/// horizonte no transporta luz de cielo por vértice: se supone cielo abierto). Con
/// `daylight = light_color = 1` da la fórmula de P7, `0,55 + 0,45 · sun`.
#[cfg(test)]
pub(crate) fn distant_light(daylight: [f32; 3], light_color: [f32; 3], sun: f32) -> [f32; 3] {
    let mut out = [0.0f32; 3];
    for channel in 0..3 {
        out[channel] = 0.55 * daylight[channel] + 0.45 * sun * light_color[channel];
    }
    out
}

#[cfg(test)]
mod tests;
