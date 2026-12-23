//! Nubes de la fase A (ADR-010): configuración, uniform y mapa de clima.
//!
//! La capa 2D es un disco horizontal a [`CLOUD_ALTITUDE`] centrado en la cámara, por encima
//! de todo el terreno (máximo y = 780), así que nunca corta una ladera. Su densidad sale del
//! **mapa de clima** ([`WeatherMap`]), una textura tileable de 512² que las nubes
//! volumétricas de la fase B leerán también: así las nubes están en las mismas posiciones
//! X/Z en todos los presets.
//!
//! El desplazamiento por viento y la cobertura los calcula el juego con
//! `vx_core::sim::weather` (enteros, sin `f32` acumulado) y llegan aquí por frame en un
//! [`CloudFrame`].

mod noise;
pub mod volume;
pub mod volumetric;

pub use noise::{weather_map, weather_map_sized, WeatherMap};

use crate::atmosphere::SUN_DIRECTION;

/// Altura de la capa 2D en bloques: el techo de la banda volumétrica de la fase B.
pub const CLOUD_ALTITUDE: f32 = 800.0;
/// Lado del mapa de clima en texeles.
pub const WEATHER_MAP_SIZE: u32 = 512;
/// Niveles de mip del mapa de clima (512 → 1).
pub const WEATHER_MAP_MIPS: u32 = 10;
/// Periodos de las dos lecturas del mapa, en bloques. Deben coincidir con
/// `vx_core::sim::weather::LAYER_PERIODS`.
pub const LAYER_PERIODS: [f32; 2] = [4096.0, 2531.0];
/// Rotación de la segunda lectura (37°): coseno y seno.
pub const LAYER_ROTATION: [f32; 2] = [0.798_635_5, 0.601_815];
/// Radio máximo del disco de nubes en bloques.
pub const MAX_CLOUD_RADIUS: f32 = 8192.0;
/// Fracción del plano lejano que puede ocupar el borde del disco (deja margen al recorte).
pub const FAR_FRACTION: f32 = 0.95;

/// Qué nubes dibuja el backend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CloudMode {
    /// Sin nubes: no se crea ningún recurso.
    #[default]
    Off,
    /// Capa 2D a [`CLOUD_ALTITUDE`].
    Layer,
    /// Volumétricas en Alto y Ultra (fase B). Hasta que llegue el raymarch se dibuja la capa
    /// 2D; en GL siempre la 2D.
    Volumetric,
}

impl CloudMode {
    /// Interpreta el valor de `--clouds`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "2d" | "layer" => Some(Self::Layer),
            "volumetric" => Some(Self::Volumetric),
            _ => None,
        }
    }

    /// Nombre corto para el log.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Layer => "2d",
            Self::Volumetric => "volumetric",
        }
    }

    /// Hay nubes que dibujar (la capa 2D como mínimo).
    pub const fn enabled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// Configuración fija de las nubes, elegida al arrancar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloudConfig {
    /// Semilla del mundo: fija el mapa de clima.
    pub seed: u64,
    /// Altura del plano en bloques.
    pub altitude: f32,
    /// Opacidad máxima de una nube densa (0..=1).
    pub opacity: f32,
    /// Medio y superiores: segunda lectura rotada y sombreado hacia el sol (2 lecturas
    /// más por píxel). Bajo usa una sola lectura.
    pub detail: bool,
    /// Lado de la textura 3D de forma de las volumétricas (64 en Alto, 128 en Ultra);
    /// `None` = solo la capa 2D.
    pub volume_size: Option<u32>,
    /// Distancia máxima del raymarch en bloques (`D_max`); más allá, la capa lejana.
    pub volume_d_max: f32,
}

impl CloudConfig {
    /// Configuración por defecto de la capa 2D.
    pub fn new(seed: u64, detail: bool) -> Self {
        Self {
            seed,
            altitude: CLOUD_ALTITUDE,
            opacity: 0.92,
            detail,
            volume_size: None,
            volume_d_max: volumetric::CLOUD_D_MAX,
        }
    }

