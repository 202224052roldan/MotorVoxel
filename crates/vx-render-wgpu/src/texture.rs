//! Textura de bloques A32: creación, sampler, bind group 2 y subida (F4 · P4).
//!
//! Una sola textura `32x32x256` (`CAP` capas), **seis mips**, `Rgba8UnormSrgb`, creada
//! una única vez al arrancar (spec §2.1 y §5.1). Los bytes no se inventan aquí: salen de
//! `vx_core::tex::mips` (P3), que entrega las cadenas contiguas de 5 460 B con los
//! niveles 32, 16, 8, 4, 2 y 1. Este módulo solo los **coloca** en la GPU y valida los
//! límites reales del adaptador.
//!
//! # Por qué `write_texture` y no un staging buffer
//!
//! `Queue::write_texture` **no** exige el alineado de 256 B por fila que sí pide
//! `copy_buffer_to_texture` (verificado en `wgpu-core 30`: «alignment not required for
//! buffer offset or bytes per row»), así que 32x4 = 128 B/fila entran tal cual. Cada
//! escritura cubre el 100 % del extent del mip de su capa: wgpu no dispara el *clear*
//! de inicialización parcial.
//!
//! # Qué mide el tiempo de subida
//!
//! `write_texture` copia a *staging* en CPU; **no** es una transferencia completada en
//! GPU. Los milisegundos que se registran aquí son preparación del plan + llamadas de
//! staging. La finalización solo se mide en la prueba manual de lectura diferida, que
//! espera a propósito y lo etiqueta como tal.

use std::time::Instant;

use vx_core::tex::mips::{self, TileMipImages};
use vx_core::tex::{TileMap, CAP, LAYERS, MIPS, TILE};
use vx_render::RenderError;
use wgpu::*;

#[cfg(test)]
mod tests;

/// Formato aprobado de la textura de bloques (spec §2.1): sin BC (el backend GL de esta
/// máquina no tiene `TEXTURE_COMPRESSION_BC`) y sRGB para no oscurecer al promediar.
pub(crate) const TEXTURE_FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;

/// Usos de producción: solo muestreo + subida (spec §2.1). No hay `COPY_SRC`: el
/// readback de las pruebas usa una textura gemela creada con el mismo descriptor.
pub(crate) const TEXTURE_USAGE: TextureUsages =
    TextureUsages::TEXTURE_BINDING.union(TextureUsages::COPY_DST);

/// Contadores del arranque de la textura de bloques (los publica el log `[tex]`).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AtlasStats {
    /// Capas realmente subidas (`LAYERS`).
    pub(crate) layers: u16,
    /// Niveles por capa (6).
    pub(crate) mip_levels: u32,
    /// Llamadas `write_texture` realizadas (`LAYERS * MIPS`).
    pub(crate) upload_calls: usize,
    /// Bytes útiles subidos (`LAYERS_MIP_BYTES`).
    pub(crate) uploaded_bytes: usize,
    /// Reserva aritmética de la textura completa (1 397 760 B = 1.33 MiB), no lo transferido.
    pub(crate) capacity_bytes: usize,
    /// Preparación CPU: TileMap, recetas (clásicas a 3 hilos) o lectura/decodificación, y mips.
    pub(crate) gen_ms: f32,
    /// Construcción del plan de `LAYERS * MIPS` llamadas.
    pub(crate) plan_ms: f32,
    /// Preparación y *staging* de las llamadas del catálogo (sin espera de GPU).
    pub(crate) staging_ms: f32,
}

/// Descriptor de la textura A32.
///
/// `usage` es un parámetro para que la prueba de readback pueda pedir `COPY_SRC` con el
/// **mismo** descriptor; producción usa siempre [`TEXTURE_USAGE`].
pub(crate) fn texture_descriptor(usage: TextureUsages) -> TextureDescriptor<'static> {
    TextureDescriptor {
        label: Some("blocks"),
        size: Extent3d {
            width: TILE,
            height: TILE,
            depth_or_array_layers: u32::from(CAP),
        },
        mip_level_count: MIPS,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TEXTURE_FORMAT,
        usage,
        view_formats: &[],
    }
}

/// Vista `D2Array` de la textura completa (todas las capas y todos los mips).
pub(crate) fn view_descriptor() -> TextureViewDescriptor<'static> {
    TextureViewDescriptor {
        label: Some("blocks"),
        format: None,
        dimension: Some(TextureViewDimension::D2Array),
        usage: None,
        aspect: TextureAspect::All,
        base_mip_level: 0,
        mip_level_count: None,
        base_array_layer: 0,
        array_layer_count: None,
    }
}

