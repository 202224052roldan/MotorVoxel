//! Pipeline del mundo y layouts de los grupos 0 y 1 (F4 · P4).
//!
//! El grupo 2 (array de bloques + sampler) lo crea [`crate::texture`]; aquí solo se
//! compone el `PipelineLayout` con los tres layouts en el orden que fija la spec §5.3:
//! 0 = cámara, 1 = origen de sección con offset dinámico, 2 = texturas.
//!
//! Se extrajo del constructor del backend para que las pruebas manuales de GPU puedan
//! crear **el mismo** pipeline con un `Device` sin ventana: así lo que se valida contra
//! el shader de producción es el pipeline de producción, no una copia.

use std::borrow::Cow;

use vx_render::atmosphere::{AtmosphereFrameUniform, AtmosphereUniform};
use vx_render::horizon::Depth;
use vx_render::lights::{GLOBAL_LIGHTS_BYTES, SECTION_UNIFORM_BYTES};
use vx_render::lit_vertex::LitVertex;
use vx_render::MeshVertex;
use wgpu::*;

// Mantiene sincronizada la constante `WATER_LAYER = 5u` de `atmosphere_common.wgsl`.
const _: () = assert!(vx_core::tex::TileId::Water as u32 == 5);

/// Atributos del vértice de 8 B: `Uint16x2` + `Uint16` + `Uint16` (offsets 0/4/6).
///
/// wgpu no tiene `Uint16x3`: se reparte como vec2 + u32 + u32 = 8 B exactos.
const ATTRIBUTES: [VertexAttribute; 3] = [
    VertexAttribute {
        offset: 0,
        shader_location: 0,
        format: VertexFormat::Uint16x2,
    },
    VertexAttribute {
        offset: 4,
        shader_location: 1,
        format: VertexFormat::Uint16,
    },
    VertexAttribute {
        offset: 6,
        shader_location: 2,
        format: VertexFormat::Uint16,
    },
];

/// Layout del vértice del mundo (stride 8 B). Lo usan el backend y las pruebas.
pub(crate) fn vertex_layout() -> VertexBufferLayout<'static> {
    VertexBufferLayout {
        array_stride: MeshVertex::SIZE as u64,
        step_mode: VertexStepMode::Vertex,
        attributes: &ATTRIBUTES,
    }
}

/// Mismo vértice de 12 B. El último atributo agrupa la luz de F7 y las
/// fracciones del terreno recortado, en cero para las caras sin recortes.
const LIT_ATTRIBUTES: [VertexAttribute; 4] = [
    VertexAttribute {
        offset: 0,
        shader_location: 0,
        format: VertexFormat::Uint16x2,
    },
    VertexAttribute {
        offset: 4,
        shader_location: 1,
        format: VertexFormat::Uint16,
    },
    VertexAttribute {
        offset: 6,
        shader_location: 2,
        format: VertexFormat::Uint16,
    },
    VertexAttribute {
        offset: 8,
        shader_location: 3,
        format: VertexFormat::Uint16x2,
    },
];

/// Layout del vértice iluminado (stride 12 B), compartido por backend, pruebas y shader.
pub(crate) fn lit_vertex_layout() -> VertexBufferLayout<'static> {
    VertexBufferLayout {
        array_stride: LitVertex::SIZE as u64,
        step_mode: VertexStepMode::Vertex,
        attributes: &LIT_ATTRIBUTES,
    }
}

/// Layout del grupo 0: cámara (uniform, solo vertex).
pub(crate) fn camera_bind_group_layout(device: &Device) -> BindGroupLayout {
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("camera"),
        entries: &[BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::VERTEX,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    })
}

/// Texturas emisivas: brillo por capa de textura en el binding 4 del grupo 0 de las rutas
/// con atmósfera (`emissive.wgsl`). Va en el grupo 0 y no en el de texturas para no
/// cambiar el layout de dos entradas del grupo 2 que comparten todas las rutas. Con la
/// tabla a ceros el shader no cambia ningún píxel.
const EMISSIVE_LAYOUT_ENTRY: BindGroupLayoutEntry = BindGroupLayoutEntry {
    binding: 4,
    visibility: ShaderStages::FRAGMENT,
    ty: BindingType::Buffer {
        ty: BufferBindingType::Uniform,
        has_dynamic_offset: false,
        min_binding_size: std::num::NonZeroU64::new(core::mem::size_of::<
            vx_render::emissive::EmissiveUniform,
        >() as u64),
    },
    count: None,
};

