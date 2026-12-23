//! Capa 2D de nubes (ADR-010, fase A).
//!
//! * **Cámara por debajo de la capa** (lo normal: el terreno acaba en y = 780): las nubes
//!   se calculan dentro del triángulo de cielo, que sustituye al de siempre. No añaden
//!   relleno: en la HD 4600, solo mezclar una capa a pantalla completa a 720p ya cuesta
//!   ~1,25 ms.
//! * **Cámara por encima**: un disco de 32 triángulos dibujado **al final** (terreno →
//!   horizonte → cielo → agua → nubes), con mezcla alfa y sin escribir profundidad, porque
//!   desde arriba las nubes deben tapar el agua, que tampoco la escribe.

use std::time::Instant;

use vx_render::clouds::{
    weather_map, CloudConfig, CloudFrame, CloudUniform, WeatherMap, WEATHER_MAP_MIPS,
    WEATHER_MAP_SIZE,
};
use vx_render::horizon::Depth;
use vx_render::RenderError;
use wgpu::util::DeviceExt;
use wgpu::*;

use crate::DEPTH_FORMAT;

/// Lados del polígono que aproxima el disco.
const SECTORS: u16 = 32;

/// Uniform ampliado en GPU para nubes (96 B: `CloudUniform` base de 64 B + dos `vec4<f32>`).
/// Solo contiene `[f32; 4]` alineados a 16 B para compatibilidad con GL 4.3, Vulkan, DX12 y Metal.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct CloudGpuUniform {
    /// Uniform público base de 64 B (`params`, `offsets`, `sun_step`, `eye`).
    base: CloudUniform,
    /// `[base_y, top_y, shape, overcast]`. Todo ceros conserva el camino legacy exacto.
    band: [f32; 4],
    /// `[high_y, high, storm, precipitation]`.
    climate: [f32; 4],
}

/// Recursos GPU de la capa 2D.
pub(crate) struct CloudsRuntime {
    config: CloudConfig,
    /// Disco con mezcla alfa (cámara por encima de la capa).
    pipeline: RenderPipeline,
    /// Cielo con nubes (cámara por debajo); sustituye al triángulo de cielo.
    sky_pipeline: RenderPipeline,
    uniform: Buffer,
    fronts: Texture,
    front_max: Option<f32>,
    layout: BindGroupLayout,
    bindings: BindGroup,
    vertices: Buffer,
    indices: Buffer,
    /// Último frame recibido; se escribe con el ojo de la cámara al dibujar.
    frame: CloudFrame,
    /// Banda climática `[base_y, top_y, shape, overcast]` (`[0; 4]` = legacy).
    band: [f32; 4],
    /// Parámetros climáticos `[high_y, high, storm, precipitation]` (`[0; 4]` = legacy).
    climate: [f32; 4],
    /// Hay algo que dibujar (radio > 0).
    visible: bool,
    /// La cámara está por encima de la capa en este frame.
    above: bool,
}

fn clamp_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// Sanea `band` y `climate` antes de subirlos a GPU.
///
/// * `band = [base_y, top_y, shape, overcast]`: si `top_y <= base_y` o alguno no es finito,
///   anula la geometría 3D (`0, 0, 0`) pero preserva `overcast` para el modo 2D más gris.
/// * `climate = [high_y, high, storm, precipitation]`: si `high_y <= 0` o no es finito,
///   desactiva la capa alta pero preserva `storm` y `precipitation`.
fn sanitize_weather(band: [f32; 4], climate: [f32; 4]) -> ([f32; 4], [f32; 4]) {
    let [base_y, top_y, _, _] = band;
    let overcast = clamp_unit(band[3]);
    let clean_band = if base_y.is_finite() && top_y.is_finite() && top_y > base_y {
        [base_y, top_y, clamp_unit(band[2]), overcast]
    } else {
        [0.0, 0.0, 0.0, overcast]
    };

    let high_y = finite_or_zero(climate[0]);
    let storm = clamp_unit(climate[2]);
    let precipitation = clamp_unit(climate[3]);
    let clean_climate = if high_y > 0.0 {
        [high_y, clamp_unit(climate[1]), storm, precipitation]
    } else {
        [0.0, 0.0, storm, precipitation]
    };

    (clean_band, clean_climate)
}

