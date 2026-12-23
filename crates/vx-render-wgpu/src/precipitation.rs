//! Precipitación GPU (lluvia en trazos y nieve en copos): un pase instanciado perezoso.
//!
//! Usa únicamente un buffer `uniform` de 128 B y una textura entera `R16Sint` de 32×32
//! (2 KiB, leída con `textureLoad` sin sampler), generando los quads como `TriangleStrip`
//! de 4 vértices desde `vertex_index`, sin buffers de almacenamiento ni de vértices para
//! ser compatible con GL, Vulkan, DX12 y Metal. Se reserva en el primer frame que realmente
//! necesita dibujar y respeta profundidad, base de nubes y HDR/SDR.

use vx_core::sim::TICK_HZ;
use vx_render::horizon::Depth;
use vx_render::Camera;
use wgpu::util::DeviceExt;
use wgpu::*;

use crate::DEPTH_FORMAT;

/// Lado del mapa de techos en bloques.
const ROOF_SIDE: usize = 32;
/// Total de columnas en el mapa de techos (32×32 = 1024).
const ROOF_CELLS: usize = ROOF_SIDE * ROOF_SIDE;
/// Tamaño en bloques de la caja horizontal (coincide con el mapa de techos).
const GRID_SIZE: f64 = ROOF_SIDE as f64;
const GRID_I64: i64 = ROOF_SIDE as i64;
/// Altura vertical del volumen que envuelve a la cámara (bloques).
const BOX_HEIGHT: f64 = 32.0;
const BOX_HEIGHT_I64: i64 = 32;
/// Bloques por debajo del ojo donde arranca la envoltura vertical.
const BOX_BELOW_EYE: i64 = 10;
/// Múltiplo de ciclos para que el multiplicador racional `k / 16` sea continuo al envolver.
const SPEED_WRAP_CYCLES: f64 = 16.0;
const FALL_WRAP: f64 = BOX_HEIGHT * SPEED_WRAP_CYCLES;
/// Paso fijo de simulación del juego (`1 / vx_core::sim::TICK_HZ`).
const TICK_SECONDS: f64 = 1.0 / TICK_HZ as f64;
/// Velocidades base de caída (bloques/s) y factores de arrastre de viento.
const RAIN_FALL_SPEED: f64 = 26.0;
const SNOW_FALL_SPEED: f64 = 2.4;
const RAIN_WIND_FACTOR: f64 = 0.80;
const SNOW_WIND_FACTOR: f64 = 0.55;
/// Periodo en segundos del vaivén armónico de los copos.
const SNOW_SWAY_PERIOD: f64 = 4.0;
/// Tope de ticks para integración incremental; saltos mayores recomputan la fase.
const MAX_INTEGRATION_TICKS: f64 = 120.0;
/// Altura de techo que no recorta nada (columna abierta al cielo).
const NO_ROOF_Y: f32 = -1.0e9;
/// Altura de techo que recorta toda la columna (`+inf`).
const FULL_ROOF_Y: f32 = 1.0e9;
/// Escala entera del mapa de techos `R16Sint`: preserva fracciones exactas de 1/16.
const ROOF_SCALE: i32 = 16;
/// Sentinela `R16Sint` para columnas abiertas al cielo (`NO_ROOF_Y`).
const ROOF_SENTINEL_NONE: i16 = i16::MIN;
/// Sentinela `R16Sint` para columnas totalmente cubiertas (`FULL_ROOF_Y`).
const ROOF_SENTINEL_FULL: i16 = i16::MAX;
/// Rango relativo entero útil (`[-2047.9375, +2047.875]` bloques respecto a `roof_base_y`).
const ROOF_REL_MIN: i16 = i16::MIN + 1;
const ROOF_REL_MAX: i16 = i16::MAX - 1;
/// Paso de cuantización del origen Y relativo de techos (bloques).
const ROOF_BASE_STEP: i32 = 1024;
/// Semiancho seguro alrededor de `roof_base_y` antes de recentrar y recodificar (bloques).
const ROOF_SAFE_HALF: i64 = 1536;
/// Límite absoluto de `roof_base_y` (múltiplo de `ROOF_BASE_STEP`, exacto en `f32` e `i32`).
const ROOF_BASE_LIMIT: i64 = (1_000_000_000 / ROOF_BASE_STEP as i64) * ROOF_BASE_STEP as i64;
/// Vértices por quad en `TriangleStrip`.
const QUAD_VERTICES: u32 = 4;
/// Límite de velocidad de viento por eje (bloques/s).
const MAX_WIND_SPEED: f32 = 40.0;
/// Cantidad máxima de quads instanciados con `intensity = 1.0`.
const MAX_INSTANCES: u32 = 4096;

use vx_render::clouds::PrecipitationFrame;

/// Destino y configuración compartidos por las capas climáticas tras las volumétricas.
#[derive(Clone, Copy)]
pub(crate) struct DrawTarget<'a> {
    pub(crate) color: &'a TextureView,
    pub(crate) depth_view: &'a TextureView,
    pub(crate) camera_bg: &'a BindGroup,
    pub(crate) camera_layout: &'a BindGroupLayout,
    pub(crate) format: TextureFormat,
    pub(crate) depth: Depth,
    pub(crate) quality: bool,
    pub(crate) camera: Camera,
}

/// Draw instanciado listo para grabarse dentro del pase climático compartido.
pub(crate) struct WeatherDraw<'a> {
    pub(crate) pipeline: &'a RenderPipeline,
    pub(crate) bind_group: &'a BindGroup,
    pub(crate) vertex_buffer: Option<BufferSlice<'a>>,
    pub(crate) vertex_count: u32,
    pub(crate) instance_count: u32,
}

