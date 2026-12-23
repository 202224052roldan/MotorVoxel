//! Recursos GPU compartidos por el cielo y la niebla de F7-P7.
//!
//! El estado constante se escribe una vez; la inversa de cámara, el ojo y el viewport se
//! actualizan por frame porque son datos de cámara, no configuración de atmósfera.

use vx_render::atmosphere::{AtmosphereConfig, AtmosphereFrameUniform, AtmosphereUniform};
use vx_render::emissive::{EmissiveTable, EmissiveUniform};
use vx_render::{Camera, RenderError};
use wgpu::util::DeviceExt;
use wgpu::*;

/// Buffers de atmósfera enlazados como bindings adicionales del grupo 0.
///
/// F7-P9 añade el buffer `quality` (16 B) que solo enlaza la ruta de calidad; el camino
/// de P7/P8 lo crea pero no lo enlaza (su layout no tiene el binding 3).
pub(crate) struct AtmosphereRuntime {
    params: Buffer,
    frame: Buffer,
    quality: Buffer,
    /// Texturas emisivas: brillo por capa (4 KiB). Nace a ceros (nada brilla), así que
    /// la imagen es la de siempre hasta que el juego llama a `write_emissive`.
    emissive: Buffer,
}

impl AtmosphereRuntime {
    /// Crea el uniform constante y deja el uniform de cámara listo para el primer frame.
    pub(crate) fn new(device: &Device, config: AtmosphereConfig) -> Result<Self, RenderError> {
        let uniform = config
            .uniform()
            .map_err(|error| RenderError::Other(format!("atmósfera: {error}")))?;
        let limits = device.limits();
        let params_bytes = core::mem::size_of::<AtmosphereUniform>() as u64;
        let frame_bytes = core::mem::size_of::<AtmosphereFrameUniform>() as u64;
        if params_bytes > limits.max_uniform_buffer_binding_size
            || frame_bytes > limits.max_uniform_buffer_binding_size
        {
            return Err(RenderError::Other(format!(
                "atmósfera: uniform de parámetros/cámara ({} / {} B) supera max_uniform_buffer_binding_size ({} B)",
                params_bytes, frame_bytes, limits.max_uniform_buffer_binding_size
            )));
        }
        let params = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("atmosphere-params"),
            contents: bytemuck::bytes_of(&uniform),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let frame = device.create_buffer(&BufferDescriptor {
            label: Some("atmosphere-frame"),
            size: frame_bytes,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // F7-P9: estado de calidad, constante durante toda la vida del backend.
        let quality = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("atmosphere-quality"),
            contents: bytemuck::bytes_of(&uniform.quality),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let emissive_bytes = core::mem::size_of::<EmissiveUniform>() as u64;
        if emissive_bytes > limits.max_uniform_buffer_binding_size {
            return Err(RenderError::Other(format!(
                "atmósfera: la tabla de brillo ({emissive_bytes} B) supera max_uniform_buffer_binding_size ({} B)",
                limits.max_uniform_buffer_binding_size
            )));
        }
        let emissive = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("atmosphere-emissive"),
            contents: bytemuck::bytes_of(&EmissiveTable::default().uniform()),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        Ok(Self {
            params,
            frame,
            quality,
            emissive,
        })
    }

    pub(crate) fn params(&self) -> &Buffer {
        &self.params
    }

    pub(crate) fn frame(&self) -> &Buffer {
        &self.frame
    }

    /// Estado de calidad (F7-P9): máscara, punto blanco y escala de niebla por altura.
    pub(crate) fn quality(&self) -> &Buffer {
        &self.quality
    }

    /// Tabla de brillo por capa (texturas emisivas).
    pub(crate) fn emissive(&self) -> &Buffer {
        &self.emissive
    }

    /// Sustituye la tabla de brillo. Solo se llama cuando cambia, no por frame.
    pub(crate) fn write_emissive(&self, queue: &Queue, table: &EmissiveTable) {
        queue.write_buffer(&self.emissive, 0, bytemuck::bytes_of(&table.uniform()));
    }

    /// Reescribe el uniform constante con otra configuración (F9: preset subacuática).
    /// Solo se llama cuando el estado cambia, no por frame.
    pub(crate) fn write_config(
        &self,
        queue: &Queue,
        config: AtmosphereConfig,
    ) -> Result<(), RenderError> {
        let uniform = config
            .uniform()
            .map_err(|error| RenderError::Other(format!("atmósfera: {error}")))?;
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&uniform));
        Ok(())
    }

    /// Escribe solo los datos de cámara que cambian naturalmente por frame.
    ///
    /// P9: `time_seconds` viaja en el mismo vec4 del viewport (z) y solo lo consume el
    /// parpadeo de la antorcha de la ruta de calidad; con la mejora apagada es un dato
    /// que el shader no lee.
    pub(crate) fn write_frame(
        &self,
        queue: &Queue,
        camera: Camera,
        size: (u32, u32),
        time_seconds: f32,
    ) {
        self.write_frame_with_depth(
            queue,
            camera,
            size,
            time_seconds,
            vx_render::horizon::Depth::Standard,
        );
    }

    pub(crate) fn write_frame_with_depth(
        &self,
        queue: &Queue,
        camera: Camera,
        size: (u32, u32),
        time_seconds: f32,
        depth: vx_render::horizon::Depth,
    ) {
        let mut frame =
            AtmosphereFrameUniform::from_camera_at_time(camera, size.0, size.1, time_seconds);
        frame.viewport[3] = (depth == vx_render::horizon::Depth::Reverse) as u8 as f32;
        queue.write_buffer(&self.frame, 0, bytemuck::bytes_of(&frame));
    }
}
