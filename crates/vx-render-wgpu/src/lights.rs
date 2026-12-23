//! Camino de GPU de las luces dinámicas móviles (F7-P6).
//!
//! Este módulo es la única ruta que prepara el UBO global, selecciona luces por sección
//! visible y escribe los índices en el slot de 256 B de cada sección. Lo usan el backend
//! con ventana y el render fuera de pantalla, para que la evidencia y la producción no
//! tengan dos implementaciones distintas.
//!
//! D4: aquí no se toca ni un bloque, ni una malla, ni una versión. Solo se escriben
//! uniforms (queue.write_buffer) y se elige qué luces entran en cada sección.

use std::collections::HashMap;
use std::time::Instant;

use vx_render::lights::{
    self as cpu, DynamicLight, LightLimits, LightSelector, LightsConfig, PreparedLights,
    SectionLightData, GLOBAL_LIGHTS_BYTES,
};
use vx_render::occlusion::{OcclusionVolume, TexelBox, VOLUME_SIZE};
use vx_render::{aabb_culled, frustum_planes, Camera, RenderError, SectionKey};
use wgpu::*;

use crate::origins::Origins;
use crate::world_pipeline::OCCLUSION_ORIGIN_BYTES;
use crate::SectionStorage;

/// Recursos de GPU de la oclusión de luces (ADR-007): volumen `R8Uint` 3D y su origen.
struct OcclusionGpu {
    texture: Texture,
    origin: Buffer,
    /// Último origen escrito; `None` hasta la primera subida.
    uploaded_origin: Option<[i32; 3]>,
}

impl OcclusionGpu {
    fn new(device: &Device) -> Self {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("light-occlusion-volume"),
            size: Extent3d {
                width: VOLUME_SIZE[0] as u32,
                height: VOLUME_SIZE[1] as u32,
                depth_or_array_layers: VOLUME_SIZE[2] as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D3,
            format: TextureFormat::R8Uint,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let origin = device.create_buffer(&BufferDescriptor {
            label: Some("light-occlusion-origin"),
            size: OCCLUSION_ORIGIN_BYTES,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            texture,
            origin,
            uploaded_origin: None,
        }
    }

    /// Sube una caja de texels y devuelve los bytes escritos.
    fn write_box(&self, queue: &Queue, volume: &OcclusionVolume, region: TexelBox) -> u64 {
        let bytes = volume.box_bytes(region);
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: Origin3d {
                    x: region.min[0],
                    y: region.min[1],
                    z: region.min[2],
                },
                aspect: TextureAspect::All,
            },
            &bytes,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(region.size[0]),
                rows_per_image: Some(region.size[1]),
            },
            Extent3d {
                width: region.size[0],
                height: region.size[1],
                depth_or_array_layers: region.size[2],
            },
        );
        bytes.len() as u64
    }

    /// Escribe el origen si cambió y devuelve los bytes escritos.
    fn write_origin(&mut self, queue: &Queue, origin: [i32; 3]) -> u64 {
        if self.uploaded_origin == Some(origin) {
            return 0;
        }
        let bytes: [i32; 4] = [origin[0], origin[1], origin[2], 0];
        queue.write_buffer(&self.origin, 0, bytemuck::cast_slice(&bytes));
        self.uploaded_origin = Some(origin);
        OCCLUSION_ORIGIN_BYTES
    }
}

/// Estadísticas del último frame de luces. Son contadores reales del camino, no del
/// frame completo: upload_bytes suma lo escrito en la cola, no lo que el driver mueva.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct LightsStats {
    /// Luces globales activas tras validar/truncar (≤ 64).
    pub(crate) active: u32,
    /// Entradas descartadas por inválidas, duplicadas o topes.
    pub(crate) dropped: u32,
    /// Suma de índices escritos en las secciones visibles.
    pub(crate) section_refs: u32,
    /// Payloads de sección escritos este frame (0 si no cambiaron).
    pub(crate) section_writes: u32,
    /// Bytes reales de queue.write_buffer: global + payloads que cambiaron.
    pub(crate) upload_bytes: u64,
    /// Coste de CPU de preparar y seleccionar (µs).
    pub(crate) selection_us: f32,
    /// Secciones visibles evaluadas.
    pub(crate) sections_visible: u32,
}

