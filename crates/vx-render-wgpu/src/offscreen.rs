//! Render fuera de pantalla para evidencia reproducible (F7-P4).
//!
//! Expone una sola pasada que usa EXACTAMENTE el pipeline de producción (legacy de 8 B o
//! iluminado de 12 B), el mismo atlas, los mismos orígenes y la misma grabación que el
//! backend con ventana. No es un segundo renderizador: es el camino real sin swapchain.
//!
//! Pensado para ejemplos y revisión visual: devuelve RGBA8 sRGB y no espera a la GPU en
//! ningún bucle de producción (solo durante la lectura de la evidencia).

use std::collections::HashMap;
use std::sync::mpsc;

use vx_render::atmosphere::{sanitize_camera, AtmosphereConfig};
use vx_render::emissive::EmissiveTable;
use vx_render::lights::{DynamicLight, LightsConfig, SECTION_UNIFORM_BYTES};
use vx_render::lit_vertex::LitVertex;
use vx_render::occlusion::OcclusionVolume;
use vx_render::{Camera, MeshVertex, RenderError, SectionKey};
use wgpu::*;

use crate::atmosphere::AtmosphereRuntime;
use crate::lights::LightsRuntime;
use crate::origins::{Origins, ORIGIN_USAGE};
use crate::texture_source::TextureSource;
use crate::water_render::{WaterPipelineOptions, WaterRuntime};
use crate::{
    create_depth_view, draw_world, draw_world_with_atmosphere, draw_world_with_lights,
    draw_world_with_lights_atmosphere, foliage, upload_section_gpu, upload_section_lit_scaled_gpu,
    world_pipeline, BlockAtlas, DrawScene, GpuSection, WaterPass,
};

/// Formato del target fuera de pantalla: el mismo sRGB que la swapchain.
pub const TARGET_FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;

/// Renderiza una sección legacy (8 B) fuera de pantalla y devuelve RGBA8.
#[allow(clippy::too_many_arguments)]
pub fn render_legacy(
    width: u32,
    height: u32,
    key: SectionKey,
    vertices: &[MeshVertex],
    indices: &[u32],
    camera: Camera,
    source: &TextureSource,
) -> Result<Vec<u8>, RenderError> {
    render(
        Geometry::Legacy(vertices),
        width,
        height,
        key,
        indices,
        camera,
        source,
    )
}

/// Renderiza una sección iluminada (12 B) fuera de pantalla y devuelve RGBA8.
#[allow(clippy::too_many_arguments)]
pub fn render_lit(
    width: u32,
    height: u32,
    key: SectionKey,
    vertices: &[LitVertex],
    indices: &[u32],
    camera: Camera,
    source: &TextureSource,
) -> Result<Vec<u8>, RenderError> {
    render_lit_scaled(width, height, key, vertices, indices, 1.0, camera, source)
}

/// Igual que [`render_lit`], pero subiendo la sección con escala `scale` en `origin.w`.
#[allow(clippy::too_many_arguments)]
pub fn render_lit_scaled(
    width: u32,
    height: u32,
    key: SectionKey,
    vertices: &[LitVertex],
    indices: &[u32],
    scale: f32,
    camera: Camera,
    source: &TextureSource,
) -> Result<Vec<u8>, RenderError> {
    render_with_atmosphere(
        Geometry::Lit(vertices),
        width,
        height,
        key,
        indices,
        scale,
        camera,
        source,
        None,
        0.0,
        None,
    )
}

/// Renderiza una sección iluminada con el cielo procedural y la niebla reales de P7.
#[allow(clippy::too_many_arguments)]
pub fn render_lit_atmosphere(
    width: u32,
    height: u32,
    key: SectionKey,
    vertices: &[LitVertex],
    indices: &[u32],
    camera: Camera,
    source: &TextureSource,
    atmosphere: AtmosphereConfig,
) -> Result<Vec<u8>, RenderError> {
    render_lit_atmosphere_scaled(
        width, height, key, vertices, indices, 1.0, camera, source, atmosphere,
    )
}

