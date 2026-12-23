//! Nubes volumétricas (ADR-010, fase B): ruido 3D al arrancar, raymarch a 1/4 de resolución
//! (`clouds_volumetric.wgsl`), reproyección temporal a 1/2 resolución y composición bilateral
//! guiada por profundidad sobre la swapchain (`clouds_composite.wgsl`).
//!
//! Un compute shader (`clouds_noise3d.wgsl`) escribe la forma (64³ en Alto, 128³ en Ultra) y,
//! en Ultra, la erosión de 32³. El shader escribe en un buffer de almacenamiento que luego se
//! copia a la textura 3D: el GL de wgpu solo escribe la capa 0 de una textura 3D de
//! almacenamiento. Las volumétricas solo se usan en Vulkan, DX12 y Metal: en GL las nubes
//! siguen siendo 2D.
//!
//! El raymarch corre a 1/4 por eje siguiendo un patrón Bayer 2×2 dentro de la rejilla de
//! historia a 1/2 resolución (`Rgba16Float` ping-pong + `R16Float` de profundidad); la
//! reproyección converge en ~4 frames con recorte de vecindad 3×3 y descarte ante saltos o
//! desoclusiones, y la composición aplica reescalado bilateral 2×2 más `dst·T + scatter` con
//! `tonemap_shoulder` y dither sin target HDR.

use std::time::Instant;

use vx_render::clouds::volume::{volume_seed, VolumeKind, EROSION_SIZE, SHAPE_SIZE_ULTRA};
use vx_render::clouds::volumetric::{
    history_size, raymarch_size, should_reset_history, ReprojectUniform, VolumetricUniform,
    SKY_DEPTH_SENTINEL,
};
use vx_render::{Camera, RenderError};
use wgpu::util::DeviceExt;
use wgpu::*;

use crate::gpu_timing::FrameTiming;

/// Formato de las texturas 3D (lineal).
const VOLUME_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;
/// Formato del target de raymarch y de la historia ping-pong (rgb = dispersión lineal, a = T).
const RAYMARCH_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// Formato de la profundidad lineal guardada junto a la historia a 1/2 resolución.
const DEPTH_HISTORY_FORMAT: TextureFormat = TextureFormat::R16Float;
/// Alineación de filas de una copia de buffer a textura.
const ROW_ALIGN: u32 = 256;
/// Lado del grupo de trabajo del shader (`@workgroup_size(4, 4, 4)`).
const WORKGROUP: u32 = 4;
/// Capas z por envío. Cada tanda va en su propio `submit`: en una GPU lenta (o en WARP, el
/// renderizador por software de Windows) un único dispatch de 64³ supera el límite de ~2 s
/// del sistema y el resultado se pierde.
const SLAB: u32 = 16;
/// Número de palabras `u32` de `NoiseParams` en `clouds_noise3d.wgsl`.
const NOISE_PARAMS_WORDS: usize = 8;
/// Tamaño en bytes de `NoiseParams` en `clouds_noise3d.wgsl`.
const NOISE_PARAMS_BYTES: u32 = (NOISE_PARAMS_WORDS * std::mem::size_of::<u32>()) as u32;
/// Tamaño fijo en bytes del binding uniforme dinámico de `NoiseParams`.
const NOISE_PARAMS_BINDING_SIZE: Option<std::num::NonZeroU64> =
    std::num::NonZeroU64::new(NOISE_PARAMS_BYTES as u64);

const _: () = assert!(SLAB > 0 && SLAB.is_multiple_of(WORKGROUP));

/// Recursos dependientes del tamaño del viewport: target 1/4, historia ping-pong 1/2 y sus
/// bind groups, compartidos entre `new` y `resize`.
struct ResolutionTargets {
    target: Texture,
    target_view: TextureView,
    history: [Texture; 2],
    history_views: [TextureView; 2],
    depth_history: [Texture; 2],
    depth_history_views: [TextureView; 2],
    raymarch_bg: BindGroup,
    ping_bgs: [BindGroup; 2],
}

impl ResolutionTargets {
    #[allow(clippy::too_many_arguments)]
    fn new(
        device: &Device,
        low_size: (u32, u32),
        half_size: (u32, u32),
        uniform: &Buffer,
        reproj_uniform: &Buffer,
        shape_view: &TextureView,
        erosion_view: &TextureView,
        volume_sampler: &Sampler,
        linear_sampler: &Sampler,
        nearest_sampler: &Sampler,
        depth_view: &TextureView,
        raymarch_layout: &BindGroupLayout,
        ping_layout: &BindGroupLayout,
    ) -> Self {
        let (target, target_view) =
            create_2d_target(device, "clouds raymarch target", low_size, RAYMARCH_FORMAT);
        let (h0, hv0) = create_2d_target(device, "clouds history 0", half_size, RAYMARCH_FORMAT);
        let (h1, hv1) = create_2d_target(device, "clouds history 1", half_size, RAYMARCH_FORMAT);
        let (dh0, dhv0) = create_2d_target(
            device,
            "clouds depth history 0",
            half_size,
            DEPTH_HISTORY_FORMAT,
        );
        let (dh1, dhv1) = create_2d_target(
            device,
            "clouds depth history 1",
            half_size,
            DEPTH_HISTORY_FORMAT,
        );
        let raymarch_bg = create_raymarch_bg(
            device,
            raymarch_layout,
            uniform,
            shape_view,
            erosion_view,
            volume_sampler,
            depth_view,
        );
        let ping_bgs = [
            create_ping_bg(
                device,
                ping_layout,
                reproj_uniform,
                &target_view,
                &hv0,
                &dhv0,
                depth_view,
                linear_sampler,
                nearest_sampler,
            ),
            create_ping_bg(
                device,
                ping_layout,
                reproj_uniform,
                &target_view,
                &hv1,
                &dhv1,
                depth_view,
                linear_sampler,
                nearest_sampler,
            ),
        ];
        Self {
            target,
            target_view,
            history: [h0, h1],
            history_views: [hv0, hv1],
            depth_history: [dh0, dh1],
            depth_history_views: [dhv0, dhv1],
            raymarch_bg,
            ping_bgs,
        }
    }
}