/// UBO global de luces, selector con histéresis y caché de payloads por sección.
pub(crate) struct LightsRuntime {
    buffer: Buffer,
    bind_group: BindGroup,
    selector: LightSelector,
    pending: Vec<DynamicLight>,
    prepared: PreparedLights,
    upload_scratch: Vec<u8>,
    uploaded_global: Vec<u8>,
    /// Último payload escrito por `(sección, lod_tag)`. Se libera al descargar la sección para
    /// que el historial y la memoria no crezcan con las coordenadas visitadas.
    section_cache: HashMap<([i32; 3], u32), SectionLightData>,
    /// Scratch de entradas visibles reutilizado entre frames (sin allocar por frame).
    visible: Vec<(SectionKey, u32)>,
    /// Slots de las secciones ×1 visibles con alguna luz en este frame, en orden ascendente.
    /// El dibujo por lotes (RN‑5) los aparta y los dibuja con el pipeline de luces.
    lit_slots: Vec<u32>,
    /// Generación del buffer de orígenes para la que son válidos los payloads cacheados.
    /// Al crecer, el buffer nuevo nace vacío; se invalida la caché entera.
    buffer_generation: u64,
    stats: LightsStats,
    /// ADR-007: volumen de oclusión en GPU; `None` sin `--light-occlusion`.
    occlusion: Option<OcclusionGpu>,
}

impl LightsRuntime {
    /// Crea el UBO global (2 064 B) y valida la configuración y límites del device.
    pub(crate) fn new(
        device: &Device,
        layout: &BindGroupLayout,
        config: LightsConfig,
    ) -> Result<Self, RenderError> {
        Self::build(device, layout, config, false)
    }

    /// Igual que [`Self::new`] y además crea el volumen de oclusión (ADR-007). `layout` debe
    /// ser el del grupo 3 con oclusión (`lights_bind_group_layout_occlusion`).
    pub(crate) fn new_with_occlusion(
        device: &Device,
        layout: &BindGroupLayout,
        config: LightsConfig,
    ) -> Result<Self, RenderError> {
        Self::build(device, layout, config, true)
    }