/// Igual que [`render_lit_atmosphere`], con escala explícita `scale` en `origin.w`.
#[allow(clippy::too_many_arguments)]
pub fn render_lit_atmosphere_scaled(
    width: u32,
    height: u32,
    key: SectionKey,
    vertices: &[LitVertex],
    indices: &[u32],
    scale: f32,
    camera: Camera,
    source: &TextureSource,
    atmosphere: AtmosphereConfig,
) -> Result<Vec<u8>, RenderError> {
    render_with_atmosphere(
        Geometry::Lit(vertices),
        width,
        height,
        key,
        indices,
        scale,
        camera,
        source,
        Some(atmosphere),
        0.0,
        None,
    )
}

/// Igual que [render_lit_atmosphere], con el tiempo de render explícito.
///
/// P9: solo lo consume el parpadeo determinista de la antorcha (mejora torch); con la
/// mejora apagada el tiempo no se lee. Sirve para comprobar que el parpadeo es función
/// del tiempo (mismo t = misma imagen) y no del azar del proceso.
#[allow(clippy::too_many_arguments)]
pub fn render_lit_atmosphere_at_time(
    width: u32,
    height: u32,
    key: SectionKey,
    vertices: &[LitVertex],
    indices: &[u32],
    camera: Camera,
    source: &TextureSource,
    atmosphere: AtmosphereConfig,
    time_seconds: f32,
) -> Result<Vec<u8>, RenderError> {
    render_with_atmosphere(
        Geometry::Lit(vertices),
        width,
        height,
        key,
        indices,
        1.0,
        camera,
        source,
        Some(atmosphere),
        time_seconds,
        None,
    )
}

/// Igual que [render_lit_atmosphere_at_time] más una malla de agua (F9) sobre la misma sección:
/// recorre el pipeline de producción (terreno → cielo → agua). Sirve para fixtures y pruebas.
#[allow(clippy::too_many_arguments)]
pub fn render_lit_atmosphere_water(
    width: u32,
    height: u32,
    key: SectionKey,
    vertices: &[LitVertex],
    indices: &[u32],
    water_vertices: &[LitVertex],
    water_indices: &[u32],
    camera: Camera,
    source: &TextureSource,
    atmosphere: AtmosphereConfig,
    time_seconds: f32,
) -> Result<Vec<u8>, RenderError> {
    render_with_atmosphere(
        Geometry::Lit(vertices),
        width,
        height,
        key,
        indices,
        1.0,
        camera,
        source,
        Some(atmosphere),
        time_seconds,
        Some((water_vertices, water_indices)),
    )
}

/// Una sección ya convertida a vértices iluminados para el render fuera de pantalla.
#[derive(Clone, Copy)]
pub struct LitSection<'a> {
    /// Identificador de la sección.
    pub key: SectionKey,
    /// Vértices de 12 B.
    pub vertices: &'a [LitVertex],
    /// Índices.
    pub indices: &'a [u32],
}

/// Sección iluminada con escala explícita (`origin.w`) para el render fuera de pantalla.
#[derive(Clone, Copy)]
pub struct ScaledLitSection<'a> {
    /// Identificador de la sección (coordenada base en bloques de 32).
    pub key: SectionKey,
    /// Vértices de 12 B.
    pub vertices: &'a [LitVertex],
    /// Índices.
    pub indices: &'a [u32],
    /// Escala de celda gruesa en `origin.w` (`1.0` = detalle; `> 1.0` = LOD).
    pub scale: f32,
}

impl<'a> From<LitSection<'a>> for ScaledLitSection<'a> {
    fn from(section: LitSection<'a>) -> Self {
        Self {
            key: section.key,
            vertices: section.vertices,
            indices: section.indices,
            scale: 1.0,
        }
    }
}