/// Runtime completo de nubes volumétricas: raymarch 1/4 (B4), historia ping-pong 1/2 y
/// composición bilateral guiada por profundidad sobre la swapchain (B5).
pub(crate) struct VolumetricClouds {
    noise: VolumeNoise,
    ultra: bool,
    full_size: (u32, u32),
    low_size: (u32, u32),
    half_size: (u32, u32),
    frame_index: u32,
    frames_since_reset: u32,
    ping: usize,
    prev_view_proj: Option<[[f32; 4]; 4]>,
    prev_eye: Option<[f32; 3]>,
    uniform: Buffer,
    reproj_uniform: Buffer,
    shape_view: TextureView,
    erosion_view: Option<TextureView>,
    volume_sampler: Sampler,
    linear_sampler: Sampler,
    nearest_sampler: Sampler,
    raymarch_layout: BindGroupLayout,
    ping_layout: BindGroupLayout,
    targets: ResolutionTargets,
    raymarch_pipeline: RenderPipeline,
    high_only_pipeline: RenderPipeline,
    reproject_pipeline: RenderPipeline,
    composite_pipeline: RenderPipeline,
}

impl VolumetricClouds {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        device: &Device,
        queue: &Queue,
        format: TextureFormat,
        camera_layout: &BindGroupLayout,
        clouds_layout: &BindGroupLayout,
        depth_view: &TextureView,
        full_size: (u32, u32),
        seed: u64,
        shape_size: u32,
        quality: bool,
        d_max: f32,
    ) -> Result<Self, RenderError> {
        let ultra = shape_size >= SHAPE_SIZE_ULTRA;
        let noise = VolumeNoise::new(device, queue, seed, shape_size, ultra)?;
        let full_size = (full_size.0.max(1), full_size.1.max(1));
        let low_size = raymarch_size(full_size.0, full_size.1);
        let half_size = history_size(full_size.0, full_size.1);
        let initial = VolumetricUniform::new(full_size, low_size, ultra, 0);
        let uniform = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("clouds volumetric uniform"),
            contents: bytemuck::bytes_of(&initial),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let initial_reproj = ReprojectUniform::new(
            Camera::default().view_proj,
            half_size,
            full_size,
            0,
            true,
            0,
        );
        let reproj_uniform = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("clouds reproject uniform"),
            contents: bytemuck::bytes_of(&initial_reproj),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let shape_view = noise.shape().create_view(&TextureViewDescriptor::default());
        let erosion_view = noise
            .erosion()
            .map(|texture| texture.create_view(&TextureViewDescriptor::default()));
        let volume_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("clouds volume 3d"),
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            address_mode_w: AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let linear_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("clouds composite linear"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let nearest_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("clouds depth nearest"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Nearest,
            min_filter: FilterMode::Nearest,
            mipmap_filter: MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let raymarch_layout = create_raymarch_layout(device);
        let ping_layout = create_ping_layout(device);
        let targets = ResolutionTargets::new(
            device,
            low_size,
            half_size,
            &uniform,
            &reproj_uniform,
            &shape_view,
            erosion_view.as_ref().unwrap_or(&shape_view),
            &volume_sampler,
            &linear_sampler,
            &nearest_sampler,
            depth_view,
            &raymarch_layout,
            &ping_layout,
        );
        let (raymarch_pipeline, high_only_pipeline) = create_raymarch_pipelines(
            device,
            format,
            camera_layout,
            clouds_layout,
            &raymarch_layout,
            quality,
            d_max,
        );
        let (reproject_pipeline, composite_pipeline) = create_composite_pipelines(
            device,
            format,
            camera_layout,
            &ping_layout,
            clouds_layout,
            quality,
            d_max,
        );
        Ok(Self {
            noise,
            ultra,
            full_size,
            low_size,
            half_size,
            frame_index: 0,
            frames_since_reset: 0,
            ping: 0,
            prev_view_proj: None,
            prev_eye: None,
            uniform,
            reproj_uniform,
            shape_view,
            erosion_view,
            volume_sampler,
            linear_sampler,
            nearest_sampler,
            raymarch_layout,
            ping_layout,
            targets,
            raymarch_pipeline,
            high_only_pipeline,
            reproject_pipeline,
            composite_pipeline,
        })
    }

    /// Descarta la historia temporal (al redimensionar o cuando las nubes no se dibujan).
    pub(crate) fn invalidate_history(&mut self) {
        self.prev_view_proj = None;
        self.prev_eye = None;
        self.frames_since_reset = 0;
    }

    /// Reconfigura el target 1/4, la historia ping-pong 1/2 y los enlaces de profundidad tras
    /// `resize`, descartando la historia anterior.
    pub(crate) fn resize(
        &mut self,
        device: &Device,
        depth_view: &TextureView,
        full_size: (u32, u32),
    ) {
        self.full_size = (full_size.0.max(1), full_size.1.max(1));
        self.low_size = raymarch_size(self.full_size.0, self.full_size.1);
        self.half_size = history_size(self.full_size.0, self.full_size.1);
        self.targets = ResolutionTargets::new(
            device,
            self.low_size,
            self.half_size,
            &self.uniform,
            &self.reproj_uniform,
            &self.shape_view,
            self.erosion_view.as_ref().unwrap_or(&self.shape_view),
            &self.volume_sampler,
            &self.linear_sampler,
            &self.nearest_sampler,
            depth_view,
            &self.raymarch_layout,
            &self.ping_layout,
        );
        self.invalidate_history();
    }

    /// Ejecuta los tres pases de nubes volumétricas: raymarch (1/4), reproyección temporal (1/2)
    /// y composición bilateral sobre `color`. Cada pase reserva uno de los tres pares de
    /// timestamps de nubes en `timing` para `GPU nubes`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw(
        &mut self,
        encoder: &mut CommandEncoder,
        queue: &Queue,
        color: &TextureView,
        camera_bg: &BindGroup,
        clouds_bg: &BindGroup,
        camera: Camera,
        mut timing: Option<&mut FrameTiming<'_>>,
    ) {
        let frame_index = self.frame_index;
        let (prev_view_proj, reset) = match (self.prev_view_proj, self.prev_eye) {
            (Some(prev_vp), Some(prev_eye)) => {
                let jump = should_reset_history(prev_eye, camera.eye, prev_vp, camera.view_proj);
                (prev_vp, jump)
            }
            _ => (camera.view_proj, true),
        };
        let frames_since_reset = if reset { 0 } else { self.frames_since_reset };

        let uniform =
            VolumetricUniform::new(self.full_size, self.low_size, self.ultra, frame_index);
        let reproj = ReprojectUniform::new(
            prev_view_proj,
            self.half_size,
            self.full_size,
            frame_index,
            reset,
            frames_since_reset,
        );
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        queue.write_buffer(&self.reproj_uniform, 0, bytemuck::bytes_of(&reproj));

        let curr = self.ping;
        let prev = 1 - self.ping;

        // Pase 1: raymarch en 1/4 de resolución sobre el sub-texel Bayer 2×2 activo.
        let raymarch_ts = timing
            .as_deref_mut()
            .and_then(FrameTiming::cloud_render_pass);
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("clouds-volumetric"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &self.targets.target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 1.0,
                        }),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: raymarch_ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.raymarch_pipeline);
            pass.set_bind_group(0, camera_bg, &[]);
            pass.set_bind_group(1, clouds_bg, &[]);
            pass.set_bind_group(2, &self.targets.raymarch_bg, &[]);
            pass.draw(0..3, 0..1);
        }

        // Pase 2: reproyección temporal a 1/2 resolución (ping-pong: lee `prev`, escribe `curr`).
        let reproject_ts = timing
            .as_deref_mut()
            .and_then(FrameTiming::cloud_render_pass);
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("clouds-reproject"),
                color_attachments: &[
                    Some(RenderPassColorAttachment {
                        view: &self.targets.history_views[curr],
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color {
                                r: 0.0,
                                g: 0.0,
                                b: 0.0,
                                a: 1.0,
                            }),
                            store: StoreOp::Store,
                        },
                    }),
                    Some(RenderPassColorAttachment {
                        view: &self.targets.depth_history_views[curr],
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color {
                                r: f64::from(SKY_DEPTH_SENTINEL),
                                g: 0.0,
                                b: 0.0,
                                a: 1.0,
                            }),
                            store: StoreOp::Store,
                        },
                    }),
                ],
                depth_stencil_attachment: None,
                timestamp_writes: reproject_ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.reproject_pipeline);
            pass.set_bind_group(0, camera_bg, &[]);
            pass.set_bind_group(1, &self.targets.ping_bgs[prev], &[]);
            pass.set_bind_group(2, clouds_bg, &[]);
            pass.draw(0..3, 0..1);
        }

        // Pase 3: reescalado bilateral guiado por profundidad y mezcla `dst·T + scatter`.
        let composite_ts = timing.and_then(FrameTiming::cloud_render_pass);
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("clouds-composite"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: color,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Load,
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: composite_ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.composite_pipeline);
            pass.set_bind_group(0, camera_bg, &[]);
            pass.set_bind_group(1, &self.targets.ping_bgs[curr], &[]);
            pass.set_bind_group(2, clouds_bg, &[]);
            pass.draw(0..3, 0..1);
        }

        self.prev_view_proj = Some(camera.view_proj);
        self.prev_eye = Some(camera.eye);
        self.frames_since_reset = frames_since_reset.saturating_add(1);
        self.frame_index = self.frame_index.wrapping_add(1);
        self.ping = prev;
    }

    /// Pase directo a resolución completa para solo nubes altas: sin raymarch, MRT ni historia.
    /// Reutiliza `raymarch_bg` (solo lee `depth_tex`, nunca las texturas 3D), invalida la historia
    /// temporal y reserva un par de timestamps en `timing` para `GPU nubes`.
    pub(crate) fn draw_high_only(
        &mut self,
        encoder: &mut CommandEncoder,
        color: &TextureView,
        camera_bg: &BindGroup,
        clouds_bg: &BindGroup,
        timing: Option<&mut FrameTiming<'_>>,
    ) {
        self.invalidate_history();
        let high_ts = timing.and_then(FrameTiming::cloud_render_pass);
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("clouds-high-only"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: color,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: high_ts,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.high_only_pipeline);
        pass.set_bind_group(0, camera_bg, &[]);
        pass.set_bind_group(1, clouds_bg, &[]);
        pass.set_bind_group(2, &self.targets.raymarch_bg, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Bytes de VRAM de los dos buffers ping-pong de historia `Rgba16Float` (1/2 resolución).
    pub(crate) fn history_color_bytes(&self) -> u64 {
        self.targets
            .history
            .iter()
            .map(|texture| {
                let size = texture.size();
                u64::from(size.width) * u64::from(size.height) * 8
            })
            .sum()
    }

    /// Bytes de VRAM de los dos buffers ping-pong de profundidad `R16Float` (1/2 resolución).
    pub(crate) fn history_depth_bytes(&self) -> u64 {
        self.targets
            .depth_history
            .iter()
            .map(|texture| {
                let size = texture.size();
                u64::from(size.width) * u64::from(size.height) * 2
            })
            .sum()
    }

    /// Bytes lógicos de VRAM: ruido 3D, target de raymarch (1/4) e historia ping-pong (1/2).
    pub(crate) fn bytes(&self) -> u64 {
        let size = self.targets.target.size();
        let target_bytes = u64::from(size.width) * u64::from(size.height) * 8;
        self.noise.bytes() + target_bytes + self.history_color_bytes() + self.history_depth_bytes()
    }

    /// Milisegundos en CPU preparando y enviando el ruido 3D, sin esperar a la GPU.
    pub(crate) fn generate_ms(&self) -> f32 {
        self.noise.generate_ms()
    }

    /// Resolución actual del target de raymarch (1/4 por eje).
    pub(crate) fn low_size(&self) -> (u32, u32) {
        self.low_size
    }

    /// Resolución actual de la historia temporal (1/2 por eje).
    pub(crate) fn half_size(&self) -> (u32, u32) {
        self.half_size
    }

    #[cfg(test)]
    pub(crate) fn target(&self) -> &Texture {
        &self.targets.target
    }

    #[cfg(test)]
    pub(crate) fn last_history(&self) -> &Texture {
        &self.targets.history[1 - self.ping]
    }
}

fn create_2d_target(
    device: &Device,
    label: &str,
    size: (u32, u32),
    format: TextureFormat,
) -> (Texture, TextureView) {
    let target = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: size.0.max(1),
            height: size.1.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT
            | TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&TextureViewDescriptor::default());
    (target, view)
}

