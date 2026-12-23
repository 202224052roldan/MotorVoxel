//! Texturas emisivas: superficies que brillan con su propio color.
//!
//! Es una capa **aditiva** sobre la iluminación que ya existe; no la sustituye ni la toca:
//!
//! * la luz de bloque (F7-P5) y las luces móviles (F7-P6) siguen iluminando lo que las
//!   rodea exactamente igual;
//! * lo emisivo solo cambia cómo se ve **la cara del propio bloque**: en lugar de
//!   oscurecerse en una cueva o de noche, conserva al menos `strength` veces su albedo.
//!
//! El shader aplica `color = max(albedo · luz · AO, albedo · strength · máscara)`. Con
//! luz fuerte (de día, junto a una antorcha) manda la iluminación normal y la textura no
//! se quema; a oscuras manda el brillo propio. La niebla y la perspectiva aérea se aplican
//! después, como a cualquier superficie.
//!
//! La tabla es **por capa de textura** (0..[`EMISSIVE_LAYERS`]), no por vértice: no cambia
//! la malla, el vértice de 12 B ni sus flags reservados, y una tabla vacía deja la imagen
//! byte a byte igual. La máscara se calcula en el shader a partir del propio texel, así
//! que funciona igual con las texturas procedurales que con un paquete de texturas.

/// Capas que admite la tabla (la capacidad del array de texturas de bloques).
pub const EMISSIVE_LAYERS: usize = 256;

/// Intensidad máxima admitida. Más de 2 no aporta nada visible en LDR y suele indicar un
/// error de unidades.
pub const MAX_EMISSIVE_STRENGTH: f32 = 2.0;

/// Qué texeles de la capa brillan.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EmissiveMask {
    /// Toda la textura (cristal, lava).
    Full,
    /// Solo los texeles saturados: `smoothstep(low, high, max(rgb) − min(rgb))`. Sirve para
    /// vetas de color sobre una base gris (el oro sobre la piedra).
    Saturation { low: f32, high: f32 },
    /// Solo los texeles claros: `smoothstep(low, high, luma(rgb))`.
    Luma { low: f32, high: f32 },
}

impl EmissiveMask {
    /// Código del modo en el uniform (componente `w`).
    const fn code(self) -> f32 {
        match self {
            Self::Full => 0.0,
            Self::Saturation { .. } => 1.0,
            Self::Luma { .. } => 2.0,
        }
    }

    const fn range(self) -> (f32, f32) {
        match self {
            Self::Full => (0.0, 1.0),
            Self::Saturation { low, high } | Self::Luma { low, high } => (low, high),
        }
    }
}

/// Brillo de una capa de textura.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmissiveLayer {
    /// Fracción del albedo que la superficie conserva a oscuras (0 < s <= 2).
    pub strength: f32,
    /// Qué texeles brillan.
    pub mask: EmissiveMask,
}

/// Error al construir la tabla. Se rechaza en vez de recortar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EmissiveError {
    /// Capa fuera de 0..[`EMISSIVE_LAYERS`].
    Layer(u16),
    /// Intensidad no finita, no positiva o mayor que [`MAX_EMISSIVE_STRENGTH`].
    Strength { layer: u16, strength: f32 },
    /// Umbrales de máscara fuera de 0..=1 o con `low >= high`.
    Mask { layer: u16, low: f32, high: f32 },
    /// La capa aparece dos veces: la tabla sería ambigua.
    Duplicate(u16),
}

impl std::fmt::Display for EmissiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Layer(layer) => write!(
                f,
                "brillo de la capa {layer}: fuera de 0..{EMISSIVE_LAYERS}"
            ),
            Self::Strength { layer, strength } => write!(
                f,
                "brillo de la capa {layer}: intensidad {strength} fuera de (0, {MAX_EMISSIVE_STRENGTH}]"
            ),
            Self::Mask { layer, low, high } => write!(
                f,
                "brillo de la capa {layer}: umbrales {low}..{high} inválidos (0 <= low < high <= 1)"
            ),
            Self::Duplicate(layer) => write!(f, "brillo de la capa {layer}: fila duplicada"),
        }
    }
}

impl std::error::Error for EmissiveError {}

/// Tabla validada capa -> brillo, ordenada por capa (iteración determinista).
///
/// La tabla **vacía** es el valor por defecto y significa «nada brilla»: el shader no
/// cambia ni un byte de la imagen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EmissiveTable {
    rows: Vec<(u16, EmissiveLayer)>,
}

