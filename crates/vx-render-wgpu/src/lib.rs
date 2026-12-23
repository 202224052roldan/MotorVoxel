//! Backend wgpu: implementación de vx_render::RenderBackend.
//!
//! F3: además de la ventana y la swapchain, ahora sube el mundo (vértices de 8 B) y lo dibuja
//! con culling de secciones por frustum.
//!
//! F4 · P4: al arrancar se genera una sola vez el array de texturas A32 (LAYERS capas, 6 mips)
//! con P1-P3 de vx-core, se sube a la GPU y se enlaza como grupo 2. El grupo 1 sigue siendo
//! el origen de sección con offset dinámico y el 0 la cámara: los tres grupos del
//! PipelineLayout son 0 = cámara, 1 = origen, 2 = texturas.
#![forbid(unsafe_code)]

mod atmosphere;
mod characters;
mod clouds;
mod clouds_volume;
mod crops_render;
mod directional_ranges;
mod foliage;
mod frustum;
mod gpu_timing;
mod horizon;
mod lightning;
mod lights;
mod night_sky;
pub mod offscreen;
mod origins;
mod overlay;
mod precipitation;
mod rabbits;
pub mod reload;
mod resident;
mod snow_cover;
mod terrain_batch;
mod texture;
pub mod texture_source;
mod world_pipeline;

#[cfg(test)]
mod daylight_tests;
#[cfg(test)]
mod emissive_tests;
#[cfg(test)]
mod f13p8c_tests;
#[cfg(test)]
mod f6_tests;
#[cfg(test)]
mod f7p6_tests;
#[cfg(test)]
mod f7p7_tests;
#[cfg(test)]
mod f7p8_tests;
#[cfg(test)]
mod f7p9_tests;
#[cfg(test)]
mod f9_water_tests;
#[cfg(test)]
mod lit_tests;
#[cfg(test)]
mod lod_scale_tests;
#[cfg(test)]
mod niebla_tests;
#[cfg(test)]
mod p10_tests;
#[cfg(test)]
mod p6_tests;
#[cfg(test)]
mod p7_bench_tests;
#[cfg(test)]
mod p8_tests;
#[cfg(test)]
mod p9_tests;
#[cfg(test)]
mod rn5_lights_tests;
#[cfg(test)]
mod test_gpu;
#[cfg(test)]
mod water_bench_tests;
mod water_render;

use atmosphere::AtmosphereRuntime;
use crops_render::CropRuntime;
use frustum::{distance_sq, eye_section, TerrainSections};
use gpu_timing::{FrameTiming, GpuTimer};
use lights::LightsRuntime;
use origins::{Origins, ORIGIN_STRIDE, ORIGIN_USAGE};
use resident::{ResidentGeometry, SectionBytes};
use std::collections::HashMap;
use texture::BlockAtlas;
use vx_core::gen::strata::StrataTable;
use vx_render::atmosphere::{sanitize_camera, AtmosphereConfig};
use vx_render::clouds::{CloudConfig, CloudFrame, CloudMode};
use vx_render::horizon::{Depth, Stats as HorizonStats, Vertex as HorizonVertex};
use vx_render::lights::{LightsConfig, SECTION_LIGHT_PAYLOAD_BYTES, SECTION_UNIFORM_BYTES};
use vx_render::lit_vertex::LitVertex;
use vx_render::{
    aabb_culled, frustum_planes, BackendInfo, Camera, FrameStats, HorizonDrawStats, LayerReload,
    MeshVertex, Plane, RenderBackend, RenderError, SectionKey, TerrainBandStats, TERRAIN_BANDS,
};
use water_render::{WaterCounts, WaterPipelineOptions, WaterRuntime};

use vx_render::clouds::PrecipitationFrame;

enum Geometry {
    Dedicated { vertices: Buffer, indices: Buffer },
    Arena(terrain_batch::Allocation),
}

impl Geometry {
    fn allocation(&self) -> Option<&terrain_batch::Allocation> {
        match self {
            Self::Dedicated { .. } => None,
            Self::Arena(allocation) => Some(allocation),
        }
    }

    fn vertex_slice(&self) -> BufferSlice<'_> {
        match self {
            Self::Dedicated { vertices, .. } => vertices.slice(..),
            Self::Arena(allocation) => allocation.vertex_slice(),
        }
    }

    fn index_slice(&self) -> BufferSlice<'_> {
        match self {
            Self::Dedicated { indices, .. } => indices.slice(..),
            Self::Arena(allocation) => allocation.index_slice(),
        }
    }
}

/// Una sección residente en GPU y su AABB.
pub(crate) struct GpuSection {
    geometry: Geometry,
    pub(crate) index_count: u32,
    directional_ranges: Option<directional_ranges::DirectionalRanges>,
    pub(crate) aabb_min: [f32; 3],
    pub(crate) aabb_max: [f32; 3],
    /// Slot en el buffer de orígenes (dynamic offset).
    pub(crate) slot: u32,
    lod_band: usize,
}

impl GpuSection {
    /// Bytes ocupados por la sección, sin contar huecos libres de la arena.
    pub(crate) fn byte_sizes(&self) -> SectionBytes {
        match &self.geometry {
            Geometry::Dedicated { vertices, indices } => {
                SectionBytes::new(vertices.size(), indices.size())
            }
            Geometry::Arena(allocation) => {
                let (vb, ib) = allocation.sizes();
                SectionBytes::new(vb, ib)
            }
        }
    }
}

pub(crate) trait SectionStorage {
    fn get_lod(&self, key: SectionKey, scale: f32) -> Option<&GpuSection>;
    fn get_by_tag(&self, key: SectionKey, tag: u32) -> Option<&GpuSection>;
    fn insert_lod(&mut self, key: SectionKey, section: GpuSection, scale: f32);
    fn remove_lod(&mut self, key: SectionKey, scale: f32) -> Option<GpuSection>;
    fn iter_lod(&self) -> impl Iterator<Item = (SectionKey, u32, &GpuSection)>;
}

impl SectionStorage for HashMap<SectionKey, GpuSection> {
    fn get_lod(&self, key: SectionKey, _scale: f32) -> Option<&GpuSection> {
        self.get(&key)
    }

    fn get_by_tag(&self, key: SectionKey, _tag: u32) -> Option<&GpuSection> {
        self.get(&key)
    }

    fn insert_lod(&mut self, key: SectionKey, section: GpuSection, _scale: f32) {
        self.insert(key, section);
    }

    fn remove_lod(&mut self, key: SectionKey, _scale: f32) -> Option<GpuSection> {
        self.remove(&key)
    }

    fn iter_lod(&self) -> impl Iterator<Item = (SectionKey, u32, &GpuSection)> {
        self.iter().map(|(&key, section)| (key, 0u32, section))
    }
}

impl SectionStorage for TerrainSections<GpuSection> {
    fn get_lod(&self, key: SectionKey, scale: f32) -> Option<&GpuSection> {
        TerrainSections::get_lod(self, key, scale)
    }

    fn get_by_tag(&self, key: SectionKey, tag: u32) -> Option<&GpuSection> {
        TerrainSections::get_by_tag(self, key, tag)
    }

    fn insert_lod(&mut self, key: SectionKey, section: GpuSection, scale: f32) {
        let aabb = (section.aabb_min, section.aabb_max);
        TerrainSections::insert_lod(self, key, aabb, scale, section);
    }

    fn remove_lod(&mut self, key: SectionKey, scale: f32) -> Option<GpuSection> {
        TerrainSections::remove_lod(self, key, scale)
    }

    fn iter_lod(&self) -> impl Iterator<Item = (SectionKey, u32, &GpuSection)> {
        TerrainSections::iter_lod(self)
    }
}

use wgpu::util::DeviceExt;
use wgpu::*;

/// Formato del buffer de profundidad (lo comparten el pipeline y la creación de la vista).
pub(crate) const DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;

/// Color de cielo del clear (mismo de F3).
const SKY: Color = Color {
    r: 0.55,
    g: 0.72,
    b: 0.92,
    a: 1.0,
};

/// Contrato «solo el hilo que creó el backend toca la GPU» (P0-2).
///
/// El backend no es un `MainThreadOnly<T>` del sistema de tipos: el contrato se sostenía por
/// disciplina (los workers solo devuelven datos y el hilo principal sube). Esta guardia lo
/// hace **comprobable**: en builds de depuración y de prueba, cada puerta de la GPU verifica
/// que la llama el hilo que construyó el backend. En release no compila nada (coste 0).
#[derive(Clone, Copy, Debug)]
pub struct ThreadGuard(std::thread::ThreadId);

impl ThreadGuard {
    /// Anota el hilo actual como dueño.
    pub fn here() -> Self {
        Self(std::thread::current().id())
    }

    /// ¿Es el hilo actual el dueño?
    pub fn is_owner(&self) -> bool {
        self.0 == std::thread::current().id()
    }

    /// Falla (solo en depuración) si `door` se llama desde otro hilo, con su nombre.
    #[inline]
    pub fn check(&self, door: &str) {
        debug_assert!(
            self.is_owner(),
            "la GPU solo se toca desde el hilo que creó el backend: `{door}` se llamó desde el              hilo {:?} ({:?}), el dueño es {:?}",
            std::thread::current().name(),
            std::thread::current().id(),
            self.0
        );
    }
}

pub struct WgpuBackend {
    /// P0-2: hilo dueño de la GPU.
    owner: ThreadGuard,
    surface: Surface<'static>,
    device: Device,
    queue: Queue,
    config: SurfaceConfiguration,
    info: BackendInfo,

    pipeline: RenderPipeline,
    /// P7: pipeline del triángulo de fondo; `None` fuera de la ruta opt-in.
    sky_pipeline: Option<RenderPipeline>,
    camera_buf: Buffer,
    camera_bg: BindGroup,
    characters: Option<characters::Characters>,
    character_storage: bool,
    rabbit_camera: BindGroupLayout,
    rabbits: [Option<rabbits::Rabbits>; 3],
    camera: Camera,
    /// Tamaño y profundidad del target; la reconfiguración solo rehace esto.
    viewport: Viewport,

    /// Texturas de bloque (grupo 2), creadas una sola vez al arrancar.
    atlas: BlockAtlas,

    sections: TerrainSections<GpuSection>,
    terrain_batch: Option<terrain_batch::TerrainBatch>,
    directional_macro: bool,
    origins: Origins,
    /// Bytes de geometría residentes (VB + IB), actualizados O(1) al mutar las secciones.
    resident: ResidentGeometry,
    /// Capacidad lógica del array de texturas (todas las capas y mips), en bytes.
    tex_bytes: u64,
    /// Bytes útiles subidos al array (cadenas del catálogo + capa auxiliar cutout).
    tex_useful_bytes: u64,

    // Lectura diferida, sin esperar a la GPU (opt-in con VOXEL_GPU_TIMING=1).
    gpu_timer: Option<GpuTimer>,