fn create_raymarch_layout(device: &Device) -> BindGroupLayout {
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("clouds volumetric"),
        entries: &[
            BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            },
            BindGroupLayoutEntry {
                binding: 1,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D3,
                    multisampled: false,
                },
            },
            BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D3,
                    multisampled: false,
                },
            },
            BindGroupLayoutEntry {
                binding: 3,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
            },
            BindGroupLayoutEntry {
                binding: 4,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Depth,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            },
        ],
    })
}

fn create_raymarch_bg(
    device: &Device,
    layout: &BindGroupLayout,
    uniform: &Buffer,
    shape: &TextureView,
    erosion: &TextureView,
    sampler: &Sampler,
    depth: &TextureView,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("clouds volumetric"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(shape),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::TextureView(erosion),
            },
            BindGroupEntry {
                binding: 3,
                resource: BindingResource::Sampler(sampler),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::TextureView(depth),
            },
        ],
    })
}

/// Mezcla premultiplicada compartida por composición bilateral y solo nubes altas:
/// `dst · T + scatter` (`src.a = T`).
const CLOUD_COMPOSITE_BLEND: BlendState = BlendState {
    color: BlendComponent {
        src_factor: BlendFactor::One,
        dst_factor: BlendFactor::SrcAlpha,
        operation: BlendOperation::Add,
    },
    alpha: BlendComponent {
        src_factor: BlendFactor::Zero,
        dst_factor: BlendFactor::One,
        operation: BlendOperation::Add,
    },
};

