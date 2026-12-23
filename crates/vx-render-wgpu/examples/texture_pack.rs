//! Exporta recetas a imágenes o valida un pack sin abrir ventana ni GPU.
use std::path::PathBuf;
use vx_core::tex::TileMap;
use vx_render_wgpu::texture_source::TextureSource;

/// El pack versionado cubre el catálogo vigente completo: las 55 capas semánticas
/// (41 materiales, incluidos los 25 de F13-P6a) más la auxiliar cutout.
/// Las variantes Minefast afectan ocho materiales existentes; no crean IDs nuevos.
const PACK_IMAGES: u16 = vx_core::tex::LAYERS + 1;

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [command, style, directory] = args.as_slice() else {
        return Err("uso: texture_pack export classic|minefast DIRECTORIO_NUEVO; check pack DIRECTORIO; compare classic|minefast DIRECTORIO".into());
    };
    let directory = PathBuf::from(directory);
    let map = TileMap::new();
    match (command.as_str(), style.as_str()) {
        ("export", "classic" | "minefast") => {
            let source = if style == "minefast" {
                TextureSource::Minefast
            } else {
                TextureSource::Classic
            };
            source.export(&map, &directory)?;
            println!(
                "{} imágenes TGA exportadas en {}",
                vx_core::tex::LAYERS + 1,
                directory.display()
            );
        }
        ("check", "pack") => {
            let source = TextureSource::Directory(directory);
            let catalog = source.catalog(&map)?;
            // Incluye la capa alfa en la validación sin exigir acceso al módulo privado del backend.
            let auxiliary = source.base(&map, vx_core::tex::foliage::LAYER, 0)?;
            println!(
                "pack válido: {} capas opacas / {} B con mips; auxiliar RGBA {} B",
                catalog.len(),
                catalog.byte_len(),
                auxiliary.len()
            );
        }
        ("compare", "classic" | "minefast") => {
            let reference = if style == "minefast" {
                TextureSource::Minefast
            } else {
                TextureSource::Classic
            };
            let imported = TextureSource::Directory(directory);
            for layer in 0..PACK_IMAGES {
                if reference.base(&map, layer, 0)? != imported.base(&map, layer, 0)? {
                    return Err(format!(
                        "la imagen importada difiere de la receta en capa {layer}"
                    )
                    .into());
                }
            }
            if reference.catalog(&map)? != imported.catalog(&map)? {
                return Err("los mips del catálogo no coinciden".into());
            }
            let layer = vx_core::tex::foliage::LAYER;
            let native = vx_core::tex::mips::TileMips::from_base(&reference.base(&map, layer, 0)?)?;
            let external =
                vx_core::tex::mips::TileMips::from_base(&imported.base(&map, layer, 0)?)?;
            if native != external {
                return Err("los mips de la auxiliar no coinciden".into());
            }
            println!(
                "{PACK_IMAGES} imágenes del pack idénticas a las recetas ({style}), incluido alfa; catálogo: {} capas + auxiliar",
                vx_core::tex::LAYERS
            );
        }
        _ => {
            return Err(
                "comando u origen desconocido; usar export/compare classic|minefast o check pack"
                    .into(),
            )
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