/// Datos para el log de arranque.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CloudsInfo {
    pub texture_bytes: u64,
    pub generate_ms: f32,
}

impl CloudsRuntime {
    pub(crate) fn new(
        device: &Device,
        queue: &Queue,
        format: TextureFormat,
        camera_layout: &BindGroupLayout,
        depth: Depth,
        quality: bool,
        config: CloudConfig,
    ) -> Result<(Self, CloudsInfo), RenderError> {
        let start = Instant::now();
        let map = weather_map(config.seed);
        let generate_ms = start.elapsed().as_secs_f32() * 1000.0;
        let texture = upload_map(device, queue, &map)?;
        let view = texture.create_view(&TextureViewDescriptor::default());
        // Trilineal sobre los mips; sin anisotropía para no depender de la extensión en GL.
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("clouds weather"),
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            address_mode_w: AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Linear,
            lod_min_clamp: 0.0,
            lod_max_clamp: (WEATHER_MAP_MIPS - 1) as f32,
            ..Default::default()
        });
        let initial = CloudFrame {
            light_direction: vx_render::atmosphere::SUN_DIRECTION,
            offsets: [0.0; 4],
            coverage: 0.5,
            radius: 0.0,
        };
        let uniform_data = CloudGpuUniform {
            base: config
                .uniform(&initial, [0.0; 3])
                .map_err(|error| RenderError::Other(format!("nubes: {error}")))?,
            band: [0.0; 4],
            climate: [0.0; 4],
        };
        let uniform = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("clouds uniform"),
            contents: bytemuck::bytes_of(&uniform_data),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let side = vx_render::clouds::FRONT_SIDE as u32;
        let fronts = device.create_texture(&TextureDescriptor {
            label: Some("frentes regionales"),
            size: Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rg8Unorm,
            usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let front_view = fronts.create_view(&Default::default());
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("clouds"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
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
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    count: None,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: ShaderStages::FRAGMENT,
                    count: None,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                },
            ],
        });
        let bindings = device.create_bind_group(&BindGroupDescriptor {
            label: Some("clouds"),
            layout: &layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&sampler),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&front_view),
                },
            ],
        });
        let (pipeline, sky_pipeline) =
            create_pipelines(device, format, camera_layout, &layout, depth, quality);
        let (vertices, indices) = disc(device);
        Ok((
            Self {
                config,
                pipeline,
                sky_pipeline,
                uniform,
                fronts,
                front_max: None,
                layout,
                bindings,
                vertices,
                indices,
                frame: initial,
                band: [0.0; 4],
                climate: [0.0; 4],
                visible: false,
                above: false,
            },
            CloudsInfo {
                texture_bytes: map.bytes(),
                generate_ms,
            },
        ))
    }

    /// Layout del grupo 1 (uniform + mapa de clima), compartido con el raymarch volumétrico.
    pub(crate) fn bind_group_layout(&self) -> &BindGroupLayout {
        &self.layout
    }

    /// Grupo 1 de la capa 2D, reutilizado sin copias por el raymarch volumétrico.
    pub(crate) fn bind_group(&self) -> &BindGroup {
        &self.bindings
    }

    /// Guarda viento, cobertura y radio del frame (se validan ya, se escriben al dibujar).
    pub(crate) fn set_frame(&mut self, frame: CloudFrame) -> Result<(), RenderError> {
        self.config
            .uniform(&frame, [0.0; 3])
            .map_err(|error| RenderError::Other(format!("nubes: {error}")))?;
        self.frame = frame;
        Ok(())
    }

    /// Fija la banda climática `[base_y, top_y, shape, overcast]` y los parámetros
    /// `[high_y, high, storm, precipitation]` del frame antes de llamar a [`Self::write`].
    ///
    /// `[0.0; 4]` en ambos vectores conserva el comportamiento legacy exacto.
    pub(crate) fn set_weather(&mut self, band: [f32; 4], climate: [f32; 4]) {
        let (clean_band, clean_climate) = sanitize_weather(band, climate);
        self.band = clean_band;
        self.climate = clean_climate;
    }

    pub(crate) fn set_fronts(
        &mut self,
        queue: &Queue,
        map: Option<vx_render::clouds::FrontMap<'_>>,
    ) {
        self.front_max = map.map(|f| clamp_unit(f.max_coverage));
        if let Some(pixels) = map.and_then(|f| f.pixels) {
            let size = self.fronts.size();
            if pixels.len() != (size.width * size.height) as usize {
                self.front_max = None;
                return;
            }
            queue.write_texture(
                self.fronts.as_image_copy(),
                bytemuck::cast_slice(pixels),
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * 2),
                    rows_per_image: None,
                },
                size,
            );
        }
    }

    /// El modo de altura fija conserva la ruta original. En Clásico el volumen
    /// y las capas proyectadas son independientes, incluso con cobertura cero.
    pub(crate) fn needs_volume(&self) -> bool {
        needs_volume(
            self.band,
            self.climate,
            effective_coverage(self.frame.coverage, self.front_max),
        )
    }

    /// Indica si solo hay capa alta proyectada sin volumen ni capa baja lejana,
    /// incluyendo `front_max` en la cobertura efectiva y respetando los umbrales
    /// de `fs_volumetric` y `high_active`.
    pub(crate) fn high_only(&self) -> bool {
        high_only(
            self.band,
            self.climate,
            self.frame.coverage,
            self.front_max,
            self.config.opacity,
        )
    }

    /// Escribe el uniform con el ojo de la cámara de este frame.
    pub(crate) fn write(&mut self, queue: &Queue, eye: [f32; 3]) {
        match self.config.uniform(&self.frame, eye) {
            Ok(mut uniform) => {
                // Dos componentes reservados del uniform privado. El contrato público no cambia.
                if let Some(coverage) = self.front_max {
                    uniform.sun_step[3] = vx_render::clouds::FRONT_STEP as f32;
                    uniform.eye[3] = coverage;
                }
                let gpu_uniform = CloudGpuUniform {
                    base: uniform,
                    band: self.band,
                    climate: self.climate,
                };
                queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&gpu_uniform));
                self.visible = uniform.params[1] > 0.0;
                self.above = eye[1] >= self.config.altitude;
            }
            // Un ojo no finito no dibuja nubes en este frame.
            Err(_) => self.visible = false,
        }
    }

    /// Indica si este frame usará el cielo con nubes (cámara por debajo de la capa).
    pub(crate) fn draws_sky(&self) -> bool {
        !self.above
    }

    /// Indica si este frame dibujará el disco de nubes (cámara por encima y radio > 0).
    pub(crate) fn draws_disc(&self) -> bool {
        self.visible && self.above
    }

    /// Con la cámara por debajo de la capa dibuja el cielo con nubes y devuelve `true`; el
    /// llamador omite entonces el triángulo de cielo normal.
    pub(crate) fn draw_sky(&self, pass: &mut RenderPass<'_>, camera: &BindGroup) -> bool {
        if self.above {
            return false;
        }
        pass.set_pipeline(&self.sky_pipeline);
        pass.set_bind_group(0, camera, &[]);
        pass.set_bind_group(1, &self.bindings, &[]);
        pass.draw(0..3, 0..1);
        true
    }

    /// Disco con la cámara por encima de la capa: un draw, o ninguno con radio 0.
    pub(crate) fn draw(&self, pass: &mut RenderPass<'_>, camera: &BindGroup) -> u32 {
        if !self.visible || !self.above {
            return 0;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, camera, &[]);
        pass.set_bind_group(1, &self.bindings, &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_index_buffer(self.indices.slice(..), IndexFormat::Uint16);
        pass.draw_indexed(0..u32::from(SECTORS) * 3, 0, 0..1);
        1
    }
}