    /// Volumétricas de la fase B: la forma de lado `volume_size` (64 o 128) y la capa 2D
    /// con detalle mientras tanto.
    pub fn volumetric(seed: u64, volume_size: u32) -> Self {
        Self {
            volume_size: Some(volume_size),
            ..Self::new(seed, true)
        }
    }

    /// Cambia `D_max` (calibración, `--cloud-dmax`). Fuera de
    /// [`volumetric::CLOUD_D_MAX_RANGE`] devuelve un error.
    pub fn with_d_max(mut self, d_max: f32) -> Result<Self, String> {
        let (lo, hi) = volumetric::CLOUD_D_MAX_RANGE;
        if !d_max.is_finite() || !(lo..=hi).contains(&d_max) {
            return Err(format!("D_max de nubes fuera de {lo}..={hi}: {d_max}"));
        }
        self.volume_d_max = d_max;
        Ok(self)
    }

    /// Valida la configuración y el frame y los empaqueta para el shader, con el ojo de la
    /// cámara de este frame (el disco se centra en él).
    pub fn uniform(&self, frame: &CloudFrame, eye: [f32; 3]) -> Result<CloudUniform, String> {
        if !self.altitude.is_finite() {
            return Err(format!("altura de nubes no finita: {}", self.altitude));
        }
        if !(0.0..=1.0).contains(&self.opacity) {
            return Err(format!(
                "opacidad de nubes fuera de 0..=1: {}",
                self.opacity
            ));
        }
        if !(0.0..=1.0).contains(&frame.coverage) {
            return Err(format!("cobertura fuera de 0..=1: {}", frame.coverage));
        }
        if !frame.radius.is_finite() || frame.radius < 0.0 {
            return Err(format!("radio de nubes inválido: {}", frame.radius));
        }
        if eye.iter().any(|c| !c.is_finite()) {
            return Err("ojo de la cámara no finito".into());
        }
        if frame.offsets.iter().any(|o| !o.is_finite()) {
            return Err("desplazamiento de nubes no finito".into());
        }
        if frame.light_direction.iter().any(|c| !c.is_finite()) {
            return Err("dirección de la luz de las nubes no finita".into());
        }
        let step = sun_step_uv_for(frame.light_direction);
        Ok(CloudUniform {
            params: [
                self.altitude,
                frame.radius.min(MAX_CLOUD_RADIUS),
                frame.coverage,
                self.opacity,
            ],
            offsets: frame.offsets,
            sun_step: [step[0], step[1], f32::from(u8::from(self.detail)), 0.0],
            eye: [eye[0], eye[1], eye[2], 0.0],
        })
    }
}

/// Extensión opcional del clima. Ceros conservan las capas de altura fija.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CloudWeather {
    /// Base y cima del volumen en Y, forma y fracción de cielo cubierto.
    pub band: [f32; 4],
    /// Altura e intensidad de la capa alta, tormenta y precipitación.
    pub climate: [f32; 4],
}

/// Mapa de cobertura y oscuridad alrededor de la cámara, muestreado cada 128 bloques.
pub const FRONT_SIDE: usize = 33;
pub const FRONT_STEP: i32 = 128;

/// Datos de frentes por filas Z. Sin celdas nuevas, la textura anterior sigue vigente.
#[derive(Clone, Copy, Debug)]
pub struct FrontMap<'a> {
    pub pixels: Option<&'a [[u8; 2]]>,
    pub max_coverage: f32,
}

/// Tapa de nieve local. Cada celda contiene la cota de apoyo y el espesor en bloques.
#[derive(Clone, Copy, Debug)]
pub struct SnowCoverFrame<'a> {
    pub origin: [i32; 2],
    /// 32 × 32, por filas Z desde la esquina mínima XZ. None reutiliza la última carga.
    pub cells: Option<&'a [[f32; 2]]>,
    pub light: [f32; 3],
}