/// Layout del grupo 0 de P7: cámara legacy más parámetros constantes y datos de frame.
///
/// P7 usa bindings adicionales del grupo existente; no crea un quinto grupo ni cambia el
/// layout de ninguna ruta que no active atmósfera.
pub(crate) fn camera_bind_group_layout_atmosphere(device: &Device) -> BindGroupLayout {
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("camera-atmosphere"),
        entries: &[
            BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(64),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                // P9: el vertex shader también lee la dirección solar para precomputar
                // N·L por vértice (dato plano); el resto de la atmósfera sigue en el
                // fragment. El binding es el mismo: no hay grupo nuevo.
                binding: 1,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(core::mem::size_of::<
                        AtmosphereUniform,
                    >() as u64),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(core::mem::size_of::<
                        AtmosphereFrameUniform,
                    >() as u64),
                },
                count: None,
            },
            EMISSIVE_LAYOUT_ENTRY,
        ],
    })
}

/// Layout del grupo 0 de la ruta de calidad (F7-P9): los tres bindings de P7 y un cuarto
/// con el estado de calidad. Es un layout NUEVO para no tocar el de P7/P8: el camino por
/// defecto conserva su shader y su layout, y sigue siendo byte a byte igual.
pub(crate) fn camera_bind_group_layout_atmosphere_quality(device: &Device) -> BindGroupLayout {
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("camera-atmosphere-quality"),
        entries: &[
            BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(64),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 1,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(core::mem::size_of::<
                        AtmosphereUniform,
                    >() as u64),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(core::mem::size_of::<
                        AtmosphereFrameUniform,
                    >() as u64),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 3,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(16),
                },
                count: None,
            },
            EMISSIVE_LAYOUT_ENTRY,
        ],
    })
}

/// Layout del grupo 1: origen y escala (`origin.w`) de sección con offset dinámico.
///
/// Visible en vertex (posición escalada) y fragment (las rutas con atmósfera leen
/// `origin.w > 1.0` para omitir la niebla vertical en secciones LOD).
pub(crate) fn section_bind_group_layout(device: &Device) -> BindGroupLayout {
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("section-origin"),
        entries: &[BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: std::num::NonZeroU64::new(16),
            },
            count: None,
        }],
    })
}

/// Layout del grupo 1 en la ruta de luces (F7-P6): origen + payload de índices.
///
/// El binding enlaza 160 B por slot (16 de origen + 144 de payload) y el offset dinámico
/// sigue siendo múltiplo de 256 B. El shader también ve el grupo 1 en el vertex: el
/// payload es del fragment, pero un mismo uniform puede declararse en ambas etapas.
pub(crate) fn section_bind_group_layout_lights(device: &Device) -> BindGroupLayout {
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("section-origin-lights"),
        entries: &[BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: std::num::NonZeroU64::new(SECTION_UNIFORM_BYTES as u64),
            },
            count: None,
        }],
    })
}

/// Layout del grupo 3: UBO global de luces (solo fragment).
pub(crate) fn lights_bind_group_layout(device: &Device) -> BindGroupLayout {
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("dynamic-lights"),
        entries: &[BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: std::num::NonZeroU64::new(GLOBAL_LIGHTS_BYTES as u64),
            },
            count: None,
        }],
    })
}

/// Layout del grupo 3 con oclusión (ADR-007): UBO de luces (binding 0), volumen de
/// transmisión `R8Uint` 3D (binding 1) y origen del volumen (binding 2, 16 B). Solo lo usa
/// la ruta `--light-occlusion`; el resto conserva [`lights_bind_group_layout`].
pub(crate) fn lights_bind_group_layout_occlusion(device: &Device) -> BindGroupLayout {
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("dynamic-lights-occlusion"),
        entries: &[
            BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(GLOBAL_LIGHTS_BYTES as u64),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 1,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Uint,
                    view_dimension: TextureViewDimension::D3,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(OCCLUSION_ORIGIN_BYTES),
                },
                count: None,
            },
        ],
    })
}

/// Bytes del uniform de origen del volumen de oclusión (`vec4<i32>`).
pub(crate) const OCCLUSION_ORIGIN_BYTES: u64 = 16;