/// Codifica los draws climáticos activos en un único `RenderPass` respetando su orden.
///
/// No abre ningún pase si todas las capas están inactivas.
pub(crate) fn encode_weather_pass(
    encoder: &mut CommandEncoder,
    target: DrawTarget<'_>,
    draws: &[Option<WeatherDraw<'_>>],
) {
    if !draws.iter().any(|draw| {
        draw.as_ref()
            .is_some_and(|d| d.vertex_count > 0 && d.instance_count > 0)
    }) {
        return;
    }
    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("weather"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: target.color,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: LoadOp::Load,
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: target.depth_view,
            depth_ops: Some(Operations {
                load: LoadOp::Load,
                store: StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    // Las tres capas comparten `camera_layout` y bind group en el slot 0.
    pass.set_bind_group(0, target.camera_bg, &[]);
    for draw in draws
        .iter()
        .flatten()
        .filter(|d| d.vertex_count > 0 && d.instance_count > 0)
    {
        pass.set_pipeline(draw.pipeline);
        pass.set_bind_group(1, draw.bind_group, &[]);
        if let Some(vertex_buffer) = draw.vertex_buffer {
            pass.set_vertex_buffer(0, vertex_buffer);
        }
        pass.draw(0..draw.vertex_count, 0..draw.instance_count);
    }
}

/// Bloque uniform de 128 B compartido con `precipitation.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct PrecipitationParams {
    eye_base: [f32; 4],
    origin_box: [f32; 4],
    motion: [f32; 4],
    advect_snow: [f32; 4],
    weather: [f32; 4],
    light: [f32; 4],
    wrap: [f32; 4],
    meta: [u32; 4],
}

const _: () = assert!(size_of::<PrecipitationParams>() == 128);
const _: () = assert!(ROOF_CELLS * size_of::<i16>() == 2048);

/// Fase de movimiento en `f64` para evitar pérdida de precisión en sesiones largas.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct MotionState {
    last_tick: Option<(u64, f32)>,
    advect_rain: [f64; 2],
    advect_snow: [f64; 2],
    fall_rain: f64,
    fall_snow: f64,
    sway_phase: f64,
}

impl MotionState {
    fn reset(&mut self) {
        self.last_tick = None;
    }

    fn advance(&mut self, tick: u64, alpha: f32, wind: [f32; 2]) {
        let delta_s = self
            .last_tick
            .and_then(|prev| tick_delta_seconds(prev, (tick, alpha)));
        if let Some(dt) = delta_s {
            let wx = f64::from(wind[0]);
            let wz = f64::from(wind[1]);
            self.advect_rain[0] =
                (self.advect_rain[0] + wx * RAIN_WIND_FACTOR * dt).rem_euclid(GRID_SIZE);
            self.advect_rain[1] =
                (self.advect_rain[1] + wz * RAIN_WIND_FACTOR * dt).rem_euclid(GRID_SIZE);
            self.advect_snow[0] =
                (self.advect_snow[0] + wx * SNOW_WIND_FACTOR * dt).rem_euclid(GRID_SIZE);
            self.advect_snow[1] =
                (self.advect_snow[1] + wz * SNOW_WIND_FACTOR * dt).rem_euclid(GRID_SIZE);
            self.fall_rain = (self.fall_rain + RAIN_FALL_SPEED * dt).rem_euclid(FALL_WRAP);
            self.fall_snow = (self.fall_snow + SNOW_FALL_SPEED * dt).rem_euclid(FALL_WRAP);
            self.sway_phase = (self.sway_phase + dt * (std::f64::consts::TAU / SNOW_SWAY_PERIOD))
                .rem_euclid(std::f64::consts::TAU);
        } else {
            // Inicio limpio o salto grande/retroceso: estado determinista desde el tick actual.
            let time_s = (tick as f64 + f64::from(alpha)) * TICK_SECONDS;
            let wx = f64::from(wind[0]);
            let wz = f64::from(wind[1]);
            self.advect_rain = [
                (wx * RAIN_WIND_FACTOR * time_s).rem_euclid(GRID_SIZE),
                (wz * RAIN_WIND_FACTOR * time_s).rem_euclid(GRID_SIZE),
            ];
            self.advect_snow = [
                (wx * SNOW_WIND_FACTOR * time_s).rem_euclid(GRID_SIZE),
                (wz * SNOW_WIND_FACTOR * time_s).rem_euclid(GRID_SIZE),
            ];
            self.fall_rain = (time_s * RAIN_FALL_SPEED).rem_euclid(FALL_WRAP);
            self.fall_snow = (time_s * SNOW_FALL_SPEED).rem_euclid(FALL_WRAP);
            self.sway_phase = (time_s * (std::f64::consts::TAU / SNOW_SWAY_PERIOD))
                .rem_euclid(std::f64::consts::TAU);
        }
        self.last_tick = Some((tick, alpha));
    }
}

struct GpuResources {
    pipeline: RenderPipeline,
    params_buf: Buffer,
    roofs_tex: Texture,
    bind_group: BindGroup,
    format: TextureFormat,
    depth: Depth,
    quality: bool,
    last_params: Option<PrecipitationParams>,
    last_roofs: Box<[i16; ROOF_CELLS]>,
}

/// Estado CPU + recursos GPU perezosos de precipitación.
pub(crate) struct Precipitation {
    active: bool,
    seed: u32,
    intensity: f32,
    snow: f32,
    wind: [f32; 2],
    light: [f32; 3],
    base_y: f32,
    roof_origin: [i32; 2],
    roof_base_y: i32,
    has_roof_origin: bool,
    roofs: Option<Box<[f32; ROOF_CELLS]>>,
    roofs_dirty: bool,
    motion: MotionState,
    gpu: Option<GpuResources>,
}

impl Precipitation {
    /// Crea el estado sin reservar memoria de techos ni recursos de GPU.
    pub(crate) fn new() -> Self {
        Self {
            active: false,
            seed: 0,
            intensity: 0.0,
            snow: 0.0,
            wind: [0.0; 2],
            light: [1.0; 3],
            base_y: 0.0,
            roof_origin: [0; 2],
            roof_base_y: 0,
            has_roof_origin: false,
            roofs: None,
            roofs_dirty: false,
            motion: MotionState::default(),
            gpu: None,
        }
    }

    /// Actualiza los parámetros desde el frame del juego. Reutiliza el mapa previo si `roofs` es `None`.
    pub(crate) fn set_frame(&mut self, frame: PrecipitationFrame<'_>) {
        if let Some(incoming) = frame.roofs {
            if incoming.len() == ROOF_CELLS {
                let mut changed = self.roofs.is_none();
                let target = self
                    .roofs
                    .get_or_insert_with(|| Box::new([NO_ROOF_Y; ROOF_CELLS]));
                for (dst, &src) in target.iter_mut().zip(incoming.iter()) {
                    let sanitized = sanitize_roof_height(src);
                    if *dst != sanitized {
                        *dst = sanitized;
                        changed = true;
                    }
                }
                self.roof_origin = frame.origin;
                self.has_roof_origin = true;
                self.roofs_dirty |= changed;
            }
        } else if !self.has_roof_origin {
            // Mientras no llegue un mapa real, se centra la caja en el origen recibido sin recortar.
            self.roof_origin = frame.origin;
        }

        let intensity = clamp_unit(frame.intensity);
        let base_y_ok = frame.base_y.is_finite();
        self.active = intensity > 0.0 && base_y_ok;
        self.seed = frame.seed;
        self.intensity = intensity;
        self.snow = clamp_unit(frame.snow);
        self.wind = [sanitize_wind(frame.wind[0]), sanitize_wind(frame.wind[1])];
        self.light = frame.light.map(sanitize_light);
        self.base_y = if base_y_ok { frame.base_y } else { 0.0 };

        if self.active {
            let alpha = clamp_unit(frame.alpha);
            self.motion.advance(frame.tick, alpha, self.wind);
        } else {
            self.motion.reset();
        }
    }

    /// Apaga el pase conservando el mapa de techos y los recursos GPU ya reservados.
    pub(crate) fn clear(&mut self) {
        self.active = false;
        self.intensity = 0.0;
        self.motion.reset();
    }

    fn should_draw(&self, eye_y: f32) -> bool {
        self.active && eye_y.is_finite() && self.base_y.is_finite() && eye_y < self.base_y
    }

    fn instance_count(&self) -> u32 {
        let count = (self.intensity * MAX_INSTANCES as f32).ceil();
        (count.max(0.0) as u32).min(MAX_INSTANCES)
    }

    fn build_params(&self, eye: [f32; 3], draw_count: u32) -> PrecipitationParams {
        let box_y_min = box_y_min_for(eye[1]);
        // Envoltura entera exacta en i64: al mover el origen, las partículas siguen ancladas al mundo.
        let wrap_x = (-i64::from(self.roof_origin[0])).rem_euclid(GRID_I64) as f32;
        let wrap_z = (-i64::from(self.roof_origin[1])).rem_euclid(GRID_I64) as f32;
        let wrap_y = (-box_y_min).rem_euclid(BOX_HEIGHT_I64) as f32;
        PrecipitationParams {
            eye_base: [eye[0], eye[1], eye[2], self.base_y],
            origin_box: [
                self.roof_origin[0] as f32,
                self.roof_origin[1] as f32,
                box_y_min as f32,
                BOX_HEIGHT as f32,
            ],
            motion: [
                self.motion.advect_rain[0] as f32,
                self.motion.advect_rain[1] as f32,
                self.motion.fall_rain as f32,
                self.motion.fall_snow as f32,
            ],
            advect_snow: [
                self.motion.advect_snow[0] as f32,
                self.motion.advect_snow[1] as f32,
                self.motion.sway_phase as f32,
                self.roof_base_y as f32,
            ],
            weather: [self.wind[0], self.wind[1], self.intensity, self.snow],
            light: [self.light[0], self.light[1], self.light[2], 0.0],
            wrap: [wrap_x, wrap_z, wrap_y, 0.0],
            meta: [self.seed, draw_count, MAX_INSTANCES, 0],
        }
    }

    /// Prepara recursos GPU y devuelve el draw de precipitación si debe dibujarse este frame.
    pub(crate) fn prepare(
        &mut self,
        device: &Device,
        queue: &Queue,
        target: DrawTarget<'_>,
    ) -> Option<WeatherDraw<'_>> {
        if !self.should_draw(target.camera.eye[1]) {
            return None;
        }
        let draw_count = self.instance_count();
        if draw_count == 0 {
            return None;
        }
        let box_y_min = box_y_min_for(target.camera.eye[1]);
        let next_base_y = select_roof_base_y(self.roof_base_y, box_y_min);
        let base_changed = next_base_y != self.roof_base_y;
        self.roof_base_y = next_base_y;
        let params = self.build_params(target.camera.eye, draw_count);

        if self.gpu.as_ref().is_none_or(|gpu| {
            gpu.format != target.format
                || gpu.depth != target.depth
                || gpu.quality != target.quality
        }) {
            let mut initial_roofs = Box::new([ROOF_SENTINEL_NONE; ROOF_CELLS]);
            if let Some(roofs) = self.roofs.as_deref() {
                encode_roofs_into(roofs, next_base_y, &mut initial_roofs);
            }
            let created = create_gpu(
                device,
                queue,
                target.camera_layout,
                target.format,
                target.depth,
                target.quality,
                &params,
                initial_roofs,
            );
            self.gpu = Some(created);
            self.roofs_dirty = false;
        } else {
            let need_roof_check = self.roofs_dirty || base_changed;
            self.roofs_dirty = false;
            let gpu = self.gpu.as_mut()?;
            if need_roof_check
                && update_roof_cache(&mut gpu.last_roofs, self.roofs.as_deref(), next_base_y)
            {
                upload_roofs_texture(queue, &gpu.roofs_tex, &gpu.last_roofs);
            }
            if gpu.last_params.as_ref() != Some(&params) {
                queue.write_buffer(&gpu.params_buf, 0, bytemuck::bytes_of(&params));
                gpu.last_params = Some(params);
            }
        }
        let gpu = self.gpu.as_ref()?;

        Some(WeatherDraw {
            pipeline: &gpu.pipeline,
            bind_group: &gpu.bind_group,
            vertex_buffer: None,
            vertex_count: QUAD_VERTICES,
            instance_count: draw_count,
        })
    }

    /// Graba el pase instanciado tras las nubes volumétricas y antes de la interfaz.
    #[cfg(test)]
    pub(crate) fn draw(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        target: DrawTarget<'_>,
    ) {
        let draw = self.prepare(device, queue, target);
        encode_weather_pass(encoder, target, &[draw]);
    }
}

fn is_hdr_format(format: TextureFormat) -> bool {
    matches!(
        format,
        TextureFormat::Rgba16Float | TextureFormat::Rgba32Float | TextureFormat::Rg11b10Ufloat
    )
}

fn clamp_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn sanitize_wind(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-MAX_WIND_SPEED, MAX_WIND_SPEED)
    } else {
        0.0
    }
}