    /// Ruta iluminada (F7-P4): pipeline de 12 B y subida de LitVertex. Se elige al crear
    /// el backend; el camino legacy de 8 B no cambia.
    lit: bool,
    /// F7-P6: si existe, el backend tiene pipeline con grupo 3, UBO de luces y selección
    /// por sección. Sin esta opción no se paga ni una selección ni un upload de luces.
    lights: Option<LightsRuntime>,
    /// F7-P7: recursos del cielo y la niebla. Se añade al grupo 0; no existe en rutas
    /// legacy/P4-P6 sin el opt-in explícito.
    atmosphere: Option<AtmosphereRuntime>,
    /// F9: configuración base de la atmósfera (para restaurarla al salir del agua) y estado.
    atmosphere_base: Option<AtmosphereConfig>,
    underwater: bool,
    /// F9: layouts del grupo 0 y 1 del terreno, que el agua reutiliza.
    terrain_layouts: Option<(BindGroupLayout, BindGroupLayout)>,
    /// F9: pase de agua transparente; `None` hasta `enable_water`.
    water: Option<WaterRuntime>,
    /// F8-P6.3: malla de cultivos (pipeline del terreno); `None` hasta `enable_crops`.
    crops: Option<CropRuntime>,
    horizon: Option<Box<horizon::Horizon>>,
    /// ADR-010 fase A: capa 2D de nubes (y mapa de clima compartido); `None` hasta `enable_clouds`.
    clouds: Option<clouds::CloudsRuntime>,
    /// Configuración recibida en `enable_clouds`, para activar volumétricas en caliente.
    cloud_config: Option<CloudConfig>,
    /// ADR-010 fase B: raymarch volumétrico, reproyección temporal y composición bilateral
    /// (fuera de GL); `None` en modo 2D.
    clouds_volume: Option<clouds_volume::VolumetricClouds>,
    /// Si es `true`, las nubes se ocultan sin destruir recursos (`CloudMode::Off` en caliente).
    clouds_hidden: bool,
    /// Si es `true`, las volumétricas (cuando existen) se dibujan en lugar de la capa 2D.
    volumetric_enabled: bool,
    /// Fase C (C5): estrellas y luna; existe con la atmósfera y se dibuja solo de noche.
    night_sky: Option<night_sky::NightSky>,
    /// z_JUEGO (jugador 3/4): interfaz superpuesta; se crea con la primera que llega.
    overlay: Option<overlay::OverlayPass>,
    /// Precipitación GPU (solo se reserva cuando llega un frame activo y se dibuja).
    precipitation: Option<precipitation::Precipitation>,
    snow_cover: Option<snow_cover::SnowCover>,
    lightning: lightning::Lightning,
    bolt: Option<vx_render::clouds::LightningFrame>,
}

struct HorizonOptions<'a> {
    strata: Option<&'a StrataTable>,
    batch_by_default: bool,
}

impl WgpuBackend {
    pub fn new(
        target: impl Into<SurfaceTarget<'static>>,
        width: u32,
        height: u32,
    ) -> Result<Self, RenderError> {
        Self::new_with_textures(
            target,
            width,
            height,
            &texture_source::TextureSource::Classic,
        )
    }

    /// Construye el mismo renderer con un origen de imágenes explícito.
    pub fn new_with_textures(
        target: impl Into<SurfaceTarget<'static>>,
        width: u32,
        height: u32,
        source: &texture_source::TextureSource,
    ) -> Result<Self, RenderError> {
        Self::build(
            target, width, height, source, false, None, None, false, None,
        )
    }

    /// Construye el renderer en la **ruta iluminada** (F7-P4): pipeline y shader de 12 B.
    ///
    /// Es opt-in explícito; sin esta llamada todo el backend sigue por la ruta legacy.
    pub fn new_with_textures_lit(
        target: impl Into<SurfaceTarget<'static>>,
        width: u32,
        height: u32,
        source: &texture_source::TextureSource,
    ) -> Result<Self, RenderError> {
        Self::build(target, width, height, source, true, None, None, false, None)
    }

    /// Construye el renderer iluminado con **luces dinámicas** (F7-P6): pipeline de 12 B,
    /// UBO global de 64 luces y payload de índices por sección. La ruta P5 (`--skylight`)
    /// no paga nada de esto.
    pub fn new_with_textures_lit_lights(
        target: impl Into<SurfaceTarget<'static>>,
        width: u32,
        height: u32,
        source: &texture_source::TextureSource,
        lights: LightsConfig,
    ) -> Result<Self, RenderError> {
        Self::build(
            target,
            width,
            height,
            source,
            true,
            Some(lights),
            None,
            false,
            None,
        )
    }

    /// Construye la ruta iluminada de P7 con cielo procedural y niebla.
    pub fn new_with_textures_lit_atmosphere(
        target: impl Into<SurfaceTarget<'static>>,
        width: u32,
        height: u32,
        source: &texture_source::TextureSource,
        atmosphere: AtmosphereConfig,
    ) -> Result<Self, RenderError> {
        Self::build(
            target,
            width,
            height,
            source,
            true,
            None,
            Some(atmosphere),
            false,
            None,
        )
    }

    /// Construye la ruta P7 sobre el camino P6 de luces dinámicas.
    pub fn new_with_textures_lit_lights_atmosphere(
        target: impl Into<SurfaceTarget<'static>>,
        width: u32,
        height: u32,
        source: &texture_source::TextureSource,
        lights: LightsConfig,
        atmosphere: AtmosphereConfig,
    ) -> Result<Self, RenderError> {
        Self::build(
            target,
            width,
            height,
            source,
            true,
            Some(lights),
            Some(atmosphere),
            false,
            None,
        )
    }

    /// ADR-007 (O2): ruta de luces dinámicas **con oclusión** contra la rejilla
    /// (`--light-occlusion`), con o sin la atmósfera de P7. El volumen se sube con
    /// [`RenderBackend::upload_light_occlusion`].
    pub fn new_with_textures_lit_lights_occlusion(
        target: impl Into<SurfaceTarget<'static>>,
        width: u32,
        height: u32,
        source: &texture_source::TextureSource,
        lights: LightsConfig,
        atmosphere: Option<AtmosphereConfig>,
    ) -> Result<Self, RenderError> {
        Self::build(
            target,
            width,
            height,
            source,
            true,
            Some(lights),
            atmosphere,
            true,
            None,
        )
    }

    /// Ruta iluminada con atmósfera y horizonte. La profundidad se elige con el adaptador real.
    ///
    /// `strata` es la tabla de estratos por altura del mundo ([vx_core::gen::strata]); el
    /// terreno lejano pinta con ella las bandas de roca de los acantilados. `None` (mundos
    /// sin estratos: clásicos y Paisaje) deja el horizonte con el color del bioma.
    pub fn new_with_horizon(
        target: impl Into<SurfaceTarget<'static>>,
        size: [u32; 2],
        source: &texture_source::TextureSource,
        lights: Option<LightsConfig>,
        atmosphere: AtmosphereConfig,
        occlusion: bool,
        strata: Option<&StrataTable>,
    ) -> Result<Self, RenderError> {
        Self::build(
            target,
            size[0],
            size[1],
            source,
            true,
            lights,
            Some(atmosphere),
            occlusion,
            Some(HorizonOptions {
                strata,
                batch_by_default: false,
            }),
        )
    }

