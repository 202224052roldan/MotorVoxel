//! Interfaz superpuesta en 2D (z_JUEGO, jugador 3/4): rectángulos y texto en píxeles de
//! pantalla, dibujados encima de todo el mundo.
//!
//! - **Geometría:** el juego llena un [`Overlay`] cada frame con rectángulos y texto y se lo
//!   pasa al backend con `RenderBackend::set_overlay`. Cada rectángulo son dos triángulos
//!   (6 vértices sin índices) de [`OverlayVertex`].
//! - **Coordenadas:** píxeles con el origen arriba a la izquierda, `x` a la derecha e `y` hacia
//!   abajo, como los eventos de la ventana.
//! - **Color:** sRGB de 8 bits con alfa sin premultiplicar. El backend lo pasa a lineal si
//!   la superficie es sRGB, así que el color que se pide es el que se ve.
//! - **Fuente:** monoespaciada de 8×8 píxeles del crate `font8x8` (dominio público, licencia
//!   MIT), con ASCII imprimible y Latin-1 (tildes, ñ, ¿, ¡). El atlas se monta una vez con
//!   [`font_atlas`]; el resto de caracteres se dibuja como `?`.
//!
//! Es solo cliente: no toca la simulación ni los datos guardados.

use font8x8::legacy::{BASIC_LEGACY, LATIN_LEGACY};

/// Lado de un glifo en texels.
pub const GLYPH_SIZE: u32 = 8;
/// Glifos por fila del atlas.
const ATLAS_COLUMNS: u32 = 16;
/// Glifos del atlas: ASCII imprimible (`0x20..0x80`) y Latin-1 (`0xA0..0x100`).
const GLYPHS: u32 = 96 + 96;
/// Celda del atlas toda encendida, para los rectángulos lisos.
const SOLID: u32 = GLYPHS;
/// Ancho del atlas en texels.
pub const ATLAS_WIDTH: u32 = ATLAS_COLUMNS * GLYPH_SIZE;
/// Alto del atlas en texels: 12 filas de glifos y una con la celda lisa.
pub const ATLAS_HEIGHT: u32 = (GLYPHS / ATLAS_COLUMNS + 1) * GLYPH_SIZE;

/// Vértice de la interfaz: posición en píxeles, coordenada en texels del atlas y color sRGB.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct OverlayVertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: [u8; 4],
}

/// Color sRGB con alfa.
pub type Rgba = [u8; 4];

/// Atlas de la fuente: un byte por texel (255 = encendido), `ATLAS_WIDTH × ATLAS_HEIGHT`.
pub fn font_atlas() -> Vec<u8> {
    let mut atlas = vec![0u8; (ATLAS_WIDTH * ATLAS_HEIGHT) as usize];
    let mut put = |cell: u32, rows: &[u8; 8]| {
        let (cx, cy) = cell_origin(cell);
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..8 {
                // En font8x8 el bit 0 es la columna de la izquierda.
                if bits & (1 << col) != 0 {
                    let x = cx + col;
                    let y = cy + row as u32;
                    atlas[(y * ATLAS_WIDTH + x) as usize] = 255;
                }
            }
        }
    };
    for (i, rows) in BASIC_LEGACY[0x20..0x80].iter().enumerate() {
        put(i as u32, rows);
    }
    for (i, rows) in LATIN_LEGACY.iter().enumerate() {
        put(96 + i as u32, rows);
    }
    put(SOLID, &[0xFF; 8]);
    atlas
}

/// Esquina superior izquierda de una celda del atlas, en texels.
fn cell_origin(cell: u32) -> (u32, u32) {
    (
        (cell % ATLAS_COLUMNS) * GLYPH_SIZE,
        (cell / ATLAS_COLUMNS) * GLYPH_SIZE,
    )
}

/// Celda del atlas de un carácter (`?` si la fuente no lo tiene).
fn glyph_cell(c: char) -> u32 {
    match u32::from(c) {
        code @ 0x20..0x80 => code - 0x20,
        code @ 0xA0..0x100 => 96 + code - 0xA0,
        _ => u32::from('?') - 0x20,
    }
}