fn sanitize_light(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn box_y_min_for(eye_y: f32) -> i64 {
    (f64::from(eye_y).floor() as i64).saturating_sub(BOX_BELOW_EYE)
}

/// Elige el origen Y relativo (en pasos de `ROOF_BASE_STEP`) con histéresis para evitar recodificar cada frame.
fn select_roof_base_y(current_base: i32, box_y_min: i64) -> i32 {
    let base = i64::from(current_base);
    let box_y_max = box_y_min.saturating_add(BOX_HEIGHT_I64);
    if box_y_min >= base.saturating_sub(ROOF_SAFE_HALF)
        && box_y_max <= base.saturating_add(ROOF_SAFE_HALF)
    {
        return current_base;
    }
    let step = i64::from(ROOF_BASE_STEP);
    let box_center = box_y_min.saturating_add(BOX_HEIGHT_I64 / 2);
    let snapped = box_center
        .saturating_add(step / 2)
        .div_euclid(step)
        .saturating_mul(step);
    snapped.clamp(-ROOF_BASE_LIMIT, ROOF_BASE_LIMIT) as i32
}

/// Codifica una altura Y a `R16Sint` en 1/16 de bloque relativo a `base_y`, saturando fuera de ventana.
fn encode_roof_height(height_y: f32, base_y: i32) -> i16 {
    if height_y.is_nan() || height_y <= NO_ROOF_Y {
        return ROOF_SENTINEL_NONE;
    }
    if height_y >= FULL_ROOF_Y {
        return ROOF_SENTINEL_FULL;
    }
    let rel_q16 = (f64::from(height_y) - f64::from(base_y)) * f64::from(ROOF_SCALE);
    if rel_q16 < f64::from(ROOF_REL_MIN) {
        return ROOF_SENTINEL_NONE;
    }
    if rel_q16 > f64::from(ROOF_REL_MAX) {
        return ROOF_SENTINEL_FULL;
    }
    rel_q16.round() as i16
}

fn encode_roofs_into(roofs: &[f32; ROOF_CELLS], base_y: i32, out: &mut [i16; ROOF_CELLS]) {
    for (dst, &src) in out.iter_mut().zip(roofs.iter()) {
        *dst = encode_roof_height(src, base_y);
    }
}

/// Actualiza la caché codificada de techos y devuelve `true` solo si cambió algún texel.
fn update_roof_cache(
    last: &mut [i16; ROOF_CELLS],
    roofs: Option<&[f32; ROOF_CELLS]>,
    base_y: i32,
) -> bool {
    let mut changed = false;
    if let Some(heights) = roofs {
        for (dst, &src) in last.iter_mut().zip(heights.iter()) {
            let encoded = encode_roof_height(src, base_y);
            if *dst != encoded {
                *dst = encoded;
                changed = true;
            }
        }
    } else {
        for dst in last.iter_mut() {
            if *dst != ROOF_SENTINEL_NONE {
                *dst = ROOF_SENTINEL_NONE;
                changed = true;
            }
        }
    }
    changed
}

fn upload_roofs_texture(queue: &Queue, texture: &Texture, encoded: &[i16; ROOF_CELLS]) {
    queue.write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(encoded),
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some((ROOF_SIDE * size_of::<i16>()) as u32),
            rows_per_image: None,
        },
        Extent3d {
            width: ROOF_SIDE as u32,
            height: ROOF_SIDE as u32,
            depth_or_array_layers: 1,
        },
    );
}

fn sanitize_roof_height(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(NO_ROOF_Y, FULL_ROOF_Y)
    } else if value == f32::INFINITY {
        FULL_ROOF_Y
    } else {
        NO_ROOF_Y
    }
}

fn tick_delta_seconds(prev: (u64, f32), curr: (u64, f32)) -> Option<f64> {
    if curr.0 < prev.0 {
        return None;
    }
    let whole = curr.0 - prev.0;
    if whole > MAX_INTEGRATION_TICKS as u64 {
        return None;
    }
    let delta = whole as f64 + f64::from(curr.1) - f64::from(prev.1);
    if !(0.0..=MAX_INTEGRATION_TICKS).contains(&delta) {
        return None;
    }
    Some(delta * TICK_SECONDS)
}