    /// Ruta con horizonte que activa los lotes de terreno ×1 si el adaptador los admite.
    /// `VOXEL_RN5_BATCH=0` permite usar el dibujo directo para comparar.
    pub fn new_with_horizon_batched(
        target: impl Into<SurfaceTarget<'static>>,
        size: [u32; 2],
        source: &texture_source::TextureSource,
        lights: Option<LightsConfig>,
        atmosphere: AtmosphereConfig,
        occlusion: bool,
        strata: Option<&StrataTable>,
    ) -> Result<Self, RenderError> {
        Self::build(
            target,
            size[0],
            size[1],
            source,
            true,
            lights,
            Some(atmosphere),
            occlusion,
            Some(HorizonOptions {
                strata,
                batch_by_default: true,
            }),
        )
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn build(
        target: impl Into<SurfaceTarget<'static>>,
        width: u32,
        height: u32,
        source: &texture_source::TextureSource,
        lit: bool,
        lights_config: Option<LightsConfig>,
        atmosphere_config: Option<AtmosphereConfig>,
        occlusion: bool,
        horizon: Option<HorizonOptions<'_>>,
    ) -> Result<Self, RenderError> {
        if occlusion && lights_config.is_none() {
            return Err(RenderError::Other(
                "la oclusión de luces (ADR-007) necesita la ruta de luces dinámicas".into(),
            ));
        }
        let desc = InstanceDescriptor::new_without_display_handle_from_env();
        println!("[render] backends solicitados: {:?}", desc.backends);
        let instance = Instance::new(desc);

        let surface = instance
            .create_surface(target)
            .map_err(|e| RenderError::Other(format!("no se pudo crear la superficie: {e}")))?;

        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| RenderError::Other(format!("sin adaptador compatible: {e}")))?;

        let info_raw = adapter.get_info();
        let enable_horizon = horizon.is_some();
        let depth = if enable_horizon {
            horizon::depth_for(info_raw.backend)
        } else {
            Depth::Standard
        };
        let limits = adapter.limits();
        println!(
            "[render] adaptador: {} | {:?} | {:?}",
            info_raw.name, info_raw.backend, info_raw.device_type
        );

        // Medir la GPU es opcional; la lectura se recoge en frames posteriores sin esperar.
        let want_gpu_timing = std::env::var("VOXEL_GPU_TIMING")
            .map(|v| v != "0")
            .unwrap_or(false);
        let features = adapter.features();
        let batch_override = std::env::var_os("VOXEL_RN5_BATCH");
        let want_batch = batch_override.as_deref().map_or_else(
            || {
                horizon
                    .as_ref()
                    .is_some_and(|options| options.batch_by_default)
            },
            |value| value == "1",
        );
        let use_batch = want_batch
            && info_raw.backend == wgpu::Backend::Vulkan
            && limits.max_buffer_size >= terrain_batch::MIN_BUFFER_SIZE
            && enable_horizon
            && lit
            && atmosphere_config.is_some_and(|config| config.quality_flags != 0)
            && features.contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
            && adapter
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION);
        let mut required_features = gpu_timing::requested_features(want_gpu_timing, features);
        if use_batch {
            required_features.insert(wgpu::Features::INDIRECT_FIRST_INSTANCE);
        } else if batch_override.is_some() && want_batch {
            println!(
                "[rn5] se requiere Vulkan con origen indirecto, horizonte y calidad de iluminación"
            );
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
            label: Some("voxelcraft-device"),
            required_features,
            required_limits: limits.clone(),
            ..Default::default()
        }))
        .map_err(|e| RenderError::Other(format!("no se pudo crear el device: {e}")))?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let novsync = std::env::var("VOXEL_NOVSYNC")
            .map(|v| v != "0")
            .unwrap_or(false);
        let present_mode = if novsync {
            caps.present_modes
                .iter()
                .copied()
                .find(|m| {
                    matches!(
                        m,
                        PresentMode::AutoNoVsync | PresentMode::Immediate | PresentMode::Mailbox
                    )
                })
                .unwrap_or(PresentMode::Fifo)
        } else if caps.present_modes.contains(&PresentMode::Fifo) {
            PresentMode::Fifo
        } else {
            caps.present_modes[0]
        };

        let (w, h) = (width.max(1), height.max(1));
        let mut config = surface
            .get_default_config(&adapter, w, h)
            .ok_or_else(|| RenderError::Other("la superficie no admite configuración".into()))?;
        config.format = format;
        config.present_mode = present_mode;
        config.desired_maximum_frame_latency = 2;
        surface.configure(&device, &config);

        // --- F4 · P4: textura de bloques, sampler y bind group 2 (spec §5.1-5.3) ---
        // Secuencia: TileMap -> cadenas de P3 en 3 hilos -> create_texture -> write_texture
        // x114 -> create_sampler -> create_bind_group. Todo una sola vez al arrancar.
        let map = vx_core::tex::TileMap::new();
        let atlas = if matches!(source, texture_source::TextureSource::Classic) {
            BlockAtlas::new(&device, &queue, &limits)?
        } else {
            BlockAtlas::new_with_source(&device, &queue, &limits, source)?
        };
        if matches!(source, texture_source::TextureSource::Classic) {
            foliage::upload(&queue, &atlas.texture, &map)?;
        } else {
            foliage::upload_chain(&queue, &atlas.texture, &source.auxiliary(&map)?)?;
        }
        println!("[tex-source] {source:?}");
        println!(
            "[foliage] hierba cutout: capa auxiliar {}, 6 mips, 5460 B; dos planos por planta",
            vx_core::tex::foliage::LAYER
        );
        let stats = atlas.stats;
        let (tex_w, tex_h, tex_layers) = atlas.size();
        println!(
            "[tex] textura {tex_w}x{tex_h}x{tex_layers} · {} capas · {} mips · {} B subidos en {} write_texture · preparacion CPU {:.2} ms · plan {:.3} ms · staging {:.2} ms · capacidad {} B ({:.2} MiB)",
            stats.layers,
            stats.mip_levels,
            stats.uploaded_bytes,
            stats.upload_calls,
            stats.gen_ms,
            stats.plan_ms,
            stats.staging_ms,
            stats.capacity_bytes,
            stats.capacity_bytes as f32 / (1024.0 * 1024.0)
        );

        // --- pipeline del mundo: 0 cámara, 1 origen dinámico, 2 texturas, 3 luces ---
        // F7-P4/P6: las rutas iluminadas son explícitas; el defecto conserva el pipeline
        // de 8 B y la P5 sin luces no paga selección ni uploads.
        // F7-P9: la ruta de calidad es un pipeline PROPIO. Sin bits de calidad se
        // construye exactamente el pipeline de P7/P8 (mismo shader, mismo layout), que es
        // lo que mantiene la imagen byte a byte igual sin flags.
        let quality_atmosphere = atmosphere_config.is_some_and(|config| config.quality_flags != 0);
        let world = if enable_horizon {
            world_pipeline::create_for_horizon(
                &device,
                format,
                &atlas.layout,
                lights_config.is_some(),
                quality_atmosphere,
                occlusion,
                depth,
            )
        } else if occlusion {
            world_pipeline::create_lights_occlusion(
                &device,
                format,
                &atlas.layout,
                atmosphere_config.is_some(),
                quality_atmosphere,
            )
        } else if lights_config.is_some() && atmosphere_config.is_some() {
            if quality_atmosphere {
                world_pipeline::create_lit_lights_atmosphere_quality(&device, format, &atlas.layout)
            } else {
                world_pipeline::create_lit_lights_atmosphere(&device, format, &atlas.layout)
            }
        } else if lights_config.is_some() {
            world_pipeline::create_lit_lights(&device, format, &atlas.layout)
        } else if atmosphere_config.is_some() {
            if quality_atmosphere {
                world_pipeline::create_lit_atmosphere_quality(&device, format, &atlas.layout)
            } else {
                world_pipeline::create_lit_atmosphere(&device, format, &atlas.layout)
            }
        } else if lit {
            world_pipeline::create_lit(&device, format, &atlas.layout)
        } else {
            world_pipeline::create(&device, format, &atlas.layout)
        };
        let lights = match lights_config {
            Some(config) => {
                let layout = world.lights_layout.as_ref().ok_or_else(|| {
                    RenderError::Other("el pipeline de luces no expone el grupo 3".into())
                })?;
                Some(if occlusion {
                    LightsRuntime::new_with_occlusion(&device, layout, config)?
                } else {
                    LightsRuntime::new(&device, layout, config)?
                })
            }
            None => None,
        };
        let atmosphere = match atmosphere_config {
            Some(config) => Some(AtmosphereRuntime::new(&device, config)?),
            None => None,
        };
        let terrain_layouts = atmosphere
            .as_ref()
            .map(|_| (world.camera_layout.clone(), world.section_layout.clone()));
        let horizon = if let Some(options) = horizon {
            let cells = if depth == Depth::Reverse { 32 } else { 16 };
            // Los colores de los estratos salen del atlas que se acaba de subir: el
            // horizonte usa las mismas texturas que el terreno cercano y el anillo x4.
            let far = match options.strata {
                Some(table) => horizon::strata::GpuStrata::new(table, &atlas.tints)?,
                None => horizon::strata::GpuStrata::flat(),
            };
            Some(Box::new(horizon::Horizon::new(
                &device,
                &queue,
                format,
                &world.camera_layout,
                depth,
                quality_atmosphere,
                cells,
                &far,
            )?))
        } else {
            None
        };
        let night_sky = atmosphere.as_ref().map(|_| {
            night_sky::NightSky::new(
                &device,
                format,
                &world.camera_layout,
                depth,
                quality_atmosphere,
            )
        });
        let terrain_batch = use_batch.then(|| {
            terrain_batch::TerrainBatch::new(world_pipeline::create_rn5_pipeline(
                &device,
                format,
                &atlas.layout,
                &world,
                depth,
            ))
        });
        let pipeline = world.pipeline;
        let sky_pipeline = world.sky_pipeline;
        let quality_path = world.quality;
        let (camera_buf, camera_bg) = if let Some(runtime) = atmosphere.as_ref() {
            if quality_path {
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

        // Grupo 1: buffer de orígenes con dynamic offset. Al crecer, su bind group se
        // reconstruye con el layout del grupo 1 del pipeline real (ver alloc_slot). La
        // ruta de luces enlaza 160 B por slot (origen + payload); la P5, 16 B.
        // Los lotes leen además el origen como atributo de instancia.
        let origin_usage = if use_batch {
            ORIGIN_USAGE | BufferUsages::VERTEX
        } else {
            ORIGIN_USAGE
        };
        let origins = if lights.is_some() {
            Origins::new_with_binding(
                &device,
                &world.section_layout,
                origin_usage,
                SECTION_UNIFORM_BYTES as u64,
            )
        } else {
            Origins::new(&device, &world.section_layout, origin_usage)
        };

        if lights.as_ref().is_some_and(LightsRuntime::has_occlusion) {
            println!(
                "[render] ADR-007: oclusión de luces opt-in | volumen R8Uint 128x64x128 (1 MiB) | DDA en el fragment shader"
            );
        }
        if let Some(runtime) = lights.as_ref() {
            println!(
                "[render] F7-P6: luces dinámicas opt-in | {} por sección | UBO global 2064 B | payload 144 B/slot (stride 256 B) | {} activas",
                runtime.selector_per_section(),
                runtime.stats().active
            );
        }

        println!(
            "[render] swapchain: {}x{} | {:?} | present {:?} | pipeline de mundo listo",
            w, h, format, present_mode
        );

        let gpu_timer = if required_features.contains(Features::TIMESTAMP_QUERY) {
            let timer = GpuTimer::new(&device, &queue);
            println!(
                "[render] GPU: timestamps del pase{}, lectura diferida sin espera, periodo {} ns",
                if timer.supports_inside_passes() {
                    " y nubes"
                } else {
                    ""
                },
                queue.get_timestamp_period()
            );
            Some(timer)
        } else {
            if want_gpu_timing {
                println!(
                    "[render] VOXEL_GPU_TIMING pedido pero el backend no soporta TIMESTAMP_QUERY"
                );
            }
            None
        };

        let viewport = Viewport::new(&device, w, h);
        let directional_macro = std::env::var_os("VOXEL_RN6_RANGES").is_some_and(|v| v == "1");
        if directional_macro {
            println!("[rn6] rangos de índices por dirección en ×2 y ×4");
        }
        Ok(Self {
            owner: ThreadGuard::here(),
            surface,
            device,
            queue,
            config,
            info: BackendInfo {
                name: info_raw.name,
                backend: format!("{:?}", info_raw.backend),
                device_type: format!("{:?}", info_raw.device_type),
                max_texture_dim: limits.max_texture_dimension_2d,
                max_array_layers: limits.max_texture_array_layers,
            },
            viewport,
            pipeline,
            sky_pipeline,
            camera_buf,
            camera_bg,
            characters: None,
            character_storage: adapter
                .get_downlevel_capabilities()
                .flags
                .contains(DownlevelFlags::VERTEX_STORAGE)
                && adapter.limits().max_storage_buffers_per_shader_stage > 0,
            rabbit_camera: world.camera_layout,
            rabbits: [None, None, None],
            camera: Camera::default(),
            atlas,
            sections: TerrainSections::default(),
            terrain_batch,
            directional_macro,
            origins,
            resident: ResidentGeometry::default(),
            // La reserva del array A32 no cambia con la recarga ni con la capa auxiliar.
            tex_bytes: u64::try_from(stats.capacity_bytes).unwrap_or(u64::MAX),
            // Útiles = cadenas del catálogo (stats del atlas, sin falsear) + la cadena de la
            // capa auxiliar cutout que foliage::upload acaba de subir (5 460 B).
            tex_useful_bytes: u64::try_from(
                stats.uploaded_bytes + vx_core::tex::mips::TILE_MIP_BYTES,
            )
            .unwrap_or(u64::MAX),
            gpu_timer,
            lit,
            lights,
            atmosphere,
            atmosphere_base: atmosphere_config,
            underwater: false,
            terrain_layouts,
            water: None,
            crops: None,
            horizon,
            clouds: None,
            cloud_config: None,
            clouds_volume: None,
            clouds_hidden: false,
            volumetric_enabled: true,
            night_sky,
            overlay: None,
            precipitation: None,
            snow_cover: None,
            lightning: lightning::Lightning::default(),
            bolt: None,
        })
    }

    /// Limpia el payload de luces dinámicas de un slot recién asignado o re-subido para que
    /// nunca herede índices del ocupante anterior.
    fn reset_section_lights(&mut self, key: SectionKey) {
        self.reset_section_lights_scaled(key, 1.0);
    }

    /// Variante con escala LOD: limpia el slot propio de `(key, scale)` sin tocar los demás niveles.
    fn reset_section_lights_scaled(&mut self, key: SectionKey, scale: f32) {
        let Some(runtime) = self.lights.as_mut() else {
            return;
        };
        if let Some(section) = self.sections.get_lod(key, scale) {
            let zeros = [0u8; SECTION_LIGHT_PAYLOAD_BYTES];
            let _ = self
                .origins
                .write_bytes(&self.queue, section.slot, 16, &zeros);
        }
        runtime.invalidate_section_scaled(key, origins::lod_tag(scale));
    }

    /// Crea las nubes volumétricas reutilizando el mapa de clima de la capa 2D ya activa.
    fn create_volumetric_clouds(
        &mut self,
        config: CloudConfig,
        size: u32,
    ) -> Result<(), RenderError> {
        let Some((camera_layout, _)) = self.terrain_layouts.as_ref() else {
            return Err(RenderError::Other(
                "las nubes necesitan la ruta con atmósfera (--atmosphere)".into(),
            ));
        };
        let Some(clouds) = self.clouds.as_ref() else {
            return Err(RenderError::Other(
                "las nubes no se activaron al arrancar: llama enable_clouds".into(),
            ));
        };
        let quality = self
            .atmosphere_base
            .is_some_and(|base| base.quality_flags != 0);
        // La profundidad debe tener `TEXTURE_BINDING` antes de enlazarla en el raymarch.
        self.viewport.make_readable(&self.device);
        let volume = clouds_volume::VolumetricClouds::new(
            &self.device,
            &self.queue,
            self.config.format,
            camera_layout,
            clouds.bind_group_layout(),
            self.viewport.depth(),
            self.viewport.size(),
            config.seed,
            size,
            quality,
            config.volume_d_max,
        )?;
        let (low_w, low_h) = volume.low_size();
        let (half_w, half_h) = volume.half_size();
        println!(
            "[clouds] volumétricas: ruido 3D de {size}³{} + raymarch {low_w}x{low_h} + historia {half_w}x{half_h}x2 ({:.2} MiB color + {:.2} MiB prof.), total {:.2} MiB, preparación y envío del ruido en CPU {:.1} ms",
            if size >= vx_render::clouds::volume::SHAPE_SIZE_ULTRA {
                " + erosión 32³"
            } else {
                ""
            },
            volume.history_color_bytes() as f32 / (1024.0 * 1024.0),
            volume.history_depth_bytes() as f32 / (1024.0 * 1024.0),
            volume.bytes() as f32 / (1024.0 * 1024.0),
            volume.generate_ms()
        );
        self.clouds_volume = Some(volume);
        Ok(())
    }

    /// Actualiza la precipitación GPU (`None` la desactiva sin liberar recursos reservados).
    fn set_precipitation(&mut self, frame: Option<PrecipitationFrame<'_>>) {
        self.owner.check("set_precipitation");
        match frame {
            Some(frame) => {
                self.precipitation
                    .get_or_insert_with(precipitation::Precipitation::new)
                    .set_frame(frame);
            }
            None => {
                if let Some(precipitation) = self.precipitation.as_mut() {
                    precipitation.clear();
                }
            }
        }
    }
}

/// Tamaño del target y su vista de profundidad.
///
/// Lo usa el backend (resize) y lo ejercen las pruebas manuales de GPU: así lo que se
/// prueba al reconfigurar es el **mismo** camino de producción, no una copia. Rehacer el
/// viewport no toca la textura de bloques ni su bind group.
pub(crate) struct Viewport {
    size: (u32, u32),
    depth: TextureView,
    /// La profundidad se puede leer desde un shader (nubes volumétricas, fase B).
    readable: bool,
}

