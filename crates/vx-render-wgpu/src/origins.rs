//! Buffer de orígenes de sección (grupo 1) y su crecimiento (F4 · P4).
//!
//! El grupo 1 es un uniform con **offset dinámico**: un slot de 256 B por sección
//! dibujada. El backend empieza con 512 slots y, al quedarse sin huecos, duplica el buffer.
//! Al crecer hay que hacer dos cosas que un realloc ingenuo rompe:
//!
//! 1. **Reconstruir el bind group** con el layout REAL del pipeline (grupo 1). Se pasa como
//!    argumento desde el backend, que llama a `pipeline.get_bind_group_layout(1)`; nunca se
//!    crea un layout paralelo ni se deja un grupo vacío.
//! 2. **Reescribir todos los orígenes** en el buffer nuevo (el antiguo se descarta). Se
//!    recorren los slots vivos en orden de slot (determinista) y se reescribe cada uno.
//!
//! La prueba manual `los_origenes_crecen_por_encima_de_512_slots` fuerza el crecimiento a
//! 1024 slots con orígenes positivos y negativos y verifica el contenido del buffer por
//! readback, además de dibujar con slots anteriores y posteriores al crecimiento.

use std::collections::HashMap;

use vx_render::SectionKey;
use wgpu::*;

/// Alineación de un uniform con dynamic offset: 256 B cubre el requisito de todos los
/// backends (mismo valor que usaba el backend de F3).
pub(crate) const ORIGIN_STRIDE: u64 = 256;

/// Capacidad inicial (512 slots = 128 KiB). El crecimiento duplica.
pub(crate) const ORIGIN_INITIAL_CAP: u32 = 512;

/// Bytes de un origen (`vec4<f32>`).
const ORIGIN_BYTES: u64 = 16;

/// Usos de producción: uniform + escritura desde CPU.
pub(crate) const ORIGIN_USAGE: BufferUsages = BufferUsages::UNIFORM.union(BufferUsages::COPY_DST);

/// Usos de la prueba de readback: añade `COPY_SRC` para poder copiar el buffer a memoria.
/// El código de asignación y crecimiento es el de producción.
#[cfg(test)]
pub(crate) const ORIGIN_USAGE_TEST: BufferUsages = ORIGIN_USAGE.union(BufferUsages::COPY_SRC);

/// Orígenes de las secciones residentes: buffer, bind group, capacidad y reparto de slots.
pub(crate) struct Origins {
    buf: Buffer,
    bg: BindGroup,
    cap: u32,
    slots: SlotTable,
    usage: BufferUsages,
    /// Bytes escribibles por slot: 16 en la ruta legacy y 160 en la de luces (origen +
    /// payload de índices). No es el tamaño del binding: el bind group enlaza el slot
    /// completo (256 B) para cubrir el `min_binding_size` de cualquier layout del grupo 1.
    binding_bytes: u64,
    /// Generación del buffer: sube cuando el crecimiento reemplaza el buffer y borra
    /// cualquier payload que hubiera en él. La capa de luces la usa para invalidar su
    /// caché de payloads sin recorrer secciones.
    generation: u64,
}

/// Etiqueta determinista y reversible del espacio de claves por escala LOD:
/// `0` para secciones de detalle (`scale == 1.0`), `scale.to_bits()` para escalas LOD (`2.0`,
/// `4.0`, …). Permite que `×1`, `×2` y `×4` coexistan en la misma esquina sin colisionar.
#[inline]
pub(crate) fn lod_tag(scale: f32) -> u32 {
    if scale == 1.0 {
        0
    } else {
        scale.to_bits()
    }
}