/// Buffer de cámara (64 B = `mat4x4<f32>`) y su bind group del grupo 0.
///
/// Es el mismo par que crea el backend; compartirlo evita que las pruebas monten una
/// cámara con un layout distinto al de producción.
pub(crate) fn camera_bind_group(device: &Device, layout: &BindGroupLayout) -> (Buffer, BindGroup) {
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("camera"),
        size: 64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("camera"),
        layout,
        entries: &[BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }],
    });
    (buffer, bind_group)
}

/// Buffer y bind group del grupo 0 de la ruta de calidad: los tres de P7 más el estado
/// de calidad. El buffer de calidad lo escribe una vez el runtime de atmósfera.
pub(crate) fn camera_bind_group_atmosphere_quality(
    device: &Device,
    layout: &BindGroupLayout,
    params: &Buffer,
    frame: &Buffer,
    quality: &Buffer,
    emissive: &Buffer,
) -> (Buffer, BindGroup) {
    let camera = device.create_buffer(&BufferDescriptor {
        label: Some("camera-atmosphere-quality"),
        size: 64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("camera-atmosphere-quality"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: camera.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: params.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: frame.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: quality.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: emissive.as_entire_binding(),
            },
        ],
    });
    (camera, bind_group)
}

/// Buffer y bind group del grupo 0 de P7. Los buffers de parámetros y frame pertenecen al
/// runtime de atmósfera y se conservan vivos junto al backend.
pub(crate) fn camera_bind_group_atmosphere(
    device: &Device,
    layout: &BindGroupLayout,
    params: &Buffer,
    frame: &Buffer,
    emissive: &Buffer,
) -> (Buffer, BindGroup) {
    let camera = device.create_buffer(&BufferDescriptor {
        label: Some("camera-atmosphere"),
        size: 64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("camera-atmosphere"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: camera.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: params.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: frame.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: emissive.as_entire_binding(),
            },
        ],
    });
    (camera, bind_group)
}

/// Pipeline del mundo ya creado, con los layouts de los grupos 0 y 1.
pub(crate) struct WorldPipeline {
    pub(crate) pipeline: RenderPipeline,
    /// Triángulo de fondo de P7; `None` en legacy/P4-P6.
    pub(crate) sky_pipeline: Option<RenderPipeline>,
    pub(crate) camera_layout: BindGroupLayout,
    pub(crate) section_layout: BindGroupLayout,
    /// Solo en la ruta de luces: layout del grupo 3 que usa el bind group global.
    pub(crate) lights_layout: Option<BindGroupLayout>,
    /// F7-P9: la ruta de calidad usa shaders propios y un cuarto binding en el grupo 0.
    pub(crate) quality: bool,
}

/// Crea el pipeline del mundo con el layout de tres grupos (0 cámara, 1 origen, 2 bloques).
///
/// `color_format` es el formato del target (el de la swapchain en producción); las pruebas
/// manuales usan el mismo `Rgba8UnormSrgb` con un target fuera de pantalla.
pub(crate) fn create(
    device: &Device,
    color_format: TextureFormat,
    blocks_layout: &BindGroupLayout,
) -> WorldPipeline {
    create_with_shader(
        device,
        color_format,
        blocks_layout,
        "world.wgsl",
        include_str!("world.wgsl"),
        vertex_layout(),
        section_bind_group_layout(device),
        None,
        false,
        false,
        false,
        Depth::Standard,
    )
}

/// Crea el pipeline del mundo **iluminado** (F7-P4): mismo layout de grupos y estado,
/// con el vértice de 12 B y el shader que decodifica cielo, bloque y AO.
pub(crate) fn create_lit(
    device: &Device,
    color_format: TextureFormat,
    blocks_layout: &BindGroupLayout,
) -> WorldPipeline {
    create_with_shader(
        device,
        color_format,
        blocks_layout,
        "world_lit.wgsl",
        include_str!("world_lit.wgsl"),
        lit_vertex_layout(),
        section_bind_group_layout(device),
        None,
        false,
        false,
        false,
        Depth::Standard,
    )
}