/// Lista de vértices de la interfaz de un frame.
#[derive(Clone, Debug, Default)]
pub struct Overlay {
    vertices: Vec<OverlayVertex>,
}

impl Overlay {
    pub fn new() -> Self {
        Self::default()
    }

    /// Vacía la lista conservando la memoria (se reutiliza frame a frame).
    pub fn clear(&mut self) {
        self.vertices.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.vertices.is_empty()
    }

    pub fn vertices(&self) -> &[OverlayVertex] {
        &self.vertices
    }

    /// Cara de una miniatura con la textura de bloques del mundo. Las esquinas siguen
    /// el orden superior izquierda, superior derecha, inferior derecha, inferior izquierda.
    pub fn tile(&mut self, layer: u16, corners: [[f32; 2]; 4], color: Rgba) {
        // Las U de la fuente son positivas. Reservamos el intervalo [-2n-3, -2n-2]
        // para la capa n, dejando un hueco para distinguir ambos extremos de cada cara.
        // El vertex shader separa la capa antes de interpolar. Se mantienen los 20 B.
        let base = -2.0 * (f32::from(layer) + 1.0);
        let face = |i: usize| OverlayVertex {
            pos: corners[i],
            uv: [
                base - f32::from(u8::from(matches!(i, 1 | 2))),
                f32::from(u8::from(i >= 2)),
            ],
            color,
        };
        self.vertices.extend([0, 1, 2, 0, 2, 3].map(face));
    }

    /// Rectángulo liso de `w × h` píxeles con la esquina superior izquierda en `(x, y)`.
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
        if !(w > 0.0 && h > 0.0) || color[3] == 0 {
            return;
        }
        // Todo el rectángulo lee el centro de la celda lisa.
        let (sx, sy) = cell_origin(SOLID);
        let uv = [sx as f32 + 4.0, sy as f32 + 4.0];
        self.quad([x, y], [x + w, y + h], [uv, uv], color);
    }

    /// Texto de una línea con la esquina superior izquierda en `(x, y)`. Cada glifo ocupa
    /// `8 × scale` píxeles. Los espacios no generan vértices. Devuelve el ancho dibujado.
    pub fn text(&mut self, x: f32, y: f32, scale: u32, color: Rgba, text: &str) -> f32 {
        let scale = scale.max(1);
        let side = (GLYPH_SIZE * scale) as f32;
        let mut pen = x;
        for c in text.chars() {
            if c != ' ' && color[3] != 0 {
                let (gx, gy) = cell_origin(glyph_cell(c));
                let (u0, v0) = (gx as f32, gy as f32);
                let size = GLYPH_SIZE as f32;
                self.quad(
                    [pen, y],
                    [pen + side, y + side],
                    [[u0, v0], [u0 + size, v0 + size]],
                    color,
                );
            }
            pen += side;
        }
        pen - x
    }

    /// Texto con una sombra oscura desplazada un píxel de la fuente, para que se lea sobre
    /// el cielo y la nieve.
    pub fn text_shadowed(&mut self, x: f32, y: f32, scale: u32, color: Rgba, text: &str) -> f32 {
        let offset = scale.max(1) as f32;
        self.text(x + offset, y + offset, scale, [0, 0, 0, color[3]], text);
        self.text(x, y, scale, color, text)
    }

    /// Ancho en píxeles de `text` con esta escala.
    pub fn text_width(text: &str, scale: u32) -> f32 {
        (text.chars().count() as u32 * GLYPH_SIZE * scale.max(1)) as f32
    }

    /// Dos triángulos de `min` a `max` con las coordenadas de atlas `uv[0]` a `uv[1]`.
    fn quad(&mut self, min: [f32; 2], max: [f32; 2], uv: [[f32; 2]; 2], color: Rgba) {
        let corner = |px: usize, py: usize| OverlayVertex {
            pos: [[min[0], max[0]][px], [min[1], max[1]][py]],
            uv: [uv[px][0], uv[py][1]],
            color,
        };
        let (a, b, c, d) = (corner(0, 0), corner(1, 0), corner(1, 1), corner(0, 1));
        self.vertices.extend_from_slice(&[a, b, c, a, c, d]);
    }
}

#[cfg(test)]
mod tests;
