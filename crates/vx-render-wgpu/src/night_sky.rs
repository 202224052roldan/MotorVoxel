//! Estrellas y luna (fase C, paso C5): sprites instanciados sobre el cielo.
//!
//! Un draw de `6 × instancias` vértices, aditivo y sin escribir profundidad, entre el cielo
//! y el agua. Solo se dibuja con estrellas visibles (`star_visibility > 0`), así que de día
//! no cuesta nada y la imagen es la de siempre. Con la capa 2D de nubes se usa una variante
//! que lee el mapa de clima para que las nubes tapen las estrellas. Con las volumétricas se usa
//! otra igual, con el plano en el centro de la banda: la composición de las nubes atenúa el
//! fondo con su transmitancia, pero en la RX 5700 las estrellas seguían asomando por dentro de
//! las nubes densas (C6).

use vx_render::atmosphere::stars::{star_catalog, StarInstance, LAYER_STARS};
use vx_render::clouds::volumetric::CLOUD_BAND_MID;
use vx_render::horizon::Depth;
use wgpu::util::DeviceExt;
use wgpu::*;

use crate::DEPTH_FORMAT;

/// Uniform del frame: tamaño del viewport, tiempo y capas.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct NightParams {
    viewport: [f32; 4],
}

pub(crate) struct NightSky {
    format: TextureFormat,
    camera_layout: BindGroupLayout,
    depth: Depth,
    layers: u32,
    instances: Buffer,
    uniform: Buffer,
    layout: BindGroupLayout,
    bindings: BindGroup,
    plain: RenderPipeline,
    /// Variante con la capa 2D de nubes (grupo 1 = nubes, grupo 2 = este uniform).
    with_clouds: Option<RenderPipeline>,
    /// Igual, con el plano en el centro de la banda volumétrica (C6).
    with_volumetric: Option<RenderPipeline>,
}

/// Qué nubes tapan las estrellas en este frame.
#[derive(Clone, Copy)]
pub(crate) enum StarClouds<'a> {
    /// Sin nubes en el cielo.
    Open,
    /// Capa 2D (bind group de las nubes).
    Layer(&'a BindGroup),
    /// Volumétricas: el mismo mapa de clima, leído en el centro de la banda.
    Volumetric(&'a BindGroup),
}

impl NightSky {
    /// `quality` = Medio y superiores: dos capas de estrellas; si no, una.
    pub(crate) fn new(
        device: &Device,
        format: TextureFormat,
        camera_layout: &BindGroupLayout,
        depth: Depth,
        quality: bool,
    ) -> Self {
        let catalog = star_catalog();
        let instances = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("night sky stars"),
            contents: bytemuck::cast_slice(&catalog),
            usage: BufferUsages::VERTEX,
        });
        let uniform = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("night sky params"),
            contents: bytemuck::bytes_of(&NightParams {
                viewport: [1.0, 1.0, 0.0, 1.0],
            }),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("night sky"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                count: None,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            }],
        });
        let bindings = device.create_bind_group(&BindGroupDescriptor {
            label: Some("night sky"),
            layout: &layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let plain = create_pipeline(device, format, camera_layout, None, &layout, depth);
        Self {
            format,
            camera_layout: camera_layout.clone(),
            depth,
            layers: if quality { 2 } else { 1 },
            instances,
            uniform,
            layout,
            bindings,
            plain,
            with_clouds: None,
            with_volumetric: None,
        }
    }

    /// Crea las variantes que se atenúan con las nubes: la de la capa 2D (plano de la capa) y
    /// la de las volumétricas (centro de la banda).
    pub(crate) fn enable_clouds(&mut self, device: &Device, clouds_layout: &BindGroupLayout) {
        let volumetric_plane = format!("{CLOUD_BAND_MID:.1}");
        self.with_clouds = Some(create_pipeline(
            device,
            self.format,
            &self.camera_layout,
            Some((clouds_layout, "clouds.params.x")),
            &self.layout,
            self.depth,
        ));
        self.with_volumetric = Some(create_pipeline(
            device,
            self.format,
            &self.camera_layout,
            Some((clouds_layout, volumetric_plane.as_str())),
            &self.layout,
            self.depth,
        ));
    }

    /// Escribe el viewport y el tiempo del frame.
    pub(crate) fn write(&self, queue: &Queue, size: (u32, u32), time_seconds: f32) {
        let time = if time_seconds.is_finite() {
            time_seconds.rem_euclid(3_600.0)
        } else {
            0.0
        };
        let params = NightParams {
            viewport: [size.0 as f32, size.1 as f32, time, self.layers as f32],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&params));
    }

    /// Instancias que dibuja este preset: la luna y una o dos capas.
    pub(crate) fn instance_count(&self) -> u32 {
        1 + LAYER_STARS[..self.layers as usize].iter().sum::<u32>()
    }

    /// Un draw. Con nubes usa la variante que las nubes tapan.
    pub(crate) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        camera: &BindGroup,
        clouds: StarClouds<'_>,
    ) {
        let variant = match clouds {
            StarClouds::Open => None,
            StarClouds::Layer(clouds) => self.with_clouds.as_ref().map(|p| (p, clouds)),
            StarClouds::Volumetric(clouds) => self.with_volumetric.as_ref().map(|p| (p, clouds)),
        };
        match variant {
            Some((pipeline, clouds)) => {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, camera, &[]);
                pass.set_bind_group(1, clouds, &[]);
                pass.set_bind_group(2, &self.bindings, &[]);
            }
            _ => {
                pass.set_pipeline(&self.plain);
                pass.set_bind_group(0, camera, &[]);
                pass.set_bind_group(1, &self.bindings, &[]);
            }
        }
        pass.set_vertex_buffer(0, self.instances.slice(..));
        pass.draw(0..6, 0..self.instance_count());
    }
}