/// Acabado de tono y dither compartido entre `clouds_composite.wgsl` y `clouds_high.wgsl`.
fn finish_composite_wgsl(quality: bool) -> &'static str {
    if quality {
        "fn finish_composite(rgb: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {\n    var color = rgb;\n    if quality_on(QUALITY_TONEMAP) { color = tonemap_shoulder(color); }\n    if quality_on(QUALITY_DITHER) { color = apply_dither_fast(color, pixel); }\n    return color;\n}"
    } else {
        "fn finish_composite(rgb: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {\n    let knee = 0.6;\n    let span = 0.4;\n    let xr = max(rgb.r, 0.0);\n    let xg = max(rgb.g, 0.0);\n    let xb = max(rgb.b, 0.0);\n    let color = vec3<f32>(\n        select(knee + span * (1.0 - exp(-(xr - knee) / span)), xr, xr <= knee),\n        select(knee + span * (1.0 - exp(-(xg - knee) / span)), xg, xg <= knee),\n        select(knee + span * (1.0 - exp(-(xb - knee) / span)), xb, xb <= knee),\n    );\n    let inner = fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715)));\n    let noise = (fract(52.982919 * inner) - 0.5) / 255.0;\n    let slope = 2.0 * max(sqrt(max(color, vec3<f32>(0.0))), vec3<f32>(0.0387));\n    return max(color + slope * noise, vec3<f32>(0.0));\n}"
    }
}