enum Geometry<'a> {
    Legacy(&'a [MeshVertex]),
    Lit(&'a [LitVertex]),
}

#[allow(clippy::too_many_arguments)]
fn render(
    geometry: Geometry<'_>,
    width: u32,
    height: u32,
    key: SectionKey,
    indices: &[u32],
    camera: Camera,
    source: &TextureSource,
) -> Result<Vec<u8>, RenderError> {
    render_with_atmosphere(
        geometry, width, height, key, indices, 1.0, camera, source, None, 0.0, None,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_with_atmosphere(
    geometry: Geometry<'_>,
    width: u32,
    height: u32,
    key: SectionKey,
    indices: &[u32],
    scale: f32,
    camera: Camera,
    source: &TextureSource,
    atmosphere: Option<AtmosphereConfig>,
    time_seconds: f32,
    water: Option<(&[LitVertex], &[u32])>,
) -> Result<Vec<u8>, RenderError> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err(RenderError::Other(format!(
            "offscreen: escala de sección inválida {scale:?}"
        )));
    }
    let (width, height) = (width.max(1), height.max(1));
    let (device, queue) = device()?;
    let map = vx_core::tex::TileMap::new();
    let limits = device.limits();
    let atlas = match source {
        TextureSource::Classic => BlockAtlas::new(&device, &queue, &limits)?,
        other => BlockAtlas::new_with_source(&device, &queue, &limits, other)?,
    };
    if matches!(source, TextureSource::Classic) {
        foliage::upload(&queue, &atlas.texture, &map)?;
    } else {
        foliage::upload_chain(&queue, &atlas.texture, &source.auxiliary(&map)?)?;
    }
    // F8-P6.3: capas de cultivo (detrás de la hierba; ningún test previo las usa).
    crate::crops_render::upload_textures(&queue, &atlas.texture)?;
    let lit = matches!(geometry, Geometry::Lit(_));
    let camera = if atmosphere.is_some() {
        sanitize_camera(camera)
    } else {
        camera
    };
    // F7-P9: la calidad pide su pipeline propio; sin bits se usa el de P7/P8 tal cual.
    let quality = atmosphere.is_some_and(|config| config.quality_flags != 0);
    let world = if quality {
        world_pipeline::create_lit_atmosphere_quality(&device, TARGET_FORMAT, &atlas.layout)
    } else if atmosphere.is_some() {
        world_pipeline::create_lit_atmosphere(&device, TARGET_FORMAT, &atlas.layout)
    } else if lit {
        world_pipeline::create_lit(&device, TARGET_FORMAT, &atlas.layout)
    } else {
        world_pipeline::create(&device, TARGET_FORMAT, &atlas.layout)
    };
    let atmosphere_runtime = match atmosphere {
        Some(config) => Some(AtmosphereRuntime::new(&device, config)?),
        None => None,
    };
    let (camera_buf, camera_bg) = if let Some(runtime) = atmosphere_runtime.as_ref() {
        if world.quality {
            world_pipeline::camera_bind_group_atmosphere_quality(
                &device,
                &world.camera_layout,
                runtime.params(),
                runtime.frame(),
                runtime.quality(),
                runtime.emissive(),
            )
        } else {
            world_pipeline::camera_bind_group_atmosphere(
                &device,
                &world.camera_layout,
                runtime.params(),
                runtime.frame(),
                runtime.emissive(),
            )
        }
    } else {
        world_pipeline::camera_bind_group(&device, &world.camera_layout)
    };
    let mut origins = Origins::new(&device, &world.section_layout, ORIGIN_USAGE);
    let mut sections: HashMap<SectionKey, GpuSection> = HashMap::new();
    let layout = world.pipeline.get_bind_group_layout(1);
    match geometry {
        Geometry::Legacy(vertices) => upload_section_gpu(
            &device,
            &queue,
            &mut origins,
            &mut sections,
            &layout,
            key,
            vertices,
            indices,
        ),
        Geometry::Lit(vertices) => upload_section_lit_scaled_gpu(
            &device,
            &queue,
            &mut origins,
            &mut sections,
            &layout,
            key,
            vertices,
            indices,
            scale,
        ),
    }
    let mut water_runtime = match water {
        Some((vertices, water_indices)) if atmosphere_runtime.is_some() => {
            let mut runtime = WaterRuntime::new_configured(
                &device,
                TARGET_FORMAT,
                &world.camera_layout,
                &world.section_layout,
                &atlas.layout,
                WaterPipelineOptions {
                    binding_bytes: 16,
                    depth: vx_render::horizon::Depth::Standard,
                    quality,
                },
            );
            runtime.upload(&device, &queue, key, vertices, water_indices)?;
            Some(runtime)
        }
        Some(_) => {
            return Err(RenderError::Other(
                "offscreen: el agua necesita la atmósfera de P7".into(),
            ))
        }
        None => None,
    };
    queue.write_buffer(&camera_buf, 0, bytemuck::cast_slice(&[camera.view_proj]));
    if let Some(runtime) = atmosphere_runtime.as_ref() {
        runtime.write_frame(&queue, camera, (width, height), time_seconds);
    }

    let color = device.create_texture(&TextureDescriptor {
        label: Some("p4-offscreen-color"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TARGET_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let color_view = color.create_view(&TextureViewDescriptor::default());
    let depth = create_depth_view(&device, width, height);
    let row_bytes = width * 4;
    let padded_row =
        row_bytes.div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("p4-offscreen-readback"),
        size: u64::from(padded_row) * u64::from(height),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("p4-offscreen-frame"),
    });
    {
        let scene = DrawScene {
            pipeline: &world.pipeline,
            camera_bg: &camera_bg,
            blocks_bg: &atlas.bind_group,
            origins_bg: origins.bind_group(),
            sections: crate::DrawSections::Flat(&sections),
        };
        if atmosphere_runtime.is_some() {
            let sky = world
                .sky_pipeline
                .as_ref()
                .ok_or_else(|| RenderError::Other("offscreen: falta pipeline de cielo".into()))?;
            draw_world_with_atmosphere(
                &mut encoder,
                &color_view,
                &depth,
                &scene,
                &camera,
                None,
                sky,
                water_runtime.as_mut().map(|runtime| WaterPass {
                    runtime,
                    eye: camera.eye,
                }),
            );
        } else {
            draw_world(&mut encoder, &color_view, &depth, &scene, &camera, None);
        }
    }
    encoder.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            texture: &color,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        TexelCopyBufferInfo {
            buffer: &readback,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(height),
            },
        },
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let data = map_read(&device, &readback)?;
    let mut pixels = vec![0u8; (row_bytes * height) as usize];
    for row in 0..height as usize {
        let source = row * padded_row as usize;
        let destination = row * row_bytes as usize;
        pixels[destination..destination + row_bytes as usize]
            .copy_from_slice(&data[source..source + row_bytes as usize]);
    }
    Ok(pixels)
}

/// Renderiza varias secciones iluminadas con **luces dinámicas** usando el pipeline de
/// producción, el mismo draw_world_with_lights (grupo 3) y el mismo camino de
/// selección/updates que el backend con ventana. Devuelve RGBA8.
///
/// lights se valida y trunca igual que en el juego; config.per_section fija el tier.
/// Es evidencia reproducible: no crea un segundo renderizador ni un UBO paralelo.
#[allow(clippy::too_many_arguments)]
pub fn render_lit_scene_with_lights(
    width: u32,
    height: u32,
    sections_in: &[LitSection<'_>],
    camera: Camera,
    source: &TextureSource,
    lights: &[DynamicLight],
    config: LightsConfig,
) -> Result<Vec<u8>, RenderError> {
    let scaled: Vec<ScaledLitSection<'_>> = sections_in.iter().copied().map(Into::into).collect();
    render_lit_scene_with_lights_internal(
        width, height, &scaled, camera, source, lights, config, None, 0.0, None, None, None,
    )
}

/// Igual que [`render_lit_scene_with_lights`], pero activa el cielo y la niebla de P7.
#[allow(clippy::too_many_arguments)]
pub fn render_lit_scene_with_lights_atmosphere(
    width: u32,
    height: u32,
    sections_in: &[LitSection<'_>],
    camera: Camera,
    source: &TextureSource,
    lights: &[DynamicLight],
    config: LightsConfig,
    atmosphere: AtmosphereConfig,
) -> Result<Vec<u8>, RenderError> {
    let scaled: Vec<ScaledLitSection<'_>> = sections_in.iter().copied().map(Into::into).collect();
    render_lit_scene_with_lights_atmosphere_scaled(
        width, height, &scaled, camera, source, lights, config, atmosphere,
    )
}

/// Igual que [`render_lit_scene_with_lights_atmosphere`], aceptando secciones con escala
/// explícita (`origin.w`).
#[allow(clippy::too_many_arguments)]
pub fn render_lit_scene_with_lights_atmosphere_scaled(
    width: u32,
    height: u32,
    sections_in: &[ScaledLitSection<'_>],
    camera: Camera,
    source: &TextureSource,
    lights: &[DynamicLight],
    config: LightsConfig,
    atmosphere: AtmosphereConfig,
) -> Result<Vec<u8>, RenderError> {
    render_lit_scene_with_lights_internal(
        width,
        height,
        sections_in,
        camera,
        source,
        lights,
        config,
        Some(atmosphere),
        0.0,
        None,
        None,
        None,
    )
}

/// Igual que [render_lit_scene_with_lights_atmosphere], con el tiempo de render explícito.
///
/// P9: el tiempo solo alimenta el parpadeo determinista de la antorcha; se expone para
/// que la evidencia y las pruebas puedan fijarlo (mismo t = misma imagen).
#[allow(clippy::too_many_arguments)]
pub fn render_lit_scene_with_lights_atmosphere_at_time(
    width: u32,
    height: u32,
    sections_in: &[LitSection<'_>],
    camera: Camera,
    source: &TextureSource,
    lights: &[DynamicLight],
    config: LightsConfig,
    atmosphere: AtmosphereConfig,
    time_seconds: f32,
) -> Result<Vec<u8>, RenderError> {
    let scaled: Vec<ScaledLitSection<'_>> = sections_in.iter().copied().map(Into::into).collect();
    render_lit_scene_with_lights_internal(
        width,
        height,
        &scaled,
        camera,
        source,
        lights,
        config,
        Some(atmosphere),
        time_seconds,
        None,
        None,
        None,
    )
}

/// Igual que [`render_lit_scene_with_lights_atmosphere_at_time`] más **agua en varias
/// secciones** (F13-P6a): sube cada malla de agua con el mismo `WaterRuntime` del juego
/// (que ya indexa por `SectionKey`) y la dibuja en el mismo pase transparente de F9.
///
/// Es aditivo: sin `water_sections` el camino es byte a byte el de siempre, y las pruebas de
/// agua de F9 siguen usando la variante de una sección.
#[allow(clippy::too_many_arguments)]
pub fn render_lit_scene_with_lights_atmosphere_water(
    width: u32,
    height: u32,
    sections_in: &[LitSection<'_>],
    water_sections: &[LitSection<'_>],
    camera: Camera,
    source: &TextureSource,
    lights: &[DynamicLight],
    config: LightsConfig,
    atmosphere: AtmosphereConfig,
    time_seconds: f32,
) -> Result<Vec<u8>, RenderError> {
    let scaled: Vec<ScaledLitSection<'_>> = sections_in.iter().copied().map(Into::into).collect();
    render_lit_scene_with_lights_internal(
        width,
        height,
        &scaled,
        camera,
        source,
        lights,
        config,
        Some(atmosphere),
        time_seconds,
        Some(water_sections),
        None,
        None,
    )
}

/// Igual que [`render_lit_scene_with_lights_atmosphere_at_time`] con una tabla de
/// **texturas emisivas** (`vx_render::emissive`). Con la tabla vacía la imagen es la misma.
#[allow(clippy::too_many_arguments)]
pub fn render_lit_scene_with_lights_atmosphere_emissive(
    width: u32,
    height: u32,
    sections_in: &[LitSection<'_>],
    camera: Camera,
    source: &TextureSource,
    lights: &[DynamicLight],
    config: LightsConfig,
    atmosphere: AtmosphereConfig,
    emissive: &EmissiveTable,
) -> Result<Vec<u8>, RenderError> {
    let scaled: Vec<ScaledLitSection<'_>> = sections_in.iter().copied().map(Into::into).collect();
    render_lit_scene_with_lights_internal(
        width,
        height,
        &scaled,
        camera,
        source,
        lights,
        config,
        Some(atmosphere),
        0.0,
        None,
        None,
        Some(emissive),
    )
}

/// ADR-007 (O2): como [`render_lit_scene_with_lights_atmosphere_water`] con la **oclusión**
/// de las luces móviles contra `volume` (subido entero). `atmosphere = None` usa la ruta de
/// luces sin cielo; el agua exige atmósfera, como en el resto de rutas.
#[allow(clippy::too_many_arguments)]
pub fn render_lit_scene_with_lights_occlusion(
    width: u32,
    height: u32,
    sections_in: &[LitSection<'_>],
    water_sections: Option<&[LitSection<'_>]>,
    camera: Camera,
    source: &TextureSource,
    lights: &[DynamicLight],
    config: LightsConfig,
    atmosphere: Option<AtmosphereConfig>,
    time_seconds: f32,
    volume: &OcclusionVolume,
) -> Result<Vec<u8>, RenderError> {
    let scaled: Vec<ScaledLitSection<'_>> = sections_in.iter().copied().map(Into::into).collect();
    render_lit_scene_with_lights_internal(
        width,
        height,
        &scaled,
        camera,
        source,
        lights,
        config,
        atmosphere,
        time_seconds,
        water_sections,
        Some(volume),
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_lit_scene_with_lights_internal(
    width: u32,
    height: u32,
    sections_in: &[ScaledLitSection<'_>],
    camera: Camera,
    source: &TextureSource,
    lights: &[DynamicLight],
    config: LightsConfig,
    atmosphere: Option<AtmosphereConfig>,
    time_seconds: f32,
    water_in: Option<&[LitSection<'_>]>,
    occlusion: Option<&OcclusionVolume>,
    emissive: Option<&EmissiveTable>,
) -> Result<Vec<u8>, RenderError> {
    for section in sections_in {
        if !section.scale.is_finite() || section.scale <= 0.0 {
            return Err(RenderError::Other(format!(
                "offscreen: escala de sección inválida {:?}",
                section.scale
            )));
        }
    }
    let (width, height) = (width.max(1), height.max(1));
    let (device, queue) = device()?;
    let map = vx_core::tex::TileMap::new();
    let limits = device.limits();
    let atlas = match source {
        TextureSource::Classic => BlockAtlas::new(&device, &queue, &limits)?,
        other => BlockAtlas::new_with_source(&device, &queue, &limits, other)?,
    };
    if matches!(source, TextureSource::Classic) {
        foliage::upload(&queue, &atlas.texture, &map)?;
    } else {
        foliage::upload_chain(&queue, &atlas.texture, &source.auxiliary(&map)?)?;
    }
    // F8-P6.3: capas de cultivo (detrás de la hierba; ningún test previo las usa).
    crate::crops_render::upload_textures(&queue, &atlas.texture)?;
    let camera = if atmosphere.is_some() {
        sanitize_camera(camera)
    } else {
        camera
    };
    let quality = atmosphere.is_some_and(|config| config.quality_flags != 0);
    let world = if occlusion.is_some() {
        world_pipeline::create_lights_occlusion(
            &device,
            TARGET_FORMAT,
            &atlas.layout,
            atmosphere.is_some(),
            quality,
        )
    } else if quality {
        world_pipeline::create_lit_lights_atmosphere_quality(&device, TARGET_FORMAT, &atlas.layout)
    } else if atmosphere.is_some() {
        world_pipeline::create_lit_lights_atmosphere(&device, TARGET_FORMAT, &atlas.layout)
    } else {
        world_pipeline::create_lit_lights(&device, TARGET_FORMAT, &atlas.layout)
    };
    let atmosphere_runtime = match atmosphere {
        Some(config) => Some(AtmosphereRuntime::new(&device, config)?),
        None => None,
    };
    let (camera_buf, camera_bg) = if let Some(runtime) = atmosphere_runtime.as_ref() {
        if world.quality {
            world_pipeline::camera_bind_group_atmosphere_quality(
                &device,
                &world.camera_layout,
                runtime.params(),
                runtime.frame(),
                runtime.quality(),
                runtime.emissive(),
            )
        } else {
            world_pipeline::camera_bind_group_atmosphere(
                &device,
                &world.camera_layout,
                runtime.params(),
                runtime.frame(),
                runtime.emissive(),
            )
        }
    } else {
        world_pipeline::camera_bind_group(&device, &world.camera_layout)
    };
    if let (Some(table), Some(runtime)) = (emissive, atmosphere_runtime.as_ref()) {
        runtime.write_emissive(&queue, table);
    }
    let lights_layout = world
        .lights_layout
        .as_ref()
        .ok_or_else(|| RenderError::Other("offscreen: pipeline sin grupo de luces".into()))?;
    let mut runtime = match occlusion {
        Some(volume) => {
            let mut runtime = LightsRuntime::new_with_occlusion(&device, lights_layout, config)?;
            runtime.upload_occlusion_full(&queue, volume)?;
            runtime
        }
        None => LightsRuntime::new(&device, lights_layout, config)?,
    };
    let mut origins = Origins::new_with_binding(
        &device,
        &world.section_layout,
        ORIGIN_USAGE,
        SECTION_UNIFORM_BYTES as u64,
    );
    let mut sections: HashMap<SectionKey, GpuSection> = HashMap::new();
    let layout = world.pipeline.get_bind_group_layout(1);
    for section in sections_in {
        upload_section_lit_scaled_gpu(
            &device,
            &queue,
            &mut origins,
            &mut sections,
            &layout,
            section.key,
            section.vertices,
            section.indices,
            section.scale,
        );
    }
    // F13-P6a: agua en varias secciones (mismo WaterRuntime del juego, que ya indexa por
    // sección). Si no hay agua, no se crea nada y el camino es idéntico al de antes.
    let mut water_runtime = match water_in {
        Some(_) if atmosphere_runtime.is_none() => {
            return Err(RenderError::Other(
                "offscreen: el agua necesita la atmósfera de P7".into(),
            ))
        }
        Some(water_sections) => {
            // El pipeline de luces enlaza 160 B por sección en el grupo 1; el bind group del
            // agua (que reutiliza ese layout) tiene que enlazar lo mismo.
            let mut water = WaterRuntime::new_configured(
                &device,
                TARGET_FORMAT,
                &world.camera_layout,
                &world.section_layout,
                &atlas.layout,
                WaterPipelineOptions {
                    binding_bytes: SECTION_UNIFORM_BYTES as u64,
                    depth: vx_render::horizon::Depth::Standard,
                    quality,
                },
            );
            for section in water_sections {
                water.upload(
                    &device,
                    &queue,
                    section.key,
                    section.vertices,
                    section.indices,
                )?;
            }
            Some(water)
        }
        None => None,
    };
    queue.write_buffer(&camera_buf, 0, bytemuck::cast_slice(&[camera.view_proj]));
    runtime.set_lights(lights)?;
    runtime.prepare(&queue, &origins, &sections, &camera)?;
    if let Some(atmosphere) = atmosphere_runtime.as_ref() {
        atmosphere.write_frame(&queue, camera, (width, height), time_seconds);
    }

    let color = device.create_texture(&TextureDescriptor {
        label: Some("p6-offscreen-color"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TARGET_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let color_view = color.create_view(&TextureViewDescriptor::default());
    let depth = create_depth_view(&device, width, height);
    let row_bytes = width * 4;
    let padded_row =
        row_bytes.div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("p6-offscreen-readback"),
        size: u64::from(padded_row) * u64::from(height),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("p6-offscreen-frame"),
    });
    {
        let scene = DrawScene {
            pipeline: &world.pipeline,
            camera_bg: &camera_bg,
            blocks_bg: &atlas.bind_group,
            origins_bg: origins.bind_group(),
            sections: crate::DrawSections::Flat(&sections),
        };
        if atmosphere_runtime.is_some() {
            let sky = world.sky_pipeline.as_ref().ok_or_else(|| {
                RenderError::Other("offscreen: falta pipeline de cielo para P7/P6".into())
            })?;
            draw_world_with_lights_atmosphere(
                &mut encoder,
                &color_view,
                &depth,
                &scene,
                &camera,
                None,
                sky,
                runtime.bind_group(),
                water_runtime.as_mut().map(|runtime| WaterPass {
                    runtime,
                    eye: camera.eye,
                }),
            );
        } else {
            draw_world_with_lights(
                &mut encoder,
                &color_view,
                &depth,
                &scene,
                &camera,
                None,
                runtime.bind_group(),
            );
        }
    }
    encoder.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            texture: &color,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        TexelCopyBufferInfo {
            buffer: &readback,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(height),
            },
        },
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let data = map_read(&device, &readback)?;
    let mut pixels = vec![0u8; (row_bytes * height) as usize];
    for row in 0..height as usize {
        let source = row * padded_row as usize;
        let destination = row * row_bytes as usize;
        pixels[destination..destination + row_bytes as usize]
            .copy_from_slice(&data[source..source + row_bytes as usize]);
    }
    Ok(pixels)
}

fn device() -> Result<(Device, Queue), RenderError> {
    let instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        ..Default::default()
    }))
    .map_err(|error| RenderError::Other(format!("offscreen sin adaptador: {error}")))?;
    let info = adapter.get_info();
    println!(
        "[offscreen] adaptador: {} | {:?} | {:?}",
        info.name, info.backend, info.device_type
    );
    let limits = adapter.limits();
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        label: Some("voxelcraft-offscreen"),
        required_features: Features::empty(),
        required_limits: limits,
        ..Default::default()
    }))
    .map_err(|error| RenderError::Other(format!("offscreen sin device: {error}")))?;
    Ok((device, queue))
}

fn map_read(device: &Device, buffer: &Buffer) -> Result<Vec<u8>, RenderError> {
    let slice = buffer.slice(..);
    let (tx, rx) = mpsc::channel();
    slice.map_async(MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device
        .poll(PollType::wait_indefinitely())
        .map_err(|error| RenderError::Other(format!("offscreen poll: {error}")))?;
    rx.recv()
        .map_err(|error| RenderError::Other(format!("offscreen map: {error}")))?
        .map_err(|error| RenderError::Other(format!("offscreen mapa: {error}")))?;
    let data = slice
        .get_mapped_range()
        .map_err(|error| RenderError::Other(format!("offscreen rango: {error}")))?
        .to_vec();
    buffer.unmap();
    Ok(data)
}
