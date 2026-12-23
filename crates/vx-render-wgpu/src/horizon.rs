//! Un draw por snapshot. La subida por hojas conserva el frente hasta terminar el fondo.
//!
//! El material del terreno lejano (estratos, nieve y luz por píxel) vive en [`strata`]:
//! aquí solo se sube su tabla y el uniform de colores.

pub(crate) mod strata;

use std::time::Instant;

use vx_render::horizon::{Depth, Stats, Vertex};
use vx_render::RenderError;
use wgpu::util::DeviceExt;
use wgpu::*;

use crate::{GpuSection, TerrainSections, DEPTH_FORMAT};

const TILE_LIMIT: u32 = 640;
const COVER_SIZE: u32 = 128;
const COVER_BYTES: u64 = (COVER_SIZE * COVER_SIZE * 8) as u64;
const ORIGIN_BYTES: u64 = TILE_LIMIT as u64 * 16;
const MIN_SECTION_Y: i32 = -8;
const MAX_SECTION_Y: i32 = 24;

pub(crate) fn compare(depth: Depth) -> CompareFunction {
    match depth {
        Depth::Standard => CompareFunction::Less,
        Depth::Reverse => CompareFunction::Greater,
    }
}

pub(crate) fn depth_for(backend: Backend) -> Depth {
    // wgpu GLES convierte [0,1] a [-1,1] en el shader y no expone glClipControl.
    // DEPTH_CLIP_CONTROL en wgpu significa depth clamp, no el rango de clip.
    if backend == Backend::Gl {
        Depth::Standard
    } else {
        Depth::Reverse
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Palette {
    colors: [[f32; 4]; 21],
    coverage: [i32; 4],
    /// Color lineal de cada material de estrato (índice = textura de estratos).
    materials: [[f32; 4]; strata::MAX_MATERIALS],
    /// Color lineal de la nieve.
    snow: [f32; 4],
    /// x = suelo de la tabla, y/z = ventana de cota de nieve, w = fuerza de los estratos.
    strata: [f32; 4],
}

impl Palette {
    fn new(far: &strata::GpuStrata) -> Self {
        let srgb = [
            [116, 150, 73],
            [78, 125, 57],
            [89, 121, 82],
            [146, 151, 113],
            [170, 173, 179],
            [198, 168, 94],
            [159, 100, 67],
            [155, 147, 67],
            [65, 118, 58],
            [92, 114, 68],
            [191, 173, 113],
            [70, 104, 101],
            [145, 137, 110],
            [95, 94, 118],
            [159, 140, 104],
            [154, 116, 78],
            [132, 130, 121],
            [141, 135, 109],
            [99, 132, 76],
            [116, 130, 88],
            [52, 104, 146],
        ];
        Self {
            colors: srgb.map(|[r, g, b]| {
                let linear = |channel: u8| ((f32::from(channel) / 255.0 + 0.055) / 1.055).powf(2.4);
                [linear(r), linear(g), linear(b), 1.0]
            }),
            coverage: [0; 4],
            materials: far.materials,
            snow: far.snow,
            strata: [far.floor, far.snow_start, far.snow_end, far.strength],
        }
    }
}

const _: () = assert!(size_of::<Palette>() <= 1024);
// La paleta de materiales del WGSL y la de Rust son la misma tabla: si cambia una, hay
// que cambiar la otra (`materials` en horizon.wgsl).
const _: () = assert!(strata::MAX_MATERIALS == 8);

pub(crate) struct Coverage {
    origin: [i32; 2],
    masks: Vec<u64>,
}

impl Coverage {
    pub(crate) fn new() -> Self {
        Self {
            origin: [0; 2],
            masks: vec![0; (COVER_SIZE * COVER_SIZE) as usize],
        }
    }

    pub(crate) fn reset(&mut self, center: [i32; 2]) {
        self.origin = center.map(|c| c - COVER_SIZE as i32 / 2);
        self.masks.fill(0);
    }

    /// Marca exactamente la unión de [y_lo, y_hi] residentes en unidades de 32 bloques.
    /// Los 33 niveles de los mundos verticales caben en dos canales de 32 bits.
    pub(crate) fn include(&mut self, base: [i32; 3], scale: i32) {
        let lo = base[1].max(MIN_SECTION_Y);
        let hi = (base[1] + scale - 1).min(MAX_SECTION_Y);
        if lo > hi {
            return;
        }
        let bits = ((1u64 << (hi - lo + 1)) - 1) << (lo - MIN_SECTION_Y);
        let x = (base[0] - self.origin[0]).clamp(0, COVER_SIZE as i32);
        let z = (base[2] - self.origin[1]).clamp(0, COVER_SIZE as i32);
        let end_x = (base[0] + scale - self.origin[0]).clamp(0, COVER_SIZE as i32);
        let end_z = (base[2] + scale - self.origin[1]).clamp(0, COVER_SIZE as i32);
        for row in z..end_z {
            for col in x..end_x {
                self.masks[(row * COVER_SIZE as i32 + col) as usize] |= bits;
            }
        }
    }
}

struct MeshBuffers {
    vertices: Buffer,
    origins: Buffer,
    bindings: BindGroup,
}

#[derive(Clone, Copy)]
struct Snapshot {
    bank: usize,
    leaves: u32,
    uploaded: u32,
}

pub(crate) struct Horizon {
    pipeline: RenderPipeline,
    mesh: [MeshBuffers; 2],
    indices: Buffer,
    cells: u32,
    palette: Palette,
    palette_buffer: Buffer,
    cover: Texture,
    coverage: Coverage,
    pub(crate) dirty: bool,
    center: Option<[i32; 2]>,
    active: Option<Snapshot>,
    pending: Option<Snapshot>,
    stats: Stats,
    upload_ms: f32,
    upload_peak_ms: f32,
    upload_frame_ms: f32,
}

const ATTRIBUTES: [VertexAttribute; 2] = vertex_attr_array![0 => Uint16x2, 1 => Uint32x2];

impl Horizon {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        device: &Device,
        queue: &Queue,
        format: TextureFormat,
        camera_layout: &BindGroupLayout,
        depth: Depth,
        quality: bool,
        cells: u32,
        far: &strata::GpuStrata,
    ) -> Result<Self, RenderError> {
        let (extra, fog, color, post) = if quality {
            (include_str!("quality.wgsl"), "fog_factor_quality_with_vertical(world, false)", "fog_color_quality(pixel)",
             "if quality_on(QUALITY_TONEMAP) { color = tonemap_shoulder(color); }\nif quality_on(QUALITY_DITHER) { color = apply_dither_fast(color, pixel.xy); }")
        } else {
            (
                "",
                "fog_factor_with_vertical(world, false)",
                "fog_color(pixel)",
                "",
            )
        };
        let source = format!(
            "{}\n{extra}\n{}\nfn finish(rgb: vec3<f32>, world: vec3<f32>, pixel: vec4<f32>) -> vec3<f32> {{
                let aerial = aerial_perspective(rgb, world, 1.0);
                var color = mix(aerial, {color}, {fog});
                {post}
                return color;
            }}",
            include_str!("atmosphere_common.wgsl"), include_str!("horizon.wgsl")
        );
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("horizon.wgsl"),
            source: ShaderSource::Wgsl(source.into()),
        });
        let uniform = |binding, visibility| BindGroupLayoutEntry {
            binding,
            visibility,
            count: None,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
        };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("horizon"),
            entries: &[
                uniform(0, ShaderStages::VERTEX),
                uniform(1, ShaderStages::VERTEX_FRAGMENT),
                uint_texture(2),
                uint_texture(3),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("horizon"),
            bind_group_layouts: &[Some(camera_layout), Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("horizon"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: size_of::<Vertex>() as u64,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &ATTRIBUTES,
                })],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(compare(depth)),
                stencil: StencilState::default(),
                bias: DepthBiasState {
                    constant: if depth == Depth::Reverse { -2 } else { 2 },
                    ..Default::default()
                },
            }),
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let cover = device.create_texture(&TextureDescriptor {
            label: Some("horizon coverage"),
            size: cover_extent(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rg32Uint,
            usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let strata = device.create_texture(&TextureDescriptor {
            label: Some("horizon strata"),
            size: strata_extent(far),
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Uint,
            usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        queue.write_texture(
            strata.as_image_copy(),
            &far.indices,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(far.width),
                rows_per_image: Some(far.height),
            },
            strata_extent(far),
        );
        let palette = Palette::new(far);
        let palette_buffer = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("horizon palette"),
            contents: bytemuck::bytes_of(&palette),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let vertex_bytes = u64::from(TILE_LIMIT * (cells + 1).pow(2)) * size_of::<Vertex>() as u64;
        let cover_view = cover.create_view(&TextureViewDescriptor::default());
        let strata_view = strata.create_view(&TextureViewDescriptor::default());
        let mesh = std::array::from_fn(|_| {
            let vertices = buffer(
                device,
                "horizon vertices",
                vertex_bytes,
                BufferUsages::VERTEX,
            );
            let origins = buffer(
                device,
                "horizon origins",
                ORIGIN_BYTES,
                BufferUsages::UNIFORM,
            );
            let bindings = device.create_bind_group(&BindGroupDescriptor {
                label: Some("horizon snapshot"),
                layout: &layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: origins.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: palette_buffer.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::TextureView(&cover_view),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::TextureView(&strata_view),
                    },
                ],
            });
            MeshBuffers {
                vertices,
                origins,
                bindings,
            }
        });
        let indices = fill_indices(device, queue, cells)?;
        let bytes = COVER_BYTES
            + size_of::<Palette>() as u64
            + u64::from(far.width * far.height)
            + indices.size()
            + 2 * (vertex_bytes + ORIGIN_BYTES);
        Ok(Self {
            pipeline,
            mesh,
            indices,
            cells,
            palette,
            palette_buffer,
            cover,
            coverage: Coverage::new(),
            dirty: true,
            center: None,
            active: None,
            pending: None,
            stats: Stats {
                bytes,
                depth,
                ..Stats::default()
            },
            upload_ms: 0.0,
            upload_peak_ms: 0.0,
            upload_frame_ms: 0.0,
        })
    }

    pub(crate) fn begin(&mut self, leaves: u32, cells: u32) -> Result<(), RenderError> {
        if !(1..=TILE_LIMIT).contains(&leaves) || cells != self.cells {
            return Err(RenderError::Other(format!(
                "snapshot de horizonte inválido: {leaves} hojas de {cells} celdas"
            )));
        }
        let start = Instant::now();
        let bank = self.active.map_or(0, |active| 1 - active.bank);
        self.pending = Some(Snapshot {
            bank,
            leaves,
            uploaded: 0,
        });
        self.upload_ms = 0.0;
        self.upload_peak_ms = 0.0;
        self.upload_frame_ms = 0.0;
        self.record_upload(start);
        Ok(())
    }

    pub(crate) fn upload(
        &mut self,
        queue: &Queue,
        origin: [i32; 2],
        vertices: &mut [Vertex],
    ) -> Result<(), RenderError> {
        let start = Instant::now();
        let pending = self
            .pending
            .as_mut()
            .ok_or_else(|| RenderError::Other("horizonte sin subida activa".into()))?;
        let tile = pending.uploaded;
        let per_tile = (self.cells + 1).pow(2);
        if tile >= pending.leaves || vertices.len() != per_tile as usize {
            return Err(RenderError::Other(
                "hoja fuera del snapshot preparado".into(),
            ));
        }
        let base = tile * per_tile;
        let bank = &self.mesh[pending.bank];
        for vertex in &mut *vertices {
            vertex.tile = tile as u16;
        }
        queue.write_buffer(
            &bank.vertices,
            u64::from(base) * size_of::<Vertex>() as u64,
            bytemuck::cast_slice(vertices),
        );
        queue.write_buffer(
            &bank.origins,
            u64::from(tile) * 16,
            bytemuck::cast_slice(&[origin[0], origin[1], 0, 0]),
        );
        pending.uploaded += 1;
        self.record_upload(start);
        Ok(())
    }

    pub(crate) fn finish(&mut self) -> Result<(), RenderError> {
        let start = Instant::now();
        if !self
            .pending
            .as_ref()
            .is_some_and(|s| s.leaves == s.uploaded)
        {
            return Err(RenderError::Other(
                "snapshot de horizonte incompleto".into(),
            ));
        }
        self.active = self.pending.take();
        self.record_upload(start);
        if let Some(active) = self.active.as_ref() {
            self.stats.leaves = active.leaves;
            self.stats.triangles = active.leaves * 2 * self.cells * self.cells;
            self.stats.upload_ms = self.upload_ms;
            self.stats.upload_peak_ms = self.upload_peak_ms;
            self.stats.draws = 1;
        }
        Ok(())
    }

    /// Descarta la malla del horizonte visible y en curso cuando se apaga en caliente.
    pub(crate) fn clear(&mut self) {
        self.active = None;
        self.pending = None;
        self.stats.leaves = 0;
        self.stats.triangles = 0;
        self.stats.draws = 0;
        self.dirty = true;
    }

    fn record_upload(&mut self, start: Instant) {
        let ms = start.elapsed().as_secs_f32() * 1000.0;
        self.upload_ms += ms;
        self.upload_frame_ms += ms;
        self.upload_peak_ms = self.upload_peak_ms.max(self.upload_frame_ms);
    }

    pub(crate) fn stats(&self) -> Stats {
        self.stats
    }

    pub(crate) fn update_coverage(
        &mut self,
        queue: &Queue,
        center: [i32; 2],
        sections: &TerrainSections<GpuSection>,
    ) {
        self.upload_frame_ms = 0.0;
        if self.active.is_none() || (!self.dirty && self.center == Some(center)) {
            return;
        }
        self.coverage.reset(center);
        for (key, tag, _) in sections.iter_lod() {
            // La unión de intervalos es conmutativa, incluso cuando coexisten escalas.
            let scale = if tag == 0 {
                1
            } else {
                f32::from_bits(tag) as i32
            };
            self.coverage.include(key.0, scale);
        }
        self.write_coverage(queue);
        self.center = Some(center);
        self.dirty = false;
    }

    fn write_coverage(&mut self, queue: &Queue) {
        self.palette.coverage = [
            self.coverage.origin[0],
            self.coverage.origin[1],
            MIN_SECTION_Y,
            MAX_SECTION_Y,
        ];
        queue.write_buffer(&self.palette_buffer, 0, bytemuck::bytes_of(&self.palette));
        queue.write_texture(
            self.cover.as_image_copy(),
            bytemuck::cast_slice(&self.coverage.masks),
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(COVER_SIZE * 8),
                rows_per_image: None,
            },
            cover_extent(),
        );
    }

    pub(crate) fn draw(&self, pass: &mut RenderPass<'_>, camera: &BindGroup) {
        let Some(active) = &self.active else { return };
        let bank = &self.mesh[active.bank];
        let vertex_bytes =
            u64::from(active.leaves * (self.cells + 1).pow(2)) * size_of::<Vertex>() as u64;
        let count = active.leaves * 6 * self.cells * self.cells;
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, camera, &[]);
        pass.set_bind_group(1, &bank.bindings, &[]);
        pass.set_vertex_buffer(0, bank.vertices.slice(..vertex_bytes));
        pass.set_index_buffer(
            self.indices.slice(..u64::from(count) * 4),
            IndexFormat::Uint32,
        );
        pass.draw_indexed(0..count, 0, 0..1);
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