/// Sampler de la spec §2.3: pixel-art (`Nearest`) con transición de mips lineal y
/// `Repeat` en los tres ejes para que el tileo por quad funcione.
///
/// `anisotropy_clamp = 1`: en `wgpu-types 30` un valor distinto de 1 exige filtros
/// lineales, y aquí el filtro es `Nearest` a propósito.
pub(crate) const fn sampler_descriptor() -> SamplerDescriptor<'static> {
    SamplerDescriptor {
        label: Some("blocks"),
        address_mode_u: AddressMode::Repeat,
        address_mode_v: AddressMode::Repeat,
        address_mode_w: AddressMode::Repeat,
        mag_filter: FilterMode::Nearest,
        min_filter: FilterMode::Nearest,
        mipmap_filter: MipmapFilterMode::Linear,
        lod_min_clamp: 0.0,
        lod_max_clamp: 4.0,
        compare: None,
        anisotropy_clamp: 1,
        border_color: None,
    }
}

/// Entradas del grupo 2 (spec §5.3): textura `texture_2d_array` filtrable en `binding(0)`
/// y sampler `Filtering` en `binding(1)`, ambas visibles en el fragment.
const BIND_GROUP_ENTRIES: [BindGroupLayoutEntry; 2] = [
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
];

/// Layout del grupo 2.
pub(crate) fn bind_group_layout(device: &Device) -> BindGroupLayout {
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("blocks"),
        entries: &BIND_GROUP_ENTRIES,
    })
}

/// Una llamada `write_texture`: qué nivel de qué capa se escribe, con qué layout de
/// origen y qué región. `offset`/`len` apuntan a los bytes contiguos de la cadena de P3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UploadCall {
    /// Capa del array (= `origin.z`).
    pub(crate) layer: u16,
    /// Nivel de mip (= `mip_level`).
    pub(crate) mip: u32,
    /// Lado en texeles del nivel (32, 16, 8, 4, 2, 1).
    pub(crate) size: u32,
    /// `bytes_per_row` = `size * 4` (sin padding: es `write_texture`).
    pub(crate) bytes_per_row: u32,
    /// `rows_per_image` = `size`.
    pub(crate) rows_per_image: u32,
    /// Desplazamiento del nivel dentro de la cadena de la capa.
    pub(crate) offset: usize,
    /// Bytes del nivel.
    pub(crate) len: usize,
}

/// Plan de subida: una llamada por mip de cada capa del catálogo.
///
/// Los offsets y tamaños salen de las funciones libres de `vx_core::tex::mips`
/// (`level_size`/`level_len`/`level_offset`), no de una tabla duplicada aquí.
pub(crate) fn upload_plan(images: &TileMipImages) -> Vec<UploadCall> {
    let mut plan = Vec::with_capacity(images.len() * MIPS as usize);
    for (layer, chain) in images.layers() {
        for (mip, level) in chain.levels() {
            let size = mips::level_size(mip);
            plan.push(UploadCall {
                layer,
                mip,
                size,
                bytes_per_row: size * 4,
                rows_per_image: size,
                offset: mips::level_offset(mip),
                len: level.len(),
            });
        }
    }
    plan
}

/// Resultado de subir las cadenas: cuántas llamadas, cuántos bytes y cuánto costó en CPU.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct UploadReport {
    pub(crate) calls: usize,
    pub(crate) bytes: usize,
    /// Construcción del plan (114 entradas).
    pub(crate) plan_ms: f32,
    /// Llamadas `write_texture` (preparación + *staging*; no incluye transferencia).
    pub(crate) staging_ms: f32,
}

/// Sube las cadenas de P3 a `texture` con `queue.write_texture`, una llamada por nivel y
/// capa. La textura debe tener [`TEXTURE_USAGE`] (o un superconjunto, en pruebas).
pub(crate) fn upload_layers(
    queue: &Queue,
    texture: &Texture,
    images: &TileMipImages,
) -> UploadReport {
    let plan_started = Instant::now();
    let plan = upload_plan(images);
    let plan_ms = plan_started.elapsed().as_secs_f32() * 1000.0;

    let staging_started = Instant::now();
    let mut bytes = 0usize;
    for call in &plan {
        let chain = images.layer(call.layer);
        let data = &chain.bytes()[call.offset..call.offset + call.len];
        queue.write_texture(
            TexelCopyTextureInfo {
                texture,
                mip_level: call.mip,
                origin: Origin3d {
                    x: 0,
                    y: 0,
                    z: u32::from(call.layer),
                },
                aspect: TextureAspect::All,
            },
            data,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(call.bytes_per_row),
                rows_per_image: Some(call.rows_per_image),
            },
            Extent3d {
                width: call.size,
                height: call.size,
                depth_or_array_layers: 1,
            },
        );
        bytes += data.len();
    }
    let staging_ms = staging_started.elapsed().as_secs_f32() * 1000.0;

    UploadReport {
        calls: plan.len(),
        bytes,
        plan_ms,
        staging_ms,
    }
}