/// Sube los diez niveles del mapa. En GL, un nivel sin subir deja la textura incompleta y
/// el driver devuelve ceros sin avisar: se comprueba que la cadena esté entera.
fn upload_map(device: &Device, queue: &Queue, map: &WeatherMap) -> Result<Texture, RenderError> {
    if map.size != WEATHER_MAP_SIZE || map.levels.len() != WEATHER_MAP_MIPS as usize {
        return Err(RenderError::Other(format!(
            "nubes: mapa de clima de {} texeles y {} niveles",
            map.size,
            map.levels.len()
        )));
    }
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("clouds weather"),
        size: Extent3d {
            width: WEATHER_MAP_SIZE,
            height: WEATHER_MAP_SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: WEATHER_MAP_MIPS,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, data) in map.levels.iter().enumerate() {
        let side = (WEATHER_MAP_SIZE >> level).max(1);
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            data,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(side * 4),
                rows_per_image: None,
            },
            Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
        );
    }
    Ok(texture)
}

/// Disco unitario: centro + `SECTORS` vértices del borde, en abanico como lista.
fn disc(device: &Device) -> (Buffer, Buffer) {
    // Los vértices del borde salen de rotar (1, 0) con un paso fijo en f64: sin depender
    // de la libm de f32 y con un error despreciable para 32 lados.
    let step = std::f64::consts::TAU / f64::from(SECTORS);
    let mut points: Vec<[f32; 2]> = vec![[0.0, 0.0]];
    points.extend((0..SECTORS).map(|index| {
        let angle = step * f64::from(index);
        [angle.cos() as f32, angle.sin() as f32]
    }));
    let indices: Vec<u16> = (0..SECTORS)
        .flat_map(|index| [0, 1 + index, 1 + (index + 1) % SECTORS])
        .collect();
    let vertices = device.create_buffer_init(&util::BufferInitDescriptor {
        label: Some("clouds disc"),
        contents: bytemuck::cast_slice(&points),
        usage: BufferUsages::VERTEX,
    });
    let indices = device.create_buffer_init(&util::BufferInitDescriptor {
        label: Some("clouds disc indices"),
        contents: bytemuck::cast_slice(&indices),
        usage: BufferUsages::INDEX,
    });
    (vertices, indices)
}

