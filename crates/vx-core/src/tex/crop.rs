//! Texturas cutout de los cultivos (F8-P6.1): una capa auxiliar por etapa de crecimiento.
//!
//! Igual que la hierba alta ([`super::foliage`]), los cultivos **no** entran en el catálogo de
//! materiales: sus capas van detrás de la capa auxiliar de la hierba, así que ninguna capa ni
//! identidad existente se mueve. El alfa es binario (recorte en el shader del terreno) y los
//! texeles transparentes heredan el color del tallo más cercano de su fila para que los mips
//! no oscurezcan la silueta.

use super::noise::{h01, splitmix64};
use super::{foliage, CAP, TILE};
use crate::sim::plants::{Species, MAX_STAGE};

/// Etapas con textura propia (0..=MAX_STAGE).
pub const STAGES: u16 = MAX_STAGE as u16 + 1;

/// Primera capa auxiliar de cultivos: justo detrás de la de la hierba alta.
pub const LAYER_BASE: u16 = foliage::LAYER + 1;

// Las capas de cultivo tienen que caber en el array reservado.
const _: () = assert!(LAYER_BASE + STAGES <= CAP);

/// Capa de textura de una especie en una etapa (la etapa se satura en la madura).
pub fn layer(species: Species, stage: u8) -> u16 {
    match species {
        Species::Wheat => LAYER_BASE + u16::from(stage.min(MAX_STAGE)),
    }
}

/// Color RGB lineal de un tallo de trigo a una altura relativa `t` (0 = base, 1 = punta).
fn stalk_color(stage: u8, t: f32, shade: f32) -> [f32; 3] {
    // Verde tierno al principio, amarillo pajizo y dorado al madurar.
    let ripe = f32::from(stage.saturating_sub(3)) / f32::from(MAX_STAGE - 3);
    let green = [0.30, 0.62, 0.18];
    let straw = [0.86, 0.72, 0.30];
    let base = std::array::from_fn(|i| green[i] + (straw[i] - green[i]) * ripe);
    // Más oscuro abajo (la base queda a la sombra de las hojas).
    let light = 0.62 + 0.38 * t;
    base.map(|c: f32| (c * light * shade).clamp(0.0, 1.0))
}

/// Color de la espiga (desde la etapa 4): grano verde que se vuelve dorado.
fn ear_color(stage: u8, shade: f32) -> [f32; 3] {
    let ripe = f32::from(stage.saturating_sub(4)) / f32::from(MAX_STAGE - 4);
    let young = [0.52, 0.66, 0.24];
    let gold = [0.80, 0.60, 0.20];
    std::array::from_fn(|i| ((young[i] + (gold[i] - young[i]) * ripe) * shade).clamp(0.0, 1.0))
}