/// Crea el pipeline del mundo **iluminado con luces dinámicas** (F7-P6): mismo vértice
/// de 12 B y mismo shader base, más el grupo 3 de luces y el payload de índices en el
/// grupo 1. Requiere que el buffer de secciones enlace 160 B por slot.
pub(crate) fn create_lit_lights(
    device: &Device,
    color_format: TextureFormat,
    blocks_layout: &BindGroupLayout,
) -> WorldPipeline {
    create_with_shader(
        device,
        color_format,
        blocks_layout,
        "world_lit_lights.wgsl",
        include_str!("world_lit_lights.wgsl"),
        lit_vertex_layout(),
        section_bind_group_layout_lights(device),
        Some(lights_bind_group_layout(device)),
        false,
        false,
        false,
        Depth::Standard,
    )
}

/// Crea la ruta P7 iluminada con cielo procedural y niebla.
pub(crate) fn create_lit_atmosphere(
    device: &Device,
    color_format: TextureFormat,
    blocks_layout: &BindGroupLayout,
) -> WorldPipeline {
    create_with_shader(
        device,
        color_format,
        blocks_layout,
        "world_lit_atmosphere.wgsl",
        include_str!("world_lit_atmosphere_body.wgsl"),
        lit_vertex_layout(),
        section_bind_group_layout(device),
        None,
        true,
        false,
        false,
        Depth::Standard,
    )
}

/// Crea la ruta P7 sobre P6: el grupo 3 de luces permanece intacto y el cielo/niebla se
/// añade al mismo pase y a la misma geometría iluminada.
pub(crate) fn create_lit_lights_atmosphere(
    device: &Device,
    color_format: TextureFormat,
    blocks_layout: &BindGroupLayout,
) -> WorldPipeline {
    create_with_shader(
        device,
        color_format,
        blocks_layout,
        "world_lit_lights_atmosphere.wgsl",
        include_str!("world_lit_lights_atmosphere_body.wgsl"),
        lit_vertex_layout(),
        section_bind_group_layout_lights(device),
        Some(lights_bind_group_layout(device)),
        true,
        false,
        false,
        Depth::Standard,
    )
}

/// F7-P9: ruta de calidad con luces dinámicas. Misma geometría, mismo grupo 3 y mismo
/// pase; shader propio (P7 + `quality.wgsl`) y cuarto binding en el grupo 0.
pub(crate) fn create_lit_lights_atmosphere_quality(
    device: &Device,
    color_format: TextureFormat,
    blocks_layout: &BindGroupLayout,
) -> WorldPipeline {
    create_with_shader(
        device,
        color_format,
        blocks_layout,
        "world_lit_lights_atmosphere_quality.wgsl",
        include_str!("world_lit_lights_atmosphere_quality_body.wgsl"),
        lit_vertex_layout(),
        section_bind_group_layout_lights(device),
        Some(lights_bind_group_layout(device)),
        true,
        true,
        false,
        Depth::Standard,
    )
}

/// F7-P9: ruta de calidad sin luces dinámicas (P7 sobre P5).
pub(crate) fn create_lit_atmosphere_quality(
    device: &Device,
    color_format: TextureFormat,
    blocks_layout: &BindGroupLayout,
) -> WorldPipeline {
    create_with_shader(
        device,
        color_format,
        blocks_layout,
        "world_lit_atmosphere_quality.wgsl",
        include_str!("world_lit_atmosphere_quality_body.wgsl"),
        lit_vertex_layout(),
        section_bind_group_layout(device),
        None,
        true,
        true,
        false,
        Depth::Standard,
    )
}

/// ADR-007 (O2): ruta de luces dinámicas **con oclusión** contra la rejilla. Misma
/// geometría, mismos grupos 0–2 y mismo pase que la variante P6 equivalente (sin atmósfera,
/// con atmósfera o con calidad); el grupo 3 añade el volumen y su origen.
pub(crate) fn create_lights_occlusion(
    device: &Device,
    color_format: TextureFormat,
    blocks_layout: &BindGroupLayout,
    atmosphere: bool,
    quality: bool,
) -> WorldPipeline {
    let (label, source): (&'static str, &'static str) = match (atmosphere, quality) {
        (true, true) => (
            "world_lit_lights_atmosphere_quality_occlusion.wgsl",
            include_str!("world_lit_lights_atmosphere_quality_body.wgsl"),
        ),
        (true, false) => (
            "world_lit_lights_atmosphere_occlusion.wgsl",
            include_str!("world_lit_lights_atmosphere_body.wgsl"),
        ),
        (false, _) => (
            "world_lit_lights_occlusion.wgsl",
            include_str!("world_lit_lights.wgsl"),
        ),
    };
    create_with_shader(
        device,
        color_format,
        blocks_layout,
        label,
        source,
        lit_vertex_layout(),
        section_bind_group_layout_lights(device),
        Some(lights_bind_group_layout_occlusion(device)),
        atmosphere,
        atmosphere && quality,
        true,
        Depth::Standard,
    )
}

