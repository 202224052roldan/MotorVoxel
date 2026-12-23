//! F10.2. Recursos de una especie, compartidos por todas las poses y pelajes.
mod lynx;
mod mesh;
mod wolf;
use vx_render::AnimalModel;
mod skin;
#[cfg(test)]
mod tests;

use vx_core::tex::{MIPS, TILE};
use vx_render::{horizon::Depth, RabbitInstance};
use wgpu::{util::DeviceExt, *};

pub(super) struct Rabbits {
    pipeline: RenderPipeline,
    coats: BindGroup,
    vertices: Buffer,
    indices: Buffer,
    index_count: u32,
    instances: Buffer,
    pub count: u32,
}

fn instance_buffer(device: &Device, capacity: usize) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("instancias de conejo"),
        size: (capacity * size_of::<RabbitInstance>()) as u64,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl Rabbits {
    /// Presentación del atlas en sus coordenadas originales de 32 unidades.
    #[cfg(test)]
    pub fn new(
        device: &Device,
        queue: &Queue,
        format: TextureFormat,
        camera: &BindGroupLayout,
        atmosphere: bool,
        depth: Depth,
    ) -> Self {
        Self::build(device, queue, format, camera, atmosphere, depth, None)
    }

    pub fn for_model(
        device: &Device,
        queue: &Queue,
        format: TextureFormat,
        camera: &BindGroupLayout,
        atmosphere: bool,
        depth: Depth,
        model: AnimalModel,
    ) -> Self {
        Self::build(
            device,
            queue,
            format,
            camera,
            atmosphere,
            depth,
            Some(model),
        )
    }

    fn build(
        device: &Device,
        queue: &Queue,
        format: TextureFormat,
        camera: &BindGroupLayout,
        atmosphere: bool,
        depth: Depth,
        model: Option<AnimalModel>,
    ) -> Self {
        let (mesh, pixels, layers) = match model.unwrap_or_default() {
            AnimalModel::Rabbit => (mesh::Mesh::new(), skin::atlas(), skin::LAYERS),
            AnimalModel::Wolf => (wolf::mesh(), wolf::atlas(), 4),
            AnimalModel::Lynx => (lynx::mesh(), lynx::atlas(), 4),
        };
        let vertices = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("conejo"),
            contents: bytemuck::cast_slice(&mesh.vertices),
            usage: BufferUsages::VERTEX,
        });
        let indices = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("índices de conejo"),
            contents: bytemuck::cast_slice(&mesh.indices),
            usage: BufferUsages::INDEX,
        });
        let atlas = device.create_texture_with_data(
            queue,
            &TextureDescriptor {
                label: Some("pelajes"),
                size: Extent3d {
                    width: TILE,
                    height: TILE,
                    depth_or_array_layers: layers,
                },
                mip_level_count: MIPS,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8UnormSrgb,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            util::TextureDataOrder::LayerMajor,
            &pixels,
        );
        let coat_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("pelajes"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let coats = device.create_bind_group(&BindGroupDescriptor {
            label: Some("pelajes"),
            layout: &coat_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&atlas.create_view(&Default::default())),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&device.create_sampler(
                        &SamplerDescriptor {
                            mipmap_filter: MipmapFilterMode::Linear,
                            ..Default::default()
                        },
                    )),
                },
            ],
        });
        let pipeline = pipeline(
            device,
            format,
            camera,
            &coat_layout,
            atmosphere,
            depth,
            model,
        );
        println!("[modelo {:?}] {} capas × {MIPS} niveles · {} B de textura · {} B de malla · {} B por instancia",
            model.unwrap_or_default(),layers,pixels.len(),vertices.size()+indices.size(),size_of::<RabbitInstance>());
        Self {
            pipeline,
            coats,
            vertices,
            indices,
            index_count: mesh.indices.len() as u32,
            instances: instance_buffer(device, 16),
            count: 0,
        }
    }

    pub fn update(&mut self, device: &Device, queue: &Queue, visible: &[RabbitInstance]) {
        self.count = visible.len() as u32;
        if visible.is_empty() {
            return;
        }
        let data = bytemuck::cast_slice(visible);
        if data.len() as u64 > self.instances.size() {
            self.instances = instance_buffer(device, visible.len().next_power_of_two());
        }
        queue.write_buffer(&self.instances, 0, data);
    }

    pub fn draw(&self, pass: &mut RenderPass<'_>, camera: &BindGroup) -> u32 {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, camera, &[]);
        pass.set_bind_group(1, &self.coats, &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_vertex_buffer(1, self.instances.slice(..));
        pass.set_index_buffer(self.indices.slice(..), IndexFormat::Uint16);
        pass.draw_indexed(0..self.index_count, 0, 0..self.count);
        self.count * (self.index_count / 3)
    }
}

