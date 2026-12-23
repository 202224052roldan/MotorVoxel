//! Arena paginada del terreno ×1. Cada malla posee el rango que usa, también mientras
//! espera publicación en un relevo. La salida del rango no depende de la visibilidad.
//!
//! El shader de los lotes no evalúa luces dinámicas. Las secciones que reciben alguna en el
//! frame se apartan y se dibujan una a una con el pipeline de luces, en su mismo orden.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use vx_render::lit_vertex::LitVertex;
use vx_render::Plane;
use wgpu::{Buffer, BufferDescriptor, BufferUsages, Device, Queue, RenderPass};

use crate::frustum::VisibleSection;
use crate::{draw_terrain_section, DrawCounts, DrawScene, GpuSection, ORIGIN_STRIDE};

const VERTEX_STRIDE: u64 = size_of::<LitVertex>() as u64;
const INDEX_STRIDE: u64 = size_of::<u32>() as u64;
const PAGE_VERTICES: u64 = (64 * 1024 * 1024 / VERTEX_STRIDE) * VERTEX_STRIDE;
const PAGE_INDICES: u64 = 32 * 1024 * 1024;
const MAX_PAGES: usize = 8;
pub(crate) const MIN_BUFFER_SIZE: u64 = PAGE_VERTICES;

#[derive(Debug)]
struct FreeRanges(Vec<Range<u64>>);

impl FreeRanges {
    fn new(capacity: u64) -> Self {
        Self(Vec::from_iter(std::iter::once(0..capacity)))
    }

    fn find(&self, size: u64) -> Option<usize> {
        self.0
            .iter()
            .position(|range| range.end - range.start >= size)
    }

    fn take(&mut self, index: usize, size: u64) -> Range<u64> {
        let hole = &mut self.0[index];
        let range = hole.start..hole.start + size;
        hole.start = range.end;
        if hole.is_empty() {
            self.0.remove(index);
        }
        range
    }

    fn release(&mut self, mut range: Range<u64>) {
        let mut i = self.0.partition_point(|hole| hole.start < range.start);
        if i > 0 && self.0[i - 1].end == range.start {
            i -= 1;
            range.start = self.0.remove(i).start;
        }
        if self.0.get(i).is_some_and(|hole| hole.start == range.end) {
            range.end = self.0.remove(i).end;
        }
        self.0.insert(i, range);
    }
}

struct PageSpace {
    vertices: FreeRanges,
    indices: FreeRanges,
    used: u64,
}

struct Page {
    vertices: Buffer,
    indices: Buffer,
    free: RefCell<PageSpace>,
}

impl Page {
    fn new(device: &Device) -> Self {
        Self {
            vertices: buffer(device, "rn5-vertices", PAGE_VERTICES, BufferUsages::VERTEX),
            indices: buffer(device, "rn5-indices", PAGE_INDICES, BufferUsages::INDEX),
            free: RefCell::new(PageSpace {
                vertices: FreeRanges::new(PAGE_VERTICES),
                indices: FreeRanges::new(PAGE_INDICES),
                used: 0,
            }),
        }
    }

    fn allocate(self: &Rc<Self>, vb: u64, ib: u64) -> Option<Allocation> {
        let mut free = self.free.borrow_mut();
        // Busca ambos huecos antes de descontar cualquiera de los dos.
        let v = free.vertices.find(vb)?;
        let i = free.indices.find(ib)?;
        free.used += vb + ib;
        Some(Allocation {
            page: Rc::clone(self),
            vertices: free.vertices.take(v, vb),
            indices: free.indices.take(i, ib),
        })
    }
}

pub(crate) struct Allocation {
    page: Rc<Page>,
    vertices: Range<u64>,
    indices: Range<u64>,
}