/// Pipeline iluminado con atmósfera para el pase del horizonte.
pub(crate) fn create_for_horizon(
    device: &Device,
    format: TextureFormat,
    blocks: &BindGroupLayout,
    lights: bool,
    quality: bool,
    occlusion: bool,
    depth: Depth,
) -> WorldPipeline {
    let source = match (lights, quality) {
        (false, false) => include_str!("world_lit_atmosphere_body.wgsl"),
        (false, true) => include_str!("world_lit_atmosphere_quality_body.wgsl"),
        (true, false) => include_str!("world_lit_lights_atmosphere_body.wgsl"),
        (true, true) => include_str!("world_lit_lights_atmosphere_quality_body.wgsl"),
    };
    let (section, lights) = if lights {
        let layout = if occlusion {
            lights_bind_group_layout_occlusion(device)
        } else {
            lights_bind_group_layout(device)
        };
        (section_bind_group_layout_lights(device), Some(layout))
    } else {
        (section_bind_group_layout(device), None)
    };
    create_with_shader(
        device,
        format,
        blocks,
        "world-horizon",
        source,
        lit_vertex_layout(),
        section,
        lights,
        true,
        quality,
        occlusion,
        depth,
    )
}

#[allow(clippy::too_many_arguments)]
fn create_with_shader(
    device: &Device,
    color_format: TextureFormat,
    blocks_layout: &BindGroupLayout,
    shader_label: &'static str,
    shader_source: &'static str,
    vertex_layout: VertexBufferLayout<'static>,
    section_layout: BindGroupLayout,
    lights_layout: Option<BindGroupLayout>,
    atmosphere: bool,
    quality: bool,
    occlusion: bool,
    depth: Depth,
) -> WorldPipeline {
    // La ruta de calidad usa un layout propio (con el cuarto binding) SOLO si se pide:
    // el camino de P7/P8 conserva el suyo, su shader y su imagen.
    let camera_layout = if quality {
        camera_bind_group_layout_atmosphere_quality(device)
    } else if atmosphere {
        camera_bind_group_layout_atmosphere(device)
    } else {
        camera_bind_group_layout(device)
    };

    // Texturas emisivas: solo las rutas con atmósfera tienen el binding 4 del grupo 0.
    let shader_source = if quality {
        format!(
            "{}\n{}\n{}\n{}",
            include_str!("atmosphere_common.wgsl"),
            include_str!("quality.wgsl"),
            include_str!("emissive.wgsl"),
            shader_source
        )
    } else if atmosphere {
        format!(
            "{}\n{}\n{}",
            include_str!("atmosphere_common.wgsl"),
            include_str!("emissive.wgsl"),
            shader_source
        )
    } else {
        shader_source.to_owned()
    };

    // ADR-007: toda ruta de luces define `light_visibility`. Sin `--light-occlusion` es la
    // versión que devuelve 1.0 (imagen idéntica); con él, el recorrido de la rejilla.
    let shader_source = match (lights_layout.is_some(), occlusion) {
        (true, true) => format!("{shader_source}\n{}", include_str!("occlusion.wgsl")),
        (true, false) => format!("{shader_source}\n{}", include_str!("occlusion_off.wgsl")),
        (false, _) => shader_source,
    };

    let mut shader_source = shader_source;
    if vertex_layout.array_stride == LitVertex::SIZE as u64 {
        shader_source.push_str(include_str!("surface_light.wgsl"));
    }
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some(shader_label),
        source: ShaderSource::Wgsl(Cow::Owned(shader_source)),
    });

    let group_layouts = [
        Some(&camera_layout),
        Some(&section_layout),
        Some(blocks_layout),
        lights_layout.as_ref(),
    ];
    let group_count = if lights_layout.is_some() { 4 } else { 3 };
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("world"),
        bind_group_layouts: &group_layouts[..group_count],
        immediate_size: 0,
    });

    let pipeline = terrain_pipeline(
        device,
        color_format,
        &shader,
        &pipeline_layout,
        &[Some(vertex_layout)],
        depth,
    );

    let sky_pipeline = atmosphere.then(|| {
        // F7-P9: el fondo de la ruta de calidad aplica el MISMO cielo (disco/dispersión)
        // y el MISMO tonemap/dither que el mundo, para que el borde siga sin costura.
        let sky_source = if quality {
            format!(
                "{}\n{}\n{}",
                include_str!("atmosphere_common.wgsl"),
                include_str!("quality.wgsl"),
                include_str!("sky_atmosphere_quality.wgsl")
            )
        } else {
            format!(
                "{}\n{}",
                include_str!("atmosphere_common.wgsl"),
                include_str!("sky_atmosphere.wgsl")
            )
        };
        let sky_shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("sky_atmosphere.wgsl"),
            source: ShaderSource::Wgsl(Cow::Owned(format!(
                "const SKY_DEPTH: f32 = {:.1};\n{sky_source}",
                depth.clear()
            ))),
        });
        let sky_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("sky-atmosphere"),
            bind_group_layouts: &[Some(&camera_layout)],
            immediate_size: 0,
        });
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("sky-atmosphere"),
            layout: Some(&sky_layout),
            vertex: VertexState {
                module: &sky_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            // El pase comparte el attachment de profundidad con el mundo, pero el cielo
            // nunca escribe profundidad: solo necesita un estado compatible con el pass.
            depth_stencil: Some(DepthStencilState {
                format: crate::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::Equal),
                stencil: StencilState::default(),
                bias: DepthBiasState::default(),
            }),
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module: &sky_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: color_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    });

    WorldPipeline {
        pipeline,
        sky_pipeline,
        camera_layout,
        section_layout,
        lights_layout,
        quality,
    }
}