/// Reparto de slots del buffer de orígenes: qué sección tiene qué slot y qué huecos quedan.
///
/// Es lógica pura (sin wgpu) para poder probarla en CPU: el crecimiento real solo cambia el
/// buffer, nunca el reparto. Invariantes: un slot vivo pertenece a una sola pareja
/// `(SectionKey, lod_tag)`, todo slot vivo es menor que el high-water y los huecos liberados se
/// reutilizan en LIFO.
#[derive(Debug, Default)]
pub(crate) struct SlotTable {
    /// Slot y escala (`origin.w`) de cada entrada viva: conservar la escala aquí permite
    /// reescribir todos los orígenes con su `w` real cuando el buffer se duplica.
    slot_of: HashMap<(SectionKey, u32), (u32, f32)>,
    free_slots: Vec<u32>,
    high_water: u32,
}

impl SlotTable {
    /// Slot de una sección de detalle (`lod_tag = 0`), si está residente (lo consultan las pruebas).
    #[cfg(test)]
    pub(crate) fn slot(&self, key: SectionKey) -> Option<u32> {
        self.slot_lod(key, 0)
    }

    /// Slot de una entrada `(key, tag)`, si está residente.
    #[cfg(test)]
    pub(crate) fn slot_lod(&self, key: SectionKey, tag: u32) -> Option<u32> {
        self.slot_of.get(&(key, tag)).map(|&(slot, _)| slot)
    }

    /// Reserva el slot de una sección a escala `1.0` (camino estándar en pruebas).
    #[cfg(test)]
    pub(crate) fn alloc(&mut self, key: SectionKey) -> u32 {
        self.alloc_lod(key, 0, 1.0)
    }

    /// Reserva el slot de una sección en el espacio base (`tag = 0`) actualizando su escala.
    #[cfg(test)]
    pub(crate) fn alloc_scaled(&mut self, key: SectionKey, scale: f32) -> u32 {
        self.alloc_lod(key, 0, scale)
    }

    /// Reserva el slot de una entrada `(key, tag)` con escala `scale` (`origin.w`): devuelve el
    /// slot existente actualizando su escala, reutiliza un hueco libre o toma el siguiente por
    /// encima del high-water. Nunca reasigna un slot vivo.
    pub(crate) fn alloc_lod(&mut self, key: SectionKey, tag: u32, scale: f32) -> u32 {
        if let Some(entry) = self.slot_of.get_mut(&(key, tag)) {
            entry.1 = scale;
            return entry.0;
        }
        let slot = match self.free_slots.pop() {
            Some(slot) => slot,
            None => {
                let slot = self.high_water;
                self.high_water += 1;
                slot
            }
        };
        self.slot_of.insert((key, tag), (slot, scale));
        slot
    }

    /// Libera el slot de una sección del espacio base (`tag = 0`).
    pub(crate) fn free(&mut self, key: SectionKey) -> Option<u32> {
        self.free_lod(key, 0)
    }

    /// Libera el slot de una entrada `(key, tag)` descargada y lo deja reutilizable.
    pub(crate) fn free_lod(&mut self, key: SectionKey, tag: u32) -> Option<u32> {
        let (slot, _) = self.slot_of.remove(&(key, tag))?;
        self.free_slots.push(slot);
        Some(slot)
    }

    /// Entradas vivas con su clave de origen, slot y escala (el llamante ordena por slot).
    pub(crate) fn live(&self) -> impl Iterator<Item = (SectionKey, u32, f32)> + '_ {
        self.slot_of
            .iter()
            .map(|(&(key, _), &(slot, scale))| (key, slot, scale))
    }

    /// Número de slots usados alguna vez (no baja al liberar).
    #[cfg(test)]
    pub(crate) fn high_water(&self) -> u32 {
        self.high_water
    }

    /// Huecos libres, en el orden en que se liberaron.
    #[cfg(test)]
    pub(crate) fn free_slots(&self) -> &[u32] {
        &self.free_slots
    }
}

impl Origins {
    /// Crea el buffer inicial (512 slots) y su bind group del grupo 1, declarando solo el
    /// origen de 16 B como escribible (ruta legacy/P5).
    pub(crate) fn new(device: &Device, layout: &BindGroupLayout, usage: BufferUsages) -> Self {
        Self::new_with_binding(device, layout, usage, ORIGIN_BYTES)
    }