fn create_pipeline(
    device: &Device,
    format: TextureFormat,
    camera_layout: &BindGroupLayout,
    clouds: Option<(&BindGroupLayout, &str)>,
    layout: &BindGroupLayout,
    depth: Depth,
) -> RenderPipeline {
    let clouds_layout = clouds.map(|(layout, _)| layout);
    let (group, extra, transmittance) = match clouds {
        // Densidad de las nubes donde el rayo corta su plano (una lectura): el de la capa 2D o
        // el centro de la banda volumétrica.
        Some(_) => (
            2,
            include_str!("clouds_common.wgsl"),
            "fn star_cloud_transmittance(dir: vec3<f32>) -> f32 {
                let eye = atmosphere_frame.eye.xyz;
                let rise = max(dir.y, 1.0e-3);
                let world = eye + dir * ((STAR_CLOUD_PLANE - eye.y) / rise);
                let sample = textureSample(weather_tex, weather_smp, uv_layer_1(world.xz));
                // Una nube densa tapa la estrella del todo; el borde la deja asomar.
                let open = 1.0 - density_from(sample.r, sample.g, regional_weather(world.xz).x) * smoothstep(0.0, 0.01, dir.y);
                return open * open;
            }",
        ),
        None => (
            1,
            "",
            "fn star_cloud_transmittance(dir: vec3<f32>) -> f32 { return 1.0; }",
        ),
    };
    let transmittance = match clouds {
        Some((_, plane)) => transmittance.replace("STAR_CLOUD_PLANE", plane),
        None => transmittance.to_owned(),
    };
    let source = format!(
        "const SKY_DEPTH: f32 = {:.1};\n{}\n{extra}\n{transmittance}\n{}",
        depth.clear(),
        include_str!("atmosphere_common.wgsl"),
        include_str!("night_sky.wgsl").replace("NIGHT_GROUP", &group.to_string()),
    );
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("night_sky.wgsl"),
        source: ShaderSource::Wgsl(source.into()),
    });
    let layouts: Vec<Option<&BindGroupLayout>> = match clouds_layout {
        Some(clouds) => vec![Some(camera_layout), Some(clouds), Some(layout)],
        None => vec![Some(camera_layout), Some(layout)],
    };
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("night sky"),
        bind_group_layouts: &layouts,
        immediate_size: 0,
    });
    let attributes = vertex_attr_array![0 => Float32x3, 1 => Uint32];
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("night sky"),
        layout: Some(&pipeline_layout),
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs_star"),
            compilation_options: Default::default(),
            buffers: &[Some(VertexBufferLayout {
                array_stride: size_of::<StarInstance>() as u64,
                step_mode: VertexStepMode::Instance,
                attributes: &attributes,
            })],
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        // Solo donde quedó el cielo: misma profundidad que el clear, sin escribirla.
        depth_stencil: Some(DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(match depth {
                Depth::Standard => CompareFunction::LessEqual,
                Depth::Reverse => CompareFunction::GreaterEqual,
            }),
            stencil: StencilState::default(),
            bias: DepthBiasState::default(),
        }),
        multisample: MultisampleState::default(),
        fragment: Some(FragmentState {
            module: &shader,
            entry_point: Some("fs_star"),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format,
                blend: Some(BlendState {
                    color: BlendComponent {
                        src_factor: BlendFactor::One,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Add,
                    },
                    alpha: BlendComponent {
                        src_factor: BlendFactor::Zero,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Add,
                    },
                }),
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}