fn terrain_pipeline(
    device: &Device,
    color_format: TextureFormat,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    buffers: &[Option<VertexBufferLayout<'_>>],
    depth: Depth,
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("world"),
        layout: Some(layout),
        vertex: VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers,
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleList,
            cull_mode: None, // la oclusión ya la resuelve el mesher; evita bugs de winding
            ..Default::default()
        },
        depth_stencil: Some(DepthStencilState {
            format: crate::DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(super::horizon::compare(depth)),
            stencil: StencilState::default(),
            bias: DepthBiasState::default(),
        }),
        multisample: MultisampleState::default(),
        fragment: Some(FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format: color_format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Pipeline de lotes RN-5 para terreno ×1 con horizonte.
///
/// Sirve también con luces dinámicas activas: `TerrainBatch` solo le pasa las secciones que
/// no reciben ninguna, y para ellas el shader de luces da este mismo color.
pub(crate) fn create_rn5_pipeline(
    device: &Device,
    format: TextureFormat,
    blocks: &BindGroupLayout,
    world: &WorldPipeline,
    depth: Depth,
) -> RenderPipeline {
    let body = include_str!("world_lit_atmosphere_quality_body.wgsl")
        .replace(
            "fn vs_main(in: VsIn)",
            "fn vs_main(in: VsIn, @location(4) instance_origin: vec4<f32>)",
        )
        .replace("sec.origin.xyz", "instance_origin.xyz")
        .replace("sec.origin.w", "1.0");
    let source = format!(
        "{}\n{}\n{}\n{}\n{body}",
        include_str!("atmosphere_common.wgsl"),
        include_str!("quality.wgsl"),
        include_str!("emissive.wgsl"),
        include_str!("surface_light.wgsl"),
    );
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("rn5-world"),
        source: ShaderSource::Wgsl(Cow::Owned(source)),
    });
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("rn5-world"),
        bind_group_layouts: &[
            Some(&world.camera_layout),
            Some(&world.section_layout),
            Some(blocks),
        ],
        immediate_size: 0,
    });
    let instanced = VertexBufferLayout {
        array_stride: crate::ORIGIN_STRIDE,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![4 => Float32x4],
    };
    terrain_pipeline(
        device,
        format,
        &shader,
        &layout,
        &[Some(lit_vertex_layout()), Some(instanced)],
        depth,
    )
}

#[cfg(test)]
mod tests;
