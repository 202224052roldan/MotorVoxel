//! Pase de la interfaz superpuesta (z_JUEGO, jugador 3/4): un draw de triángulos en píxeles
//! sobre la imagen final, con mezcla alfa y sin profundidad.
//!
//! El atlas de la fuente (`vx_render::overlay::font_atlas`, R8 de 128×104) se sube una vez.
//! El búfer de vértices crece a potencias de dos y se reutiliza; sin vértices no se abre el
//! pase, así que sin interfaz el frame es el de siempre.

use vx_render::overlay::{font_atlas, OverlayVertex, ATLAS_HEIGHT, ATLAS_WIDTH};
use wgpu::util::DeviceExt;
use wgpu::*;

/// Uniform: tamaño del viewport y si la superficie es sRGB.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct OverlayParams {
    params: [f32; 4],
}

pub(crate) struct OverlayPass {
    pipeline: RenderPipeline,
    uniform: Buffer,
    bindings: BindGroup,
    vertices: Option<Buffer>,
    count: u32,
    srgb: bool,
}

impl OverlayPass {
    pub(crate) fn new(
        device: &Device,
        queue: &Queue,
        format: TextureFormat,
        blocks: &BindGroupLayout,
    ) -> Self {
        let atlas = device.create_texture(&TextureDescriptor {
            label: Some("overlay font atlas"),
            size: Extent3d {
                width: ATLAS_WIDTH,
                height: ATLAS_HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: &atlas,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            &font_atlas(),
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(ATLAS_WIDTH),
                rows_per_image: None,
            },
            Extent3d {
                width: ATLAS_WIDTH,
                height: ATLAS_HEIGHT,
                depth_or_array_layers: 1,
            },
        );
        let atlas_view = atlas.create_view(&TextureViewDescriptor::default());
        let srgb = format.is_srgb();
        let uniform = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("overlay params"),
            contents: bytemuck::bytes_of(&OverlayParams {
                params: [1.0, 1.0, f32::from(u8::from(srgb)), 0.0],
            }),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("overlay"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let bindings = device.create_bind_group(&BindGroupDescriptor {
            label: Some("overlay"),
            layout: &layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&atlas_view),
                },
            ],
        });
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("overlay.wgsl"),
            source: ShaderSource::Wgsl(include_str!("overlay.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("overlay"),
            bind_group_layouts: &[Some(&layout), Some(blocks)],
            immediate_size: 0,
        });
        let attributes = vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Unorm8x4];
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("overlay"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_overlay"),
                compilation_options: Default::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: size_of::<OverlayVertex>() as u64,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
            },
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_overlay"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            uniform,
            bindings,
            vertices: None,
            count: 0,
            srgb,
        }
    }

    /// Sube los vértices del próximo frame. Una lista vacía apaga el pase.
    pub(crate) fn upload(&mut self, device: &Device, queue: &Queue, vertices: &[OverlayVertex]) {
        self.count = u32::try_from(vertices.len()).unwrap_or(0);
        if self.count == 0 {
            return;
        }
        let bytes: &[u8] = bytemuck::cast_slice(vertices);
        let needed = bytes.len() as u64;
        if self.vertices.as_ref().is_none_or(|b| b.size() < needed) {
            self.vertices = Some(device.create_buffer(&BufferDescriptor {
                label: Some("overlay vertices"),
                size: needed.next_power_of_two().max(4096),
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(buffer) = &self.vertices {
            queue.write_buffer(buffer, 0, bytes);
        }
    }

    /// Dibuja la interfaz encima de `view` (conserva lo que ya hay).
    pub(crate) fn draw(
        &self,
        encoder: &mut CommandEncoder,
        queue: &Queue,
        view: &TextureView,
        blocks: &BindGroup,
        size: (u32, u32),
    ) {
        let Some(buffer) = self.vertices.as_ref().filter(|_| self.count > 0) else {
            return;
        };
        let params = OverlayParams {
            params: [
                size.0 as f32,
                size.1 as f32,
                f32::from(u8::from(self.srgb)),
                0.0,
            ],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&params));
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("overlay"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bindings, &[]);
        pass.set_bind_group(1, blocks, &[]);
        pass.set_vertex_buffer(0, buffer.slice(..));
        pass.draw(0..self.count, 0..1);
    }
}