fn create_pipelines(
    device: &Device,
    format: TextureFormat,
    camera_layout: &BindGroupLayout,
    layout: &BindGroupLayout,
    depth: Depth,
    quality: bool,
) -> (RenderPipeline, RenderPipeline) {
    // El cielo de base y el acabado son los mismos que los del triángulo de cielo de cada
    // ruta, para que el borde entre cielo con nubes y niebla siga sin costura.
    let (extra, sky, post) = if quality {
        (
            include_str!("quality.wgsl"),
            "sky_color_quality(direction)",
            "if quality_on(QUALITY_TONEMAP) { color = tonemap_shoulder(color); }\nif quality_on(QUALITY_DITHER) { color = apply_dither_fast(color, pixel.xy); }",
        )
    } else {
        ("", "sky_color(direction)", "")
    };
    let source = format!(
        "const SKY_DEPTH: f32 = {:.1};\n{}\n{extra}\nfn sky_base(direction: vec3<f32>) -> vec3<f32> {{
            return {sky};
        }}
        fn finish_clouds(rgb: vec3<f32>, pixel: vec4<f32>) -> vec3<f32> {{
            var color = rgb;
            {post}
            return color;
        }}\n{}\n{}",
        depth.clear(),
        include_str!("atmosphere_common.wgsl"),
        include_str!("clouds_common.wgsl"),
        include_str!("clouds_layer.wgsl")
    );
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("clouds_layer.wgsl"),
        source: ShaderSource::Wgsl(source.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("clouds"),
        bind_group_layouts: &[Some(camera_layout), Some(layout)],
        immediate_size: 0,
    });
    let attributes = vertex_attr_array![0 => Float32x2];
    let disc = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("clouds"),
        layout: Some(&pipeline_layout),
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(VertexBufferLayout {
                array_stride: 8,
                step_mode: VertexStepMode::Vertex,
                attributes: &attributes,
            })],
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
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
    // Mismo contrato que el triángulo de cielo: z del clear, `Equal`, sin escribir profundidad.
    let sky = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("clouds-sky"),
        layout: Some(&pipeline_layout),
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs_sky"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(CompareFunction::Equal),
            stencil: StencilState::default(),
            bias: DepthBiasState::default(),
        }),
        multisample: MultisampleState::default(),
        fragment: Some(FragmentState {
            module: &shader,
            entry_point: Some("fs_sky"),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    (disc, sky)
}

#[cfg(test)]
mod tests;

fn effective_coverage(coverage: f32, front_max: Option<f32>) -> f32 {
    coverage.max(front_max.unwrap_or_default())
}

fn high_active(climate: [f32; 4]) -> bool {
    climate[0] > 0.0 && climate[1] > 0.001
}

fn needs_volume(band: [f32; 4], climate: [f32; 4], coverage: f32) -> bool {
    // Mismos umbrales que fs_volumetric y high_active en WGSL.
    band[1] <= band[0] || coverage > 0.001 || high_active(climate)
}

fn high_only(
    band: [f32; 4],
    climate: [f32; 4],
    coverage: f32,
    front_max: Option<f32>,
    opacity: f32,
) -> bool {
    // Mismos umbrales que fs_volumetric y high_active; conserva la ruta original en altura fija.
    band[1] > band[0]
        && high_active(climate)
        && !(effective_coverage(coverage, front_max) > 0.001 && opacity > 0.001)
}

#[cfg(test)]
mod weather_tests {
    #[test]
    fn el_cielo_vacio_omite_todos_los_pases_sin_perder_las_capas_altas() {
        let band = [1384.0, 1834.0, 0.6, 0.0];
        assert!(!super::needs_volume(band, [0.0; 4], 0.0));
        assert!(super::needs_volume(band, [0.0; 4], 0.4));
        assert!(super::needs_volume(band, [8384.0, 0.85, 0.0, 0.0], 0.0));
        assert!(super::needs_volume([0.0; 4], [0.0; 4], 0.0));
    }

    #[test]
    fn high_only_respeta_banda_umbrales_opacidad_y_front_max() {
        let band = [1384.0, 1834.0, 0.6, 0.0];
        let cirrus = [8384.0, 0.85, 0.0, 0.0];
        let altostratus = [3384.0, 0.002, 0.0, 0.0];

        // Solo capas altas válidas en banda climática activa.
        assert!(super::high_only(band, cirrus, 0.0, None, 0.92));
        assert!(super::needs_volume(
            band,
            cirrus,
            super::effective_coverage(0.0, None)
        ));
        assert!(super::high_only(band, altostratus, 0.0, None, 0.92));

        // Cobertura baja o front_max en o por debajo de 0.001 sigue siendo solo altas.
        assert!(super::high_only(band, cirrus, 0.001, Some(0.001), 0.92));
        // Cualquier cobertura efectiva > 0.001 con opacidad > 0.001 vuelve al raymarch.
        assert!(!super::high_only(band, cirrus, 0.002, None, 0.92));
        assert!(!super::high_only(band, cirrus, 0.0, Some(0.002), 0.92));
        assert!(!super::high_only(band, cirrus, 0.0, Some(0.35), 0.92));

        // Opacidad <= 0.001 desactiva la capa baja en fs_volumetric pero no eval_high_layer.
        assert!(super::high_only(band, cirrus, 0.4, Some(0.8), 0.0));
        assert!(super::high_only(band, cirrus, 0.4, None, 0.001));
        assert!(!super::high_only(band, cirrus, 0.4, None, 0.002));

        // Clima alto inactivo o justo en el umbral.
        assert!(!super::high_only(band, [0.0; 4], 0.0, None, 0.92));
        assert!(!super::high_only(
            band,
            [0.0, 0.85, 0.0, 0.0],
            0.0,
            None,
            0.92
        ));
        assert!(!super::high_only(
            band,
            [8384.0, 0.001, 0.0, 0.0],
            0.0,
            None,
            0.92
        ));

        // Modo de altura fija (legacy): conserva la ruta original.
        assert!(!super::high_only([0.0; 4], cirrus, 0.0, None, 0.92));
        assert!(!super::high_only(
            [1200.0, 1200.0, 0.0, 0.0],
            cirrus,
            0.0,
            None,
            0.92
        ));
        // Sobrecarga, tormenta o precipitación no crean nubes bajas por sí mismas.
        assert!(super::high_only(
            [1384.0, 1834.0, 0.6, 0.9],
            [8384.0, 0.6, 0.7, 0.5],
            0.0,
            None,
            0.92
        ));
    }

    use super::{sanitize_weather, CloudGpuUniform};
    use std::mem::{align_of, offset_of, size_of};
    use vx_render::clouds::CloudUniform;

    #[test]
    fn gpu_uniform_preserves_base_layout_and_adds_two_vec4() {
        assert_eq!(size_of::<CloudUniform>(), 64);
        assert_eq!(size_of::<CloudGpuUniform>(), 96);
        assert_eq!(align_of::<CloudGpuUniform>(), 4);
        assert_eq!(size_of::<CloudGpuUniform>() % 16, 0);
        assert_eq!(offset_of!(CloudGpuUniform, base), 0);
        assert_eq!(offset_of!(CloudGpuUniform, band), 64);
        assert_eq!(offset_of!(CloudGpuUniform, climate), 80);

        let base = CloudUniform {
            params: [800.0, 4096.0, 0.5, 0.92],
            offsets: [0.1, 0.2, 0.3, 0.4],
            sun_step: [0.01, -0.02, 1.0, 0.0],
            eye: [12.0, 384.0, -34.0, 0.0],
        };
        let wrapped = CloudGpuUniform {
            base,
            band: [1384.0, 1784.0, 0.6, 0.15],
            climate: [8384.0, 0.7, 0.25, 0.1],
        };
        let bytes = bytemuck::bytes_of(&wrapped);
        assert_eq!(
            &bytes[..64],
            bytemuck::bytes_of(&base),
            "los primeros 64 B deben coincidir con CloudUniform"
        );
        assert_eq!(
            bytemuck::cast_slice::<u8, f32>(&bytes[64..80]),
            wrapped.band.as_slice()
        );
        assert_eq!(
            bytemuck::cast_slice::<u8, f32>(&bytes[80..96]),
            wrapped.climate.as_slice()
        );
    }

    #[test]
    fn sanitize_weather_preserves_legacy_2d_and_3d_bands() {
        assert_eq!(sanitize_weather([0.0; 4], [0.0; 4]), ([0.0; 4], [0.0; 4]));

        let (band_2d, clim_2d) = sanitize_weather([0.0, 0.0, 0.0, 0.75], [0.0; 4]);
        assert_eq!(band_2d, [0.0, 0.0, 0.0, 0.75]);
        assert_eq!(clim_2d, [0.0; 4]);

        let presets = [
            ([634.0, 834.0, 0.0, 0.6], [3384.0, 0.8, 0.0, 0.0]),
            ([1084.0, 1384.0, 0.30, 0.4], [0.0, 0.0, 0.0, 0.0]),
            ([1384.0, 1784.0, 0.6, 0.1], [8384.0, 0.6, 0.0, 0.0]),
            ([1034.0, 1434.0, 0.15, 0.95], [0.0, 0.0, 0.3, 0.8]),
            ([1184.0, 1984.0, 1.0, 0.9], [0.0, 0.0, 1.0, 1.0]),
        ];
        for (band, climate) in presets {
            assert_eq!(
                sanitize_weather(band, climate),
                (band, climate),
                "preset {band:?} / {climate:?}"
            );
        }
    }

    #[test]
    fn sanitize_weather_clamps_and_rejects_invalid_spans() {
        let (band, climate) =
            sanitize_weather([1200.0, 1000.0, f32::NAN, 1.8], [-100.0, 0.9, 1.4, -0.3]);
        assert_eq!(band, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(climate, [0.0, 0.0, 1.0, 0.0]);

        let (band_nan, climate_inf) = sanitize_weather(
            [f32::INFINITY, 900.0, -0.2, f32::NEG_INFINITY],
            [f32::INFINITY, 0.5, f32::NAN, 2.0],
        );
        assert_eq!(band_nan, [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(climate_inf, [0.0, 0.0, 0.0, 1.0]);
    }
}
