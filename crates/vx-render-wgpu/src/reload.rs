//! Recarga aislada de una capa del atlas de bloques (F4 · P9).
//!
//! F6 regenera **una** capa y sus mips, y la sustituye en el array sin re-meshear, sin
//! recrear el pipeline y sin esperar a la GPU. Este módulo hace la parte que no depende de
//! wgpu (generar la cadena con las recetas de P2 y validar el contrato) y la subida de los
//! seis niveles; el backend solo aporta la textura y el `Queue`.
//!
//! # Qué NO cambia
//!
//! * `TileMap`, las identidades de baldosa y las recetas: la variante 0 reproduce **byte a
//!   byte** lo que se subió al arrancar (probado en `tests`).
//! * La receta legacy: una variante de sesión explícita mezcla la semilla de la capa; no se
//!   toca `recipes::seed_for` ni ninguna tabla.
//! * La malla: no se pide ningún meshing ni se toca el `Streamer`.
//!
//! # Por qué la generación no vive en el trait del backend
//!
//! `vx-render` no depende de `vx-core` a propósito (la capa de render no sabe de bloques ni
//! de recetas). Por eso el trait recibe los niveles ya generados como `&[&[u8]]` y este
//! módulo, que sí depende de `vx-core`, es quien genera y valida.

use std::time::Instant;

use crate::texture::UploadReport;
use vx_core::tex::mips::{self, MipInputError, TileMips};
use vx_core::tex::{recipes, TileId, TileMap, MIPS};
use vx_render::{LayerReload, RenderBackend, RenderError};
use wgpu::{Queue, Texture};

/// Error de una recarga de capa.
#[derive(Debug)]
pub enum ReloadError {
    /// La capa pedida no existe en el catálogo.
    LayerOutOfRange {
        /// Capa pedida.
        layer: u16,
        /// Capas reales de la tabla.
        layers: u16,
    },
    /// La capa existe en el array pero no tiene identidad de baldosa registrada.
    MissingTile {
        /// Capa pedida.
        layer: u16,
    },
    /// La identidad no tiene material dueño (invariante rota de la tabla).
    MissingMaterial {
        /// Capa pedida.
        layer: u16,
    },
    /// La cadena generada no cumple el contrato de P3.
    MipChain(MipInputError),
    /// El backend rechazó la recarga (tamaño de nivel, capa fuera del array, ...).
    Backend(RenderError),
}

impl core::fmt::Display for ReloadError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ReloadError::LayerOutOfRange { layer, layers } => {
                write!(f, "capa {layer} fuera de la tabla (0..{layers})")
            }
            ReloadError::MissingTile { layer } => {
                write!(
                    f,
                    "la capa {layer} no tiene identidad de baldosa registrada"
                )
            }
            ReloadError::MissingMaterial { layer } => {
                write!(f, "la capa {layer} no tiene material dueño en la tabla")
            }
            ReloadError::MipChain(error) => write!(f, "cadena de mips inválida: {error}"),
            ReloadError::Backend(error) => write!(f, "el backend rechazó la recarga: {error}"),
        }
    }
}

impl core::error::Error for ReloadError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            ReloadError::MipChain(error) => Some(error),
            ReloadError::Backend(error) => Some(error),
            _ => None,
        }
    }
}

/// Mezcla determinista de la variante de sesión (misma familia que el ruido de la spec §4.2).
#[inline]
pub fn variant_seed(variant: u64) -> u64 {
    let mut z = variant.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Identidad de baldosa de una capa.
///
/// No se asume que la capa sea el índice de `TileId`: se recorre la tabla de capas, que es
/// la misma que usa el horneado del vértice.
pub fn layer_tile(map: &TileMap, layer: u16) -> Option<TileId> {
    map.tiles()
        .find(|(capa, _)| *capa == layer)
        .map(|(_, tile)| tile)
}

/// Semilla con la que se genera una capa para una variante de sesión.
///
/// La variante 0 devuelve **exactamente** la semilla del arranque (mismos bytes); cualquier
/// otra mezcla con `variant_seed`, de forma determinista y sin tocar la receta.
pub fn layer_seed(map: &TileMap, layer: u16, variant: u64) -> Option<u64> {
    let tile = layer_tile(map, layer)?;
    let def = map.def_of_tile(tile)?;
    let base = recipes::seed_for(def.seed, tile);
    Some(if variant == 0 {
        base
    } else {
        base ^ variant_seed(variant)
    })
}

/// Genera la cadena de seis mips de **una** capa con la variante pedida.
///
/// Coste medido: 0.1-0.5 ms por capa (P3), el mismo camino que el arranque pero de una sola
/// capa y con la semilla mezclada solo si la variante no es 0.
pub fn render_layer_mips(map: &TileMap, layer: u16, variant: u64) -> Result<TileMips, ReloadError> {
    let layers = map.layer_count();
    let tile = layer_tile(map, layer).ok_or(ReloadError::LayerOutOfRange { layer, layers })?;
    let seed = layer_seed(map, layer, variant).ok_or(ReloadError::MissingMaterial { layer })?;
    let base = recipes::render_layer(tile, seed);
    TileMips::from_base(&base).map_err(ReloadError::MipChain)
}

/// Comprueba el contrato de una cadena antes de tocar la GPU.
///
/// Al trait llega un `&[&[u8]]` que escribe el llamante: aquí se valida que haya exactamente
/// `MIPS` niveles del tamaño de P3, para no subir basura al array.
pub fn validate_layer(layer: u16, capacity: u32, levels: &[&[u8]]) -> Result<(), RenderError> {
    if u32::from(layer) >= capacity {
        return Err(RenderError::Other(format!(
            "recarga: la capa {layer} está fuera del array (capacidad {capacity})"
        )));
    }
    if levels.len() != MIPS as usize {
        return Err(RenderError::Other(format!(
            "recarga: la capa {layer} trae {} niveles y la spec fija {MIPS}",
            levels.len()
        )));
    }
    for (mip, bytes) in levels.iter().enumerate() {
        let expected = mips::level_len(mip as u32);
        if bytes.len() != expected {
            return Err(RenderError::Other(format!(
                "recarga: el nivel {mip} de la capa {layer} mide {} B y P3 fija {expected} B",
                bytes.len()
            )));
        }
    }
    Ok(())
}

/// Sube los niveles de **una** capa con `write_texture` (uno por nivel).
///
/// Los niveles vienen ya validados por `validate_layer`. Es *staging* de CPU: no espera a la
/// GPU ni sincroniza. El orden de cola garantiza que el primer submit posterior ya muestrea
/// el contenido nuevo (lo comprueba la prueba de GPU `crate::p9_tests`).
pub(crate) fn upload_layer(
    queue: &Queue,
    texture: &Texture,
    layer: u16,
    levels: &[&[u8]],
) -> UploadReport {
    let plan_started = Instant::now();
    let calls = levels.len();
    let plan_ms = plan_started.elapsed().as_secs_f32() * 1000.0;

    let staging_started = Instant::now();
    let mut bytes = 0usize;
    for (mip, data) in levels.iter().enumerate() {
        let size = mips::level_size(mip as u32);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: mip as u32,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: u32::from(layer),
                },
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: Some(size),
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
        bytes += data.len();
    }
    let staging_ms = staging_started.elapsed().as_secs_f32() * 1000.0;

    UploadReport {
        calls,
        bytes,
        plan_ms,
        staging_ms,
    }
}