    /// Variante que declara más bytes escribibles por slot (la ruta de luces escribe
    /// 160 B: origen + payload de índices). El backend comprueba las capacidades del
    /// device antes.
    pub(crate) fn new_with_binding(
        device: &Device,
        layout: &BindGroupLayout,
        usage: BufferUsages,
        binding_bytes: u64,
    ) -> Self {
        let binding_bytes = binding_bytes.clamp(ORIGIN_BYTES, ORIGIN_STRIDE);
        let buf = create_origin_buffer(device, ORIGIN_INITIAL_CAP, usage);
        let bg = create_origin_bind_group(device, layout, &buf);
        Self {
            buf,
            bg,
            cap: ORIGIN_INITIAL_CAP,
            slots: SlotTable::default(),
            usage,
            binding_bytes,
            generation: 0,
        }
    }

    /// Reserva el slot de una sección a escala `1.0`. Si el buffer se queda corto, lo duplica.
    ///
    /// `layout` debe ser `pipeline.get_bind_group_layout(1)`: es el que usa el bind group
    /// reconstruido tras el crecimiento.
    #[cfg(test)]
    pub(crate) fn alloc(
        &mut self,
        device: &Device,
        queue: &Queue,
        layout: &BindGroupLayout,
        key: SectionKey,
    ) -> u32 {
        self.alloc_scaled(device, queue, layout, key, 1.0)
    }

    /// Reserva el slot de una sección en el espacio base (`tag = 0`) con escala `scale`.
    #[cfg(test)]
    pub(crate) fn alloc_scaled(
        &mut self,
        device: &Device,
        queue: &Queue,
        layout: &BindGroupLayout,
        key: SectionKey,
        scale: f32,
    ) -> u32 {
        let slot = self.slots.alloc_scaled(key, scale);
        if slot >= self.cap {
            self.grow_origins(device, queue, layout);
        }
        slot
    }

    /// Reserva el slot de una entrada en el espacio de claves propio de `scale` (`×1`, `×2`, `×4`).
    /// Al crecer el buffer, `grow_origins` reescribe cada slot conservando su origen y escala.
    pub(crate) fn alloc_lod(
        &mut self,
        device: &Device,
        queue: &Queue,
        layout: &BindGroupLayout,
        key: SectionKey,
        scale: f32,
    ) -> u32 {
        let slot = self.slots.alloc_lod(key, lod_tag(scale), scale);
        // Solo se crece cuando el slot nuevo cae fuera del buffer; reutilizar un hueco o
        // volver a pedir una entrada ya residente nunca cambia la capacidad.
        if slot >= self.cap {
            self.grow_origins(device, queue, layout);
        }
        slot
    }

    /// Libera el slot de una sección del espacio base (`tag = 0`).
    pub(crate) fn free(&mut self, key: SectionKey) -> Option<u32> {
        self.slots.free(key)
    }

    /// Libera el slot de una entrada descargada en el espacio de claves de `scale`.
    pub(crate) fn free_lod(&mut self, key: SectionKey, scale: f32) -> Option<u32> {
        self.slots.free_lod(key, lod_tag(scale))
    }

    /// Escribe el origen (`xyz` + `w = escala`) de un slot.
    pub(crate) fn write(&self, queue: &Queue, slot: u32, origin: [f32; 4]) {
        queue.write_buffer(
            &self.buf,
            u64::from(slot) * ORIGIN_STRIDE,
            bytemuck::cast_slice(&[origin]),
        );
    }

    /// Escribe bytes del payload de un slot (por ejemplo, los índices de luz de F7-P6).
    ///
    /// Devuelve false si el rango no cabe en el stride del slot; el llamante no debe
    /// asumir que una escritura fuera de rango se ha hecho. No hay unsafe.
    pub(crate) fn write_bytes(&self, queue: &Queue, slot: u32, offset: u64, bytes: &[u8]) -> bool {
        let Some(end) = offset.checked_add(bytes.len() as u64) else {
            return false;
        };
        if end > ORIGIN_STRIDE || end > self.binding_bytes {
            return false;
        }
        queue.write_buffer(&self.buf, u64::from(slot) * ORIGIN_STRIDE + offset, bytes);
        true
    }

