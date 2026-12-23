//! Datos del horizonte compartidos entre el streamer y el backend.

/// Vértice de 12 B. El backend coloca la hoja en el último u16.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub xz: [u16; 2],
    pub height_twice: i16,
    pub normal: [i8; 3],
    /// Bioma en bits 0..4 y peso del ajuste del mar (0, 1 o 2) en bits 5..6.
    pub biome: u8,
    pub tile: u16,
}

const _: () = assert!(size_of::<Vertex>() == 12);

/// Modo de profundidad del pase completo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Depth {
    #[default]
    Standard,
    Reverse,
}

impl Depth {
    /// Profundidad del cielo y de los píxeles vacíos.
    pub fn clear(self) -> f32 {
        match self {
            Self::Standard => 1.0,
            Self::Reverse => 0.0,
        }
    }

    /// Reconstruye la fila Z de una cámara perspectiva RH con far finito. La fila W
    /// de la proyección original contiene la distancia en vista. Construir Z con sus
    /// coeficientes pequeños evita restar dos filas casi iguales en la GPU.
    pub fn perspective(self, mut camera: crate::Camera, near: f32, far: f32) -> crate::Camera {
        if self == Self::Reverse {
            let slope = -near / (far - near);
            for column in &mut camera.view_proj {
                column[2] = column[3] * slope;
            }
            camera.view_proj[3][2] += near * far / (far - near);
        }
        camera
    }
}

/// Contadores del último snapshot completo publicado.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub leaves: u32,
    pub triangles: u32,
    pub bytes: u64,
    pub draws: u32,
    pub upload_ms: f32,
    pub upload_peak_ms: f32,
    pub depth: Depth,
}
