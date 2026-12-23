//! Intercambio de tiles RGBA sin dependencias: TGA sin compresión, 32 bits.
//!
//! Se exporta a 32² con origen superior izquierdo. La importación acepta 16² (nearest
//! a 32²) y 32², ambos sentidos de los ejes y un identificador opcional. No admite
//! paletas, RLE, intercalado ni alfa ambiguo. No interpreta metadatos del footer.

use std::io::{self, Error, ErrorKind};

use super::TILE;

/// Límite del archivo, incluidos cabecera y metadatos; el bitmap ocupa como máximo 4 KiB.
pub const MAX_FILE_BYTES: usize = 64 * 1024;

fn invalid(message: &'static str) -> Error {
    Error::new(ErrorKind::InvalidData, message)
}

/// Codifica exactamente un tile RGBA8 de 32²; conserva canales y alfa byte a byte.
pub fn encode(rgba: &[u8]) -> io::Result<Vec<u8>> {
    if rgba.len() != (TILE * TILE * 4) as usize {
        return Err(invalid("TGA: se requieren 32x32 texeles RGBA8"));
    }
    let mut bytes = vec![0; 18];
    bytes[2] = 2;
    bytes[12..14].copy_from_slice(&(TILE as u16).to_le_bytes());
    bytes[14..16].copy_from_slice(&(TILE as u16).to_le_bytes());
    bytes[16] = 32;
    bytes[17] = 0x28; // Origen superior izquierdo, ocho bits de alfa.
    bytes.reserve(rgba.len());
    for p in rgba.chunks_exact(4) {
        bytes.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
    }
    Ok(bytes)
}

/// Lee el subconjunto TGA documentado y devuelve RGBA8 de 32² en orden de filas superior.
pub fn decode(bytes: &[u8]) -> io::Result<Vec<u8>> {
    if bytes.len() < 18 || bytes.len() > MAX_FILE_BYTES {
        return Err(invalid(
            "TGA: cabecera incompleta o archivo mayor de 64 KiB",
        ));
    }
    if bytes[1] != 0 || bytes[2] != 2 || bytes[16] != 32 {
        return Err(invalid(
            "TGA: solo true-color de 32 bits sin compresión ni paleta",
        ));
    }
    let descriptor = bytes[17];
    if descriptor & 0xcf != 8 {
        return Err(invalid(
            "TGA: se requieren ocho bits de alfa y filas no intercaladas",
        ));
    }
    let width = u16::from_le_bytes([bytes[12], bytes[13]]) as usize;
    let height = u16::from_le_bytes([bytes[14], bytes[15]]) as usize;
    if width != height || !matches!(width, 16 | 32) {
        return Err(invalid("TGA: el tile debe medir 16x16 o 32x32"));
    }
    let offset = 18 + usize::from(bytes[0]);
    let pixels = bytes
        .get(offset..offset + width * height * 4)
        .ok_or_else(|| invalid("TGA: datos de píxeles truncados"))?;
    let mut rgba = vec![0; (TILE * TILE * 4) as usize];
    for y in 0..TILE as usize {
        for x in 0..TILE as usize {
            let mut sx = x * width / TILE as usize;
            let mut sy = y * height / TILE as usize;
            if descriptor & 0x10 != 0 {
                sx = width - 1 - sx;
            }
            if descriptor & 0x20 == 0 {
                sy = height - 1 - sy;
            }
            let src = (sy * width + sx) * 4;
            let dst = (y * TILE as usize + x) * 4;
            rgba[dst..dst + 4].copy_from_slice(&[
                pixels[src + 2],
                pixels[src + 1],
                pixels[src],
                pixels[src + 3],
            ]);
        }
    }
    Ok(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_independent_image_origins_channels_alpha_and_nearest_scaling() {
        // Archivo construido sin el encoder: cuatro esquinas distintas y alfa no uniforme.
        for descriptor in [8, 0x18, 0x28, 0x38] {
            let mut file = vec![0; 18];
            file[0] = 3;
            file[2] = 2;
            file[12] = 16;
            file[14] = 16;
            file[16] = 32;
            file[17] = descriptor;
            file.extend_from_slice(b"id!");
            for y in 0..16u8 {
                for x in 0..16u8 {
                    let cx = if descriptor & 0x10 != 0 { 15 - x } else { x };
                    let cy = if descriptor & 0x20 == 0 { 15 - y } else { y };
                    file.extend_from_slice(&[7, cy, cx, cx.wrapping_mul(17)]);
                }
            }
            let image = decode(&file).unwrap();
            for y in 0..32usize {
                for x in 0..32usize {
                    let p = (y * 32 + x) * 4;
                    assert_eq!(
                        &image[p..p + 4],
                        &[x as u8 / 2, y as u8 / 2, 7, (x as u8 / 2) * 17]
                    );
                }
            }
        }
    }

    #[test]
    fn rejects_ambiguous_formats_truncation_and_hostile_dimensions() {
        let valid = encode(&vec![255; 4096]).unwrap();
        for len in [0, 17, 18, 4096, valid.len() - 1] {
            assert!(decode(&valid[..len]).is_err());
        }
        for (index, value) in [
            (1, 1),
            (2, 10),
            (12, 255),
            (14, 0),
            (16, 24),
            (17, 0x20),
            (17, 0x68),
        ] {
            let mut broken = valid.clone();
            broken[index] = value;
            assert!(decode(&broken).is_err(), "cabecera [{index}]={value}");
        }
        assert!(encode(&[0; 4]).is_err());
        assert!(decode(&vec![0; MAX_FILE_BYTES + 1]).is_err());
    }
}