fn pipeline(
    device: &Device,
    format: TextureFormat,
    camera: &BindGroupLayout,
    coats: &BindGroupLayout,
    atmosphere: bool,
    depth: Depth,
    model: Option<AnimalModel>,
) -> RenderPipeline {
    let pose = match model.unwrap_or_default() {
        AnimalModel::Rabbit => include_str!("rabbits/rabbit.wgsl"),
        AnimalModel::Wolf => include_str!("rabbits/wolf.wgsl"),
        AnimalModel::Lynx => include_str!("rabbits/lynx.wgsl"),
    };
    let scale = match model {
        Some(AnimalModel::Rabbit) => "const body_scale = vec3<f32>(0.57,0.46,0.61);",
        Some(AnimalModel::Wolf) => "const body_scale = vec3<f32>(1.05,1.08,1.20);",
        Some(AnimalModel::Lynx) => "const body_scale = vec3<f32>(0.92,0.85,0.88);",
        None => "const body_scale = vec3<f32>(1.0);",
    };
    let lighting = if atmosphere {
        concat!(
            include_str!("atmosphere_common.wgsl"),
            r#"
fn illuminate(s: Surface, color: vec3<f32>, sky: f32, block: vec3<f32>) -> vec3<f32> {
    let sun = max(dot(s.normal, safe_normalize(atmosphere.light.xyz)), 0.0);
    let lit = aerial_perspective(color * (sky_lighting(sky, sun) + block), s.world, s.light_coat.x);
    return mix(lit, fog_color(s.pixel), fog_factor(s.world));
}"#
        )
    } else {
        r#"
fn illuminate(s: Surface, color: vec3<f32>, sky: f32, block: vec3<f32>) -> vec3<f32> {
    let sun = max(dot(s.normal, normalize(vec3<f32>(0.4, 1.0, -0.5))), 0.0);
    return color * (vec3<f32>(sky * (0.55 + 0.45 * sun)) + block);
}"#
    };
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("conejo"),
        source: ShaderSource::Wgsl(
            [
                include_str!("rabbits/common.wgsl"),
                scale,
                pose,
                include_str!("rabbits/surface.wgsl"),
                lighting,
            ]
            .join("\n")
            .into(),
        ),
    });
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("conejo"),
        bind_group_layouts: &[Some(camera), Some(coats)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&RenderPipelineDescriptor{
        label: Some("conejo"), layout: Some(&layout),
        vertex: VertexState {module: &shader,entry_point:Some("vs_main"), compilation_options:Default::default(),
            buffers:&[
                Some(VertexBufferLayout {array_stride:size_of::<mesh::Vertex>() as u64,
                    step_mode:VertexStepMode::Vertex,attributes:&vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Float32x2,3=>Uint16x2]}),
                Some(VertexBufferLayout {array_stride:size_of::<RabbitInstance>() as u64,
                    step_mode:VertexStepMode::Instance,attributes:&vertex_attr_array![4=>Float32x4,5=>Float32x4,6=>Float32x4]})
            ]},
        primitive:PrimitiveState {cull_mode: Some(Face::Back), ..Default::default()},
        depth_stencil:Some(DepthStencilState {format:crate::DEPTH_FORMAT,depth_write_enabled:Some(true),
            depth_compare:Some(crate::horizon::compare(depth)),stencil:Default::default(),bias:Default::default()}),
        multisample:Default::default(),
        fragment:Some(FragmentState {module:&shader,entry_point:Some("fs_main"),compilation_options:Default::default(),
            targets:&[Some(format.into())]}),
        multiview_mask:None,cache:None,
    })
}
