//! Capa auxiliar cutout. Comparte array y pipeline con el terreno, sin otra draw.
use vx_core::tex::{
    foliage,
    mips::{self, TileMips},
    TileMap, CAP,
};
use vx_render::RenderError;
use wgpu::*;

/// Genera y sube la variante alfa sin modificar las capas opacas del catálogo (`LAYERS`).
pub(crate) fn upload(
    device_queue: &Queue,
    texture: &Texture,
    map: &TileMap,
) -> Result<(), RenderError> {
    if foliage::LAYER >= CAP {
        return Err(RenderError::Other("sin capa libre para hierba alta".into()));
    }
    let def = map
        .def(foliage::BLOCK)
        .ok_or_else(|| RenderError::Other("hierba alta sin receta".into()))?;
    let base = foliage::render_cutout(def.seed);
    let chain = TileMips::from_base(&base).map_err(|e| RenderError::Other(e.to_string()))?;
    upload_chain(device_queue, texture, &chain)
}

/// Sube la misma cadena auxiliar, también cuando su imagen procede del pack importado.
pub(crate) fn upload_chain(
    device_queue: &Queue,
    texture: &Texture,
    chain: &TileMips,
) -> Result<(), RenderError> {
    for (mip, bytes) in chain.levels() {
        let size = mips::level_size(mip);
        device_queue.write_texture(
            TexelCopyTextureInfo {
                texture,
                mip_level: mip,
                origin: Origin3d {
                    x: 0,
                    y: 0,
                    z: u32::from(foliage::LAYER),
                },
                aspect: TextureAspect::All,
            },
            bytes,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: Some(size),
            },
            Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