/// Una descarga anclada al mundo. Solo la intensidad varía durante el pulso.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightningFrame {
    pub seed: u32,
    pub top: [f32; 3],
    pub ground: [f32; 3],
    pub strength: f32,
}

/// Precipitación local. Cada entrada del mapa es la Y de la superficie superior
/// en una columna de un bloque, por filas Z desde la esquina mínima XZ.
#[derive(Clone, Copy, Debug)]
pub struct PrecipitationFrame<'a> {
    pub tick: u64,
    pub alpha: f32,
    pub seed: u32,
    pub intensity: f32,
    pub snow: f32,
    /// Viento horizontal en bloques por segundo.
    pub wind: [f32; 2],
    pub light: [f32; 3],
    pub base_y: f32,
    pub origin: [i32; 2],
    /// 32 × 32, o `None` para reutilizar el último mapa subido.
    pub roofs: Option<&'a [f32]>,
}

/// Datos de nubes que cambian por frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloudFrame {
    /// Fase C: dirección de la luz dominante (el sol de día, la luna de noche). Orienta la
    /// sombra hacia la luz de las nubes 2D de Medio. Sin ciclo, [`SUN_DIRECTION`].
    pub light_direction: [f32; 3],
    /// Desplazamiento de las dos lecturas en fracciones de su periodo: `[x0, z0, x1, z1]`.
    pub offsets: [f32; 4],
    /// Cobertura de 0 (despejado) a 1 (cubierto).
    pub coverage: f32,
    /// Radio del disco en bloques; 0 no dibuja nada.
    pub radius: f32,
}

impl CloudFrame {
    /// Radio del disco para una cámara a `eye_y` con el plano lejano en `far`: el borde
    /// del disco queda a [`FAR_FRACTION`] del plano lejano para que no lo recorte.
    pub fn radius_for(far: f32, eye_y: f32, altitude: f32) -> f32 {
        let reach = far * FAR_FRACTION;
        let dy = altitude - eye_y;
        let squared = reach * reach - dy * dy;
        if !squared.is_finite() || squared <= 0.0 {
            0.0
        } else {
            squared.sqrt().min(MAX_CLOUD_RADIUS)
        }
    }
}

/// Uniform de las nubes (64 B, solo `vec4<f32>` para GL 4.3).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct CloudUniform {
    /// Altura, radio, cobertura, opacidad.
    pub params: [f32; 4],
    /// Desplazamiento de las dos lecturas (`[x0, z0, x1, z1]`).
    pub offsets: [f32; 4],
    /// xy = paso hacia el sol en uv de la primera lectura; z = detalle (0 o 1).
    pub sun_step: [f32; 4],
    /// Ojo de la cámara (xyz). El grupo 0 no expone el ojo al shader de vértices.
    pub eye: [f32; 4],
}

/// Paso hacia el sol para el sombreado de Medio, en fracciones de la primera lectura.
///
/// Una nube de unos 64 bloques de espesor proyecta su sombra a `64 · |s_xz| / s_y` bloques
/// en la dirección del sol, acotado a 24–120 bloques.
pub fn sun_step_uv() -> [f32; 2] {
    sun_step_uv_for(SUN_DIRECTION)
}

/// Como [`sun_step_uv`] para una luz cualquiera (fase C: la luz dominante de la hora). Con
/// la luz casi vertical o bajo el horizonte, el paso se acota igual que con el sol.
pub fn sun_step_uv_for(light: [f32; 3]) -> [f32; 2] {
    let [x, y, z] = light;
    let horizontal = (x * x + z * z).sqrt();
    if horizontal <= 1.0e-6 {
        return [0.0, 0.0];
    }
    let blocks = (64.0 * horizontal / y.max(0.25)).clamp(24.0, 120.0);
    let scale = blocks / horizontal / LAYER_PERIODS[0];
    [x * scale, z * scale]
}

#[cfg(test)]
mod tests;