fn fill_indices(device: &Device, queue: &Queue, cells: u32) -> Result<Buffer, RenderError> {
    const BATCH: u32 = 64;
    let stride = cells + 1;
    let per_tile = cells * cells * 6;
    let indices = buffer(
        device,
        "horizon indices",
        u64::from(TILE_LIMIT * per_tile * 4),
        BufferUsages::INDEX,
    );
    let local: Vec<u32> = (0..cells)
        .flat_map(|z| {
            (0..cells).flat_map(move |x| {
                let a = z * stride + x;
                [a, a + stride, a + 1, a + 1, a + stride, a + stride + 1]
            })
        })
        .collect();
    let mut batch = Vec::with_capacity((BATCH * per_tile) as usize);
    // Solo al arrancar y en tandas, para limitar la memoria temporal de la topología.
    for first in (0..TILE_LIMIT).step_by(BATCH as usize) {
        batch.clear();
        for i in first..(first + BATCH).min(TILE_LIMIT) {
            batch.extend(local.iter().map(|index| i * stride * stride + index));
        }
        queue.write_buffer(
            &indices,
            u64::from(first * per_tile * 4),
            bytemuck::cast_slice(&batch),
        );
        queue.submit([]);
        device
            .poll(PollType::wait_indefinitely())
            .map_err(|error| {
                RenderError::Other(format!("al inicializar índices del horizonte: {error}"))
            })?;
    }
    Ok(indices)
}

/// Entrada de una textura entera (sin sampler) visible en el fragment.
fn uint_texture(binding: u32) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::FRAGMENT,
        count: None,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Uint,
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
    }
}

/// Extensión de la textura de estratos (256 texeles por fila).
fn strata_extent(far: &strata::GpuStrata) -> Extent3d {
    Extent3d {
        width: far.width,
        height: far.height,
        depth_or_array_layers: 1,
    }
}

fn cover_extent() -> Extent3d {
    Extent3d {
        width: COVER_SIZE,
        height: COVER_SIZE,
        depth_or_array_layers: 1,
    }
}

#[cfg(test)]
mod tests;