impl Allocation {
    pub(crate) fn vertex_slice(&self) -> wgpu::BufferSlice<'_> {
        self.page.vertices.slice(self.vertices.clone())
    }

    pub(crate) fn index_slice(&self) -> wgpu::BufferSlice<'_> {
        self.page.indices.slice(self.indices.clone())
    }

    pub(crate) fn sizes(&self) -> (u64, u64) {
        (
            self.vertices.end - self.vertices.start,
            self.indices.end - self.indices.start,
        )
    }

    fn arguments(&self, section: &GpuSection) -> Indirect {
        Indirect {
            index_count: section.index_count,
            instance_count: 1,
            first_index: (self.indices.start / INDEX_STRIDE) as u32,
            base_vertex: (self.vertices.start / VERTEX_STRIDE) as i32,
            first_instance: section.slot,
        }
    }
}

impl Drop for Allocation {
    fn drop(&mut self) {
        // Las escrituras de queue se ejecutan después del último frame que pudo usar
        // estos rangos. La arena y el encoder se operan en el mismo hilo.
        let mut free = self.page.free.borrow_mut();
        let (vb, ib) = self.sizes();
        free.used -= vb + ib;
        free.vertices.release(self.vertices.clone());
        free.indices.release(self.indices.clone());
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Indirect {
    index_count: u32,
    instance_count: u32,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
}

/// Lo que necesita el pase de mundo para dibujar por lotes en un frame.
pub(crate) struct BatchPass<'a> {
    pub(crate) runtime: &'a mut TerrainBatch,
    pub(crate) device: &'a Device,
    pub(crate) queue: &'a Queue,
    pub(crate) origins: &'a Buffer,
    /// Slots con luces dinámicas, en orden ascendente. Vacío sin luces.
    pub(crate) lit_slots: &'a [u32],
}

pub(crate) struct TerrainBatch {
    pipeline: wgpu::RenderPipeline,
    pages: Vec<Rc<Page>>,
    indirect: Option<Buffer>,
    args: Vec<Indirect>,
    uploads: u64,
    last_report: Instant,
}

impl TerrainBatch {
    pub(crate) fn new(pipeline: wgpu::RenderPipeline) -> Self {
        Self {
            pipeline,
            pages: Vec::new(),
            indirect: None,
            args: Vec::new(),
            uploads: 0,
            last_report: Instant::now(),
        }
    }

    pub(crate) fn upload(
        &mut self,
        device: &Device,
        queue: &Queue,
        vertices: &[u8],
        indices: &[u32],
    ) -> Option<Allocation> {
        let index_bytes = bytemuck::cast_slice(indices);
        let (vb, ib) = (vertices.len() as u64, index_bytes.len() as u64);
        if vb > PAGE_VERTICES || ib > PAGE_INDICES {
            return None;
        }
        let allocation = self
            .pages
            .iter()
            .find_map(|page| page.allocate(vb, ib))
            .or_else(|| {
                if self.pages.len() == MAX_PAGES {
                    return None;
                }
                let page = Rc::new(Page::new(device));
                let allocation = page.allocate(vb, ib);
                self.pages.push(page);
                allocation
            })?;
        queue.write_buffer(
            &allocation.page.vertices,
            allocation.vertices.start,
            vertices,
        );
        queue.write_buffer(
            &allocation.page.indices,
            allocation.indices.start,
            index_bytes,
        );
        self.uploads += 1;
        Some(allocation)
    }