fn to_srgb(c: f32) -> u8 {
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Lienzo de una etapa: color sRGB y máscara de opacidad.
struct Canvas {
    image: Vec<u8>,
    opaque: Vec<bool>,
}

impl Canvas {
    const SIZE: i32 = TILE as i32;

    fn new() -> Self {
        Self {
            image: vec![0; (TILE * TILE * 4) as usize],
            opaque: vec![false; (TILE * TILE) as usize],
        }
    }

    /// Pinta el texel `(x, h)` (`h` = altura desde la base) con un color lineal.
    fn put(&mut self, x: i32, h: i32, color: [f32; 3]) {
        if !(0..Self::SIZE).contains(&x) || !(0..Self::SIZE).contains(&h) {
            return;
        }
        let pixel = ((Self::SIZE - 1 - h) * Self::SIZE + x) as usize;
        self.image[pixel * 4..pixel * 4 + 3].copy_from_slice(&color.map(to_srgb));
        self.image[pixel * 4 + 3] = 255;
        self.opaque[pixel] = true;
    }

    /// Sangrado de color en los texeles transparentes (del opaco más cercano de su fila; si la
    /// fila está vacía, de la fila opaca más cercana) para que los mips no mezclen negro.
    fn finish(mut self) -> Vec<u8> {
        let size = Self::SIZE as usize;
        let rows: Vec<Vec<usize>> = (0..size)
            .map(|y| (0..size).filter(|&x| self.opaque[y * size + x]).collect())
            .collect();
        let filled: Vec<usize> = (0..size).filter(|&y| !rows[y].is_empty()).collect();
        if filled.is_empty() {
            return self.image;
        }
        for y in 0..size {
            let source_row = if rows[y].is_empty() {
                filled
                    .iter()
                    .copied()
                    .min_by_key(|&r| r.abs_diff(y))
                    .unwrap_or(y)
            } else {
                y
            };
            for x in 0..size {
                let pixel = y * size + x;
                if self.opaque[pixel] {
                    continue;
                }
                let nearest = rows[source_row]
                    .iter()
                    .copied()
                    .min_by_key(|&o| o.abs_diff(x))
                    .unwrap_or(x);
                let (dst, src) = (pixel * 4, (source_row * size + nearest) * 4);
                let color = [self.image[src], self.image[src + 1], self.image[src + 2]];
                self.image[dst..dst + 3].copy_from_slice(&color);
            }
        }
        self.image
    }
}

fn scale(color: [f32; 3], k: f32) -> [f32; 3] {
    color.map(|c| (c * k).clamp(0.0, 1.0))
}

/// Imagen RGBA8 (32×32, sRGB) de una etapa. Determinista para la misma semilla.
///
/// Etapas 0–3: matas de hojas que se abren en diagonal; 4–7: cañas con espiga trenzada que
/// pasa de verde a dorada, con aristas desde la 5 y la punta vencida en la madura.
pub fn render_stage(species: Species, stage: u8, seed: u64) -> Vec<u8> {
    let Species::Wheat = species;
    let stage = stage.min(MAX_STAGE);
    let size = Canvas::SIZE;
    let mut canvas = Canvas::new();
    let seed = splitmix64(seed ^ 0x57_4845_4154);
    let growth = f32::from(stage) / f32::from(MAX_STAGE);
    let height = 5.0 + growth * 25.0;
    let mut x0 = 1 + i32::from(h01(0, 9, seed) > 0.5);
    let mut stalk = 0;
    while x0 < size - 1 {
        let shade = 0.78 + 0.30 * h01(stalk, 1, seed);
        let top = (height * (0.80 + 0.20 * h01(stalk, 2, seed))).round() as i32;
        let lean = (h01(stalk, 3, seed) - 0.5) * 0.16;
        // Vencido: la punta de la madura cae hacia un lado.
        let droop = if stage == MAX_STAGE {
            if h01(stalk, 5, seed) > 0.5 {
                1.0
            } else {
                -1.0
            }
        } else {
            0.0
        };
        let ear_len = if stage >= 4 {
            3 + i32::from(stage - 4) * 2
        } else {
            0
        };
        let x_at = |h: i32| {
            let bend = droop * ((h - top + 5).max(0) as f32 / 5.0).powi(2) * 1.5;
            x0 + (lean * h as f32 + bend).round() as i32
        };
        // Caña.
        for h in 0..top - ear_len {
            let t = h as f32 / top.max(1) as f32;
            canvas.put(x_at(h), h, stalk_color(stage, t, shade));
        }
        // Hojas: en las jóvenes dominan; en las adultas quedan dos abajo.
        let leaves = if stage < 4 { 3 } else { 2 };
        for leaf in 0..leaves {
            let base = 1 + leaf * (top / (leaves + 2)).max(1);
            let side = if (leaf + stalk) % 2 == 0 { 1 } else { -1 };
            let length =
                2 + i32::from(stage.min(4)) / 2 + i32::from(h01(stalk, 10 + leaf, seed) > 0.5);
            for step in 1..=length {
                let h = base + step;
                if h >= top - ear_len {
                    break;
                }
                let t = h as f32 / top.max(1) as f32;
                let color = scale(stalk_color(stage.min(5), t, shade), 0.92);
                canvas.put(x_at(h) + side * ((step + 1) / 2), h, color);
            }
        }
        // Espiga trenzada: grano a los dos lados en zigzag, con el lado de sombra más oscuro.
        for e in 0..ear_len {
            let h = top - ear_len + e;
            let x = x_at(h);
            let grain = ear_color(stage, shade);
            canvas.put(x, h, grain);
            let side = if e % 2 == 0 { -1 } else { 1 };
            if e + 1 < ear_len || stage < MAX_STAGE {
                canvas.put(
                    x + side,
                    h,
                    scale(grain, if side < 0 { 0.80 } else { 1.06 }),
                );
            }
        }
        // Aristas: barbas finas sobre la espiga, más largas y claras al madurar.
        if stage >= 5 {
            let awn = scale(ear_color(stage, shade), 1.15);
            let length = 1 + i32::from(stage - 5);
            for a in 1..=length {
                canvas.put(
                    x_at(top)
                        + if a > 1 {
                            (a - 1) * (droop as i32).max(1)
                        } else {
                            0
                        },
                    top + a - 1,
                    awn,
                );
            }
        }
        x0 += 2 + i32::from(h01(stalk, 4, seed) > 0.45);
        stalk += 1;
    }
    canvas.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tex::{mips::TileMips, LAYERS};

    fn opaque_rows(image: &[u8]) -> usize {
        image
            .chunks_exact(4 * TILE as usize)
            .filter(|row| row.chunks_exact(4).any(|p| p[3] == 255))
            .count()
    }

    #[test]
    fn las_capas_van_detras_de_la_hierba_y_caben_en_el_array() {
        assert_eq!(LAYER_BASE, LAYERS + 1);
        assert_eq!(layer(Species::Wheat, 0), LAYER_BASE);
        assert_eq!(layer(Species::Wheat, MAX_STAGE), LAYER_BASE + STAGES - 1);
        assert_eq!(layer(Species::Wheat, 200), LAYER_BASE + STAGES - 1);
    }

    #[test]
    fn cada_etapa_es_determinista_con_alfa_binario_y_crece() {
        let mut previous = 0;
        for stage in 0..=MAX_STAGE {
            let image = render_stage(Species::Wheat, stage, 9);
            assert_eq!(image, render_stage(Species::Wheat, stage, 9));
            assert!(image.chunks_exact(4).all(|p| p[3] == 0 || p[3] == 255));
            let rows = opaque_rows(&image);
            assert!(rows >= previous, "etapa {stage}: {rows} filas < {previous}");
            previous = rows;
            let chain = TileMips::from_base(&image).expect("mips");
            assert_eq!(chain.base(), image);
        }
        assert!(previous >= 26, "la madura ocupa casi la celda: {previous}");
        assert!(opaque_rows(&render_stage(Species::Wheat, 0, 9)) <= 8);
    }

    #[test]
    fn la_madura_es_dorada_y_la_joven_verde() {
        let mean = |image: &[u8]| {
            let opaque: Vec<_> = image.chunks_exact(4).filter(|p| p[3] == 255).collect();
            let n = opaque.len() as f32;
            [0, 1, 2].map(|c| opaque.iter().map(|p| f32::from(p[c])).sum::<f32>() / n)
        };
        let young = mean(&render_stage(Species::Wheat, 1, 3));
        let ripe = mean(&render_stage(Species::Wheat, MAX_STAGE, 3));
        assert!(young[1] > young[0], "joven verde: {young:?}");
        assert!(ripe[0] > ripe[2] + 40.0, "madura dorada: {ripe:?}");
        assert!(ripe[0] > young[0], "más roja/amarilla al madurar");
    }
}