impl EmissiveTable {
    /// Valida y ordena las filas.
    pub fn new(
        rows: impl IntoIterator<Item = (u16, EmissiveLayer)>,
    ) -> Result<Self, EmissiveError> {
        let mut rows: Vec<(u16, EmissiveLayer)> = rows.into_iter().collect();
        rows.sort_by_key(|(layer, _)| *layer);
        for (index, &(layer, row)) in rows.iter().enumerate() {
            if usize::from(layer) >= EMISSIVE_LAYERS {
                return Err(EmissiveError::Layer(layer));
            }
            let strength = row.strength;
            if !strength.is_finite() || strength <= 0.0 || strength > MAX_EMISSIVE_STRENGTH {
                return Err(EmissiveError::Strength { layer, strength });
            }
            let (low, high) = row.mask.range();
            let valid = low.is_finite()
                && high.is_finite()
                && (0.0..=1.0).contains(&low)
                && (0.0..=1.0).contains(&high)
                && low < high;
            if !valid {
                return Err(EmissiveError::Mask { layer, low, high });
            }
            if index > 0 && rows[index - 1].0 == layer {
                return Err(EmissiveError::Duplicate(layer));
            }
        }
        Ok(Self { rows })
    }

    /// ¿No brilla nada?
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Capas con brillo.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Filas ordenadas por capa.
    pub fn rows(&self) -> &[(u16, EmissiveLayer)] {
        &self.rows
    }

    /// Contenido del uniform: una fila `vec4` por capa con `(strength, low, high, modo)`.
    /// Las capas sin brillo quedan a cero, que el shader lee como «no brilla».
    pub fn uniform(&self) -> EmissiveUniform {
        let mut layers = [[0.0; 4]; EMISSIVE_LAYERS];
        for &(layer, row) in &self.rows {
            let (low, high) = row.mask.range();
            layers[usize::from(layer)] = [row.strength, low, high, row.mask.code()];
        }
        EmissiveUniform { layers }
    }
}

/// Uniform de 4 KiB con el brillo de cada capa (`array<vec4<f32>, 256>` en WGSL).
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EmissiveUniform {
    pub layers: [[f32; 4]; EMISSIVE_LAYERS],
}

const _: () = assert!(core::mem::size_of::<EmissiveUniform>() == EMISSIVE_LAYERS * 16);

#[cfg(test)]
mod tests {
    use super::*;

    fn full(strength: f32) -> EmissiveLayer {
        EmissiveLayer {
            strength,
            mask: EmissiveMask::Full,
        }
    }

    #[test]
    fn la_tabla_vacia_es_un_uniform_de_ceros() {
        let table = EmissiveTable::default();
        assert!(table.is_empty());
        assert!(table.uniform().layers.iter().all(|row| *row == [0.0; 4]));
    }

    #[test]
    fn las_filas_se_ordenan_y_se_escriben_en_su_capa() {
        let gold = EmissiveLayer {
            strength: 1.0,
            mask: EmissiveMask::Saturation {
                low: 0.15,
                high: 0.35,
            },
        };
        let table = EmissiveTable::new([(54, full(0.8)), (12, gold)]).expect("tabla válida");
        assert_eq!(table.rows()[0].0, 12);
        let uniform = table.uniform();
        assert_eq!(uniform.layers[12], [1.0, 0.15, 0.35, 1.0]);
        assert_eq!(uniform.layers[54], [0.8, 0.0, 1.0, 0.0]);
        assert_eq!(uniform.layers[13], [0.0; 4]);
    }

    #[test]
    fn se_rechazan_filas_invalidas_en_vez_de_recortarlas() {
        assert_eq!(
            EmissiveTable::new([(256, full(1.0))]),
            Err(EmissiveError::Layer(256))
        );
        for strength in [0.0, -1.0, 2.5, f32::NAN, f32::INFINITY] {
            assert!(matches!(
                EmissiveTable::new([(1, full(strength))]),
                Err(EmissiveError::Strength { layer: 1, .. })
            ));
        }
        let bad_mask = EmissiveLayer {
            strength: 1.0,
            mask: EmissiveMask::Luma {
                low: 0.6,
                high: 0.4,
            },
        };
        assert!(matches!(
            EmissiveTable::new([(3, bad_mask)]),
            Err(EmissiveError::Mask { layer: 3, .. })
        ));
        assert_eq!(
            EmissiveTable::new([(7, full(1.0)), (7, full(0.5))]),
            Err(EmissiveError::Duplicate(7))
        );
    }
}