/// El array de bloques y su bind group (grupo 2), creados una sola vez.
///
/// Retiene la textura y el bind group: el bind group guarda la vista y el sampler, así que
/// no hace falta duplicar aquí el `TextureView` ni el `Sampler`.
pub(crate) struct BlockAtlas {
    pub(crate) texture: Texture,
    pub(crate) layout: BindGroupLayout,
    pub(crate) bind_group: BindGroup,
    pub(crate) stats: AtlasStats,
    /// Colores medios de las capas de roca y nieve, para el terreno lejano.
    ///
    /// Se calculan del atlas **recién generado** (recetas, `minefast` o pack de directorio),
    /// así que el horizonte cambia con las texturas del jugador y no con una tabla paralela.
    pub(crate) tints: crate::horizon::strata::AtlasTints,
}

impl BlockAtlas {
    /// Genera las cadenas del catálogo con P3 (3 hilos), crea la textura, la sube, y crea sampler y
    /// bind group 2. El pipeline se crea **después** con [`BlockAtlas::layout`] (spec §5.3).
    ///
    /// Valida los límites reales del adaptador antes de crear nada: si no caben 32 texeles
    /// o 256 capas se devuelve [`RenderError`] con los números del adaptador, sin cambiar de
    /// backend ni pedir features.
    pub(crate) fn new(
        device: &Device,
        queue: &Queue,
        limits: &Limits,
    ) -> Result<BlockAtlas, RenderError> {
        Self::new_with_source(
            device,
            queue,
            limits,
            &crate::texture_source::TextureSource::Classic,
        )
    }

    pub(crate) fn new_with_source(
        device: &Device,
        queue: &Queue,
        limits: &Limits,
        source: &crate::texture_source::TextureSource,
    ) -> Result<BlockAtlas, RenderError> {
        check_limits(limits)?;

        let gen_started = Instant::now();
        let map = TileMap::new();
        let images = source.catalog(&map)?;
        let gen_ms = gen_started.elapsed().as_secs_f32() * 1000.0;

        // La tabla de capas es de P1 y la cadena de P3: aquí solo se comprueba que lo que
        // llegó es lo que el contrato promete, sin volver a declarar la tabla.
        if images.len() != usize::from(LAYERS) || images.byte_len() != mips::LAYERS_MIP_BYTES {
            return Err(RenderError::Other(format!(
                "textura de bloques: P3 generó {} capas / {} B y la tabla fija {} capas / {} B",
                images.len(),
                images.byte_len(),
                LAYERS,
                mips::LAYERS_MIP_BYTES
            )));
        }

        // Colores medios para el horizonte: se extraen antes de soltar las imágenes.
        let tints = crate::horizon::strata::atlas_tints(&images, &map)?;

        let texture = device.create_texture(&texture_descriptor(TEXTURE_USAGE));
        let view = texture.create_view(&view_descriptor());
        let report = upload_layers(queue, &texture, &images);

        let sampler = device.create_sampler(&sampler_descriptor());
        let layout = bind_group_layout(device);
        let bind_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("blocks"),
            layout: &layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&sampler),
                },
            ],
        });

        Ok(BlockAtlas {
            texture,
            layout,
            bind_group,
            stats: AtlasStats {
                layers: u16::try_from(images.len()).unwrap_or(u16::MAX),
                mip_levels: MIPS,
                upload_calls: report.calls,
                uploaded_bytes: report.bytes,
                capacity_bytes: mips::TILE_MIP_BYTES * usize::from(CAP),
                gen_ms,
                plan_ms: report.plan_ms,
                staging_ms: report.staging_ms,
            },
            tints,
        })
    }

    /// Dimensiones reales del recurso (`ancho`, `alto`, `capas`).
    pub(crate) fn size(&self) -> (u32, u32, u32) {
        let size = self.texture.size();
        (size.width, size.height, size.depth_or_array_layers)
    }
}

/// Valida que el adaptador soporta el array A32 sin tocar la configuración del backend.
fn check_limits(limits: &Limits) -> Result<(), RenderError> {
    if limits.max_texture_dimension_2d < TILE {
        return Err(RenderError::Other(format!(
            "textura de bloques: el adaptador admite texturas de {} texeles y la capa base mide {TILE}",
            limits.max_texture_dimension_2d
        )));
    }
    if limits.max_texture_array_layers < u32::from(CAP) {
        return Err(RenderError::Other(format!(
            "textura de bloques: el adaptador admite {} capas y el array A32 reserva {CAP}",
            limits.max_texture_array_layers
        )));
    }
    Ok(())
}
