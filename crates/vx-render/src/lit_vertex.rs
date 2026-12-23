//! Vértice iluminado de 12 B de F7-P2, separado del [`MeshVertex`] legacy de 8 B.
//!
//! Layout `#[repr(C)]`, endian nativo (como [`MeshVertex`]), 12 B sin padding implícito:
//!
//! | Bytes | Campo | Contenido |
//! |---|---|---|
//! | 0..8 | `mesh` | los 8 B actuales de [`MeshVertex`], copiados tal cual |
//! | 8..10 | `light` | sky 4 b (0..3), block 4 b (4..7), AO 2 b (8..9), flags 6 b (10..15) |
//! | 10..12 | `pad` | inicializado a 0 por `new` y `Default` |
//!
//! Los 8 B iniciales conservan la capa (13 bits bajos de `meta`), la normal (3 bits
//! altos, incluidas las normales 6/7 del follaje) y la marca de posición fina F6 del bit
//! 15 de `pos.x`. Este módulo **no** interpreta, enmascara ni reescala posiciones: solo
//! amplía el vértice.
//! Es memoria nativa, no un formato serializado. `Pod` permite importar bytes arbitrarios;
//! solo los constructores de este módulo garantizan el relleno inicial a cero.
//!
//! P2 no conecta este tipo al render: el juego sigue subiendo [`MeshVertex`] de 8 B, sin
//! pipeline, shader ni layout de atributos nuevos. Los flags están reservados, el AO no
//! se calcula y la luz la aporta el llamante en P3/P4.

use crate::MeshVertex;

/// Vértice iluminado de **12 B**; los primeros 8 B son un [`MeshVertex`] intacto.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct LitVertex {
    mesh: MeshVertex,
    light: u16,
    pad: u16,
}

const _: () = assert!(core::mem::size_of::<LitVertex>() == LitVertex::SIZE);
const _: () = assert!(core::mem::offset_of!(LitVertex, mesh) == 0);
const _: () = assert!(core::mem::offset_of!(LitVertex, light) == 8);
const _: () = assert!(core::mem::offset_of!(LitVertex, pad) == 10);

impl LitVertex {
    /// Tamaño binario del vértice iluminado.
    pub const SIZE: usize = 12;

    /// Amplía un vértice legacy con la luz que aporta el llamante. Copia los 8 B de
    /// `mesh` sin recalcularlos y deja `pad` a cero.
    pub fn new(mesh: MeshVertex, light: VertexLight) -> Self {
        Self {
            mesh,
            light: light.pack(),
            pad: 0,
        }
    }

    /// Como [`new`](Self::new) pero con un `pad` propio. Lo usan las rutas que leen ese campo
    /// con su propio pipeline. El agua de F9 lleva la profundidad de columna. El
    /// terreno recortado lleva octavos de cielo, bloque y AO en los bits 0..8.
    pub fn with_pad(mesh: MeshVertex, light: VertexLight, pad: u16) -> Self {
        Self {
            mesh,
            light: light.pack(),
            pad,
        }
    }

    /// Prefijo legacy exacto, para reutilizar APIs de 8 B o comparar bytes.
    #[inline]
    pub fn mesh(&self) -> MeshVertex {
        self.mesh
    }

    /// Campos de luz decodificados.
    #[inline]
    pub fn light(&self) -> VertexLight {
        VertexLight::unpack(self.light)
    }

    /// Bits crudos de luz, incluidos los flags reservados.
    #[inline]
    pub fn light_bits(&self) -> u16 {
        self.light
    }

    /// Relleno para un stride múltiplo de 4 B. `new` y `Default` lo inicializan a cero.
    #[inline]
    pub fn pad(&self) -> u16 {
        self.pad
    }
}

/// Campos de luz de un vértice, validados a sus anchos de bits.
///
/// Los cuatro canales son independientes. En `flags` (6 bits), los bits `0..2` transportan
/// el cubo de profundidad del agua (`0..=7`) en las macro-secciones del anillo LOD (en `×1`
/// siempre vale `0`); los bits `3..5` codifican el ajuste entero de altura con signo del agua macro.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VertexLight {
    sky: u8,
    block: u8,
    ao: u8,
    flags: u8,
}

impl VertexLight {
    /// Luz nula (los cuatro campos a cero).
    pub const DARK: Self = Self {
        sky: 0,
        block: 0,
        ao: 0,
        flags: 0,
    };

    /// Valida los rangos: sky/block 0..=15, AO 0..=3 y flags 0..=63. Un valor mayor se
    /// rechaza en vez de recortarse.
    pub fn new(sky: u8, block: u8, ao: u8, flags: u8) -> Result<Self, VertexLightError> {
        if sky > 15 {
            return Err(VertexLightError::Sky(sky));
        }
        if block > 15 {
            return Err(VertexLightError::Block(block));
        }
        if ao > 3 {
            return Err(VertexLightError::Ao(ao));
        }
        if flags > 63 {
            return Err(VertexLightError::Flags(flags));
        }
        Ok(Self {
            sky,
            block,
            ao,
            flags,
        })
    }

    #[inline]
    pub const fn sky(self) -> u8 {
        self.sky
    }

    #[inline]
    pub const fn block(self) -> u8 {
        self.block
    }

    #[inline]
    pub const fn ao(self) -> u8 {
        self.ao
    }

    /// Flags de vértice (6 bits): bits `0..2` = cubo de profundidad de agua LOD (`0` en `×1`).
    #[inline]
    pub const fn flags(self) -> u8 {
        self.flags
    }

    /// Empaqueta en el `u16` del vértice: sky en 0..3, block en 4..7, AO en 8..9 y flags
    /// en 10..15.
    #[inline]
    pub const fn pack(self) -> u16 {
        (self.sky as u16)
            | ((self.block as u16) << 4)
            | ((self.ao as u16) << 8)
            | ((self.flags as u16) << 10)
    }

    /// Desempaqueta un `u16`; todos los patrones de 16 bits son válidos.
    #[inline]
    pub const fn unpack(bits: u16) -> Self {
        Self {
            sky: (bits & 0x000F) as u8,
            block: ((bits >> 4) & 0x000F) as u8,
            ao: ((bits >> 8) & 0x0003) as u8,
            flags: ((bits >> 10) & 0x003F) as u8,
        }
    }
}

/// Un campo de luz no cabe en su ancho de bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VertexLightError {
    /// `sky` fuera de 0..=15.
    Sky(u8),
    /// `block` fuera de 0..=15.
    Block(u8),
    /// `ao` fuera de 0..=3.
    Ao(u8),
    /// `flags` fuera de 0..=63.
    Flags(u8),
}

impl std::fmt::Display for VertexLightError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sky(v) => write!(f, "sky fuera de 0..=15: {v}"),
            Self::Block(v) => write!(f, "block fuera de 0..=15: {v}"),
            Self::Ao(v) => write!(f, "AO fuera de 0..=3: {v}"),
            Self::Flags(v) => write!(f, "flags fuera de 0..=63: {v}"),
        }
    }
}

impl std::error::Error for VertexLightError {}

#[cfg(test)]
mod tests;