/// Informe de una recarga completa, con nombres honestos de lo que se midió.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReloadReport {
    /// Capa recargada.
    pub layer: u16,
    /// Identidad de la capa (para el log).
    pub tile: Option<TileId>,
    /// Variante de semilla de sesión usada.
    pub variant: u64,
    /// Llamadas `write_texture` (6; 12 si el camino del juego incluye el cutout auxiliar).
    pub calls: usize,
    /// Bytes útiles subidos (5 460 por cadena).
    pub bytes: usize,
    /// Generación de la cadena y su validación (CPU).
    pub gen_ms: f32,
    /// Preparación y *staging* de las seis llamadas (CPU, sin espera de GPU).
    pub staging_ms: f32,
}

impl ReloadReport {
    /// Coste de CPU de la recarga completa (generación + staging). No incluye GPU.
    pub fn cpu_ms(&self) -> f32 {
        self.gen_ms + self.staging_ms
    }
}

/// Recarga una capa de punta a punta: genera, valida y la sube por el trait del backend.
///
/// Devuelve un informe con la identidad de la capa, la variante y los tiempos de CPU. No
/// re-meshea ni toca el `Streamer`: el backend solo escribe los seis niveles del array.
pub fn reload_layer(
    backend: &mut dyn RenderBackend,
    map: &TileMap,
    layer: u16,
    variant: u64,
) -> Result<ReloadReport, ReloadError> {
    let gen_started = Instant::now();
    let chain = render_layer_mips(map, layer, variant)?;
    let tile = layer_tile(map, layer);
    let levels: Vec<&[u8]> = (0..MIPS).map(|mip| chain.level(mip)).collect();
    let gen_ms = gen_started.elapsed().as_secs_f32() * 1000.0;

    let report: LayerReload = backend
        .reload_texture_layer(layer, &levels)
        .map_err(ReloadError::Backend)?;
    Ok(ReloadReport {
        layer,
        tile,
        variant,
        calls: report.calls,
        bytes: report.bytes,
        gen_ms,
        staging_ms: report.cpu_ms,
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "reload/foliage_tests.rs"]
mod foliage_tests;

/// Camino del juego con follaje: la capa auxiliar alfa sigue la misma variante
/// cuando se recarga TallGrass. `reload_layer` conserva la API de una sola capa.
pub fn reload_layer_with_foliage(
    backend: &mut dyn RenderBackend,
    map: &TileMap,
    layer: u16,
    variant: u64,
) -> Result<ReloadReport, ReloadError> {
    let started = Instant::now();
    let auxiliary = if layer_tile(map, layer) == Some(TileId::TallGrass) {
        let seed = layer_seed(map, layer, variant).ok_or(ReloadError::MissingMaterial { layer })?;
        let base = vx_core::tex::foliage::render_cutout_with_recipe_seed(seed);
        let chain = TileMips::from_base(&base).map_err(ReloadError::MipChain)?;
        let levels: [&[u8]; MIPS as usize] = std::array::from_fn(|m| chain.level(m as u32));
        validate_layer(
            vx_core::tex::foliage::LAYER,
            u32::from(vx_core::tex::CAP),
            &levels,
        )
        .map_err(ReloadError::Backend)?;
        Some(chain)
    } else {
        None
    };
    let auxiliary_gen_ms = started.elapsed().as_secs_f32() * 1000.0;
    let mut report = reload_layer(backend, map, layer, variant)?;
    if let Some(chain) = auxiliary {
        let levels: [&[u8]; MIPS as usize] = std::array::from_fn(|m| chain.level(m as u32));
        let extra = backend
            .reload_texture_layer(vx_core::tex::foliage::LAYER, &levels)
            .map_err(ReloadError::Backend)?;
        report.gen_ms += auxiliary_gen_ms;
        report.staging_ms += extra.cpu_ms;
        report.calls += extra.calls;
        report.bytes += extra.bytes;
    }
    Ok(report)
}