fn create_raymarch_pipelines(
    device: &Device,
    format: TextureFormat,
    camera_layout: &BindGroupLayout,
    clouds_layout: &BindGroupLayout,
    volumetric_layout: &BindGroupLayout,
    quality: bool,
    d_max: f32,
) -> (RenderPipeline, RenderPipeline) {
    let constants = [("CLOUD_D_MAX", f64::from(d_max))];
    let options = PipelineCompilationOptions {
        constants: &constants,
        ..Default::default()
    };
    let finish = finish_composite_wgsl(quality);
    let source = if quality {
        format!(
            "{}\n{}\nfn sky_base(direction: vec3<f32>) -> vec3<f32> {{\n    return sky_color_quality(direction);\n}}\nfn volumetric_ign(pixel: vec2<f32>) -> f32 {{\n    return ign_dither(pixel);\n}}\n{finish}\n{}\n{}\n{}",
            include_str!("atmosphere_common.wgsl"),
            include_str!("quality.wgsl"),
            include_str!("clouds_common.wgsl"),
            include_str!("clouds_volumetric.wgsl"),
            include_str!("clouds_high.wgsl"),
        )
    } else {
        format!(
            "{}\nfn sky_base(direction: vec3<f32>) -> vec3<f32> {{\n    return sky_color(direction);\n}}\nfn volumetric_ign(pixel: vec2<f32>) -> f32 {{\n    let inner = fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715)));\n    return fract(52.982919 * inner) - 0.5;\n}}\n{finish}\n{}\n{}\n{}",
            include_str!("atmosphere_common.wgsl"),
            include_str!("clouds_common.wgsl"),
            include_str!("clouds_volumetric.wgsl"),
            include_str!("clouds_high.wgsl"),
        )
    };
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("clouds_volumetric.wgsl"),
        source: ShaderSource::Wgsl(source.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("clouds volumetric"),
        bind_group_layouts: &[
            Some(camera_layout),
            Some(clouds_layout),
            Some(volumetric_layout),
        ],
        immediate_size: 0,
    });
    let raymarch = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("clouds-volumetric"),
        layout: Some(&pipeline_layout),
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs_volumetric"),
            compilation_options: options.clone(),
            buffers: &[],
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
            entry_point: Some("fs_volumetric"),
            compilation_options: options.clone(),
            targets: &[Some(ColorTargetState {
                format: RAYMARCH_FORMAT,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    // Comparte módulo y layout con el raymarch, pero `fs_high_only` no lee texturas 3D ni `vol`.
    let high_only = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("clouds-high-only"),
        layout: Some(&pipeline_layout),
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs_volumetric"),
            compilation_options: PipelineCompilationOptions::default(),
            buffers: &[],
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
            entry_point: Some("fs_high_only"),
            compilation_options: PipelineCompilationOptions::default(),
            targets: &[Some(ColorTargetState {
                format,
                blend: Some(CLOUD_COMPOSITE_BLEND),
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    (raymarch, high_only)
}

fn create_ping_layout(device: &Device) -> BindGroupLayout {
    let float_tex = BindingType::Texture {
        sample_type: TextureSampleType::Float { filterable: true },
        view_dimension: TextureViewDimension::D2,
        multisampled: false,
    };
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("clouds composite"),
        entries: &[
            BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            },
            BindGroupLayoutEntry {
                binding: 1,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: float_tex,
            },
            BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: float_tex,
            },
            BindGroupLayoutEntry {
                binding: 3,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: float_tex,
            },
            BindGroupLayoutEntry {
                binding: 4,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Depth,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            },
            BindGroupLayoutEntry {
                binding: 5,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
            },
            BindGroupLayoutEntry {
                binding: 6,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: BindingType::Sampler(SamplerBindingType::NonFiltering),
            },
        ],
    })
}

#[allow(clippy::too_many_arguments)]
fn create_ping_bg(
    device: &Device,
    layout: &BindGroupLayout,
    reproj_uniform: &Buffer,
    target: &TextureView,
    history: &TextureView,
    depth_history: &TextureView,
    depth: &TextureView,
    sampler: &Sampler,
    nearest_sampler: &Sampler,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("clouds composite"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: reproj_uniform.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(target),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::TextureView(history),
            },
            BindGroupEntry {
                binding: 3,
                resource: BindingResource::TextureView(depth_history),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::TextureView(depth),
            },
            BindGroupEntry {
                binding: 5,
                resource: BindingResource::Sampler(sampler),
            },
            BindGroupEntry {
                binding: 6,
                resource: BindingResource::Sampler(nearest_sampler),
            },
        ],
    })
}

