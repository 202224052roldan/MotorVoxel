//! Dos entradas al mismo atlas: recetas CPU o un directorio del pack completo en TGA.
//! Las capas de `TileMap` son opacas; la capa auxiliar cutout va después del catálogo y nunca es otro bloque.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use vx_core::tex::{
    self, foliage,
    mips::{self, TileMipImages, TileMips},
    TileId, TileImages, TileMap, CAP, LAYERS, MIPS,
};
use vx_render::{RenderBackend, RenderError};

use crate::reload::{self, ReloadReport};

/// Selección explícita de origen. No se consulta el directorio durante el dibujo.
#[derive(Clone, Debug, Default)]
pub enum TextureSource {
    #[default]
    Classic,
    Minefast,
    /// Pack completo en TGA, compatible con catálogos anteriores.
    Directory(PathBuf),
}

fn failure(message: impl std::fmt::Display) -> RenderError {
    RenderError::Other(format!("texturas: {message}"))
}

/// Nombre estable, independiente de nombres localizados y rutas del autor.
pub fn filename(layer: u16) -> String {
    format!("layer-{layer:02}.tga")
}

fn read_tga_layer(path: &Path) -> Result<Vec<u8>, RenderError> {
    // `take` también limita un archivo que crezca después de abrirlo.
    let file = File::open(path).map_err(|e| failure(format!("{}: {e}", path.display())))?;
    let mut bytes = Vec::new();
    file.take(tex::tga::MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| failure(format!("{}: {e}", path.display())))?;
    tex::tga::decode(&bytes).map_err(|e| failure(format!("{}: {e}", path.display())))
}

impl TextureSource {
    /// Imagen base 32². Las imágenes de archivo no cambian al avanzar la variante de sesión.
    pub fn base(&self, map: &TileMap, layer: u16, variant: u64) -> Result<Vec<u8>, RenderError> {
        if layer > foliage::LAYER {
            return Err(failure(format!("capa {layer} fuera del pack")));
        }
        let image = if let Self::Directory(directory) = self {
            const FIRST_LEGACY_FOLIAGE_LAYER: u16 = 55;
            const LAST_LEGACY_FOLIAGE_LAYER: u16 = 56;
            if layer >= FIRST_LEGACY_FOLIAGE_LAYER
                && !directory
                    .join(filename(foliage::LAYER))
                    .try_exists()
                    .map_err(failure)?
            {
                for old_layer in
                    (FIRST_LEGACY_FOLIAGE_LAYER..=LAST_LEGACY_FOLIAGE_LAYER.min(layer)).rev()
                {
                    let old_path = directory.join(filename(old_layer));
                    if old_path.try_exists().map_err(failure)? {
                        let old_image = read_tga_layer(&old_path)?;
                        // El follaje tiene alfa. Una textura opaca no identifica un pack antiguo.
                        if old_image.chunks_exact(4).any(|p| p[3] != 255) {
                            return if layer == foliage::LAYER {
                                Ok(old_image)
                            } else {
                                Self::Classic.base(map, layer, 0)
                            };
                        }
                    }
                }
            }
            read_tga_layer(&directory.join(filename(layer)))?
        } else if layer == foliage::LAYER {
            let legacy = map
                .layer_of(TileId::TallGrass)
                .ok_or_else(|| failure("hierba alta sin capa"))?;
            let seed = reload::layer_seed(map, legacy, variant)
                .ok_or_else(|| failure("hierba alta sin semilla"))?;
            foliage::render_cutout_with_recipe_seed(seed)
        } else {
            let tile =
                reload::layer_tile(map, layer).ok_or_else(|| failure("capa sin identidad"))?;
            let seed = reload::layer_seed(map, layer, variant)
                .ok_or_else(|| failure("capa sin semilla"))?;
            if matches!(self, Self::Minefast) {
                tex::minefast::render_layer(tile, seed)
                    .unwrap_or_else(|| tex::recipes::render_layer(tile, seed))
            } else {
                tex::recipes::render_layer(tile, seed)
            }
        };
        if layer < LAYERS && image.chunks_exact(4).any(|p| p[3] != 255) {
            return Err(failure(format!(
                "capa {layer}: el catálogo opaco exige alfa 255; la auxiliar usa la capa {}",
                foliage::LAYER
            )));
        }
        Ok(image)
    }

