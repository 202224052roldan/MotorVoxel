//! F8-P6.3: malla de cultivos aparte del terreno, con la **pipeline del terreno**.
//!
//! Mismo patrón que el agua ([`crate::water_render`]): secciones propias y orígenes propios
//! (grupo 1 con el layout del terreno), de modo que subir o quitar cultivos nunca toca la malla
//! del terreno. A diferencia del agua no hay pipeline ni shader nuevos: los cultivos usan las
//! normales de planta (6/7) del shader del terreno, que ya recorta alfa y escribe profundidad.
//! Se dibujan dentro del pase del mundo, justo después del terreno y antes del cielo y el agua.

use std::collections::HashMap;

use vx_core::sim::plants::{Species, MAX_STAGE};
use vx_core::tex::crop;
use vx_core::tex::mips::{self, TileMips};
use vx_render::lit_vertex::LitVertex;
use vx_render::{aabb_culled, Plane, RenderError, SectionKey};
use wgpu::*;

use crate::origins::{Origins, ORIGIN_STRIDE, ORIGIN_USAGE};
use crate::GpuSection;

/// Semilla fija de las texturas de cultivo: no dependen del mundo.
const TEXTURE_SEED: u64 = 0x00C2_0F17;

/// Draws y triángulos de cultivos del último pase.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CropCounts {
    pub(crate) draws: u32,
    pub(crate) tris: u32,
}

/// Secciones de cultivo residentes y sus orígenes.
pub(crate) struct CropRuntime {
    section_layout: BindGroupLayout,
    sections: HashMap<SectionKey, GpuSection>,
    origins: Origins,
    /// Bytes del payload de luces por slot que hay que dejar a cero (0 sin luces dinámicas).
    light_payload: usize,
}

impl CropRuntime {
    /// `binding_bytes` y `light_payload` son los del terreno (con o sin luces dinámicas).
    pub(crate) fn new(
        device: &Device,
        section_layout: &BindGroupLayout,
        binding_bytes: u64,
        light_payload: usize,
    ) -> Self {
        Self {
            section_layout: section_layout.clone(),
            sections: HashMap::new(),
            origins: Origins::new_with_binding(device, section_layout, ORIGIN_USAGE, binding_bytes),
            light_payload,
        }
    }

    /// Sube (o reemplaza) los cultivos de una sección; vacía = los retira.
    pub(crate) fn upload(
        &mut self,
        device: &Device,
        queue: &Queue,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        if let Some(bad) = indices.iter().find(|&&i| i as usize >= vertices.len()) {
            return Err(RenderError::Other(format!(
                "cultivos: índice {bad} fuera de rango ({} vértices)",
                vertices.len()
            )));
        }
        crate::upload_buffers_gpu(
            device,
            queue,
            &mut self.origins,
            &mut self.sections,
            &self.section_layout,
            key,
            bytemuck::cast_slice(vertices),
            indices,
        );
        // Un slot reutilizado no puede heredar índices de luces dinámicas de su ocupante
        // anterior: los cultivos no reciben luces móviles (se queda en cielo y bloque).
        if self.light_payload > 0 {
            if let Some(section) = self.sections.get(&key) {
                let zeros = vec![0u8; self.light_payload];
                let _ = self.origins.write_bytes(queue, section.slot, 16, &zeros);
            }
        }
        Ok(())
    }

    pub(crate) fn remove(&mut self, key: SectionKey) {
        self.sections.remove(&key);
        self.origins.free(key);
    }

    /// Graba los cultivos dentro del pase del mundo. La pipeline y los grupos 0, 2 y 3 ya
    /// están puestos por el terreno; aquí solo cambia el grupo 1 (orígenes de cultivos).
    pub(crate) fn draw(&self, pass: &mut RenderPass<'_>, planes: &[Plane; 6]) -> CropCounts {
        let mut counts = CropCounts::default();
        // Orden estable por clave: sin depender del orden del HashMap (no hay mezcla, pero el
        // orden de draws sí entra en las capturas de las pruebas).
        let mut keys: Vec<&SectionKey> = self.sections.keys().collect();
        keys.sort_unstable();
        for key in keys {
            let section = &self.sections[key];
            if aabb_culled(planes, section.aabb_min, section.aabb_max) {
                continue;
            }
            let offset = (u64::from(section.slot) * ORIGIN_STRIDE) as u32;
            pass.set_bind_group(1, self.origins.bind_group(), &[offset]);
            pass.set_vertex_buffer(0, section.geometry.vertex_slice());
            pass.set_index_buffer(section.geometry.index_slice(), IndexFormat::Uint32);
            pass.draw_indexed(0..section.index_count, 0, 0..1);
            counts.draws += 1;
            counts.tris += section.index_count / 3;
        }
        counts
    }
}

/// Sube las texturas de cultivo (una capa por etapa, con sus mips) al array de bloques.
pub(crate) fn upload_textures(queue: &Queue, texture: &Texture) -> Result<u64, RenderError> {
    let mut bytes = 0u64;
    for stage in 0..=MAX_STAGE {
        let base = crop::render_stage(Species::Wheat, stage, TEXTURE_SEED);
        let chain = TileMips::from_base(&base).map_err(|e| RenderError::Other(e.to_string()))?;
        let layer = u32::from(crop::layer(Species::Wheat, stage));
        for (mip, level) in chain.levels() {
            let size = mips::level_size(mip);
            queue.write_texture(
                TexelCopyTextureInfo {
                    texture,
                    mip_level: mip,
                    origin: Origin3d {
                        x: 0,
                        y: 0,
                        z: layer,
                    },
                    aspect: TextureAspect::All,
                },
                level,
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size * 4),
                    rows_per_image: Some(size),
                },
                Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 1,
                },
            );
            bytes += level.len() as u64;
        }
    }
    Ok(bytes)
}