fn create_composite_pipelines(
    device: &Device,
    format: TextureFormat,
    camera_layout: &BindGroupLayout,
    ping_layout: &BindGroupLayout,
    clouds_layout: &BindGroupLayout,
    quality: bool,
    d_max: f32,
) -> (RenderPipeline, RenderPipeline) {
    let constants = [("CLOUD_D_MAX", f64::from(d_max))];
    let options = PipelineCompilationOptions {
        constants: &constants,
        ..Default::default()
    };
    let finish = finish_composite_wgsl(quality);
    let source = if quality {
        format!(
            "{}\n{}\n{finish}\n{}",
            include_str!("atmosphere_common.wgsl"),
            include_str!("quality.wgsl"),
            include_str!("clouds_composite.wgsl"),
        )
    } else {
        format!(
            "{}\n{finish}\n{}",
            include_str!("atmosphere_common.wgsl"),
            include_str!("clouds_composite.wgsl"),
        )
    };
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("clouds_composite.wgsl"),
        source: ShaderSource::Wgsl(source.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("clouds composite"),
        bind_group_layouts: &[Some(camera_layout), Some(ping_layout), Some(clouds_layout)],
        immediate_size: 0,
    });
    let reproject = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("clouds-reproject"),
        layout: Some(&pipeline_layout),
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs_fullscreen"),
            compilation_options: options.clone(),
            buffers: &[],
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
            entry_point: Some("fs_reproject"),
            compilation_options: options.clone(),
            targets: &[
                Some(ColorTargetState {
                    format: RAYMARCH_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                }),
                Some(ColorTargetState {
                    format: DEPTH_HISTORY_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                }),
            ],
        }),
        multiview_mask: None,
        cache: None,
    });
    let composite = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("clouds-composite"),
        layout: Some(&pipeline_layout),
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs_fullscreen"),
            compilation_options: options.clone(),
            buffers: &[],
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
            entry_point: Some("fs_composite"),
            compilation_options: options.clone(),
            targets: &[Some(ColorTargetState {
                format,
                blend: Some(CLOUD_COMPOSITE_BLEND),
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    (reproject, composite)
}

/// Texturas de ruido 3D encoladas en la GPU y listas para usarse en orden de cola.
pub(crate) struct VolumeNoise {
    shape: Texture,
    erosion: Option<Texture>,
    submit_ms: f32,
}

impl VolumeNoise {
    /// Encola en GPU la forma de lado `shape_size` y, si `with_erosion`, la erosión de 32³,
    /// sin espera síncrona final (el muestreo posterior respeta el orden de cola).
    pub(crate) fn new(
        device: &Device,
        queue: &Queue,
        seed: u64,
        shape_size: u32,
        with_erosion: bool,
    ) -> Result<Self, RenderError> {
        if !matches!(shape_size, 32 | 64 | 128) {
            return Err(RenderError::Other(format!(
                "nubes: lado de ruido 3D no admitido: {shape_size}"
            )));
        }
        let start = Instant::now();
        let generator = Generator::new(device);
        let seed = volume_seed(seed);
        let plan = NoisePlan::new(
            shape_size,
            seed,
            with_erosion,
            device.limits().min_uniform_buffer_offset_alignment,
        )?;
        // Un solo staging acotado a una tanda de `SLAB` capas, reutilizado entre tandas y erosión.
        let staging = device.create_buffer(&BufferDescriptor {
            label: Some("clouds noise3d texels"),
            size: plan.staging_bytes,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let params = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("clouds noise3d params"),
            contents: &plan.params_bytes,
            usage: BufferUsages::UNIFORM,
        });
        let bindings = device.create_bind_group(&BindGroupDescriptor {
            label: Some("clouds noise3d"),
            layout: &generator.layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: &params,
                        offset: 0,
                        size: NOISE_PARAMS_BINDING_SIZE,
                    }),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: staging.as_entire_binding(),
                },
            ],
        });
        let shape = generator.generate(
            device,
            queue,
            &bindings,
            &staging,
            shape_size,
            VolumeKind::Shape,
            &plan.shape,
        );
        let erosion = with_erosion.then(|| {
            generator.generate(
                device,
                queue,
                &bindings,
                &staging,
                EROSION_SIZE,
                VolumeKind::Erosion,
                &plan.erosion,
            )
        });
        // Sin `poll(wait)`: el orden de cola de wgpu garantiza la visibilidad de las copias
        // antes de que cualquier pase posterior muestree las texturas.
        Ok(Self {
            shape,
            erosion,
            submit_ms: start.elapsed().as_secs_f32() * 1000.0,
        })
    }

    /// Bytes de VRAM de las texturas.
    pub(crate) fn bytes(&self) -> u64 {
        let texture_bytes = |texture: &Texture| {
            let size = texture.size();
            u64::from(size.width)
                * u64::from(size.height)
                * u64::from(size.depth_or_array_layers)
                * 4
        };
        texture_bytes(&self.shape) + self.erosion.as_ref().map_or(0, texture_bytes)
    }

    /// Milisegundos de preparación y envío en CPU del ruido 3D al arrancar (sin espera síncrona).
    pub(crate) fn generate_ms(&self) -> f32 {
        self.submit_ms
    }

    pub(crate) fn shape(&self) -> &Texture {
        &self.shape
    }

    pub(crate) fn erosion(&self) -> Option<&Texture> {
        self.erosion.as_ref()
    }
}