    /// Slot de una sección, si está residente (la usan las pruebas de readback).
    #[cfg(test)]
    pub(crate) fn slot_of(&self, key: SectionKey) -> Option<u32> {
        self.slots.slot(key)
    }

    /// Slot de una sección en el espacio de claves de `scale` (la usan las pruebas LOD).
    #[cfg(test)]
    pub(crate) fn slot_of_lod(&self, key: SectionKey, scale: f32) -> Option<u32> {
        self.slots.slot_lod(key, lod_tag(scale))
    }

    /// Capacidad actual en slots (crece duplicando; la consultan las pruebas).
    #[cfg(test)]
    pub(crate) fn capacity(&self) -> u32 {
        self.cap
    }

    /// Generación actual del buffer de slots. Cambia al crecer y descartar el buffer
    /// anterior; los payloads cacheados dejan de ser válidos en ese momento.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Bind group del grupo 1 (se recrea al crecer el buffer).
    pub(crate) fn bind_group(&self) -> &BindGroup {
        &self.bg
    }

    /// Buffer de orígenes para las instancias de terreno y las pruebas de lectura.
    pub(crate) fn buffer(&self) -> &Buffer {
        &self.buf
    }

    /// Duplica el buffer y reconstruye el bind group con el layout del pipeline (grupo 1),
    /// reescribiendo todos los orígenes vivos en el buffer nuevo.
    fn grow_origins(&mut self, device: &Device, queue: &Queue, layout: &BindGroupLayout) {
        self.cap *= 2;
        self.generation = self.generation.wrapping_add(1);
        self.buf = create_origin_buffer(device, self.cap, self.usage);
        // El bind group apunta al buffer: hay que recrearlo, y se recrea con el layout del
        // pipeline para no acabar con dos layouts incompatibles.
        self.bg = create_origin_bind_group(device, layout, &self.buf);

        // El buffer antiguo se descartó: se reescribe cada origen vivo. Orden por slot para
        // que la secuencia de escrituras sea determinista (no depende del HashMap).
        let mut live: Vec<(u32, [f32; 4])> = self
            .slots
            .live()
            .map(|(key, slot, scale)| {
                let origin = key.origin();
                (slot, [origin[0], origin[1], origin[2], scale])
            })
            .collect();
        live.sort_unstable_by_key(|(slot, _)| *slot);
        for (slot, origin) in live {
            self.write(queue, slot, origin);
        }
    }
}

fn create_origin_buffer(device: &Device, cap: u32, usage: BufferUsages) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("section-origins"),
        size: ORIGIN_STRIDE * u64::from(cap),
        usage,
        mapped_at_creation: false,
    })
}

/// Crea el bind group del grupo 1 enlazando **el slot completo** (256 B).
///
/// El layout del grupo 1 lo fija el pipeline que lo va a usar: 16 B en la ruta legacy y
/// 160 B en la de luces (F7-P6). Un mismo `Origins` puede acabar compartiendo el layout de
/// la otra ruta —el agua de F9 reutiliza el layout del terreno—, así que enlazar solo el
/// struct del shader deja bind groups inválidos ("Binding size 16 ... less than minimum
/// 160"). Enlazar el stride entero es válido para cualquier mínimo que quepa en él y no
/// cuesta memoria ni copias: el shader sigue leyendo solo su struct.
fn create_origin_bind_group(
    device: &Device,
    layout: &BindGroupLayout,
    buffer: &Buffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("section-origins"),
        layout,
        entries: &[BindGroupEntry {
            binding: 0,
            resource: BindingResource::Buffer(BufferBinding {
                buffer,
                offset: 0,
                size: std::num::NonZeroU64::new(ORIGIN_STRIDE),
            }),
        }],
    })
}

#[cfg(test)]
mod tests;