    /// Prepara las cadenas del catálogo (`LAYERS`); usa P3 también para las imágenes importadas.
    pub fn catalog(&self, map: &TileMap) -> Result<TileMipImages, RenderError> {
        if matches!(self, Self::Classic) {
            return Ok(mips::render_all_mips_threads(map, 3));
        }
        let layers = map
            .tiles()
            .map(|(layer, _)| self.base(map, layer, 0))
            .collect::<Result<Vec<_>, _>>()?;
        let images = TileImages::from_layers(layers).map_err(failure)?;
        Ok(TileMipImages::from_images(&images))
    }

    pub(crate) fn auxiliary(&self, map: &TileMap) -> Result<TileMips, RenderError> {
        TileMips::from_base(&self.base(map, foliage::LAYER, 0)?).map_err(failure)
    }

    /// Escribe el catálogo completo más la auxiliar en un directorio NUEVO. Nunca sobrescribe un pack editado.
    /// Un fallo de E/S puede dejar el directorio parcial. El importador requiere el catálogo completo.
    pub fn export(&self, map: &TileMap, directory: &Path) -> Result<(), RenderError> {
        if matches!(self, Self::Directory(_)) {
            return Err(failure("exportar requiere una receta classic o minefast"));
        }
        // Generar y codificar todo antes de crear archivos: ningún error de imagen deja un pack parcial.
        let images = (0..=foliage::LAYER)
            .map(|layer| tex::tga::encode(&self.base(map, layer, 0)?).map_err(failure))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(parent) = directory.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(failure)?;
        }
        fs::create_dir(directory).map_err(|e| {
            failure(format!(
                "{} (se requiere un directorio nuevo): {e}",
                directory.display()
            ))
        })?;
        let mut manifest =
            format!("formato\tTGA32 RGBA8 sRGB, 32x32\norigen\t{self:?}\nlicencia\tCC0-1.0\n");
        for (layer, image) in images.iter().enumerate() {
            let name = filename(layer as u16);
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(directory.join(&name))
                .map_err(failure)?;
            file.write_all(image).map_err(failure)?;
            manifest.push_str(&format!(
                "{layer}\t{name}\t{:?}\n",
                reload::layer_tile(map, layer as u16)
            ));
        }
        let license = "SPDX-License-Identifier: CC0-1.0\n\nEstas imágenes procedurales originales de Voxelcraft se ofrecen bajo CC0 1.0 Universal.\nTexto completo: https://creativecommons.org/publicdomain/zero/1.0/legalcode.en\n\nProcedencia: generadores Rust de Voxelcraft, modo classic o adaptación artística minefast.\nEl código del generador mantiene la licencia del workspace; esta dedicación se aplica a las imágenes.\n";
        for (name, text) in [("manifest.tsv", manifest.as_str()), ("LICENSE", license)] {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(directory.join(name))
                .map_err(failure)?
                .write_all(text.as_bytes())
                .map_err(failure)?;
        }
        Ok(())
    }

    /// F6 respeta el origen elegido: regenera recetas o relee la(s) imagen(es) afectada(s).
    /// Valida ambas cadenas de hierba antes de escribir ninguna; no garantiza rollback del backend.
    pub fn reload(
        &self,
        backend: &mut dyn RenderBackend,
        map: &TileMap,
        layer: u16,
        variant: u64,
    ) -> Result<ReloadReport, RenderError> {
        if matches!(self, Self::Classic) {
            return reload::reload_layer_with_foliage(backend, map, layer, variant)
                .map_err(failure);
        }
        let started = Instant::now();
        let tile =
            reload::layer_tile(map, layer).ok_or_else(|| failure("recarga sin identidad"))?;
        let layers = if tile == TileId::TallGrass {
            vec![layer, foliage::LAYER]
        } else {
            vec![layer]
        };
        let mut prepared = Vec::with_capacity(layers.len());
        for layer in layers {
            let chain = TileMips::from_base(&self.base(map, layer, variant)?).map_err(failure)?;
            let levels: Vec<_> = chain.levels().map(|(_, bytes)| bytes).collect();
            reload::validate_layer(layer, u32::from(CAP), &levels)?;
            prepared.push((layer, chain));
        }
        let mut report = ReloadReport {
            layer,
            tile: Some(tile),
            variant,
            gen_ms: started.elapsed().as_secs_f32() * 1000.0,
            ..Default::default()
        };
        for (layer, chain) in prepared {
            let levels: [&[u8]; MIPS as usize] = std::array::from_fn(|mip| chain.level(mip as u32));
            let upload = backend.reload_texture_layer(layer, &levels)?;
            report.calls += upload.calls;
            report.bytes += upload.bytes;
            report.staging_ms += upload.cpu_ms;
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests;