fn noise_row_bytes(size: u32) -> u32 {
    (size * 4).div_ceil(ROW_ALIGN) * ROW_ALIGN
}

fn slab_staging_bytes(max_size: u32) -> u64 {
    let row_bytes = noise_row_bytes(max_size);
    let slab_layers = SLAB.min(max_size);
    u64::from(row_bytes) * u64::from(max_size) * u64::from(slab_layers)
}

fn noise_params_stride(min_align: u32) -> Result<u32, RenderError> {
    let align = min_align.max(1);
    NOISE_PARAMS_BYTES
        .div_ceil(align)
        .checked_mul(align)
        .ok_or_else(|| {
            RenderError::Other(format!("nubes: alineación uniforme no admitida: {align}"))
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SlabParams {
    size: u32,
    seed: u32,
    kind: VolumeKind,
    row_bytes: u32,
    z_base: u32,
    slab_layers: u32,
    params_offset: u32,
}

impl SlabParams {
    fn words(self) -> [u32; NOISE_PARAMS_WORDS] {
        [
            self.size,
            self.seed,
            self.kind as u32,
            self.row_bytes / 4,
            self.z_base,
            0,
            0,
            0,
        ]
    }
}

struct NoisePlan {
    shape: Vec<SlabParams>,
    erosion: Vec<SlabParams>,
    params_bytes: Vec<u8>,
    staging_bytes: u64,
}

impl NoisePlan {
    fn new(
        shape_size: u32,
        seed: u32,
        with_erosion: bool,
        min_uniform_align: u32,
    ) -> Result<Self, RenderError> {
        let stride = noise_params_stride(min_uniform_align)?;
        let mut next_slot = 0u32;
        let shape =
            build_volume_slabs(shape_size, seed, VolumeKind::Shape, stride, &mut next_slot)?;
        let erosion = if with_erosion {
            build_volume_slabs(
                EROSION_SIZE,
                seed,
                VolumeKind::Erosion,
                stride,
                &mut next_slot,
            )?
        } else {
            Vec::new()
        };
        let total_bytes = next_slot.checked_mul(stride).ok_or_else(|| {
            RenderError::Other("nubes: desbordamiento del buffer de parámetros".to_string())
        })?;
        let mut params_bytes = vec![0u8; total_bytes as usize];
        for slab in shape.iter().chain(&erosion) {
            let start = slab.params_offset as usize;
            let words = slab.words();
            let src: &[u8] = bytemuck::cast_slice(&words);
            params_bytes[start..start + src.len()].copy_from_slice(src);
        }
        let max_size = if with_erosion {
            shape_size.max(EROSION_SIZE)
        } else {
            shape_size
        };
        Ok(Self {
            shape,
            erosion,
            params_bytes,
            staging_bytes: slab_staging_bytes(max_size),
        })
    }
}

fn build_volume_slabs(
    size: u32,
    seed: u32,
    kind: VolumeKind,
    stride: u32,
    next_slot: &mut u32,
) -> Result<Vec<SlabParams>, RenderError> {
    let row_bytes = noise_row_bytes(size);
    let mut slabs = Vec::with_capacity(size.div_ceil(SLAB) as usize);
    for z_base in (0..size).step_by(SLAB as usize) {
        let params_offset = next_slot.checked_mul(stride).ok_or_else(|| {
            RenderError::Other(format!(
                "nubes: desbordamiento de offset de params ({size}³)"
            ))
        })?;
        *next_slot = next_slot
            .checked_add(1)
            .ok_or_else(|| RenderError::Other(format!("nubes: demasiadas tandas para {size}³")))?;
        slabs.push(SlabParams {
            size,
            seed,
            kind,
            row_bytes,
            z_base,
            slab_layers: SLAB.min(size - z_base),
            params_offset,
        });
    }
    Ok(slabs)
}

struct Generator {
    pipeline: ComputePipeline,
    layout: BindGroupLayout,
}

impl Generator {
    fn new(device: &Device) -> Self {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("clouds_noise3d.wgsl"),
            source: ShaderSource::Wgsl(include_str!("clouds_noise3d.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("clouds noise3d"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::COMPUTE,
                    count: None,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: NOISE_PARAMS_BINDING_SIZE,
                    },
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::COMPUTE,
                    count: None,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("clouds noise3d"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("clouds noise3d"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("cs_main"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self { pipeline, layout }
    }

    #[allow(clippy::too_many_arguments)]
    fn generate(
        &self,
        device: &Device,
        queue: &Queue,
        bindings: &BindGroup,
        staging: &Buffer,
        size: u32,
        kind: VolumeKind,
        slabs: &[SlabParams],
    ) -> Texture {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some(match kind {
                VolumeKind::Shape => "clouds shape 3d",
                VolumeKind::Erosion => "clouds erosion 3d",
            }),
            size: Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: size,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D3,
            format: VOLUME_FORMAT,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_DST
                | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let groups = size.div_ceil(WORKGROUP);
        for slab in slabs {
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("clouds noise3d"),
            });
            {
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                    label: Some("clouds noise3d"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, bindings, &[slab.params_offset]);
                pass.dispatch_workgroups(groups, groups, slab.slab_layers.div_ceil(WORKGROUP));
            }
            encoder.copy_buffer_to_texture(
                TexelCopyBufferInfo {
                    buffer: staging,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(slab.row_bytes),
                        rows_per_image: Some(size),
                    },
                },
                TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: Origin3d {
                        x: 0,
                        y: 0,
                        z: slab.z_base,
                    },
                    aspect: TextureAspect::All,
                },
                Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: slab.slab_layers,
                },
            );
            // Cada tanda (compute + copia de su slab) se envía aparte para no disparar TDR en
            // GPUs lentas o WARP, sin submits extra de copia ni esperas síncronas.
            queue.submit([encoder.finish()]);
        }
        texture
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod noise_plan_tests {
    use super::*;

    fn decode_words(bytes: &[u8]) -> [u32; NOISE_PARAMS_WORDS] {
        let mut words = [0u32; NOISE_PARAMS_WORDS];
        for (dst, chunk) in words.iter_mut().zip(bytes.chunks_exact(4)) {
            *dst = u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        words
    }

    #[test]
    fn staging_acotado_por_slab_y_reutilizado_con_erosion() {
        let high = NoisePlan::new(64, 42, false, 256).expect("plan 64³");
        assert_eq!(high.staging_bytes, 256 * 64 * u64::from(SLAB));

        let ultra = NoisePlan::new(128, 42, true, 256).expect("plan 128³ + erosión");
        assert_eq!(ultra.staging_bytes, 512 * 128 * u64::from(SLAB));

        let small = NoisePlan::new(32, 42, true, 256).expect("plan 32³ + erosión");
        assert_eq!(small.staging_bytes, 256 * 32 * u64::from(SLAB));

        for plan in [&high, &ultra, &small] {
            for slab in plan.shape.iter().chain(&plan.erosion) {
                let needed =
                    u64::from(slab.row_bytes) * u64::from(slab.size) * u64::from(slab.slab_layers);
                assert!(
                    needed <= plan.staging_bytes,
                    "slab {:?} requiere {needed} B > staging {} B",
                    slab,
                    plan.staging_bytes
                );
            }
        }
    }

    #[test]
    fn slabs_cubren_todo_el_volumen_en_orden() {
        for (shape_size, with_erosion) in [(32, true), (64, false), (128, true)] {
            let plan = NoisePlan::new(shape_size, 99, with_erosion, 256).expect("plan");
            let mut next_z = 0u32;
            for slab in &plan.shape {
                assert_eq!(slab.z_base, next_z, "shape {shape_size}³");
                assert_eq!(slab.kind, VolumeKind::Shape);
                assert!(slab.slab_layers > 0 && slab.slab_layers <= SLAB);
                assert_eq!(slab.row_bytes % ROW_ALIGN, 0);
                assert!(slab.row_bytes >= slab.size * 4);
                next_z += slab.slab_layers;
            }
            assert_eq!(next_z, shape_size, "shape {shape_size}³");

            if with_erosion {
                let mut erosion_z = 0u32;
                for slab in &plan.erosion {
                    assert_eq!(slab.z_base, erosion_z, "erosion");
                    assert_eq!(slab.size, EROSION_SIZE);
                    assert_eq!(slab.kind, VolumeKind::Erosion);
                    assert!(slab.slab_layers > 0 && slab.slab_layers <= SLAB);
                    assert_eq!(slab.row_bytes % ROW_ALIGN, 0);
                    erosion_z += slab.slab_layers;
                }
                assert_eq!(erosion_z, EROSION_SIZE);
            } else {
                assert!(plan.erosion.is_empty());
            }
        }
    }

    #[test]
    fn offsets_uniformes_alineados_y_params_empaquetados() {
        let seed = volume_seed(20_261_027);
        for align in [32, 64, 256, 512] {
            let plan = NoisePlan::new(128, seed, true, align).expect("plan alineado");
            let mut prev_offset = None;
            for slab in plan.shape.iter().chain(&plan.erosion) {
                assert_eq!(slab.params_offset % align, 0, "align={align}");
                if let Some(prev) = prev_offset {
                    assert!(
                        slab.params_offset > prev,
                        "offsets repetidos o fuera de orden"
                    );
                }
                let start = slab.params_offset as usize;
                let end = start + NOISE_PARAMS_BYTES as usize;
                assert!(end <= plan.params_bytes.len(), "align={align}");
                let decoded = decode_words(&plan.params_bytes[start..end]);
                assert_eq!(
                    decoded,
                    slab.words(),
                    "align={align}, z_base={}",
                    slab.z_base
                );
                prev_offset = Some(slab.params_offset);
            }
        }
    }

    #[test]
    fn indexado_wgsl_usa_z_local_del_slab() {
        let wgsl = include_str!("clouds_noise3d.wgsl");
        assert!(
            wgsl.contains("let index = (local_id.z * n + gid.y) * params.row_texels + gid.x;"),
            "el shader debe indexar con local_id.z dentro del staging por slab"
        );
    }

    #[test]
    fn desbordamiento_de_offset_devuelve_error() {
        let result = NoisePlan::new(128, 1, true, u32::MAX);
        assert!(result.is_err(), "se esperaba error por desbordamiento");
    }
}