impl Viewport {
    /// Viewport inicial con su vista de profundidad.
    pub(crate) fn new(device: &Device, width: u32, height: u32) -> Self {
        let size = (width.max(1), height.max(1));
        Self {
            size,
            depth: create_depth_view(device, size.0, size.1),
            readable: false,
        }
    }

    /// Rehace la profundidad con `TEXTURE_BINDING` para que el raymarch de las nubes pueda
    /// leerla. No cuesta VRAM extra: es la misma textura con un uso más.
    pub(crate) fn make_readable(&mut self, device: &Device) {
        if !self.readable {
            self.readable = true;
            self.depth = create_depth_view_with(device, self.size.0, self.size.1, true);
        }
    }

    /// Tamaño actual en píxeles.
    pub(crate) fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Vista de profundidad del tamaño actual.
    pub(crate) fn depth(&self) -> &TextureView {
        &self.depth
    }

    /// Reconfigura el tamaño: solo rehace la profundidad.
    pub(crate) fn set_size(&mut self, device: &Device, width: u32, height: u32) {
        let size = (width.max(1), height.max(1));
        if size == self.size {
            return;
        }
        self.size = size;
        self.depth = create_depth_view_with(device, size.0, size.1, self.readable);
    }
}

/// Crea la vista de profundidad del tamaño pedido (la comparten backend y pruebas).
/// Consulta el adaptador que elegiría el juego, sin ventana ni dispositivo.
///
/// Usa los mismos backends (variable `WGPU_BACKEND`) y la misma preferencia de rendimiento
/// que [WgpuBackend::new]. Sin superficie el adaptador puede diferir del de la ventana en
/// equipos con varias GPU; sirve para elegir un preset, no para crear recursos.
pub fn probe_adapter() -> Option<BackendInfo> {
    let instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        ..Default::default()
    }))
    .ok()?;
    let info = adapter.get_info();
    let limits = adapter.limits();
    Some(BackendInfo {
        name: info.name,
        backend: format!("{:?}", info.backend),
        device_type: format!("{:?}", info.device_type),
        max_texture_dim: limits.max_texture_dimension_2d,
        max_array_layers: limits.max_texture_array_layers,
    })
}

pub(crate) fn create_depth_view(device: &Device, width: u32, height: u32) -> TextureView {
    create_depth_view_with(device, width, height, false)
}

/// Como [`create_depth_view`], con `TEXTURE_BINDING` si `readable`.
pub(crate) fn create_depth_view_with(
    device: &Device,
    width: u32,
    height: u32,
    readable: bool,
) -> TextureView {
    let usage = if readable {
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING
    } else {
        TextureUsages::RENDER_ATTACHMENT
    };
    let tex = device.create_texture(&TextureDescriptor {
        label: Some("depth"),
        size: Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage,
        view_formats: &[],
    });
    tex.create_view(&TextureViewDescriptor::default())
}

/// Escena mínima para grabar el pase del mundo.
///
/// La usan render() y las pruebas manuales de GPU: lo que se valida en las pruebas es el
/// código de producción (pipeline, bind groups 0/1/2, culling y dynamic offsets), no una
/// segunda grabación paralela.
pub(crate) struct DrawScene<'a> {
    pub(crate) pipeline: &'a RenderPipeline,
    pub(crate) camera_bg: &'a BindGroup,
    pub(crate) blocks_bg: &'a BindGroup,
    pub(crate) origins_bg: &'a BindGroup,
    pub(crate) sections: DrawSections<'a>,
}

pub(crate) enum DrawSections<'a> {
    Flat(&'a HashMap<SectionKey, GpuSection>),
    Regions(&'a TerrainSections<GpuSection>),
}

impl DrawSections<'_> {
    fn is_empty(&self) -> bool {
        match self {
            Self::Flat(sections) => sections.is_empty(),
            Self::Regions(sections) => sections.is_empty(),
        }
    }
}

/// Resultado de grabar el pase del mundo.
///
/// `draws_visible`/`tris` son los del pase y `*_bytes_visible` son los bytes de los buffers
/// de las secciones **dibujadas** (subconjunto de los residentes que publica `FrameStats`).
/// Se acumulan en el recorrido que ya hace el pase: no hay un barrido extra por frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DrawCounts {
    pub(crate) draws_visible: u32,
    terrain_sections_drawn: u32,
    terrain_bands: [TerrainBandStats; TERRAIN_BANDS],
    horizon_draw: HorizonDrawStats,
    terrain_aabb_tests: u32,
    terrain_culling_time: std::time::Duration,
    pub(crate) tris: u32,
    pub(crate) vb_bytes_visible: u64,
    pub(crate) ib_bytes_visible: u64,
    /// Draw y triángulo del fondo procedural de P7, separados del mundo.
    pub(crate) sky_draws: u32,
    pub(crate) sky_tris: u32,
    /// Draws y triángulos del agua (F9), separados del mundo y del cielo.
    pub(crate) water_draws: u32,
    pub(crate) water_tris: u32,
}

impl DrawCounts {
    fn record_terrain(&mut self, section: &GpuSection, indices: u32, draws: u32) {
        let triangles = indices / 3;
        let band = &mut self.terrain_bands[section.lod_band];
        band.draws += draws;
        band.triangles += triangles;
        self.draws_visible += draws;
        self.terrain_sections_drawn += 1;
        self.tris += triangles;
        let bytes = section.byte_sizes();
        self.vb_bytes_visible += bytes.vb;
        self.ib_bytes_visible += bytes.ib;
    }
}

/// Agua que se graba después del cielo en el mismo pase (F9).
pub(crate) struct WaterPass<'a> {
    pub(crate) runtime: &'a mut WaterRuntime,
    pub(crate) eye: [f32; 3],
}

/// Graba el pase del mundo: limpia color y profundidad, fija pipeline y los grupos 0 y 2
/// una vez por pase, y el grupo 1 con el offset dinámico de cada sección visible.
///
/// Devuelve [`DrawCounts`] con draws, triángulos y bytes visibles.
pub(crate) fn draw_world(
    encoder: &mut CommandEncoder,
    color: &TextureView,
    depth: &TextureView,
    scene: &DrawScene<'_>,
    camera: &Camera,
    timestamp_writes: Option<RenderPassTimestampWrites<'_>>,
) -> DrawCounts {
    draw_world_impl(
        encoder,
        color,
        depth,
        scene,
        camera,
        timestamp_writes,
        None,
        None,
        None,
        None,
        None,
        None,
    )
}

/// Igual que draw_world pero enlazando además el grupo 3 (UBO global de luces).
/// La grabación es la misma; no hay un segundo pase ni una segunda implementación.
pub(crate) fn draw_world_with_lights(
    encoder: &mut CommandEncoder,
    color: &TextureView,
    depth: &TextureView,
    scene: &DrawScene<'_>,
    camera: &Camera,
    timestamp_writes: Option<RenderPassTimestampWrites<'_>>,
    lights_bg: &BindGroup,
) -> DrawCounts {
    draw_world_impl(
        encoder,
        color,
        depth,
        scene,
        camera,
        timestamp_writes,
        None,
        Some(lights_bg),
        None,
        None,
        None,
        None,
    )
}

/// Igual que [`draw_world`], pero dibuja el cielo procedural con el pipeline de P7 después del
/// mundo dentro del mismo render pass. El cielo usa un estado compatible con el depth attachment,
/// pasa solo donde el depth clear sigue intacto y no escribe profundidad.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_world_with_atmosphere(
    encoder: &mut CommandEncoder,
    color: &TextureView,
    depth: &TextureView,
    scene: &DrawScene<'_>,
    camera: &Camera,
    timestamp_writes: Option<RenderPassTimestampWrites<'_>>,
    sky_pipeline: &RenderPipeline,
    water: Option<WaterPass<'_>>,
) -> DrawCounts {
    draw_world_impl(
        encoder,
        color,
        depth,
        scene,
        camera,
        timestamp_writes,
        Some(sky_pipeline),
        None,
        water,
        None,
        None,
        None,
    )
}

