//! Catálogo de estrellas y luna (fase C, paso C5).
//!
//! Las estrellas son **sprites instanciados**, no un cálculo por píxel del cielo: en la
//! HD 4600, la versión por píxel costaba ~2 ms a 720p con el cielo a pantalla completa
//! (el tope es 0,4 ms), porque engordaba el shader de cielo entero. Con sprites solo se
//! pintan los pocos píxeles de cada estrella.
//!
//! El catálogo es fijo (no depende de la semilla del mundo) y se genera igual en todas las
//! máquinas. Las direcciones están en el **marco de la bóveda** (hacia el sol, perpendicular
//! en la órbita, polo), así que el cielo gira con el sol a lo largo de la noche.
//!
//! Orden de las instancias: la luna (índice 0), la capa 0 (Bajo y superiores) y la capa 1
//! (solo Medio y superiores). Bajo dibuja `1 + LAYER_STARS[0]` instancias.

/// Estrellas de cada capa: la 0 en todos los presets, la 1 solo en Medio y superiores.
pub const LAYER_STARS: [u32; 2] = [2_000, 2_500];
/// Bit de `packed` que marca la luna.
pub const MOON_FLAG: u32 = 1 << 31;
/// Bit de `packed` que marca la capa 1.
pub const LAYER_FLAG: u32 = 1 << 30;

/// Una instancia: dirección unitaria en el marco de la bóveda y parámetros empaquetados
/// (10 bits de magnitud, 10 de temperatura, 10 de fase del centelleo, capa y luna).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct StarInstance {
    pub dir: [f32; 3],
    pub packed: u32,
}

impl StarInstance {
    /// Magnitud en `0..1` (1 = la más brillante).
    pub fn magnitude(&self) -> f32 {
        (self.packed & 0x3ff) as f32 / 1023.0
    }

    /// Capa (0 o 1).
    pub fn layer(&self) -> u32 {
        u32::from(self.packed & LAYER_FLAG != 0)
    }

    /// Es la luna.
    pub fn is_moon(&self) -> bool {
        self.packed & MOON_FLAG != 0
    }
}

const fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn unit(hash: u64, shift: u32) -> f64 {
    ((hash >> shift) & 0xff_ffff) as f64 / 16_777_216.0
}

/// Catálogo completo: la luna y las dos capas.
pub fn star_catalog() -> Vec<StarInstance> {
    let total = 1 + LAYER_STARS[0] + LAYER_STARS[1];
    let mut stars = Vec::with_capacity(total as usize);
    stars.push(StarInstance {
        dir: [0.0, 0.0, 1.0],
        packed: MOON_FLAG,
    });
    let mut index = 0u64;
    for (layer, &count) in LAYER_STARS.iter().enumerate() {
        for _ in 0..count {
            index += 1;
            let a = splitmix64(index ^ 0x5354_4152_5f43_4154); // «STAR_CAT»
            let b = splitmix64(a);
            // Distribución uniforme en la esfera.
            let z = 2.0 * unit(a, 0) - 1.0;
            let phi = std::f64::consts::TAU * unit(a, 24);
            let ring = (1.0 - z * z).max(0.0).sqrt();
            let dir = [
                (ring * phi.cos()) as f32,
                (ring * phi.sin()) as f32,
                z as f32,
            ];
            // Magnitud con cola larga: muchas tenues, pocas brillantes. La capa 1 es más tenue.
            let m = unit(b, 0);
            let magnitude = m.powi(5) * if layer == 0 { 1.0 } else { 0.45 };
            let temperature = unit(b, 24);
            let phase = unit(b, 40);
            let to_bits = |value: f64| ((value.clamp(0.0, 1.0) * 1023.0).round() as u32) & 0x3ff;
            let mut packed =
                to_bits(magnitude) | (to_bits(temperature) << 10) | (to_bits(phase) << 20);
            if layer == 1 {
                packed |= LAYER_FLAG;
            }
            stars.push(StarInstance { dir, packed });
        }
    }
    stars
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_catalogo_tiene_la_luna_y_las_dos_capas_en_orden() {
        let stars = star_catalog();
        assert_eq!(stars.len() as u32, 1 + LAYER_STARS[0] + LAYER_STARS[1]);
        assert!(stars[0].is_moon());
        let first = &stars[1..=LAYER_STARS[0] as usize];
        assert!(first.iter().all(|s| s.layer() == 0 && !s.is_moon()));
        let second = &stars[1 + LAYER_STARS[0] as usize..];
        assert!(second.iter().all(|s| s.layer() == 1 && !s.is_moon()));
        assert_eq!(size_of::<StarInstance>(), 16);
    }

    #[test]
    fn las_direcciones_son_unitarias_y_cubren_la_esfera() {
        let stars = star_catalog();
        let mut octants = [0u32; 8];
        for star in &stars[1..] {
            let [x, y, z] = star.dir;
            assert!(((x * x + y * y + z * z).sqrt() - 1.0).abs() < 1.0e-5);
            let octant =
                usize::from(x > 0.0) | usize::from(y > 0.0) << 1 | usize::from(z > 0.0) << 2;
            octants[octant] += 1;
        }
        let expected = (stars.len() - 1) as u32 / 8;
        assert!(
            octants.iter().all(|&n| n > expected * 8 / 10),
            "{octants:?}"
        );
    }

    #[test]
    fn pocas_estrellas_brillantes_y_el_catalogo_es_fijo() {
        let stars = star_catalog();
        let bright = stars[1..].iter().filter(|s| s.magnitude() > 0.5).count();
        assert!(bright > 10 && bright < 400, "{bright}");
        assert_eq!(stars, star_catalog());
    }
}
