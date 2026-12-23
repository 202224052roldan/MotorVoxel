//! Instancias por malla. Paletas en almacenamiento o páginas uniformes de 16 KiB.
use std::sync::Arc;
use vx_render::{horizon::Depth, CharacterBatch, CharacterMesh, CharacterVertex};
use wgpu::{util::DeviceExt, *};

struct Page {
    buffer: Buffer,
    group: BindGroup,
    count: u32,
}
struct Batch {
    mesh: Arc<CharacterMesh>,
    vb: Buffer,
    ib: Buffer,
    pages: Vec<Page>,
}

pub(super) struct Characters {
    pipeline: RenderPipeline,
    layout: BindGroupLayout,
    storage: bool,
    batches: Vec<Option<Batch>>,
}

impl Characters {
    pub(super) fn new(
        device: &Device,
        format: TextureFormat,
        camera: &BindGroupLayout,
        depth: Depth,
        storage: bool,
    ) -> Self {
        let (binding, decl) = if storage {
            (
                BufferBindingType::Storage { read_only: true },
                "var<storage,read> bones:array<mat4x4<f32>>;",
            )
        } else {
            (
                BufferBindingType::Uniform,
                "var<uniform> bones:array<mat4x4<f32>,256>;",
            )
        };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("F12 paleta"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: binding,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("F12 segmentos"),
            source: ShaderSource::Wgsl(
                format!(
                    "@group(1) @binding(0) {decl}\n{}",
                    include_str!("characters.wgsl")
                )
                .into(),
            ),
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("F12"),
            bind_group_layouts: &[Some(camera), Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("F12"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: size_of::<CharacterVertex>() as u64,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &vertex_attr_array![0=>Sint16x4,1=>Unorm8x4,2=>Sint8x4],
                })],
            },
            primitive: PrimitiveState {
                cull_mode: Some(Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: crate::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(crate::horizon::compare(depth)),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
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
        println!(
            "[F12] paleta {} | almacenamiento/etapa {} | uniforme {} B",
            if storage { "SSBO" } else { "UBO" },
            device.limits().max_storage_buffers_per_shader_stage,
            device.limits().max_uniform_buffer_binding_size
        );
        Self {
            pipeline,
            layout,
            storage,
            batches: Vec::new(),
        }
    }

    pub(super) fn update(&mut self, device: &Device, queue: &Queue, src: &[CharacterBatch]) {
        self.update_scene(device, queue, src, &[]);
    }

    pub(super) fn update_scene(
        &mut self,
        device: &Device,
        queue: &Queue,
        src: &[CharacterBatch],
        machines: &[CharacterBatch],
    ) {
        self.batches
            .resize_with(src.len() + machines.len(), || None);
        for (slot, b) in self.batches.iter_mut().zip(src.iter().chain(machines)) {
            if let Some(batch) = slot.as_mut() {
                for p in &mut batch.pages {
                    p.count = 0;
                }
            }
            if b.matrices.is_empty()
                || b.mesh.indices.is_empty()
                || !(1..=256).contains(&b.bones)
                || !b.matrices.len().is_multiple_of(b.bones)
            {
                continue;
            }
            if slot
                .as_ref()
                .is_none_or(|batch| !Arc::ptr_eq(&batch.mesh, &b.mesh))
            {
                let mut vertices = b.mesh.vertices.clone();
                for v in &mut vertices {
                    v.normal[3] = (b.bones - 1) as i8;
                }
                let create = |usage, contents| {
                    device.create_buffer_init(&util::BufferInitDescriptor {
                        label: Some("F12 geometría"),
                        usage,
                        contents,
                    })
                };
                *slot = Some(Batch {
                    mesh: b.mesh.clone(),
                    vb: create(BufferUsages::VERTEX, bytemuck::cast_slice(&vertices)),
                    ib: create(BufferUsages::INDEX, bytemuck::cast_slice(&b.mesh.indices)),
                    pages: Vec::new(),
                });
            }
            let Some(batch) = slot.as_mut() else { continue };
            let capacity = if self.storage {
                (device.limits().max_storage_buffer_binding_size as usize / 64).min(65536)
            } else {
                256
            };
            let per_page = (capacity / b.bones) * b.bones;
            for (i, matrices) in b.matrices.chunks(per_page).enumerate() {
                let data = bytemuck::cast_slice(matrices);
                if batch
                    .pages
                    .get(i)
                    .is_none_or(|p| p.buffer.size() < data.len() as u64)
                {
                    let (usage, size) = if self.storage {
                        (
                            BufferUsages::STORAGE,
                            data.len().next_power_of_two().min(capacity * 64),
                        )
                    } else {
                        (BufferUsages::UNIFORM, 16384)
                    };
                    let buffer = device.create_buffer(&BufferDescriptor {
                        label: Some("F12 matrices"),
                        size: size as u64,
                        usage: usage | BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    let group = device.create_bind_group(&BindGroupDescriptor {
                        label: Some("F12"),
                        layout: &self.layout,
                        entries: &[BindGroupEntry {
                            binding: 0,
                            resource: buffer.as_entire_binding(),
                        }],
                    });
                    let page = Page {
                        buffer,
                        group,
                        count: 0,
                    };
                    if i == batch.pages.len() {
                        batch.pages.push(page);
                    } else {
                        batch.pages[i] = page;
                    }
                }
                let p = &mut batch.pages[i];
                queue.write_buffer(&p.buffer, 0, data);
                p.count = (matrices.len() / b.bones) as u32;
            }
        }
    }

    pub(super) fn draw(&self, pass: &mut RenderPass<'_>, camera: &BindGroup) -> (u32, u32) {
        let mut draws = 0;
        let mut tris = 0;
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, camera, &[]);
        for b in self.batches.iter().flatten() {
            let indices = b.mesh.indices.len() as u32;
            pass.set_vertex_buffer(0, b.vb.slice(..));
            pass.set_index_buffer(b.ib.slice(..), IndexFormat::Uint32);
            for p in b.pages.iter().filter(|p| p.count > 0) {
                pass.set_bind_group(1, &p.group, &[]);
                pass.draw_indexed(0..indices, 0, 0..p.count);
                draws += 1;
                tris += indices / 3 * p.count;
            }
        }
        (draws, tris)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{test_gpu as gpu, world_pipeline};
    use bytemuck::Zeroable;

    #[test]
    #[ignore = "requiere adaptador wgpu"]
    fn paletas_y_paginacion_gpu() {
        let (device, queue) = gpu::device();
        let camera = world_pipeline::camera_bind_group_layout(&device);
        let mesh = CharacterMesh {
            vertices: vec![CharacterVertex::zeroed(); 3],
            indices: vec![0, 1, 2],
        };
        let mut batch = CharacterBatch {
            mesh: mesh.into(),
            bones: 16,
            matrices: vec![[[0.; 4]; 4]; 100 * 16],
        };
        for storage in [true, false] {
            gpu::sin_errores_de_validacion(&device, || {
                let mut renderer = Characters::new(
                    &device,
                    gpu::TARGET_FORMAT,
                    &camera,
                    Depth::Standard,
                    storage,
                );
                renderer.update(&device, &queue, std::slice::from_ref(&batch));
                let pages = &renderer.batches[0].as_ref().unwrap().pages;
                assert_eq!(pages.len(), if storage { 1 } else { 7 });
                assert_eq!(pages.iter().map(|p| p.count).sum::<u32>(), 100);
                batch.matrices.truncate(16);
                renderer.update(&device, &queue, std::slice::from_ref(&batch));
                assert_eq!(
                    renderer.batches[0]
                        .as_ref()
                        .unwrap()
                        .pages
                        .iter()
                        .map(|p| p.count)
                        .sum::<u32>(),
                    1
                );
                batch.matrices.resize(1600, [[0.; 4]; 4]);
            });
        }
    }
}