    /// Emite secuencias contiguas de una página en el orden original de terreno.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw(
        &mut self,
        device: &Device,
        queue: &Queue,
        origins: &Buffer,
        lit_slots: &[u32],
        pass: &mut RenderPass<'_>,
        scene: &DrawScene<'_>,
        mut visible: &[VisibleSection<'_, GpuSection>],
        planes: &[Plane; 6],
        eye: [f32; 3],
        counts: &mut DrawCounts,
    ) -> bool {
        // Una sección iluminada conserva su rango de la arena, pero no entra en el lote.
        let batchable = |section: &GpuSection| lit_slots.binary_search(&section.slot).is_err();
        self.pages.retain(|page| Rc::strong_count(page) > 1);
        self.args.clear();
        self.args.extend(
            visible
                .iter()
                .filter(|(_, _, section)| batchable(section))
                .filter_map(|(_, _, section)| {
                    Some(section.geometry.allocation()?.arguments(section))
                }),
        );
        if self.args.is_empty() {
            return false;
        }

        let args = bytemuck::cast_slice(&self.args);
        let bytes = args.len() as u64;
        if self.indirect.as_ref().is_none_or(|buf| buf.size() < bytes) {
            self.indirect = Some(buffer(
                device,
                "rn5-indirect",
                bytes.next_power_of_two(),
                BufferUsages::INDIRECT,
            ));
        }
        let Some(indirect) = &self.indirect else {
            return false;
        };
        queue.write_buffer(indirect, 0, args);
        pass.set_vertex_buffer(1, origins.slice(..));

        let mut offset = 0;
        let mut batches = 0;
        let mut using_batch = false;
        while let Some((_, _, section)) = visible.first() {
            let allocation = section.geometry.allocation();
            let Some(allocation) = allocation.filter(|_| batchable(section)) else {
                if using_batch {
                    pass.set_pipeline(scene.pipeline);
                    using_batch = false;
                }
                draw_terrain_section(pass, scene, section, planes, eye, counts);
                visible = &visible[1..];
                continue;
            };
            let count = visible
                .iter()
                .take_while(|(_, _, mesh)| {
                    batchable(mesh)
                        && mesh
                            .geometry
                            .allocation()
                            .is_some_and(|next| Rc::ptr_eq(&allocation.page, &next.page))
                })
                .count();
            if !using_batch {
                pass.set_pipeline(&self.pipeline);
                let origin_offset = (u64::from(section.slot) * ORIGIN_STRIDE) as u32;
                pass.set_bind_group(1, scene.origins_bg, &[origin_offset]);
                using_batch = true;
            }
            let page = &allocation.page;
            pass.set_vertex_buffer(0, page.vertices.slice(..));
            pass.set_index_buffer(page.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.multi_draw_indexed_indirect(indirect, offset, count as u32);
            for (_, _, section) in &visible[..count] {
                counts.record_terrain(section, section.index_count, 1);
            }
            offset += (count * size_of::<Indirect>()) as u64;
            visible = &visible[count..];
            batches += 1;
        }
        if using_batch {
            pass.set_pipeline(scene.pipeline);
        }
        if self.last_report.elapsed() >= Duration::from_secs(1) {
            self.last_report = Instant::now();
            let reserved = self.pages.len() as u64 * (PAGE_VERTICES + PAGE_INDICES);
            let used: u64 = self.pages.iter().map(|page| page.free.borrow().used).sum();
            println!(
                "[rn5] ×1 {} secciones | {batches} lotes indirectos | con luces {} | arena {used}/{reserved} B | altas acumuladas {} | argumentos {} B",
                self.args.len(),
                lit_slots.len(),
                self.uploads,
                indirect.size()
            );
        }
        true
    }

    /// Secciones que entraron en lotes en el último [`Self::draw`].
    #[cfg(test)]
    pub(crate) fn batched_sections(&self) -> usize {
        self.args.len()
    }
}

fn buffer(device: &Device, label: &str, size: u64, usage: BufferUsages) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some(label),
        size,
        usage: usage | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devuelve_y_reutiliza_huecos_en_cualquier_orden() {
        let mut free = FreeRanges::new(96);
        let a = free.take(free.find(24).unwrap(), 24);
        let b = free.take(free.find(36).unwrap(), 36);
        let c = free.take(free.find(36).unwrap(), 36);
        assert!(free.find(12).is_none());
        free.release(c);
        free.release(a);
        assert!(free.find(48).is_none());
        free.release(b);
        assert_eq!(free.take(free.find(96).unwrap(), 96), 0..96);
    }
}