    fn build(
        device: &Device,
        layout: &BindGroupLayout,
        config: LightsConfig,
        with_occlusion: bool,
    ) -> Result<Self, RenderError> {
        config
            .validate()
            .map_err(|error| RenderError::Other(format!("luces dinámicas: {error}")))?;
        let selector = LightSelector::with_hysteresis(config.per_section, config.hysteresis)
            .map_err(|error| RenderError::Other(format!("luces dinámicas: {error}")))?;

        let limits = device.limits();
        let alignment = limits.min_uniform_buffer_offset_alignment as u64;
        let stride = cpu::SECTION_STRIDE as u64;
        if alignment == 0 || !stride.is_multiple_of(alignment) {
            return Err(RenderError::Other(format!(
                "luces dinámicas: el dynamic offset de sección ({} B) no es múltiplo de min_uniform_buffer_offset_alignment ({} B)",
                cpu::SECTION_STRIDE, alignment
            )));
        }
        let max_binding = limits.max_uniform_buffer_binding_size;
        if GLOBAL_LIGHTS_BYTES as u64 > max_binding
            || cpu::SECTION_UNIFORM_BYTES as u64 > max_binding
        {
            return Err(RenderError::Other(format!(
                "luces dinámicas: binding uniform ({} B / {} B) supera max_uniform_buffer_binding_size ({} B)",
                GLOBAL_LIGHTS_BYTES,
                cpu::SECTION_UNIFORM_BYTES,
                max_binding
            )));
        }

        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("dynamic-lights"),
            size: GLOBAL_LIGHTS_BYTES as u64,
            // COPY_SRC no cuesta memoria y permite la verificación por readback del layout.
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let occlusion = with_occlusion.then(|| OcclusionGpu::new(device));
        let view = occlusion
            .as_ref()
            .map(|gpu| gpu.texture.create_view(&TextureViewDescriptor::default()));
        let mut entries = vec![BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }];
        if let (Some(gpu), Some(view)) = (occlusion.as_ref(), view.as_ref()) {
            entries.push(BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(view),
            });
            entries.push(BindGroupEntry {
                binding: 2,
                resource: gpu.origin.as_entire_binding(),
            });
        }
        let bind_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("dynamic-lights"),
            layout,
            entries: &entries,
        });

        Ok(Self {
            buffer,
            bind_group,
            selector,
            // Capacidad acotada ANTES de copiar: el setter rechaza slices mayores que
            // MAX_GLOBAL_INPUT_LIGHTS y el vector no puede crecer sin límite.
            pending: Vec::with_capacity(cpu::MAX_GLOBAL_INPUT_LIGHTS),
            prepared: PreparedLights::default(),
            upload_scratch: Vec::with_capacity(GLOBAL_LIGHTS_BYTES),
            uploaded_global: Vec::new(),
            section_cache: HashMap::new(),
            visible: Vec::new(),
            lit_slots: Vec::new(),
            buffer_generation: 0,
            stats: LightsStats::default(),
            occlusion,
        })
    }

    /// ¿Esta ruta tiene oclusión (ADR-007)?
    pub(crate) fn has_occlusion(&self) -> bool {
        self.occlusion.is_some()
    }

    /// Sube a la GPU lo que cambió del volumen de oclusión (cajas sucias y origen) y
    /// devuelve los bytes escritos. Sin oclusión, error: el llamante pidió una ruta que no
    /// existe.
    pub(crate) fn upload_occlusion(
        &mut self,
        queue: &Queue,
        volume: &mut OcclusionVolume,
    ) -> Result<u64, RenderError> {
        let gpu = self.occlusion.as_mut().ok_or_else(|| {
            RenderError::Other("oclusión de luces: la ruta no se creó con --light-occlusion".into())
        })?;
        let mut bytes = gpu.write_origin(queue, volume.origin());
        for region in volume.take_dirty() {
            bytes = bytes.saturating_add(gpu.write_box(queue, volume, region));
        }
        Ok(bytes)
    }

    /// Sube el volumen **entero** y su origen (render fuera de pantalla de un solo frame:
    /// no depende de las cajas sucias que el llamante ya haya consumido).
    pub(crate) fn upload_occlusion_full(
        &mut self,
        queue: &Queue,
        volume: &OcclusionVolume,
    ) -> Result<u64, RenderError> {
        let gpu = self.occlusion.as_mut().ok_or_else(|| {
            RenderError::Other("oclusión de luces: la ruta no se creó con --light-occlusion".into())
        })?;
        let full = TexelBox {
            min: [0; 3],
            size: VOLUME_SIZE.map(|v| v as u32),
        };
        gpu.uploaded_origin = None;
        Ok(gpu.write_origin(queue, volume.origin()) + gpu.write_box(queue, volume, full))
    }

    /// Sustituye la lista del frame. El backend la copia a un vector reutilizado; la
    /// validación y la selección se hacen en LightsRuntime::prepare, con la cámara
    /// del frame ya fijada.
    ///
    /// El tope de entrada se aplica **antes** de copiar: un slice mayor que
    /// MAX_GLOBAL_INPUT_LIGHTS se rechaza con error y se conserva la lista anterior, en
    /// vez de reservar memoria arbitraria o perder luces en silencio.
    pub(crate) fn set_lights(&mut self, lights: &[DynamicLight]) -> Result<(), RenderError> {
        if lights.len() > cpu::MAX_GLOBAL_INPUT_LIGHTS {
            return Err(RenderError::Other(format!(
                "luces dinámicas: {} entradas superan el tope de {}; se conserva la lista anterior",
                lights.len(),
                cpu::MAX_GLOBAL_INPUT_LIGHTS
            )));
        }
        self.pending.clear();
        self.pending.extend_from_slice(lights);
        Ok(())
    }

    /// Longitud retenida en pending (pruebas de cota).
    #[cfg(test)]
    pub(crate) fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Capacidad retenida en pending (pruebas de cota).
    #[cfg(test)]
    pub(crate) fn pending_capacity(&self) -> usize {
        self.pending.capacity()
    }

    /// Luces por sección configuradas (tier actual).
    pub(crate) fn selector_per_section(&self) -> u8 {
        self.selector.per_section()
    }

    /// Cambia el tier en caliente (F7-P8). Solo cambia el límite del selector: los
    /// payloads de sección se reescriben en el próximo prepare cuando su selección
    /// cambie (la comparación contra la caché ya lo decide), sin re-subir geometría.
    /// Un valor inválido se rechaza y conserva el tier anterior.
    pub(crate) fn set_per_section(&mut self, per_section: u8) -> Result<(), RenderError> {
        self.selector
            .set_per_section(per_section)
            .map_err(|error| RenderError::Other(format!("luces dinámicas: {error}")))
    }

    /// Bind group del grupo 3 (lo enlaza el pase).
    pub(crate) fn bind_group(&self) -> &BindGroup {
        &self.bind_group
    }

    /// Slots con luces del último [`Self::prepare`], ordenados para búsqueda binaria.
    pub(crate) fn lit_slots(&self) -> &[u32] {
        &self.lit_slots
    }

    /// Olvida una sección descargada de detalle (`tag = 0`): histéresis y payload.
    #[allow(dead_code)]
    pub(crate) fn forget_section(&mut self, key: SectionKey) {
        self.forget_section_scaled(key, 0);
    }

    /// Olvida una sección descargada en su espacio de claves `(key, tag)`.
    pub(crate) fn forget_section_scaled(&mut self, key: SectionKey, tag: u32) {
        if tag == 0 {
            self.selector.forget_section(key.0);
        }
        self.section_cache.remove(&(key.0, tag));
    }

    /// Invalida el payload cacheado de una sección tras re-subir su geometría (`tag = 0`).
    #[allow(dead_code)]
    pub(crate) fn invalidate_section(&mut self, key: SectionKey) {
        self.invalidate_section_scaled(key, 0);
    }

    /// Invalida el payload cacheado de una entrada `(key, tag)` tras re-subir su geometría.
    pub(crate) fn invalidate_section_scaled(&mut self, key: SectionKey, tag: u32) {
        self.section_cache.remove(&(key.0, tag));
    }

    /// Últimas estadísticas (para logs o pruebas).
    pub(crate) fn stats(&self) -> LightsStats {
        self.stats
    }

    /// Buffer del UBO global (solo pruebas de readback).
    #[cfg(test)]
    pub(crate) fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    /// Prepara luces globales y selecciona/escribe las secciones visibles de este frame.
    ///
    /// Solo escribe:
    /// * el UBO global si sus bytes cambiaron (posición/color/conjunto),
    /// * un payload de sección si sus índices/count cambiaron respecto al último escrito.
    ///
    /// Un frame sin luces y con el header ya a cero no escribe nada.
    pub(crate) fn prepare(
        &mut self,
        queue: &Queue,
        origins: &Origins,
        sections: &impl SectionStorage,
        camera: &Camera,
    ) -> Result<LightsStats, RenderError> {
        let started = Instant::now();
        let Self {
            buffer,
            selector,
            pending,
            prepared,
            upload_scratch,
            uploaded_global,
            section_cache,
            visible,
            lit_slots,
            buffer_generation,
            ..
        } = self;

        // Si el buffer de orígenes creció, el nuevo nace vacío: todos los payloads
        // cacheados son inválidos, aunque la sección siga viva y su origen se haya
        // reescrito. Se vacía la caché entera (coste acotado, solo tras un crecimiento) y
        // las secciones visibles se reescriben en este mismo prepare; las no visibles lo
        // harán cuando vuelvan a serlo. La histéresis del selector se conserva.
        if origins.generation() != *buffer_generation {
            *buffer_generation = origins.generation();
            section_cache.clear();
        }

        prepared.prepare_into(
            pending,
            camera.eye,
            &camera.view_proj,
            &LightLimits::default(),
        );
        prepared.write_upload(upload_scratch);
        let mut upload_bytes = 0u64;
        if upload_scratch.as_slice() != uploaded_global.as_slice() {
            queue.write_buffer(buffer, 0, upload_scratch);
            uploaded_global.clear();
            uploaded_global.extend_from_slice(upload_scratch);
            upload_bytes = upload_bytes.saturating_add(upload_scratch.len() as u64);
        }

        let planes = frustum_planes(&camera.view_proj);
        let player = cpu::section_of_world(camera.eye).unwrap_or([i32::MIN; 3]);
        visible.clear();
        visible.extend(
            sections
                .iter_lod()
                .filter(|(_, _, section)| !aabb_culled(&planes, section.aabb_min, section.aabb_max))
                .map(|(key, tag, _)| (key, tag)),
        );
        // Orden determinista de escrituras (no depende del HashMap).
        visible.sort_unstable();

        lit_slots.clear();
        let mut section_refs = 0u32;
        let mut section_writes = 0u32;
        let mut section_bytes = 0u64;
        for &(key, tag) in visible.iter() {
            let Some(section) = sections.get_by_tag(key, tag) else {
                continue;
            };
            let payload = if tag == 0 {
                let selection = selector.select(
                    key.0,
                    (section.aabb_min, section.aabb_max),
                    prepared,
                    player,
                );
                section_refs = section_refs.saturating_add(selection.count());
                if !selection.is_empty() {
                    lit_slots.push(section.slot);
                }
                selection.to_payload(prepared).map_err(|error| {
                    RenderError::Other(format!("luces dinámicas en {key:?}: {error}"))
                })?
            } else {
                // Macro-secciones LOD: siempre lejos del alcance de las luces móviles; payload
                // vacío cacheado una vez por slot/crecimiento sin tocar la histéresis de ×1.
                SectionLightData::empty()
            };
            if section_cache.get(&(key.0, tag)) == Some(&payload) {
                continue;
            }
            if !origins.write_bytes(queue, section.slot, 16, payload.bytes()) {
                return Err(RenderError::Other(format!(
                    "luces dinámicas: payload de {key:?} no cabe en el slot"
                )));
            }
            section_cache.insert((key.0, tag), payload);
            section_bytes = section_bytes.saturating_add(payload.bytes().len() as u64);
            section_writes = section_writes.saturating_add(1);
        }
        lit_slots.sort_unstable();

        let stats = LightsStats {
            active: prepared.len() as u32,
            dropped: prepared.dropped(),
            section_refs,
            section_writes,
            upload_bytes: upload_bytes.saturating_add(section_bytes),
            selection_us: started.elapsed().as_secs_f64() as f32 * 1.0e6,
            sections_visible: visible.len() as u32,
        };
        self.stats = stats;
        Ok(stats)
    }
}