/// Ruta P7 sobre P6: un solo pass, un solo conjunto de timestamps y el grupo 3 de luces.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_world_with_lights_atmosphere(
    encoder: &mut CommandEncoder,
    color: &TextureView,
    depth: &TextureView,
    scene: &DrawScene<'_>,
    camera: &Camera,
    timestamp_writes: Option<RenderPassTimestampWrites<'_>>,
    sky_pipeline: &RenderPipeline,
    lights_bg: &BindGroup,
    water: Option<WaterPass<'_>>,
) -> DrawCounts {
    draw_world_impl(
        encoder,
        color,
        depth,
        scene,
        camera,
        timestamp_writes,
        Some(sky_pipeline),
        Some(lights_bg),
        water,
        None,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_world_impl(
    encoder: &mut CommandEncoder,
    color: &TextureView,
    depth: &TextureView,
    scene: &DrawScene<'_>,
    camera: &Camera,
    timestamp_writes: Option<RenderPassTimestampWrites<'_>>,
    sky_pipeline: Option<&RenderPipeline>,
    lights_bg: Option<&BindGroup>,
    water: Option<WaterPass<'_>>,
    crops: Option<&CropRuntime>,
    horizon: Option<&horizon::Horizon>,
    clouds: Option<&clouds::CloudsRuntime>,
) -> DrawCounts {
    draw_world_timed(
        encoder,
        color,
        depth,
        scene,
        camera,
        timestamp_writes,
        None,
        sky_pipeline,
        lights_bg,
        water,
        crops,
        horizon,
        clouds,
        None,
        None,
        None,
        None,
    )
}

fn draw_terrain_section(
    pass: &mut RenderPass<'_>,
    scene: &DrawScene<'_>,
    section: &GpuSection,
    planes: &[Plane; 6],
    eye: [f32; 3],
    counts: &mut DrawCounts,
) {
    let ranges = section
        .directional_ranges
        .as_ref()
        .map(|ranges| ranges.visible(planes, eye));
    let full = ranges.is_none().then_some(0..section.index_count);
    let mut ranges = ranges.into_iter().flatten().chain(full);
    let Some(first) = ranges.next() else {
        return;
    };
    let offset = (u64::from(section.slot) * ORIGIN_STRIDE) as u32;
    pass.set_bind_group(1, scene.origins_bg, &[offset]);
    pass.set_vertex_buffer(0, section.geometry.vertex_slice());
    pass.set_index_buffer(section.geometry.index_slice(), IndexFormat::Uint32);
    let mut indices = 0;
    let mut draws = 0;
    for range in std::iter::once(first).chain(ranges) {
        indices += range.end - range.start;
        draws += 1;
        pass.draw_indexed(range, 0, 0..1);
    }
    counts.record_terrain(section, indices, draws);
}

#[allow(clippy::too_many_arguments)]
fn draw_world_timed(
    encoder: &mut CommandEncoder,
    color: &TextureView,
    depth: &TextureView,
    scene: &DrawScene<'_>,
    camera: &Camera,
    timestamp_writes: Option<RenderPassTimestampWrites<'_>>,
    mut cloud_timing: Option<&mut FrameTiming<'_>>,
    sky_pipeline: Option<&RenderPipeline>,
    lights_bg: Option<&BindGroup>,
    water: Option<WaterPass<'_>>,
    crops: Option<&CropRuntime>,
    horizon: Option<&horizon::Horizon>,
    clouds: Option<&clouds::CloudsRuntime>,
    // Estrellas y, con las nubes volumétricas, el bind group de su mapa de clima (C6).
    night: Option<(&night_sky::NightSky, Option<&BindGroup>)>,
    batch: Option<terrain_batch::BatchPass<'_>>,
    rabbits: Option<&[Option<rabbits::Rabbits>; 3]>,
    characters: Option<&characters::Characters>,
) -> DrawCounts {
    let planes = frustum_planes(&camera.view_proj);
    let mut counts = DrawCounts::default();

    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("world"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: color,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                // P7 dibuja el triángulo después del mundo únicamente donde el depth clear
                // sigue en 1.0. El clear negro evita depender de un píxel no cubierto si el
                // driver recorta el triángulo; no altera la ruta legacy.
                load: LoadOp::Clear(if sky_pipeline.is_some() {
                    Color::BLACK
                } else {
                    SKY
                }),
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: Some(Operations {
                load: LoadOp::Clear(horizon.map_or(1.0, |h| h.stats().depth.clear())),
                store: StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    if !scene.sections.is_empty() {
        pass.set_pipeline(scene.pipeline);
        // Grupos 0 (cámara), 2 (texturas) y, si la ruta lo pide, 3 (luces) una vez/pase.
        pass.set_bind_group(0, scene.camera_bg, &[]);
        pass.set_bind_group(2, scene.blocks_bg, &[]);
        if let Some(bind_group) = lights_bg {
            pass.set_bind_group(3, bind_group, &[]);
        }
        // Las secciones visibles se dibujan **de cerca a lejos**: lo cercano escribe la
        // profundidad primero y el test de profundidad descarta los fragmentos tapados antes
        // de sombrearlos (el sombreado es lo caro en una GPU integrada). El orden sale de la
        // distancia en secciones al ojo, con la clave como desempate, así que es estable y
        // no depende del orden del `HashMap`. La imagen no cambia: el terreno es opaco o de
        // recorte y siempre escribe profundidad.
        let started = std::time::Instant::now();
        let (visible, tests) = match scene.sections {
            DrawSections::Regions(sections) => {
                counts.terrain_bands = sections.band_stats();
                sections.collect(&planes, camera.eye)
            }
            DrawSections::Flat(sections) => {
                let eye = eye_section(camera.eye);
                let mut visible = Vec::with_capacity(sections.len());
                for (&key, section) in sections {
                    let band = &mut counts.terrain_bands[section.lod_band];
                    band.resident += 1;
                    band.ready += 1;
                    if !aabb_culled(&planes, section.aabb_min, section.aabb_max) {
                        visible.push((distance_sq(eye, key), key, section));
                    }
                }
                visible.sort_unstable_by_key(|&(distance, key, _)| (distance, key));
                (visible, sections.len() as u32)
            }
        };
        counts.terrain_culling_time = started.elapsed();
        counts.terrain_aabb_tests = tests;
        let batched = batch.is_some_and(|batch| {
            batch.runtime.draw(
                batch.device,
                batch.queue,
                batch.origins,
                batch.lit_slots,
                &mut pass,
                scene,
                &visible,
                &planes,
                camera.eye,
                &mut counts,
            )
        });
        if !batched {
            for (_, _, section) in visible {
                draw_terrain_section(&mut pass, scene, section, &planes, camera.eye, &mut counts);
            }
        }
    }

    // F8-P6.3: los cultivos van con la pipeline y los grupos del terreno (ya puestos), justo
    // después del terreno: escriben profundidad, así que el cielo y el agua los respetan.
    if let Some(crops) = crops {
        if !scene.sections.is_empty() {
            let drawn = crops.draw(&mut pass, &planes);
            counts.draws_visible += drawn.draws;
            counts.tris += drawn.tris;
        }
    }

    if let Some(characters) = characters {
        let (draws, tris) = characters.draw(&mut pass, scene.camera_bg);
        counts.tris += tris;
        counts.draws_visible += draws;
    }
    for rabbits in rabbits
        .into_iter()
        .flatten()
        .flatten()
        .filter(|r| r.count > 0)
    {
        counts.tris += rabbits.draw(&mut pass, scene.camera_bg);
        counts.draws_visible += 1;
    }

    if let Some(horizon) = horizon {
        horizon.draw(&mut pass, scene.camera_bg);
        let stats = horizon.stats();
        counts.horizon_draw = HorizonDrawStats {
            tiles: stats.leaves,
            draws: stats.draws,
            triangles: stats.triangles,
        };
    }

    // ADR-010: con la cámara bajo la capa, el cielo con nubes sustituye al triángulo de cielo.
    let clouds_sky = if let Some(clouds) =
        clouds.filter(|clouds| sky_pipeline.is_some() && clouds.draws_sky())
    {
        let end = cloud_timing
            .as_deref_mut()
            .and_then(|timing| timing.begin_cloud_in_pass(&mut pass));
        let drawn = clouds.draw_sky(&mut pass, scene.camera_bg);
        if let (Some(timing), Some(end_query)) = (cloud_timing.as_deref(), end) {
            timing.end_cloud_in_pass(&mut pass, end_query);
        }
        drawn
    } else {
        false
    };
    if clouds_sky {
        counts.sky_draws = 1;
        counts.sky_tris = 1;
    } else if let Some(sky_pipeline) = sky_pipeline {
        // El mundo ya escribió profundidad en sus píxeles visibles. Con z=1 y Equal, el
        // fondo solo cubre los píxeles que siguen vacíos; no sombrea objetos ni plantas.
        pass.set_pipeline(sky_pipeline);
        pass.set_bind_group(0, scene.camera_bg, &[]);
        pass.draw(0..3, 0..1);
        counts.sky_draws = 1;
        counts.sky_tris = 1;
    }

    // Fase C (C5): estrellas y luna sobre el cielo, antes del agua. Con la capa 2D de nubes
    // en el cielo, la variante que las nubes tapan.
    if let Some((night, volumetric)) = night {
        let star_clouds = match volumetric {
            Some(weather) => night_sky::StarClouds::Volumetric(weather),
            None => clouds
                .filter(|_| clouds_sky)
                .map_or(night_sky::StarClouds::Open, |clouds| {
                    night_sky::StarClouds::Layer(clouds.bind_group())
                }),
        };
        night.draw(&mut pass, scene.camera_bg, star_clouds);
    }

    // F9: el agua va al final (terreno → cielo → agua), con mezcla alfa y sin escribir
    // profundidad; así el cielo (Equal, z=1) no la pisa y el agua se mezcla con él.
    if let Some(water) = water {
        let drawn: WaterCounts = water.runtime.draw(
            &mut pass,
            &planes,
            water.eye,
            scene.camera_bg,
            scene.blocks_bg,
        );
        counts.water_draws = drawn.draws;
        counts.water_tris = drawn.tris;
    }

    // ADR-010: con la cámara por encima de la capa, el disco va después del agua: debe
    // taparla, y el agua no escribe profundidad.
    if let Some(clouds) = clouds.filter(|clouds| clouds.draws_disc()) {
        let end = cloud_timing
            .as_deref_mut()
            .and_then(|timing| timing.begin_cloud_in_pass(&mut pass));
        counts.sky_draws += clouds.draw(&mut pass, scene.camera_bg);
        if let (Some(timing), Some(end_query)) = (cloud_timing.as_deref(), end) {
            timing.end_cloud_in_pass(&mut pass, end_query);
        }
    }

    counts
}

/// Da de alta (o reemplaza) una sección en GPU a escala `1.0`.
#[allow(clippy::too_many_arguments)]
fn upload_buffers_gpu(
    device: &Device,
    queue: &Queue,
    origins: &mut Origins,
    sections: &mut impl SectionStorage,
    section_layout: &BindGroupLayout,
    key: SectionKey,
    vertex_bytes: &[u8],
    indices: &[u32],
) {
    upload_buffers_gpu_scaled(
        device,
        queue,
        origins,
        sections,
        section_layout,
        key,
        vertex_bytes,
        indices,
        1.0,
        None,
        None,
    );
}

/// Da de alta (o reemplaza) una sección en GPU con escala explícita `scale` en `origin.w`.
///
/// Con `scale == 1.0` el AABB, el origen y la inserción en regiones son idénticos al camino
/// de detalle; con `scale != 1.0` el AABB cubre `(32 · scale)³` bloques y entra fuera de las
/// regiones de detalle (`TerrainSections::insert_scaled`).
#[allow(clippy::too_many_arguments)]
fn upload_buffers_gpu_scaled(
    device: &Device,
    queue: &Queue,
    origins: &mut Origins,
    sections: &mut impl SectionStorage,
    section_layout: &BindGroupLayout,
    key: SectionKey,
    vertex_bytes: &[u8],
    indices: &[u32],
    scale: f32,
    batch: Option<&mut terrain_batch::TerrainBatch>,
    directional_ranges: Option<directional_ranges::DirectionalRanges>,
) {
    if vertex_bytes.is_empty() || indices.is_empty() {
        // Sección vacía (todo aire): se marca como residente sin buffers para no reintentar
        // meshearla cada frame. También se devuelve el slot de origen: sin geometría no se
        // dibuja y el hueco queda reutilizable (se reescribe al subirla otra vez).
        sections.remove_lod(key, scale);
        origins.free_lod(key, scale);
        return;
    }
    let allocation = batch
        .filter(|_| scale == 1.0)
        .and_then(|batch| batch.upload(device, queue, vertex_bytes, indices));
    let geometry = match allocation {
        Some(allocation) => Geometry::Arena(allocation),
        None => Geometry::Dedicated {
            vertices: device.create_buffer_init(&util::BufferInitDescriptor {
                label: Some("sec-vb"),
                contents: vertex_bytes,
                usage: BufferUsages::VERTEX,
            }),
            indices: device.create_buffer_init(&util::BufferInitDescriptor {
                label: Some("sec-ib"),
                contents: bytemuck::cast_slice(indices),
                usage: BufferUsages::INDEX,
            }),
        },
    };
    let (aabb_min, aabb_max) = if scale == 1.0 {
        key.aabb()
    } else {
        key.aabb_scaled(scale)
    };
    // Slot del origen: se reutiliza dentro del espacio de claves propio de `(key, scale)`.
    let slot = origins.alloc_lod(device, queue, section_layout, key, scale);
    let origin = [aabb_min[0], aabb_min[1], aabb_min[2], scale];
    origins.write(queue, slot, origin);
    sections.insert_lod(
        key,
        GpuSection {
            geometry,
            index_count: indices.len() as u32,
            directional_ranges,
            aabb_min,
            aabb_max,
            slot,
            lod_band: frustum::lod_band(origins::lod_tag(scale)),
        },
        scale,
    );
}

/// Alta de una sección legacy (8 B por vértice). La usan el backend y las pruebas GPU.
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_section_gpu(
    device: &Device,
    queue: &Queue,
    origins: &mut Origins,
    sections: &mut impl SectionStorage,
    section_layout: &BindGroupLayout,
    key: SectionKey,
    vertices: &[MeshVertex],
    indices: &[u32],
) {
    upload_buffers_gpu(
        device,
        queue,
        origins,
        sections,
        section_layout,
        key,
        bytemuck::cast_slice(vertices),
        indices,
    );
}

/// Alta de una sección iluminada (12 B por vértice) a escala `1.0`.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_section_lit_gpu(
    device: &Device,
    queue: &Queue,
    origins: &mut Origins,
    sections: &mut impl SectionStorage,
    section_layout: &BindGroupLayout,
    key: SectionKey,
    vertices: &[LitVertex],
    indices: &[u32],
) {
    upload_section_lit_scaled_gpu(
        device,
        queue,
        origins,
        sections,
        section_layout,
        key,
        vertices,
        indices,
        1.0,
    );
}

/// Alta de una sección iluminada (12 B por vértice) con escala explícita `scale` en `origin.w`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_section_lit_scaled_gpu(
    device: &Device,
    queue: &Queue,
    origins: &mut Origins,
    sections: &mut impl SectionStorage,
    section_layout: &BindGroupLayout,
    key: SectionKey,
    vertices: &[LitVertex],
    indices: &[u32],
    scale: f32,
) {
    upload_buffers_gpu_scaled(
        device,
        queue,
        origins,
        sections,
        section_layout,
        key,
        bytemuck::cast_slice(vertices),
        indices,
        scale,
        None,
        None,
    );
}

/// Da de alta o reemplaza una sección y actualiza la memoria de geometría residente.
///
/// Es la ruta que usan el backend y las pruebas de GPU para que el alta que se valida sea
/// la de producción. El cambio se calcula con el tamaño de la sección anterior y el de la
/// nueva: no se recorre el mapa de secciones ni se duplica.
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_section_tracked(
    device: &Device,
    queue: &Queue,
    origins: &mut Origins,
    sections: &mut impl SectionStorage,
    resident: &mut ResidentGeometry,
    section_layout: &BindGroupLayout,
    key: SectionKey,
    vertices: &[MeshVertex],
    indices: &[u32],
) {
    let previous = sections.get_lod(key, 1.0).map(GpuSection::byte_sizes);
    upload_section_gpu(
        device,
        queue,
        origins,
        sections,
        section_layout,
        key,
        vertices,
        indices,
    );
    let next = sections.get_lod(key, 1.0).map(GpuSection::byte_sizes);
    resident.apply(previous, next);
}

/// Alta o reemplazo de una sección iluminada con escala `scale` y contabilidad de memoria.
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_section_lit_scaled_tracked(
    device: &Device,
    queue: &Queue,
    origins: &mut Origins,
    sections: &mut impl SectionStorage,
    resident: &mut ResidentGeometry,
    section_layout: &BindGroupLayout,
    key: SectionKey,
    vertices: &[LitVertex],
    indices: &[u32],
    scale: f32,
    batch: Option<&mut terrain_batch::TerrainBatch>,
    directional_macro: bool,
) {
    let previous = sections.get_lod(key, scale).map(GpuSection::byte_sizes);
    let directional_ranges = if directional_macro && matches!(scale, 2.0 | 4.0) {
        directional_ranges::DirectionalRanges::from_mesh(vertices, indices, key.origin(), scale)
    } else {
        None
    };
    upload_buffers_gpu_scaled(
        device,
        queue,
        origins,
        sections,
        section_layout,
        key,
        bytemuck::cast_slice(vertices),
        indices,
        scale,
        batch,
        directional_ranges,
    );
    let next = sections.get_lod(key, scale).map(GpuSection::byte_sizes);
    resident.apply(previous, next);
}

/// Descarga una sección de detalle (`scale = 1.0`) y actualiza la memoria residente (O(1)).
///
/// Producción pasa por [`remove_section_scaled_tracked`]; este atajo queda para las pruebas.
#[cfg(test)]
pub(crate) fn remove_section_tracked(
    origins: &mut Origins,
    sections: &mut impl SectionStorage,
    resident: &mut ResidentGeometry,
    key: SectionKey,
) {
    remove_section_scaled_tracked(origins, sections, resident, key, 1.0);
}

/// Descarga una sección en el espacio de claves de `scale` y actualiza la memoria residente (O(1)).
pub(crate) fn remove_section_scaled_tracked(
    origins: &mut Origins,
    sections: &mut impl SectionStorage,
    resident: &mut ResidentGeometry,
    key: SectionKey,
    scale: f32,
) {
    let previous = sections
        .remove_lod(key, scale)
        .map(|section| section.byte_sizes());
    origins.free_lod(key, scale);
    resident.apply(previous, None);
}

impl RenderBackend for WgpuBackend {
    fn info(&self) -> &BackendInfo {
        &self.info
    }

    fn size(&self) -> (u32, u32) {
        self.viewport.size()
    }

    fn resize(&mut self, width: u32, height: u32) {
        self.owner.check("resize");
        if width == 0 || height == 0 || (width, height) == self.viewport.size() {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        // El viewport solo rehace la profundidad: la textura de bloques (grupo 2) y su bind
        // group siguen siendo los mismos, y no se sube ninguna capa.
        self.viewport.set_size(&self.device, width, height);
        if let Some(volumetric) = self.clouds_volume.as_mut() {
            volumetric.resize(&self.device, self.viewport.depth(), self.viewport.size());
        }
    }

    fn begin_horizon(&mut self, leaves: u32, cells: u32) -> Result<(), RenderError> {
        self.owner.check("begin_horizon");
        self.horizon
            .as_mut()
            .ok_or_else(|| RenderError::Other("horizonte inactivo".into()))?
            .begin(leaves, cells)
    }

    fn upload_horizon_tile(
        &mut self,
        origin: [i32; 2],
        vertices: &mut [HorizonVertex],
    ) -> Result<(), RenderError> {
        self.owner.check("upload_horizon_tile");
        self.horizon
            .as_mut()
            .ok_or_else(|| RenderError::Other("horizonte inactivo".into()))?
            .upload(&self.queue, origin, vertices)
    }

    fn finish_horizon(&mut self) -> Result<(), RenderError> {
        self.owner.check("finish_horizon");
        self.horizon
            .as_mut()
            .ok_or_else(|| RenderError::Other("horizonte inactivo".into()))?
            .finish()
    }

    fn clear_horizon(&mut self) {
        self.owner.check("clear_horizon");
        if let Some(horizon) = self.horizon.as_mut() {
            horizon.clear();
        }
    }

    fn horizon_stats(&self) -> Option<HorizonStats> {
        self.horizon.as_deref().map(horizon::Horizon::stats)
    }

    fn upload_section(
        &mut self,
        key: SectionKey,
        vertices: &[MeshVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.owner.check("upload_section");
        if self.lit {
            return Err(RenderError::Other(
                "backend iluminado: usa upload_section_lit (12 B)".into(),
            ));
        }
        // El layout del grupo 1 sale del pipeline real: es el que usa el bind group de
        // orígenes al crecer.
        let section_layout = self.pipeline.get_bind_group_layout(1);
        upload_section_tracked(
            &self.device,
            &self.queue,
            &mut self.origins,
            &mut self.sections,
            &mut self.resident,
            &section_layout,
            key,
            vertices,
            indices,
        );
        Ok(())
    }

    fn upload_section_lit(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.owner.check("upload_section_lit");
        if !self.lit {
            return Err(RenderError::Other(
                "backend legacy: crea el backend con new_with_textures_lit (12 B)".into(),
            ));
        }
        let section_layout = self.pipeline.get_bind_group_layout(1);
        upload_section_lit_scaled_tracked(
            &self.device,
            &self.queue,
            &mut self.origins,
            &mut self.sections,
            &mut self.resident,
            &section_layout,
            key,
            vertices,
            indices,
            1.0,
            self.terrain_batch.as_mut(),
            false,
        );
        if let Some(horizon) = self.horizon.as_mut() {
            horizon.dirty = true;
        }
        self.reset_section_lights(key);
        Ok(())
    }

    fn upload_section_lit_scaled(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
        scale: f32,
    ) -> Result<(), RenderError> {
        self.owner.check("upload_section_lit_scaled");
        if !self.lit {
            return Err(RenderError::Other(
                "backend legacy: crea el backend con new_with_textures_lit (12 B)".into(),
            ));
        }
        if !scale.is_finite() || scale <= 0.0 {
            return Err(RenderError::Other(format!(
                "escala de sección inválida: {scale:?} (debe ser finita y > 0)"
            )));
        }
        let section_layout = self.pipeline.get_bind_group_layout(1);
        upload_section_lit_scaled_tracked(
            &self.device,
            &self.queue,
            &mut self.origins,
            &mut self.sections,
            &mut self.resident,
            &section_layout,
            key,
            vertices,
            indices,
            scale,
            self.terrain_batch.as_mut(),
            self.directional_macro,
        );
        if let Some(horizon) = self.horizon.as_mut() {
            horizon.dirty = true;
        }
        self.reset_section_lights_scaled(key, scale);
        Ok(())
    }

    fn remove_section(&mut self, key: SectionKey) {
        self.remove_section_scaled(key, 1.0);
    }

    fn remove_section_scaled(&mut self, key: SectionKey, scale: f32) {
        if let Some(horizon) = self.horizon.as_mut() {
            horizon.dirty = true;
        }
        self.owner.check("remove_section_scaled");
        remove_section_scaled_tracked(
            &mut self.origins,
            &mut self.sections,
            &mut self.resident,
            key,
            scale,
        );
        if let Some(runtime) = self.lights.as_mut() {
            // El historial de histéresis y el payload cachado no pueden sobrevivir a la
            // sección descargada: el mapa de secciones debe quedar acotado.
            runtime.forget_section_scaled(key, origins::lod_tag(scale));
        }
    }

    fn set_dynamic_lights(
        &mut self,
        lights: &[vx_render::lights::DynamicLight],
    ) -> Result<(), RenderError> {
        self.owner.check("set_dynamic_lights");
        let Some(runtime) = self.lights.as_mut() else {
            return Err(RenderError::Other(
                "backend sin luces dinámicas: activa new_with_textures_lit_lights".into(),
            ));
        };
        runtime.set_lights(lights)
    }

    fn set_lights_per_section(&mut self, per_section: u8) -> Result<(), RenderError> {
        self.owner.check("set_lights_per_section");
        let Some(runtime) = self.lights.as_mut() else {
            return Err(RenderError::Other(
                "backend sin luces dinámicas: activa new_with_textures_lit_lights".into(),
            ));
        };
        runtime.set_per_section(per_section)
    }

    fn enable_water(&mut self) -> Result<(), RenderError> {
        self.owner.check("enable_water");
        if self.water.is_some() {
            return Ok(());
        }
        let (Some((camera_layout, section_layout)), true) =
            (self.terrain_layouts.as_ref(), self.lit)
        else {
            return Err(RenderError::Other(
                "el agua necesita la ruta iluminada con atmósfera (--atmosphere)".into(),
            ));
        };
        self.water = Some(WaterRuntime::new_configured(
            &self.device,
            self.config.format,
            camera_layout,
            section_layout,
            &self.atlas.layout,
            WaterPipelineOptions {
                binding_bytes: if self.lights.is_some() {
                    SECTION_UNIFORM_BYTES as u64
                } else {
                    16
                },
                depth: self
                    .horizon
                    .as_ref()
                    .map_or(Depth::Standard, |h| h.stats().depth),
                quality: self
                    .atmosphere_base
                    .is_some_and(|config| config.quality_flags != 0),
            },
        ));
        Ok(())
    }

    fn enable_clouds(&mut self, config: CloudConfig) -> Result<(), RenderError> {
        self.owner.check("enable_clouds");
        if self.clouds.is_some() {
            return Ok(());
        }
        let Some((camera_layout, _)) = self.terrain_layouts.as_ref() else {
            return Err(RenderError::Other(
                "las nubes necesitan la ruta con atmósfera (--atmosphere)".into(),
            ));
        };
        let depth = self
            .horizon
            .as_ref()
            .map_or(Depth::Standard, |horizon| horizon.stats().depth);
        let quality = self
            .atmosphere_base
            .is_some_and(|base| base.quality_flags != 0);
        let (runtime, info) = clouds::CloudsRuntime::new(
            &self.device,
            &self.queue,
            self.config.format,
            camera_layout,
            depth,
            quality,
            config,
        )?;
        println!(
            "[clouds] capa 2D a y={} | detalle {} | mapa de clima 512² con mips {:.2} MiB, generado en {:.1} ms",
            config.altitude,
            config.detail,
            info.texture_bytes as f32 / (1024.0 * 1024.0),
            info.generate_ms
        );
        if let Some(night) = self.night_sky.as_mut() {
            night.enable_clouds(&self.device, runtime.bind_group_layout());
        }
        self.clouds = Some(runtime);
        self.cloud_config = Some(config);
        if let Some(size) = config.volume_size {
            if self.info.backend == "Gl" {
                // GL 4.3 de la HD 4600: sin volumétricas (ADR-010). Queda la capa 2D.
                println!("[clouds] volumétricas no disponibles en GL: se dibuja la capa 2D");
            } else {
                self.create_volumetric_clouds(config, size)?;
            }
        }
        Ok(())
    }

    fn set_front_map(&mut self, map: Option<vx_render::clouds::FrontMap<'_>>) {
        if let Some(clouds) = self.clouds.as_mut() {
            clouds.set_fronts(&self.queue, map);
        }
    }

    fn set_snow_cover(&mut self, cover: Option<vx_render::clouds::SnowCoverFrame<'_>>) {
        if cover.is_some() {
            self.snow_cover.get_or_insert_default().update(cover);
        } else if let Some(layer) = self.snow_cover.as_mut() {
            layer.update(None);
        }
    }

    fn set_lightning(&mut self, bolt: Option<vx_render::clouds::LightningFrame>) {
        self.bolt = bolt;
    }

    fn set_weather(
        &mut self,
        weather: vx_render::clouds::CloudWeather,
        precipitation: Option<PrecipitationFrame<'_>>,
    ) {
        if let Some(clouds) = self.clouds.as_mut() {
            clouds.set_weather(weather.band, weather.climate);
        }
        self.set_precipitation(precipitation);
    }

    fn set_clouds(&mut self, frame: CloudFrame) -> Result<(), RenderError> {
        self.owner.check("set_clouds");
        match self.clouds.as_mut() {
            Some(runtime) => runtime.set_frame(frame),
            None => Ok(()),
        }
    }

    fn set_cloud_mode(&mut self, mode: CloudMode) -> Result<CloudMode, RenderError> {
        self.owner.check("set_cloud_mode");
        let (true, Some(config)) = (self.clouds.is_some(), self.cloud_config) else {
            return Err(RenderError::Other(
                "las nubes no se activaron al arrancar: llama enable_clouds".into(),
            ));
        };
        match mode {
            CloudMode::Off => {
                self.clouds_hidden = true;
                Ok(CloudMode::Off)
            }
            CloudMode::Layer => {
                self.clouds_hidden = false;
                self.volumetric_enabled = false;
                if let Some(volumetric) = self.clouds_volume.as_mut() {
                    volumetric.invalidate_history();
                }
                Ok(CloudMode::Layer)
            }
            CloudMode::Volumetric => {
                if self.info.backend == "Gl" {
                    // GL 4.3 de la HD 4600: sin volumétricas (ADR-010). Queda la capa 2D.
                    self.clouds_hidden = false;
                    self.volumetric_enabled = false;
                    return Ok(CloudMode::Layer);
                }
                if self.clouds_volume.is_none() {
                    let size = config
                        .volume_size
                        .unwrap_or(vx_render::clouds::volume::SHAPE_SIZE_HIGH);
                    self.create_volumetric_clouds(config, size)?;
                }
                self.clouds_hidden = false;
                self.volumetric_enabled = true;
                if let Some(volumetric) = self.clouds_volume.as_mut() {
                    volumetric.invalidate_history();
                }
                Ok(CloudMode::Volumetric)
            }
        }
    }

    fn upload_water_section(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.owner.check("upload_water_section");
        let Some(water) = self.water.as_mut() else {
            return Err(RenderError::Other(
                "agua sin activar: llama enable_water".into(),
            ));
        };
        water.upload(&self.device, &self.queue, key, vertices, indices)
    }

    fn remove_water_section(&mut self, key: SectionKey) {
        self.owner.check("remove_water_section");
        if let Some(water) = self.water.as_mut() {
            water.remove(key);
        }
    }

    fn enable_crops(&mut self) -> Result<(), RenderError> {
        self.owner.check("enable_crops");
        if self.crops.is_some() {
            return Ok(());
        }
        if !self.lit {
            return Err(RenderError::Other(
                "los cultivos necesitan la ruta iluminada (--skylight)".into(),
            ));
        }
        // El layout del grupo 1 sale del pipeline real, igual que en `upload_section_lit`.
        let section_layout = self.pipeline.get_bind_group_layout(1);
        let (binding_bytes, light_payload) = if self.lights.is_some() {
            (SECTION_UNIFORM_BYTES as u64, SECTION_LIGHT_PAYLOAD_BYTES)
        } else {
            (16, 0)
        };
        let bytes = crops_render::upload_textures(&self.queue, &self.atlas.texture)?;
        self.tex_useful_bytes = self.tex_useful_bytes.saturating_add(bytes);
        self.crops = Some(CropRuntime::new(
            &self.device,
            &section_layout,
            binding_bytes,
            light_payload,
        ));
        println!(
            "[farm] cultivos: {} capas cutout desde la {}, {bytes} B; malla aparte con la pipeline del terreno",
            vx_core::tex::crop::STAGES,
            vx_core::tex::crop::LAYER_BASE
        );
        Ok(())
    }

    fn upload_crop_section(
        &mut self,
        key: SectionKey,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> Result<(), RenderError> {
        self.owner.check("upload_crop_section");
        let Some(crops) = self.crops.as_mut() else {
            return Err(RenderError::Other(
                "cultivos sin activar: llama enable_crops".into(),
            ));
        };
        crops.upload(&self.device, &self.queue, key, vertices, indices)
    }

    fn remove_crop_section(&mut self, key: SectionKey) {
        self.owner.check("remove_crop_section");
        if let Some(crops) = self.crops.as_mut() {
            crops.remove(key);
        }
    }

    fn set_characters(&mut self, batches: &[vx_render::CharacterBatch]) {
        self.set_animated(batches, &[]);
    }

    fn set_animated(
        &mut self,
        batches: &[vx_render::CharacterBatch],
        machines: &[vx_render::CharacterBatch],
    ) {
        self.owner.check("set_characters");
        if self.characters.is_none()
            && batches
                .iter()
                .chain(machines)
                .all(|b| b.matrices.is_empty())
        {
            return;
        }
        let chars = self.characters.get_or_insert_with(|| {
            let depth = self
                .horizon
                .as_ref()
                .map_or(Depth::Standard, |h| h.stats().depth);
            characters::Characters::new(
                &self.device,
                self.config.format,
                &self.rabbit_camera,
                depth,
                self.character_storage,
            )
        });
        if machines.iter().all(|b| b.matrices.is_empty()) {
            chars.update(&self.device, &self.queue, batches);
        } else {
            chars.update_scene(&self.device, &self.queue, batches, machines);
        }
    }

    fn set_rabbits(&mut self, instances: &[vx_render::RabbitInstance]) {
        self.set_animals(vx_render::AnimalModel::Rabbit, instances);
    }

    fn set_animals(
        &mut self,
        model: vx_render::AnimalModel,
        instances: &[vx_render::RabbitInstance],
    ) {
        self.owner.check("set_animals");
        let batch = &mut self.rabbits[model as usize];
        if instances.is_empty() && batch.is_none() {
            return;
        }
        let renderer = batch.get_or_insert_with(|| {
            let depth = self
                .horizon
                .as_ref()
                .map_or(Depth::Standard, |h| h.stats().depth);
            rabbits::Rabbits::for_model(
                &self.device,
                &self.queue,
                self.config.format,
                &self.rabbit_camera,
                self.atmosphere.is_some(),
                depth,
                model,
            )
        });
        renderer.update(&self.device, &self.queue, instances);
    }

    fn set_overlay(
        &mut self,
        vertices: &[vx_render::overlay::OverlayVertex],
    ) -> Result<(), RenderError> {
        self.owner.check("set_overlay");
        if vertices.is_empty() && self.overlay.is_none() {
            return Ok(());
        }
        let pass = self.overlay.get_or_insert_with(|| {
            overlay::OverlayPass::new(
                &self.device,
                &self.queue,
                self.config.format,
                &self.atlas.layout,
            )
        });
        pass.upload(&self.device, &self.queue, vertices);
        Ok(())
    }

    fn set_underwater(&mut self, underwater: bool) {
        self.owner.check("set_underwater");
        if underwater == self.underwater {
            return;
        }
        let (Some(runtime), Some(base)) = (self.atmosphere.as_ref(), self.atmosphere_base) else {
            return;
        };
        let config = if underwater { base.underwater() } else { base };
        if runtime.write_config(&self.queue, config).is_ok() {
            self.underwater = underwater;
        }
    }

    fn set_atmosphere(&mut self, config: AtmosphereConfig) -> Result<(), RenderError> {
        self.owner.check("set_atmosphere");
        let Some(runtime) = self.atmosphere.as_ref() else {
            return Ok(());
        };
        if config.quality_flags != self.atmosphere_base.map_or(0, |base| base.quality_flags) {
            return Err(RenderError::Other(
                "atmósfera: la máscara de calidad no se cambia en marcha".into(),
            ));
        }
        let effective = if self.underwater {
            config.underwater()
        } else {
            config
        };
        runtime.write_config(&self.queue, effective)?;
        self.atmosphere_base = Some(config);
        Ok(())
    }

    fn set_emissive(
        &mut self,
        table: &vx_render::emissive::EmissiveTable,
    ) -> Result<bool, RenderError> {
        self.owner.check("set_emissive");
        let Some(runtime) = self.atmosphere.as_ref() else {
            return Ok(false);
        };
        runtime.write_emissive(&self.queue, table);
        Ok(true)
    }

    fn resident_sections(&self) -> usize {
        self.sections.len()
    }

    fn detail_mesh_resident(&self, key: SectionKey) -> bool {
        self.sections.get_by_tag(key, 0).is_some()
    }

    fn visible_detail_mesh_bytes(&self, key: SectionKey) -> u64 {
        self.sections.get_by_tag(key, 0).map_or(0, |section| {
            let bytes = section.byte_sizes();
            bytes.vb + bytes.ib
        })
    }

    fn supports_terrain_handoffs(&self) -> bool {
        true
    }

    fn set_terrain_mesh_visibility(
        &mut self,
        key: SectionKey,
        scale: f32,
        visibility: vx_render::TerrainMeshVisibility,
    ) {
        self.owner.check("set_terrain_mesh_visibility");
        use vx_render::TerrainMeshVisibility::{Staged, Visible};
        let changed = match visibility {
            Staged => self.sections.stage_lod(key, scale),
            Visible => {
                let bounds = self
                    .sections
                    .get_lod(key, scale)
                    .map(|mesh| (mesh.aabb_min, mesh.aabb_max));
                bounds.is_some_and(|bounds| self.sections.publish_lod(key, scale, bounds))
            }
        };
        if changed {
            if let Some(horizon) = self.horizon.as_mut() {
                horizon.dirty = true;
            }
        }
        if scale == 1.0 {
            if let Some(water) = self.water.as_mut() {
                water.set_visibility(key, visibility);
            }
        }
    }

    fn set_camera(&mut self, camera: Camera) {
        self.owner.check("set_camera");
        self.camera = if self.atmosphere.is_some() {
            sanitize_camera(camera)
        } else {
            camera
        };
    }

    /// Recarga **una** capa del atlas y sus mips (F4-P9).
    ///
    /// Valida la capa y el contrato de los seis niveles antes de tocar la GPU, y escribe con
    /// `write_texture` (staging de CPU, sin espera ni sincronización). No toca la geometría,
    /// ni el pipeline, ni el bind group del grupo 2: solo los texeles de esa capa. Por eso
    /// **no** modifica `resident` (la memoria de geometría no cambia) ni `tex_useful_bytes`
    /// (la cadena se reescribe en su capa; no se suben capas nuevas).
    fn reload_texture_layer(
        &mut self,
        layer: u16,
        mips: &[&[u8]],
    ) -> Result<LayerReload, RenderError> {
        self.owner.check("reload_texture_layer");
        let (_, _, capacity) = self.atlas.size();
        reload::validate_layer(layer, capacity, mips)?;
        let report = reload::upload_layer(&self.queue, &self.atlas.texture, layer, mips);
        Ok(LayerReload {
            calls: report.calls,
            bytes: report.bytes,
            cpu_ms: report.plan_ms + report.staging_ms,
        })
    }

    fn upload_light_occlusion(
        &mut self,
        volume: &mut vx_render::occlusion::OcclusionVolume,
    ) -> Result<u64, RenderError> {
        self.owner.check("upload_light_occlusion");
        let runtime = self.lights.as_mut().ok_or_else(|| {
            RenderError::Other("oclusión de luces sin la ruta de luces dinámicas".into())
        })?;
        runtime.upload_occlusion(&self.queue, volume)
    }

    fn render(&mut self, t: f32) -> Result<FrameStats, RenderError> {
        self.owner.check("render");
        let started = std::time::Instant::now();
        if self.atmosphere.is_some() {
            // También cubre consumidores que llaman render() antes de fijar una cámara.
            self.camera = sanitize_camera(self.camera);
        }
        let gpu_sample = match &mut self.gpu_timer {
            Some(timer) => timer.collect_sample(&self.device)?,
            None => None,
        };

        self.queue.write_buffer(
            &self.camera_buf,
            0,
            bytemuck::cast_slice(&[self.camera.view_proj]),
        );

        let texture = match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(t) => t,
            CurrentSurfaceTexture::Suboptimal(t) => t,
            CurrentSurfaceTexture::Outdated | CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return Err(RenderError::SurfaceOutdated);
            }
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => {
                // No hubo dibujo, pero la geometría y el array siguen residentes.
                return Ok(FrameStats {
                    vb_bytes: self.resident.vb(),
                    ib_bytes: self.resident.ib(),
                    tex_bytes: self.tex_bytes,
                    tex_useful_bytes: self.tex_useful_bytes,
                    ..FrameStats::default()
                });
            }
            CurrentSurfaceTexture::Validation => {
                return Err(RenderError::Other("swapchain invalida".into()));
            }
        };
        let view = texture
            .texture
            .create_view(&TextureViewDescriptor::default());
        let cpu_start = std::time::Instant::now();

        // Solo las mallas visibles cuentan como dibujos: las preparadas de un relevo están
        // ocultas y no deben inflar la métrica por frame.
        let total = self.sections.visible_len() as u32;

        // F7-P6: preparar/seleccionar/escribir uniforms antes de grabar el pase. Si la
        // ruta no tiene luces dinámicas, no se ejecuta nada de esto.
        let light_stats = match self.lights.as_mut() {
            Some(runtime) => {
                Some(runtime.prepare(&self.queue, &self.origins, &self.sections, &self.camera)?)
            }
            None => None,
        };

        if let Some(runtime) = self.atmosphere.as_ref() {
            // P9: el tiempo de render alimenta solo el parpadeo determinista de la
            // antorcha; sin la mejora activa el shader no lo lee.
            if let Some(horizon) = &self.horizon {
                runtime.write_frame_with_depth(
                    &self.queue,
                    self.camera,
                    self.viewport.size(),
                    t,
                    horizon.stats().depth,
                );
            } else {
                runtime.write_frame(&self.queue, self.camera, self.viewport.size(), t);
            }
        }

        if let Some(clouds) = self.clouds.as_mut() {
            clouds.write(&self.queue, self.camera.eye);
        }
        if let Some(night) = self.night_sky.as_ref() {
            night.write(&self.queue, self.viewport.size(), t);
        }

        if let Some(horizon) = self.horizon.as_mut() {
            let [x, _, z] = eye_section(self.camera.eye);
            horizon.update_coverage(
                &self.queue,
                [x, z]
                    .map(|c| c.clamp(i64::from(i32::MIN + 128), i64::from(i32::MAX - 128)) as i32),
                &self.sections,
            );
        }

        let mut timing = self.gpu_timer.as_ref().and_then(GpuTimer::begin_frame);
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("frame"),
            });
        let (counts, volumetric_active) = {
            let ts_writes = timing.as_ref().map(FrameTiming::world_pass);
            let scene = DrawScene {
                pipeline: &self.pipeline,
                camera_bg: &self.camera_bg,
                blocks_bg: &self.atlas.bind_group,
                origins_bg: self.origins.bind_group(),
                sections: DrawSections::Regions(&self.sections),
            };
            let eye = self.camera.eye;
            // Una sola grabación: el cielo (y el agua) solo con atmósfera, el grupo 3 solo con
            // luces dinámicas. Equivale a las cuatro variantes `draw_world*`, más los cultivos.
            let sky =
                match self.atmosphere {
                    Some(_) => Some(self.sky_pipeline.as_ref().ok_or_else(|| {
                        RenderError::Other("atmósfera sin pipeline de cielo".into())
                    })?),
                    None => None,
                };
            let water = if sky.is_some() {
                self.water
                    .as_mut()
                    .map(|runtime| WaterPass { runtime, eye })
            } else {
                None
            };
            let volume_selected = self.clouds_volume.is_some()
                && self.volumetric_enabled
                && !self.clouds_hidden
                && !self.underwater
                && sky.is_some();
            // La historia caduca al despejar. Se reutiliza el ruido 3D al volver
            // a nublarse, sin dibujar por error la capa 2D durante el intervalo.
            let volumetric_active = volume_selected
                && self
                    .clouds
                    .as_ref()
                    .is_some_and(clouds::CloudsRuntime::needs_volume);
            let layer_active =
                !self.clouds_hidden && !self.underwater && sky.is_some() && !volume_selected;
            let counts = draw_world_timed(
                &mut encoder,
                &view,
                self.viewport.depth(),
                &scene,
                &self.camera,
                ts_writes,
                timing.as_mut(),
                sky,
                self.lights.as_ref().map(LightsRuntime::bind_group),
                water,
                self.crops.as_ref(),
                self.horizon.as_deref(),
                // Bajo el agua u ocultas no hay nubes que ver; en modo volumétrico se usa el cielo
                // normal sin `clouds-sky` ni disco 2D para no duplicar nubes.
                self.clouds.as_ref().filter(|_| layer_active),
                // Fase C (C5): estrellas solo de noche, con cielo y fuera del agua. Con las
                // volumétricas, también las tapa su mapa de clima (C6).
                self.night_sky
                    .as_ref()
                    .filter(|_| {
                        !self.underwater
                            && sky.is_some()
                            && self
                                .atmosphere_base
                                .is_some_and(|base| base.star_visibility > 0.0)
                    })
                    .map(|night| {
                        let weather = self
                            .clouds
                            .as_ref()
                            .filter(|_| volumetric_active)
                            .map(clouds::CloudsRuntime::bind_group);
                        (night, weather)
                    }),
                self.terrain_batch
                    .as_mut()
                    .map(|runtime| terrain_batch::BatchPass {
                        runtime,
                        device: &self.device,
                        queue: &self.queue,
                        origins: self.origins.buffer(),
                        lit_slots: self.lights.as_ref().map_or(&[], LightsRuntime::lit_slots),
                    }),
                Some(&self.rabbits),
                self.characters.as_ref(),
            );
            if volumetric_active {
                if let (Some(volumetric), Some(clouds)) =
                    (self.clouds_volume.as_mut(), self.clouds.as_ref())
                {
                    if clouds.high_only() {
                        volumetric.draw_high_only(
                            &mut encoder,
                            &view,
                            &self.camera_bg,
                            clouds.bind_group(),
                            timing.as_mut(),
                        );
                    } else {
                        volumetric.draw(
                            &mut encoder,
                            &self.queue,
                            &view,
                            &self.camera_bg,
                            clouds.bind_group(),
                            self.camera,
                            timing.as_mut(),
                        );
                    }
                }
            } else if let Some(volumetric) = self.clouds_volume.as_mut() {
                // Bajo el agua, sin cielo o con las volumétricas inactivas no corren sus pases y
                // la historia caduca.
                volumetric.invalidate_history();
            }
            (counts, volumetric_active)
        };
        let falling = volumetric_active && (self.bolt.is_some() || self.precipitation.is_some());
        if falling || (!self.underwater && self.snow_cover.is_some()) {
            if let Some((camera_layout, _)) = self.terrain_layouts.as_ref() {
                let depth = self
                    .horizon
                    .as_ref()
                    .map_or(Depth::Standard, |h| h.stats().depth);
                let quality = self
                    .atmosphere_base
                    .is_some_and(|base| base.quality_flags != 0);
                let target = precipitation::DrawTarget {
                    color: &view,
                    depth_view: self.viewport.depth(),
                    camera_bg: &self.camera_bg,
                    camera_layout,
                    format: self.config.format,
                    depth,
                    quality,
                    camera: self.camera,
                };
                // Prepara las tres capas fuera del pase y las codifica en uno solo:
                // manto -> rayo -> precipitación.
                let snow_draw = if !self.underwater {
                    self.snow_cover
                        .as_mut()
                        .and_then(|layer| layer.prepare(&self.device, &self.queue, target))
                } else {
                    None
                };
                let (bolt_draw, precip_draw) = if falling {
                    let bolt_draw = self.bolt.and_then(|bolt| {
                        self.lightning
                            .prepare(&self.device, &self.queue, target, bolt)
                    });
                    let precip_draw = self
                        .precipitation
                        .as_mut()
                        .and_then(|layer| layer.prepare(&self.device, &self.queue, target));
                    (bolt_draw, precip_draw)
                } else {
                    (None, None)
                };
                precipitation::encode_weather_pass(
                    &mut encoder,
                    target,
                    &[snow_draw, bolt_draw, precip_draw],
                );
            }
        }
        // z_JUEGO: la interfaz va encima de todo, a tamaño de la superficie.
        if let Some(overlay) = &self.overlay {
            overlay.draw(
                &mut encoder,
                &self.queue,
                &view,
                &self.atlas.bind_group,
                (self.config.width, self.config.height),
            );
        }
        let resolved_timing = timing.map(|frame| frame.resolve(&mut encoder));
        self.queue.submit([encoder.finish()]);
        let encode_submit_ms = cpu_start.elapsed().as_secs_f32() * 1000.0;
        if let (Some(timer), Some(resolved)) = (&mut self.gpu_timer, resolved_timing) {
            timer.request_readback_sample(resolved);
        }
        drop(view);
        self.queue.present(texture);

        Ok(FrameStats {
            presented: true,
            render_ms: started.elapsed().as_secs_f32() * 1000.0,
            encode_submit_ms,
            draws_total: total,
            draws_visible: counts.draws_visible,
            terrain_sections_drawn: counts.terrain_sections_drawn,
            terrain_bands: counts.terrain_bands,
            horizon_draw: counts.horizon_draw,
            terrain_aabb_tests: counts.terrain_aabb_tests,
            terrain_culling_us: counts.terrain_culling_time.as_secs_f32() * 1_000_000.0,
            tris: counts.tris,
            atmosphere_draws: counts.sky_draws,
            atmosphere_tris: counts.sky_tris,
            water_draws: counts.water_draws,
            water_tris: counts.water_tris,
            // Residentes: acumulados O(1) al mutar secciones, no un barrido por frame.
            vb_bytes: self.resident.vb(),
            ib_bytes: self.resident.ib(),
            // Visibles: los acumula draw_world en el recorrido que ya hace para dibujar.
            vb_bytes_visible: counts.vb_bytes_visible,
            ib_bytes_visible: counts.ib_bytes_visible,
            // Textura: capacidad lógica del array y bytes útiles subidos (catálogo + aux).
            tex_bytes: self.tex_bytes,
            tex_useful_bytes: self.tex_useful_bytes,
            gpu_ms: gpu_sample.map(|sample| sample.world_ms),
            gpu_clouds_ms: gpu_sample.and_then(|sample| sample.clouds_ms),
            gpu_clouds_passes_ms: gpu_sample.and_then(|sample| sample.clouds_passes_ms),
            // F7-P6: contadores reales del camino de luces (0 si no está activo).
            active_lights: light_stats.map_or(0, |stats| stats.active),
            light_section_refs: light_stats.map_or(0, |stats| stats.section_refs),
            light_upload_bytes: light_stats.map_or(0, |stats| stats.upload_bytes),
            light_selection_us: light_stats.map_or(0.0, |stats| stats.selection_us),
        })
    }
}

#[cfg(test)]
mod thread_guard_tests {
    use super::ThreadGuard;

    /// El hilo que crea la guardia es el dueño; otro hilo no.
    #[test]
    fn la_guardia_distingue_el_hilo_dueno_de_otro() {
        let guard = ThreadGuard::here();
        assert!(guard.is_owner());
        guard.check("misma_puerta");
        let fuera = std::thread::Builder::new()
            .name("vx-intruso".into())
            .spawn(move || guard.is_owner())
            .expect("hilo")
            .join()
            .expect("sin pánico");
        assert!(!fuera, "otro hilo no puede ser el dueño");
    }

    /// En depuración, tocar una puerta desde otro hilo es un pánico que nombra el hilo y la
    /// puerta. En release la comprobación no existe, así que la prueba solo vale en depuración.
    #[cfg(debug_assertions)]
    #[test]
    fn una_puerta_llamada_desde_otro_hilo_falla_en_depuracion() {
        let guard = ThreadGuard::here();
        let resultado = std::thread::Builder::new()
            .name("vx-intruso".into())
            .spawn(move || guard.check("upload_section"))
            .expect("hilo")
            .join();
        let error = resultado.expect_err("debe fallar");
        let mensaje = error
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| error.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_default();
        assert!(mensaje.contains("upload_section"), "{mensaje}");
        assert!(mensaje.contains("vx-intruso"), "{mensaje}");
    }
}