fn build_shader_source(format: TextureFormat, quality: bool) -> String {
    if is_hdr_format(format) {
        format!(
            "fn finish_precip(rgb: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {{\n    let _unused = pixel;\n    return max(rgb, vec3<f32>(0.0));\n}}\n{}",
            include_str!("precipitation.wgsl"),
        )
    } else if quality {
        format!(
            "{}\n{}\nfn finish_precip(rgb: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {{\n    var color = max(rgb, vec3<f32>(0.0));\n    if quality_on(QUALITY_TONEMAP) {{ color = tonemap_shoulder(color); }}\n    if quality_on(QUALITY_DITHER) {{ color = apply_dither_fast(color, pixel); }}\n    return color;\n}}\n{}",
            include_str!("atmosphere_common.wgsl"),
            include_str!("quality.wgsl"),
            include_str!("precipitation.wgsl"),
        )
    } else {
        // Mismo hombro suave y dither IGN que `clouds_composite` en SDR sin `quality.wgsl`.
        format!(
            "fn finish_precip(rgb: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {{\n    let knee = 0.6;\n    let span = 0.4;\n    let xr = max(rgb.r, 0.0);\n    let xg = max(rgb.g, 0.0);\n    let xb = max(rgb.b, 0.0);\n    let color = vec3<f32>(\n        select(knee + span * (1.0 - exp(-(xr - knee) / span)), xr, xr <= knee),\n        select(knee + span * (1.0 - exp(-(xg - knee) / span)), xg, xg <= knee),\n        select(knee + span * (1.0 - exp(-(xb - knee) / span)), xb, xb <= knee),\n    );\n    let inner = fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715)));\n    let noise = (fract(52.982919 * inner) - 0.5) / 255.0;\n    let slope = 2.0 * max(sqrt(max(color, vec3<f32>(0.0))), vec3<f32>(0.0387));\n    return max(color + slope * noise, vec3<f32>(0.0));\n}}\n{}",
            include_str!("precipitation.wgsl"),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn create_gpu(
    device: &Device,
    queue: &Queue,
    camera_layout: &BindGroupLayout,
    format: TextureFormat,
    depth: Depth,
    quality: bool,
    initial_params: &PrecipitationParams,
    initial_roofs: Box<[i16; ROOF_CELLS]>,
) -> GpuResources {
    let params_buf = device.create_buffer_init(&util::BufferInitDescriptor {
        label: Some("precipitation params"),
        contents: bytemuck::bytes_of(initial_params),
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
    });
    let roofs_tex = device.create_texture(&TextureDescriptor {
        label: Some("precipitation roofs"),
        size: Extent3d {
            width: ROOF_SIDE as u32,
            height: ROOF_SIDE as u32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::R16Sint,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    upload_roofs_texture(queue, &roofs_tex, &initial_roofs);
    let roofs_view = roofs_tex.create_view(&TextureViewDescriptor::default());
    let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("precipitation"),
        entries: &[
            BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX,
                count: None,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(
                        size_of::<PrecipitationParams>() as u64
                    ),
                },
            },
            BindGroupLayoutEntry {
                binding: 1,
                visibility: ShaderStages::VERTEX,
                count: None,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Sint,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            },
        ],
    });
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("precipitation"),
        layout: &layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: params_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(&roofs_view),
            },
        ],
    });
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("precipitation.wgsl"),
        source: ShaderSource::Wgsl(build_shader_source(format, quality).into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("precipitation"),
        bind_group_layouts: &[Some(camera_layout), Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("precipitation"),
        layout: Some(&pipeline_layout),
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs_precipitation"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleStrip,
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
            entry_point: Some("fs_precipitation"),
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
    GpuResources {
        pipeline,
        params_buf,
        roofs_tex,
        bind_group,
        format,
        depth,
        quality,
        last_params: Some(*initial_params),
        last_roofs: initial_roofs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atmosphere::AtmosphereRuntime;
    use crate::{create_depth_view, test_gpu as gpu, world_pipeline};
    use vx_render::atmosphere::{AtmosphereConfig, QUALITY_DITHER, QUALITY_TONEMAP};

    fn sample_frame(tick: u64, roofs: Option<&[f32]>) -> PrecipitationFrame<'_> {
        PrecipitationFrame {
            tick,
            alpha: 0.25,
            seed: 42,
            intensity: 0.75,
            snow: 0.0,
            wind: [3.0, -1.5],
            light: [0.9, 0.95, 1.0],
            base_y: 192.0,
            origin: [16, -32],
            roofs,
        }
    }

    #[test]
    fn estado_perezoso_y_limpieza() {
        let mut p = Precipitation::new();
        assert!(!p.active);
        assert!(p.gpu.is_none());
        assert!(p.roofs.is_none());

        let dry_roofs = [64.0; ROOF_CELLS];
        p.set_frame(PrecipitationFrame {
            intensity: 0.0,
            ..sample_frame(1, Some(&dry_roofs))
        });
        assert!(!p.active);
        assert!(p.gpu.is_none());
        assert!(p.roofs.is_some());
        assert!(p.roofs_dirty);

        p.set_frame(sample_frame(2, None));
        assert!(p.active);
        assert!(p.roofs_dirty, "el mapa previo sigue pendiente de subir");

        p.clear();
        assert!(!p.active);
        assert!(p.roofs.is_some());
    }

    #[test]
    fn roofs_validacion_y_reutilizacion() {
        let mut p = Precipitation::new();
        let mut heights = [70.0; ROOF_CELLS];
        heights[0] = f32::NAN;
        heights[1] = f32::NEG_INFINITY;
        heights[2] = f32::INFINITY;
        p.set_frame(sample_frame(10, Some(&heights)));
        let stored = p.roofs.as_deref().expect("mapa inicializado");
        assert_eq!(stored[0], NO_ROOF_Y);
        assert_eq!(stored[1], NO_ROOF_Y);
        assert_eq!(stored[2], FULL_ROOF_Y);
        assert_eq!(stored[3], 70.0);
        assert_eq!(p.roof_origin, [16, -32]);

        // Un slice con longitud inválida no modifica ni provoca pánico.
        p.roofs_dirty = false;
        p.set_frame(PrecipitationFrame {
            origin: [99, 99],
            ..sample_frame(11, Some(&[123.0; 100]))
        });
        assert!(!p.roofs_dirty);
        assert_eq!(p.roof_origin, [16, -32]);
        assert_eq!(p.roofs.as_deref().expect("mapa previo")[3], 70.0);

        // `None` reutiliza tanto alturas como su esquina real.
        p.set_frame(PrecipitationFrame {
            origin: [20, -28],
            ..sample_frame(12, None)
        });
        assert_eq!(p.roof_origin, [16, -32]);
    }

    #[test]
    fn movimiento_determinista_y_anclaje_al_mundo() {
        let mut a = Precipitation::new();
        let mut b = Precipitation::new();
        for tick in 100..115 {
            let wind = if tick < 108 { [2.0, 0.0] } else { [6.0, -3.0] };
            let frame = PrecipitationFrame {
                wind,
                origin: [10 + (tick as i32 - 100), -5],
                ..sample_frame(tick, Some(&[NO_ROOF_Y; ROOF_CELLS]))
            };
            a.set_frame(frame);
            b.set_frame(frame);
        }
        assert_eq!(
            a.build_params([20.0, 64.0, 10.0], a.instance_count()),
            b.build_params([20.0, 64.0, 10.0], b.instance_count())
        );

        // Al desplazar el origen 1 bloque, `world = origin + rem_euclid(base + wrap, 32)` se conserva.
        let base_x = 13.37f64;
        let world_at = |origin_x: i32| {
            let wrap = (-i64::from(origin_x)).rem_euclid(GRID_I64) as f64;
            origin_x as f64 + (base_x + wrap).rem_euclid(GRID_SIZE)
        };
        assert!((world_at(100) - world_at(101)).abs() < 1.0e-9);
        assert!((world_at(-17) - world_at(-16)).abs() < 1.0e-9);

        // Multiplicador racional k/16: continuo exactamente al envolver FALL_WRAP.
        for k in 13..=19 {
            let speed = f64::from(k) / 16.0;
            let before = (12.5 - FALL_WRAP * speed).rem_euclid(BOX_HEIGHT);
            let after = (12.5 - 0.0 * speed).rem_euclid(BOX_HEIGHT);
            assert!((before - after).abs() < 1.0e-9, "salto para k={k}");
        }

        // Un cambio brusco de viento en un tick no teletransporta la advección.
        let prev_x = a.motion.advect_rain[0];
        a.set_frame(PrecipitationFrame {
            wind: [20.0, 0.0],
            ..sample_frame(115, None)
        });
        let step = (a.motion.advect_rain[0] - prev_x).rem_euclid(GRID_SIZE);
        assert!(step < 1.0, "desplazamiento inesperado en 1 tick: {step}");
    }

    #[test]
    fn movimiento_por_segundo_fracciones_pausa_y_saltos() {
        let mut motion = MotionState::default();
        let wind = [4.0, 2.0];
        motion.advance(0, 0.0, wind);
        motion.advance(0, 0.5, wind);
        assert_eq!(motion.fall_rain, RAIN_FALL_SPEED * 0.5 / f64::from(TICK_HZ));
        let paused = motion;
        motion.advance(0, 0.5, [1.0, 3.0]);
        assert_eq!(motion, paused);

        let second = u64::from(TICK_HZ);
        for tick in 1..=second {
            motion.advance(tick, 0.0, wind);
        }
        assert!((motion.fall_rain - 26.0).abs() < 1e-9);
        assert!((motion.fall_snow - 2.4).abs() < 1e-9);
        assert!((motion.advect_rain[0] - 4.0 * RAIN_WIND_FACTOR).abs() < 1e-9);
        assert!((motion.advect_snow[1] - 2.0 * SNOW_WIND_FACTOR).abs() < 1e-9);
        assert!((motion.sway_phase - std::f64::consts::TAU / SNOW_SWAY_PERIOD).abs() < 1e-9);

        for tick in [second + MAX_INTEGRATION_TICKS as u64 + 1, second] {
            let mut fresh = MotionState::default();
            fresh.advance(tick, 0.25, wind);
            motion.advance(tick, 0.25, wind);
            assert_eq!(motion, fresh);
        }
    }

    #[test]
    fn formato_hdr_y_tope_de_nubes() {
        assert!(is_hdr_format(TextureFormat::Rgba16Float));
        assert!(is_hdr_format(TextureFormat::Rgba32Float));
        assert!(!is_hdr_format(TextureFormat::Rgba8UnormSrgb));
        assert!(!is_hdr_format(TextureFormat::Bgra8UnormSrgb));

        let mut p = Precipitation::new();
        p.set_frame(PrecipitationFrame {
            base_y: 120.0,
            ..sample_frame(5, None)
        });
        assert!(p.should_draw(119.5));
        assert!(!p.should_draw(120.0));
        assert!(!p.should_draw(150.0));

        p.set_frame(PrecipitationFrame {
            base_y: f32::NAN,
            ..sample_frame(6, None)
        });
        assert!(!p.should_draw(64.0));
    }

    #[test]
    fn techos_r16sint_fracciones_origen_y_saturacion() {
        let decode = |q: i16, base_y: i32| {
            if q == ROOF_SENTINEL_NONE {
                NO_ROOF_Y
            } else if q == ROOF_SENTINEL_FULL {
                FULL_ROOF_Y
            } else {
                base_y as f32 + f32::from(q) * (1.0 / ROOF_SCALE as f32)
            }
        };

        // Alturas exactas en 1/16 de bloque (incluidos negativos) sin error.
        for base_y in [-2048, 0, 2048] {
            for whole in [base_y - 128, base_y, base_y + 70, base_y + 780] {
                for frac in 0..16 {
                    let y = whole as f32 + frac as f32 / 16.0;
                    let q = encode_roof_height(y, base_y);
                    assert!(q > ROOF_SENTINEL_NONE && q < ROOF_SENTINEL_FULL);
                    assert_eq!(decode(q, base_y), y, "base={base_y}, y={y}");
                }
            }
        }

        // Infinitos, NaN y saturación segura fuera de la ventana relativa.
        assert_eq!(encode_roof_height(NO_ROOF_Y, 0), ROOF_SENTINEL_NONE);
        assert_eq!(encode_roof_height(f32::NEG_INFINITY, 0), ROOF_SENTINEL_NONE);
        assert_eq!(encode_roof_height(f32::NAN, 0), ROOF_SENTINEL_NONE);
        assert_eq!(encode_roof_height(FULL_ROOF_Y, 0), ROOF_SENTINEL_FULL);
        assert_eq!(encode_roof_height(f32::INFINITY, 0), ROOF_SENTINEL_FULL);
        assert_eq!(encode_roof_height(-2048.0, 0), ROOF_SENTINEL_NONE);
        assert_eq!(encode_roof_height(2047.9375, 0), ROOF_SENTINEL_FULL);
        assert_eq!(encode_roof_height(-2047.9375, 0), ROOF_REL_MIN);
        assert_eq!(encode_roof_height(2047.875, 0), ROOF_REL_MAX);

        // Histéresis del origen Y y recuperación exacta al desplazarse lejos.
        assert_eq!(select_roof_base_y(0, 1504), 0);
        let moved = select_roof_base_y(0, 1505);
        assert_eq!(moved, 1024);
        assert_eq!(select_roof_base_y(moved, 1504), moved);
        let high_base = select_roof_base_y(0, box_y_min_for(3000.0));
        let high_roof = 3010.0 + 3.0 / 16.0;
        assert_eq!(
            decode(encode_roof_height(high_roof, high_base), high_base),
            high_roof
        );
        assert_eq!(
            select_roof_base_y(0, box_y_min_for(f32::MAX)),
            ROOF_BASE_LIMIT as i32
        );
        assert_eq!(
            select_roof_base_y(0, box_y_min_for(f32::MIN)),
            -ROOF_BASE_LIMIT as i32
        );
    }

    #[test]
    fn cache_de_techos_y_params_evita_subidas_identicas() {
        let mut p = Precipitation::new();
        let roofs = [70.25; ROOF_CELLS];
        p.set_frame(sample_frame(1, Some(&roofs)));
        assert!(p.roofs_dirty);

        // Con `roofs_dirty` pendiente, un frame idéntico no pierde el aviso.
        p.set_frame(sample_frame(2, Some(&roofs)));
        assert!(p.roofs_dirty);

        // Ya limpio, repetir las mismas alturas no vuelve a marcar sucio.
        p.roofs_dirty = false;
        p.set_frame(sample_frame(3, Some(&roofs)));
        assert!(!p.roofs_dirty);

        // Dos alturas que cuantizan al mismo 1/16 no fuerzan re-subida de la textura.
        let mut cache = Box::new([ROOF_SENTINEL_NONE; ROOF_CELLS]);
        assert!(update_roof_cache(&mut cache, Some(&roofs), 0));
        assert!(!update_roof_cache(&mut cache, Some(&roofs), 0));
        assert!(!update_roof_cache(
            &mut cache,
            Some(&[70.26; ROOF_CELLS]),
            0
        ));
        assert!(update_roof_cache(
            &mut cache,
            Some(&[70.3125; ROOF_CELLS]),
            0
        ));

        // Sin mapa de techos, mover `base_y` no altera la textura de sentinelas.
        let mut empty = Box::new([ROOF_SENTINEL_NONE; ROOF_CELLS]);
        assert!(!update_roof_cache(&mut empty, None, 0));
        assert!(!update_roof_cache(&mut empty, None, 2048));

        // `build_params` refleja `roof_base_y` en `advect_snow.w` y es estable al repetir entrada.
        p.roof_base_y = 1024;
        let a = p.build_params([20.0, 1040.0, 10.0], p.instance_count());
        let b = p.build_params([20.0, 1040.0, 10.0], p.instance_count());
        assert_eq!(a, b);
        assert_eq!(a.advect_snow[3], 1024.0);
    }

    #[test]
    fn strip_mantiene_sentido_y_frustum_es_conservador() {
        // Esquinas del TriangleStrip (v0, v1, v2) y (v2, v1, v3) frente al quad original de 6 vértices.
        let corner = |v: u32| {
            [
                if (v & 1) != 0 { 1.0f32 } else { -1.0 },
                if (v & 2) != 0 { 1.0 } else { 0.0 },
            ]
        };
        let old = [
            [-1.0f32, 0.0],
            [1.0, 0.0],
            [-1.0, 1.0],
            [-1.0, 1.0],
            [1.0, 0.0],
            [1.0, 1.0],
        ];
        let strip = [
            corner(0),
            corner(1),
            corner(2),
            corner(2),
            corner(1),
            corner(3),
        ];
        assert_eq!(strip, old);

        let mul_v4 = |m: &[[f32; 4]; 4], v: [f32; 4]| {
            [0, 1, 2, 3].map(|r| m[0][r] * v[0] + m[1][r] * v[1] + m[2][r] * v[2] + m[3][r] * v[3])
        };
        let box_outside = |m: &[[f32; 4]; 4], center: [f32; 3], half: [f32; 3]| {
            let (m0, m1, m2) = (m[0], m[1], m[2]);
            let c = mul_v4(m, [center[0], center[1], center[2], 1.0]);
            let support = |f: fn([f32; 4]) -> f32| {
                f(m0).abs() * half[0] + f(m1).abs() * half[1] + f(m2).abs() * half[2]
            };
            c[3] < -support(|col| col[3])
                || c[3] + c[0] < -support(|col| col[3] + col[0])
                || c[3] - c[0] < -support(|col| col[3] - col[0])
                || c[3] + c[1] < -support(|col| col[3] + col[1])
                || c[3] - c[1] < -support(|col| col[3] - col[1])
                || c[2] < -support(|col| col[2])
                || c[3] - c[2] < -support(|col| col[3] - col[2])
        };
        let ortho_rev = |half_extent: f32, near: f32, far: f32| {
            let scale = 1.0 / half_extent;
            [
                [scale, 0.0, 0.0, 0.0],
                [0.0, scale, 0.0, 0.0],
                [0.0, 0.0, 1.0 / (far - near), 0.0],
                [0.0, 0.0, far / (far - near), 1.0],
            ]
        };
        let persp = |fov_y: f32, near: f32, far: f32, reverse: bool| {
            let f = 1.0 / (fov_y * 0.5).tan();
            let (m22, m32) = if reverse {
                (near / (far - near), far * near / (far - near))
            } else {
                (far / (near - far), far * near / (near - far))
            };
            [
                [f, 0.0, 0.0, 0.0],
                [0.0, f, 0.0, 0.0],
                [0.0, 0.0, m22, -1.0],
                [0.0, 0.0, m32, 0.0],
            ]
        };

        let view = gpu::look_at_rh([0.0, 0.0, 0.0], [0.0, 0.0, -10.0], [0.0, 1.0, 0.0]);
        let cameras = [
            gpu::mul(gpu::ortho_rh(10.0, 1.0, 20.0), view),
            gpu::mul(ortho_rev(10.0, 1.0, 20.0), view),
            gpu::mul(persp(1.2, 0.5, 40.0, false), view),
            gpu::mul(persp(1.2, 0.5, 40.0, true), view),
        ];
        // Lluvia inclinada máxima (0.50 + 0.018 < 0.55) y nieve en borde (0.45 + 0.092 < 0.58).
        let rain_ext = [0.55; 3];
        let snow_ext = [0.58, 0.13, 0.58];
        for (i, vp) in cameras.iter().enumerate() {
            let is_ortho = i < 2;
            let edge_x = if is_ortho { 10.45 } else { 7.3 };
            assert!(!box_outside(vp, [edge_x, 0.0, -10.0], rain_ext), "cam {i}");
            assert!(!box_outside(vp, [-edge_x, 0.0, -10.0], snow_ext), "cam {i}");
            assert!(box_outside(vp, [25.0, 0.0, -10.0], rain_ext), "cam {i}");
            assert!(box_outside(vp, [0.0, 25.0, -10.0], snow_ext), "cam {i}");
            assert!(box_outside(vp, [0.0, 0.0, 5.0], rain_ext), "cam {i}");
            assert!(box_outside(vp, [0.0, 0.0, -60.0], rain_ext), "cam {i}");
        }
    }

    #[test]
    #[ignore = "requiere adaptador wgpu"]
    fn validacion_pipeline_y_pase_gpu() {
        let (device, queue) = gpu::device();
        let legacy_layout = world_pipeline::camera_bind_group_layout(&device);
        let (legacy_cam_buf, legacy_cam_bg) =
            world_pipeline::camera_bind_group(&device, &legacy_layout);
        let quality_layout = world_pipeline::camera_bind_group_layout_atmosphere_quality(&device);
        let atmo = AtmosphereRuntime::new(
            &device,
            AtmosphereConfig {
                quality_flags: QUALITY_TONEMAP | QUALITY_DITHER,
                ..AtmosphereConfig::default()
            },
        )
        .expect("atmósfera");
        let (quality_cam_buf, quality_cam_bg) =
            world_pipeline::camera_bind_group_atmosphere_quality(
                &device,
                &quality_layout,
                atmo.params(),
                atmo.frame(),
                atmo.quality(),
                atmo.emissive(),
            );

        let eye = [16.0, 64.0, 16.0];
        let proj = gpu::ortho_rh(12.0, 0.1, 80.0);
        let view = gpu::look_at_rh(eye, [16.0, 64.0, 28.0], [0.0, 1.0, 0.0]);
        let view_proj = gpu::mul(proj, view);
        let camera = Camera { view_proj, eye };
        queue.write_buffer(&legacy_cam_buf, 0, bytemuck::cast_slice(&[view_proj]));
        queue.write_buffer(&quality_cam_buf, 0, bytemuck::cast_slice(&[view_proj]));

        let cases = [
            (gpu::TARGET_FORMAT, Depth::Standard, false),
            (gpu::TARGET_FORMAT, Depth::Reverse, true),
            (TextureFormat::Rgba16Float, Depth::Standard, false),
            (TextureFormat::Rgba16Float, Depth::Reverse, true),
        ];
        gpu::sin_errores_de_validacion(&device, || {
            for (format, depth, quality) in cases {
                let mut precip = Precipitation::new();
                precip.set_frame(PrecipitationFrame {
                    tick: 240,
                    alpha: 0.0,
                    seed: 7,
                    intensity: 1.0,
                    snow: 0.5,
                    wind: [4.0, 1.0],
                    light: [1.0, 1.0, 1.0],
                    base_y: 120.0,
                    origin: [0, 0],
                    roofs: Some(&[NO_ROOF_Y; ROOF_CELLS]),
                });
                let color = device.create_texture(&TextureDescriptor {
                    label: Some("precip test color"),
                    size: Extent3d {
                        width: gpu::SMALL,
                        height: gpu::SMALL,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage: TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                });
                let color_view = color.create_view(&TextureViewDescriptor::default());
                let depth_view = create_depth_view(&device, gpu::SMALL, gpu::SMALL);
                let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                    label: Some("precip test"),
                });
                {
                    let _clear = encoder.begin_render_pass(&RenderPassDescriptor {
                        label: Some("precip clear"),
                        color_attachments: &[Some(RenderPassColorAttachment {
                            view: &color_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: Operations {
                                load: LoadOp::Clear(Color::BLACK),
                                store: StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                            view: &depth_view,
                            depth_ops: Some(Operations {
                                load: LoadOp::Clear(depth.clear()),
                                store: StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                }
                let (cam_bg, cam_layout) = if quality {
                    (&quality_cam_bg, &quality_layout)
                } else {
                    (&legacy_cam_bg, &legacy_layout)
                };
                precip.draw(
                    &device,
                    &queue,
                    &mut encoder,
                    DrawTarget {
                        color: &color_view,
                        depth_view: &depth_view,
                        camera_bg: cam_bg,
                        camera_layout: cam_layout,
                        format,
                        depth,
                        quality,
                        camera,
                    },
                );
                queue.submit([encoder.finish()]);
            }
        });

        // Verifica que un techo por encima de toda la vista recorte las partículas en SDR.
        let render_lit_pixels = |roof_y: f32| {
            let mut precip = Precipitation::new();
            precip.set_frame(PrecipitationFrame {
                tick: 240,
                alpha: 0.0,
                seed: 7,
                intensity: 1.0,
                snow: 1.0,
                wind: [0.0, 0.0],
                light: [1.0, 1.0, 1.0],
                base_y: 120.0,
                origin: [0, 0],
                roofs: Some(&[roof_y; ROOF_CELLS]),
            });
            let color = device.create_texture(&TextureDescriptor {
                label: Some("precip clip color"),
                size: Extent3d {
                    width: gpu::SMALL,
                    height: gpu::SMALL,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: gpu::TARGET_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let color_view = color.create_view(&TextureViewDescriptor::default());
            let depth_view = create_depth_view(&device, gpu::SMALL, gpu::SMALL);
            let readback = device.create_buffer(&BufferDescriptor {
                label: Some("precip readback"),
                size: u64::from(gpu::SMALL * gpu::SMALL * 4),
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("precip clip"),
            });
            {
                let _clear = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("precip clear"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::BLACK),
                            store: StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(Operations {
                            load: LoadOp::Clear(Depth::Standard.clear()),
                            store: StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            }
            precip.draw(
                &device,
                &queue,
                &mut encoder,
                DrawTarget {
                    color: &color_view,
                    depth_view: &depth_view,
                    camera_bg: &legacy_cam_bg,
                    camera_layout: &legacy_layout,
                    format: gpu::TARGET_FORMAT,
                    depth: Depth::Standard,
                    quality: false,
                    camera,
                },
            );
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
                        bytes_per_row: Some(gpu::SMALL * 4),
                        rows_per_image: Some(gpu::SMALL),
                    },
                },
                Extent3d {
                    width: gpu::SMALL,
                    height: gpu::SMALL,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([encoder.finish()]);
            let bytes = gpu::map_read(&device, &readback);
            bytes
                .chunks_exact(4)
                .filter(|px| px[0] > 4 || px[1] > 4 || px[2] > 4)
                .count()
        };
        assert!(
            render_lit_pixels(NO_ROOF_Y) > 0,
            "sin techo debe verse nieve"
        );
        assert_eq!(
            render_lit_pixels(100.0),
            0,
            "con techo alto no debe dibujarse"
        );
    }

    #[test]
    #[ignore = "requiere adaptador wgpu"]
    fn pase_climatico_combinado_gpu() {
        use crate::lightning::Lightning;
        use crate::snow_cover::SnowCover;
        use vx_render::clouds::{LightningFrame, SnowCoverFrame};

        let ortho_rh_reverse = |half_extent: f32, near: f32, far: f32| {
            let scale = 1.0 / half_extent;
            let m22 = 1.0 / (far - near);
            let m32 = far / (far - near);
            [
                [scale, 0.0, 0.0, 0.0],
                [0.0, scale, 0.0, 0.0],
                [0.0, 0.0, m22, 0.0],
                [0.0, 0.0, m32, 1.0],
            ]
        };

        let (device, queue) = gpu::device();
        let legacy_layout = world_pipeline::camera_bind_group_layout(&device);
        let (legacy_cam_buf, legacy_cam_bg) =
            world_pipeline::camera_bind_group(&device, &legacy_layout);
        let quality_layout = world_pipeline::camera_bind_group_layout_atmosphere_quality(&device);
        let atmo = AtmosphereRuntime::new(
            &device,
            AtmosphereConfig {
                quality_flags: QUALITY_TONEMAP | QUALITY_DITHER,
                ..AtmosphereConfig::default()
            },
        )
        .expect("atmósfera");
        let (quality_cam_buf, quality_cam_bg) =
            world_pipeline::camera_bind_group_atmosphere_quality(
                &device,
                &quality_layout,
                atmo.params(),
                atmo.frame(),
                atmo.quality(),
                atmo.emissive(),
            );

        let eye = [16.5, 76.0, 16.5];
        let view = gpu::look_at_rh(eye, [16.5, 64.0, 16.5], [0.0, 0.0, -1.0]);
        let cam_std = Camera {
            view_proj: gpu::mul(gpu::ortho_rh(12.0, 0.1, 40.0), view),
            eye,
        };
        let cam_rev = Camera {
            view_proj: gpu::mul(ortho_rh_reverse(12.0, 0.1, 40.0), view),
            eye,
        };

        let snow_cells = [[64.0, 0.185]; ROOF_CELLS];
        // Intensidad baja en manto y rayo para que la suma aditiva no sature en SDR.
        let bolt = LightningFrame {
            seed: 19,
            top: [16.5, 90.0, 16.5],
            ground: [16.5, 64.0, 16.5],
            strength: 0.03,
        };
        let roofs = [NO_ROOF_Y; ROOF_CELLS];
        let precip_frame = PrecipitationFrame {
            tick: 240,
            alpha: 0.0,
            seed: 7,
            intensity: 1.0,
            snow: 1.0,
            wind: [0.0, 0.0],
            light: [1.0, 1.0, 1.0],
            base_y: 120.0,
            origin: [0, 0],
            roofs: Some(&roofs),
        };

        let make_target_textures = |format: TextureFormat, usage: TextureUsages| {
            let color = device.create_texture(&TextureDescriptor {
                label: Some("weather test color"),
                size: Extent3d {
                    width: gpu::SMALL,
                    height: gpu::SMALL,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            });
            let color_view = color.create_view(&TextureViewDescriptor::default());
            let depth_view = create_depth_view(&device, gpu::SMALL, gpu::SMALL);
            (color, color_view, depth_view)
        };

        let clear_pass = |encoder: &mut CommandEncoder,
                          color_view: &TextureView,
                          depth_view: &TextureView,
                          depth: Depth| {
            let _clear = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("weather test clear"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: depth_view,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(depth.clear()),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        };

        let render_layers = |snow: &mut SnowCover,
                             lightning: &mut Lightning,
                             precip: &mut Precipitation,
                             format: TextureFormat,
                             depth: Depth,
                             quality: bool,
                             camera: Camera,
                             active: [bool; 3],
                             separate: bool| {
            let (cam_buf, cam_bg, cam_layout) = if quality {
                (&quality_cam_buf, &quality_cam_bg, &quality_layout)
            } else {
                (&legacy_cam_buf, &legacy_cam_bg, &legacy_layout)
            };
            queue.write_buffer(cam_buf, 0, bytemuck::cast_slice(&[camera.view_proj]));
            let (color, color_view, depth_view) = make_target_textures(
                format,
                TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            );
            let readback = (format == gpu::TARGET_FORMAT).then(|| {
                device.create_buffer(&BufferDescriptor {
                    label: Some("weather test readback"),
                    size: u64::from(gpu::SMALL * gpu::SMALL * 4),
                    usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                })
            });
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("weather combined test"),
            });
            clear_pass(&mut encoder, &color_view, &depth_view, depth);
            let target = DrawTarget {
                color: &color_view,
                depth_view: &depth_view,
                camera_bg: cam_bg,
                camera_layout: cam_layout,
                format,
                depth,
                quality,
                camera,
            };
            let snow_draw = if active[0] {
                snow.prepare(&device, &queue, target)
            } else {
                None
            };
            let bolt_draw = if active[1] {
                lightning.prepare(&device, &queue, target, bolt)
            } else {
                None
            };
            let precip_draw = if active[2] {
                precip.prepare(&device, &queue, target)
            } else {
                None
            };
            if separate {
                for draw in [snow_draw, bolt_draw, precip_draw] {
                    encode_weather_pass(&mut encoder, target, &[draw]);
                }
            } else {
                encode_weather_pass(&mut encoder, target, &[snow_draw, bolt_draw, precip_draw]);
            }
            if let Some(buf) = &readback {
                encoder.copy_texture_to_buffer(
                    TexelCopyTextureInfo {
                        texture: &color,
                        mip_level: 0,
                        origin: Origin3d::ZERO,
                        aspect: TextureAspect::All,
                    },
                    TexelCopyBufferInfo {
                        buffer: buf,
                        layout: TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(gpu::SMALL * 4),
                            rows_per_image: Some(gpu::SMALL),
                        },
                    },
                    Extent3d {
                        width: gpu::SMALL,
                        height: gpu::SMALL,
                        depth_or_array_layers: 1,
                    },
                );
            }
            queue.submit([encoder.finish()]);
            readback.map(|buf| gpu::map_read(&device, &buf))
        };

        gpu::sin_errores_de_validacion(&device, || {
            // Sin capas activas: no reserva recursos GPU ni abre RenderPass (fallaría sin RENDER_ATTACHMENT).
            let mut idle_snow = SnowCover::default();
            let mut idle_lightning = Lightning::default();
            let mut idle_precip = Precipitation::new();
            let no_rt_color = device.create_texture(&TextureDescriptor {
                label: Some("weather idle color"),
                size: Extent3d {
                    width: gpu::SMALL,
                    height: gpu::SMALL,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: gpu::TARGET_FORMAT,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let no_rt_color_view = no_rt_color.create_view(&TextureViewDescriptor::default());
            let no_rt_depth = device.create_texture(&TextureDescriptor {
                label: Some("weather idle depth"),
                size: Extent3d {
                    width: gpu::SMALL,
                    height: gpu::SMALL,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let no_rt_depth_view = no_rt_depth.create_view(&TextureViewDescriptor::default());
            let idle_target = DrawTarget {
                color: &no_rt_color_view,
                depth_view: &no_rt_depth_view,
                camera_bg: &legacy_cam_bg,
                camera_layout: &legacy_layout,
                format: gpu::TARGET_FORMAT,
                depth: Depth::Standard,
                quality: false,
                camera: cam_std,
            };
            let mut idle_encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("weather idle test"),
            });
            let snow_draw = idle_snow.prepare(&device, &queue, idle_target);
            let bolt_draw = idle_lightning.prepare(
                &device,
                &queue,
                idle_target,
                LightningFrame {
                    strength: 0.0,
                    ..bolt
                },
            );
            let precip_draw = idle_precip.prepare(&device, &queue, idle_target);
            assert!(snow_draw.is_none());
            assert!(bolt_draw.is_none());
            assert!(precip_draw.is_none());
            encode_weather_pass(
                &mut idle_encoder,
                idle_target,
                &[snow_draw, bolt_draw, precip_draw],
            );
            assert!(!idle_snow.has_gpu());
            assert!(!idle_lightning.has_gpu());
            assert!(idle_precip.gpu.is_none());
            let _ = idle_encoder.finish();

            let mut snow = SnowCover::default();
            snow.update(Some(SnowCoverFrame {
                origin: [0, 0],
                cells: Some(&snow_cells),
                light: [0.1, 0.1, 0.1],
            }));
            let mut lightning = Lightning::default();
            let mut precip = Precipitation::new();
            precip.set_frame(precip_frame);

            // Valida las 4 combinaciones (SDR/HDR × Z normal/invertido × legado/calidad) en un solo pase.
            let cases = [
                (gpu::TARGET_FORMAT, Depth::Standard, false, cam_std),
                (gpu::TARGET_FORMAT, Depth::Reverse, true, cam_rev),
                (TextureFormat::Rgba16Float, Depth::Standard, false, cam_std),
                (TextureFormat::Rgba16Float, Depth::Reverse, true, cam_rev),
            ];
            for (format, depth, quality, camera) in cases {
                let _ = render_layers(
                    &mut snow,
                    &mut lightning,
                    &mut precip,
                    format,
                    depth,
                    quality,
                    camera,
                    [true, true, true],
                    false,
                );
            }

            // En SDR estándar, el pase compartido debe coincidir bit a bit con tres pases separados.
            let snow_only = render_layers(
                &mut snow,
                &mut lightning,
                &mut precip,
                gpu::TARGET_FORMAT,
                Depth::Standard,
                false,
                cam_std,
                [true, false, false],
                false,
            )
            .expect("readback manto");
            let bolt_only = render_layers(
                &mut snow,
                &mut lightning,
                &mut precip,
                gpu::TARGET_FORMAT,
                Depth::Standard,
                false,
                cam_std,
                [false, true, false],
                false,
            )
            .expect("readback rayo");
            let snow_bolt = render_layers(
                &mut snow,
                &mut lightning,
                &mut precip,
                gpu::TARGET_FORMAT,
                Depth::Standard,
                false,
                cam_std,
                [true, true, false],
                false,
            )
            .expect("readback manto + rayo");
            let fused = render_layers(
                &mut snow,
                &mut lightning,
                &mut precip,
                gpu::TARGET_FORMAT,
                Depth::Standard,
                false,
                cam_std,
                [true, true, true],
                false,
            )
            .expect("readback pase compartido");
            let separate = render_layers(
                &mut snow,
                &mut lightning,
                &mut precip,
                gpu::TARGET_FORMAT,
                Depth::Standard,
                false,
                cam_std,
                [true, true, true],
                true,
            )
            .expect("readback pases separados");

            let center = (gpu::SMALL / 2, gpu::SMALL / 2);
            let px_snow = gpu::pixel(&snow_only, gpu::SMALL, center.0, center.1);
            let px_bolt = gpu::pixel(&bolt_only, gpu::SMALL, center.0, center.1);
            let px_snow_bolt = gpu::pixel(&snow_bolt, gpu::SMALL, center.0, center.1);
            assert_eq!(px_snow[3], 255, "el manto debe escribir alfa opaco");
            assert_eq!(px_bolt[3], 0, "el rayo aditivo no debe alterar alfa");
            assert_eq!(px_snow_bolt[3], 255, "manto + rayo debe preservar alfa");
            for ch in 0..3 {
                assert!(
                    px_snow_bolt[ch] > px_snow[ch] && px_snow_bolt[ch] > px_bolt[ch],
                    "canal {ch}: suma aditiva inesperada manto={px_snow:?} rayo={px_bolt:?} ambos={px_snow_bolt:?}"
                );
            }
            assert_ne!(
                fused, snow_bolt,
                "la precipitación debe alterar píxeles sobre manto + rayo"
            );
            assert_eq!(
                fused, separate,
                "el pase compartido debe igualar a los tres pases separados"
            );

            // También comprueba equivalencia en Reverse Z con `quality = true`.
            let fused_rev = render_layers(
                &mut snow,
                &mut lightning,
                &mut precip,
                gpu::TARGET_FORMAT,
                Depth::Reverse,
                true,
                cam_rev,
                [true, true, true],
                false,
            )
            .expect("readback reverse Z compartido");
            let separate_rev = render_layers(
                &mut snow,
                &mut lightning,
                &mut precip,
                gpu::TARGET_FORMAT,
                Depth::Reverse,
                true,
                cam_rev,
                [true, true, true],
                true,
            )
            .expect("readback reverse Z separados");
            assert_eq!(
                fused_rev, separate_rev,
                "el pase compartido en Reverse Z debe igualar a los pases separados"
            );
        });
    }
}
