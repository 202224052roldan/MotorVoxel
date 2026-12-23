//! Parámetros y oráculos CPU de la atmósfera procedural de F7-P7.
//!
//! El shader comparte estos valores entre el triángulo de cielo y la niebla del mundo.
//! Las funciones CPU no sustituyen al shader: validan configuración, densidad y cámaras
//! antes de escribir uniformes para que una entrada inválida no produzca NaN ni pánico.

use crate::Camera;

pub mod daylight;
pub mod stars;

/// Unidades del mundo usadas por una columna de streaming.
pub const STREAM_COLUMN_WORLD_SIZE: f32 = 32.0;
/// Densidad máxima admitida en unidades de mundo^-2.
pub const MAX_FOG_DENSITY: f32 = 0.01;
/// Distancia máxima a la que la perspectiva aérea alcanza la mitad de su tinte.
pub const MAX_AERIAL_HALF_DISTANCE: f32 = 1.0e5;
/// Tinte máximo de la perspectiva aérea (0..1) a distancia infinita.
pub const AERIAL_MAX: f32 = 0.45;
/// Color pastel hacia el que se aclara el horizonte en la perspectiva aérea (lineal).
pub const AERIAL_TINT: [f32; 3] = [0.80, 0.70, 0.95];
/// Cuánto se acerca el color del horizonte a [AERIAL_TINT] para formar la bruma.
pub const AERIAL_LIGHTEN: f32 = 0.5;
/// Ancho de la franja de fundido del agua `×1` hacia la representación lejana, en unidades
/// de mundo. Debe coincidir con `WATER_EDGE_FADE_WIDTH` de `atmosphere_common.wgsl`; la
/// prueba CPU de [water_edge_fade] fija el valor.
pub const WATER_EDGE_FADE_WIDTH: f32 = 64.0;
/// Borde máximo admitido del anillo de detalle `×1` (acota el uniform a valores razonables).
pub const MAX_WATER_DETAIL_EDGE: f32 = 1.0e6;
/// Espesor máximo que cabe en el `pad` del agua `×1`: 255 octavos de bloque.
pub const MAX_WATER_COLUMN_DEPTH: f32 = 255.0 / 8.0;
/// Multiplicador máximo de la densidad de niebla que acepta [AtmosphereConfig::with_fog_scale].
pub const MAX_FOG_SCALE: f32 = 4.0;
/// Ancho máximo del margen de niebla (P8), en unidades de mundo.
pub const MAX_FOG_MARGIN: f32 = 512.0;
/// Distancia mínima del borde donde el margen alcanza f=1 (evita fundir la escena entera).
pub const MIN_FOG_MARGIN_START: f32 = 1.0;
/// Distancia máxima del borde del margen (acota el uniform a valores razonables).
pub const MAX_FOG_MARGIN_START: f32 = 1.0e6;
/// Potencia máxima de la mezcla horizonte/cenit.
pub const MAX_HORIZON_POWER: f32 = 8.0;
/// Intensidad máxima del halo solar.
pub const MAX_SUN_HALO_STRENGTH: f32 = 4.0;
/// Exponente máximo del halo solar.
pub const MAX_SUN_HALO_EXPONENT: f32 = 128.0;
/// Componente máxima de los colores lineales configurables.
pub const MAX_COLOR_COMPONENT: f32 = 4.0;
/// Densidad de la niebla subacuática: a 10 bloques ya tapa la mitad de la escena.
pub const UNDERWATER_FOG_DENSITY: f32 = 0.0098;
/// Dirección solar que ya usa la iluminación direccional de P4-P6.
pub const SUN_DIRECTION: [f32; 3] = [0.36, 0.80, 0.48];

// ---------------------------------------------------------------------------
// F7-P9: calidad visual opt-in sobre la ruta de P7.
//
// Cada mejora es un bit independiente del campo `quality_flags` y se propaga al
// uniform como un único entero: encender una no enciende las demás y apagar todas
// (el valor por defecto, 0) deja la imagen de P7 byte a byte igual. Los bits son
// parte del formato del uniform: no se reordenan.
// ---------------------------------------------------------------------------

/// P9: ambiente hemisférico derivado de la paleta del cielo (arriba cenit, lados
/// horizonte, abajo rebote del suelo) y sol cálido frente a sombra fría.
pub const QUALITY_AMBIENT: u32 = 1 << 0;
/// P9: tonemap suave (ACES-lite) sobre el color lineal final, una sola vez.
pub const QUALITY_TONEMAP: u32 = 1 << 1;
/// P9: dithering ordenado de ±0,5 LSB del sRGB de salida.
pub const QUALITY_DITHER: u32 = 1 << 2;
/// P9: disco solar en el cielo de fondo. La niebla NO lo usa: si entrara en ella se
/// estamparía sobre el terreno y el agua lejanos.
pub const QUALITY_SUN_DISC: u32 = 1 << 3;
/// P9: niebla por altura relativa al ojo (más densa en valles que en cumbres).
pub const QUALITY_FOG_HEIGHT: u32 = 1 << 4;
/// P9: lóbulo de dispersión frontal hacia el sol, compartido por cielo y niebla (es
/// suave y no tiene el pico del disco).
pub const QUALITY_INSCATTER: u32 = 1 << 5;
/// P9: antorcha/lámpara con caída más suave y parpadeo determinista de render.
pub const QUALITY_TORCH: u32 = 1 << 6;
/// Máscara de todos los bits de calidad definidos (validación del uniform).
pub const QUALITY_ALL: u32 = QUALITY_AMBIENT
    | QUALITY_TONEMAP
    | QUALITY_DITHER
    | QUALITY_SUN_DISC
    | QUALITY_FOG_HEIGHT
    | QUALITY_INSCATTER
    | QUALITY_TORCH;
/// Punto blanco del tonemap activado por defecto: la entrada lineal 4 se acerca al
/// blanco tras el hombro. El juego puede sobreescribirlo.
pub const DEFAULT_QUALITY_WHITE_POINT: f32 = 4.0;
/// P9: rodilla del tonemap de hombro. Por debajo el tonemap es la IDENTIDAD exacta:
/// solo se comprime la zona que en P7 se recortaba contra 1,0.
pub const QUALITY_TONEMAP_KNEE: f32 = 0.6;
/// Punto blanco mínimo admitido (1 = el tonemap amplifica ×4 la entrada).
pub const MIN_QUALITY_WHITE_POINT: f32 = 1.0;
/// Punto blanco máximo admitido (8 = el tonemap no amplifica nada).
pub const MAX_QUALITY_WHITE_POINT: f32 = 8.0;
/// Escala mínima de la niebla por altura, en unidades de mundo por octava.
pub const MIN_FOG_HEIGHT_SCALE: f32 = 1.0;
/// Escala máxima de la niebla por altura, en unidades de mundo por octava.
pub const MAX_FOG_HEIGHT_SCALE: f32 = 512.0;

/// Nombres estables de los bits de calidad, en el orden en que se documentan.
pub const QUALITY_FEATURE_NAMES: [(&str, u32); 7] = [
    ("ambient", QUALITY_AMBIENT),
    ("tonemap", QUALITY_TONEMAP),
    ("dither", QUALITY_DITHER),
    ("sundisc", QUALITY_SUN_DISC),
    ("fogheight", QUALITY_FOG_HEIGHT),
    ("inscatter", QUALITY_INSCATTER),
    ("torch", QUALITY_TORCH),
];

/// Traduce un nombre de mejora a su bit; `None` si no existe.
pub fn quality_flag_from_name(name: &str) -> Option<u32> {
    QUALITY_FEATURE_NAMES
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, flag)| *flag)
}

/// Nombres de las mejoras encendidas en una máscara, en orden estable.
pub fn quality_flag_names(flags: u32) -> Vec<&'static str> {
    QUALITY_FEATURE_NAMES
        .iter()
        .filter(|(_, flag)| flags & *flag != 0)
        .map(|(name, _)| *name)
        .collect()
}

/// Interpreta una lista separada por comas de nombres de mejora.
///
/// La lista vacía es válida y enciende cero bits: sirve para comparar el camino
/// de calidad apagado sin cambiar la configuración de atmósfera. Un nombre
/// desconocido es un error explícito, no un bit ignorado en silencio.
pub fn quality_flags_from_list(list: &str) -> Result<u32, String> {
    let mut flags = 0u32;
    for raw in list.split(',') {
        let name = raw.trim();
        if name.is_empty() {
            continue;
        }
        let Some(flag) = quality_flag_from_name(name) else {
            let valid = QUALITY_FEATURE_NAMES
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
                .join(",");
            return Err(format!(
                "mejora de calidad desconocida {name}; válidas: {valid}"
            ));
        };
        flags |= flag;
    }
    Ok(flags)
}

/// Error explícito de configuración de cielo y niebla.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AtmosphereError {
    /// `k` no es finita o está fuera de 0..=MAX_FOG_DENSITY.
    FogDensity(f32),
    /// El ancho del margen de niebla no es finito o está fuera de 0..=MAX_FOG_MARGIN.
    FogMargin(f32),
    /// El borde del margen no es finito, está fuera de rango o es menor que el ancho.
    FogMarginStart(f32),
    /// F13-P8c (D13-5): el inicio de la niebla vertical no es finito, está fuera de rango
    /// o es menor que su ancho.
    VerticalFogStart(f32),
    /// F13-P8c (D13-5): el ancho de la niebla vertical no es finito o está fuera de rango.
    VerticalFogWidth(f32),
    /// La potencia horizonte/cenit no es finita o está fuera de rango.
    HorizonPower(f32),
    /// La intensidad del halo no es finita o está fuera de rango.
    SunHaloStrength(f32),
    /// El exponente del halo no es finito o está fuera de rango.
    SunHaloExponent(f32),
    /// Un componente de color lineal no es finito o está fuera de rango.
    ColorComponent(f32),
    /// La dirección solar (o la de la luz dominante) no se puede normalizar.
    SunDirection,
    /// Fase C: una escala de día y noche no es finita o está fuera de 0..=1.
    Daylight(f32),
    /// El radio de streaming no permite derivar una distancia nominal.
    StreamRadius(i32),
    /// La distancia visual (`--view-radius`) no es finita o está fuera de rango.
    ViewDistance(f32),
    /// P9: la máscara de calidad enciende bits que no existen.
    QualityFlags(u32),
    /// P9: el punto blanco del tonemap no es finito o está fuera de rango.
    QualityWhitePoint(f32),
    /// P9: la escala de la niebla por altura no es finita o está fuera de rango.
    FogHeightScale(f32),
    /// La distancia sin niebla no es finita, es negativa o no deja al menos una columna
    /// de niebla antes del borde del streaming.
    FogStart(f32),
    /// El multiplicador de densidad no es finito o está fuera de 0..=MAX_FOG_SCALE.
    FogScale(f32),
    /// La distancia de la perspectiva aérea no es finita o está fuera de rango.
    AerialHalfDistance(f32),
    /// El borde del anillo de detalle `×1` no es finito o está fuera de rango.
    WaterDetailEdge(f32),
}

impl std::fmt::Display for AtmosphereError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FogDensity(v) => write!(f, "densidad de niebla inválida: {v:?}"),
            Self::FogMargin(v) => write!(f, "ancho del margen de niebla inválido: {v:?}"),
            Self::FogMarginStart(v) => {
                write!(f, "borde del margen de niebla inválido: {v:?}")
            }
            Self::VerticalFogStart(v) => {
                write!(f, "inicio de la niebla vertical inválido: {v:?}")
            }
            Self::VerticalFogWidth(v) => {
                write!(f, "ancho de la niebla vertical inválido: {v:?}")
            }
            Self::HorizonPower(v) => write!(f, "potencia de horizonte inválida: {v:?}"),
            Self::SunHaloStrength(v) => write!(f, "intensidad del halo inválida: {v:?}"),
            Self::SunHaloExponent(v) => write!(f, "exponente del halo inválido: {v:?}"),
            Self::ColorComponent(v) => write!(f, "componente de color inválida: {v:?}"),
            Self::SunDirection => write!(f, "la dirección solar no se puede normalizar"),
            Self::Daylight(value) => {
                write!(f, "escala de día y noche fuera de 0..=1: {value}")
            }
            Self::StreamRadius(v) => write!(f, "radio de streaming inválido para atmósfera: {v}"),
            Self::ViewDistance(v) => write!(f, "distancia visual inválida para atmósfera: {v:?}"),
            Self::QualityFlags(v) => write!(f, "máscara de calidad visual desconocida: {v:#x}"),
            Self::QualityWhitePoint(v) => write!(f, "punto blanco del tonemap inválido: {v:?}"),
            Self::FogHeightScale(v) => write!(f, "escala de niebla por altura inválida: {v:?}"),
            Self::FogStart(v) => write!(f, "distancia sin niebla inválida: {v:?}"),
            Self::FogScale(v) => write!(f, "multiplicador de niebla inválido: {v:?}"),
            Self::AerialHalfDistance(v) => {
                write!(f, "distancia de la perspectiva aérea inválida: {v:?}")
            }
            Self::WaterDetailEdge(v) => {
                write!(f, "borde del detalle del agua inválido: {v:?}")
            }
        }
    }
}

impl std::error::Error for AtmosphereError {}

/// Parámetros constantes del cielo procedural y la niebla.
///
/// Los colores son lineales: el target `Rgba8UnormSrgb` hace la única conversión a sRGB.
/// `fog_density` es `k` en `1 - exp2(-d²*k)` y usa bloques/unidades de mundo como unidad.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AtmosphereConfig {
    pub fog_density: f32,
    pub horizon_power: f32,
    pub sun_halo_strength: f32,
    pub sun_halo_exponent: f32,
    pub horizon_color: [f32; 3],
    pub zenith_color: [f32; 3],
    pub sun_color: [f32; 3],
    pub sun_direction: [f32; 3],
    /// F7-P8: ancho del margen de niebla en unidades de mundo; **0 = apagado** (por
    /// defecto). Con margen, la niebla funde con el cielo la última franja de terreno
    /// antes del borde del streaming: es solo render, no cambia generación ni carga.
    pub fog_margin: f32,
    /// Distancia a la que el margen alcanza f=1: el borde geométrico del streaming
    /// (radius · 32). La deriva [AtmosphereConfig::for_stream_radius]; el margen solo
    /// se activa con un ancho > 0.
    pub fog_margin_start: f32,
    /// F13-P8c (D13-5): distancia al ojo (unidades de mundo) donde la niebla vertical
    /// alcanza f=1. Se deriva de la ventana de malla vertical (floor(M/2) · 32, con M
    /// impar): es el corte que hay que fundir con el cielo. Con
    /// [Self::vertical_fog_width] == 0 está apagada.
    pub vertical_fog_start: f32,
    /// F13-P8c (D13-5): ancho de la rampa de niebla vertical en unidades de mundo;
    /// **0 = apagada** (por defecto, imagen de P7/P8 exacta). Es solo render.
    pub vertical_fog_width: f32,
    /// F7-P9: máscara de mejoras visuales opt-in. **0 = apagado** (por defecto) y la
    /// imagen es la de P7. Los bits son [QUALITY_ALL]; cada uno se puede encender solo.
    pub quality_flags: u32,
    /// F7-P9: punto blanco del tonemap. Solo se usa con [QUALITY_TONEMAP]; 0 deja el
    /// tonemap apagado aunque el bit esté encendido.
    pub quality_white_point: f32,
    /// F7-P9: unidades de mundo por octava de la niebla por altura. Solo se usa con
    /// [QUALITY_FOG_HEIGHT] y debe ser > 0 para tener efecto.
    pub fog_height_scale: f32,
    /// Distancia al ojo, en unidades de mundo, sin niebla exponencial: la curva empieza a
    /// contar desde aquí. **0 = la niebla de siempre** (P7/P8 exacta). No retrasa el margen
    /// horizontal ni la niebla vertical, que siguen tapando el borde del streaming.
    pub fog_start: f32,
    /// Perspectiva aérea: distancia (más allá de [Self::fog_start]) a la que lo lejano
    /// toma la mitad de su tinte pastel. **0 = apagada** (imagen de P7/P8 exacta). Es una
    /// bruma suave que aclara y desatura la lejanía sin taparla; solo actúa donde llega el
    /// cielo, así el interior de las cuevas no se aclara.
    pub aerial_half_distance: f32,
    /// Borde horizontal del anillo de detalle `×1` en unidades de mundo: el radio nominal
    /// del detalle medido desde el ojo. **0 = sin anillo exterior** (presets sin LOD): el
    /// agua cercana no se funde con nada y su imagen es la de siempre. Con borde, el agua
    /// `×1` se vuelve opaca y toma el color de `water_distant_surface` en los últimos
    /// [WATER_EDGE_FADE_WIDTH] bloques antes de ese radio, para no dejar escalón al cruzar
    /// al anillo `×2`/`×4` (agua opaca). Lo deriva el juego del radio de streaming cuando
    /// el LOD intermedio y el horizonte están activos.
    pub water_detail_edge: f32,
    /// Fase C: dirección de la luz dominante (el sol de día, la luna de noche). Ilumina el
    /// terreno, el horizonte y el agua; `sun_direction` sigue siendo el sol (halo y disco).
    pub light_direction: [f32; 3],
    /// Fase C: luz del cielo (color × intensidad) que multiplica el término de cielo.
    /// `[1, 1, 1]` = pleno día (imagen de siempre).
    pub sky_light: [f32; 3],
    /// Fase C: luz directa (color × intensidad) de la luz dominante. `[1, 1, 1]` = sol de día.
    pub light_color: [f32; 3],
    /// Fase C: escala de la perspectiva aérea (1 de día, 0 de noche).
    pub aerial_scale: f32,
    /// Fase C: visibilidad de las estrellas y del disco lunar (0 de día).
    pub star_visibility: f32,
    /// Fase C: fracción iluminada de la luna (1 llena, 0 nueva).
    pub moon_illumination: f32,
    /// Fase C (C5): dirección de la luna, para dibujar su disco con la fase.
    pub moon_direction: [f32; 3],
    /// Fase C (C6): fuerza de la banda crepuscular de la ruta de calidad. **0 = apagada**
    /// (imagen de siempre).
    pub twilight: f32,
    /// Fase C (C6): escala de la luz directa en las nubes volumétricas. **1 = la de siempre**;
    /// de noche, [`daylight::MOON_CLOUD_SCALE`].
    pub cloud_light: f32,
}

impl Default for AtmosphereConfig {
    fn default() -> Self {
        // Radio 6: el borde nominal está a 6 columnas; se deja una columna de margen y
        // se alcanza f=0.90 allí. El juego sustituye este k al conocer --radius.
        Self {
            fog_density: 0.000066_205,
            horizon_power: 0.55,
            sun_halo_strength: 0.22,
            sun_halo_exponent: 32.0,
            horizon_color: [0.52, 0.68, 0.90],
            zenith_color: [0.08, 0.20, 0.58],
            sun_color: [1.0, 0.78, 0.45],
            sun_direction: SUN_DIRECTION,
            // P8: margen de niebla apagado por defecto; sin él la imagen es P7 exacta.
            // El borde por defecto es el del radio 6 (6 × 32); el juego lo deriva del
            // --radius real en for_stream_radius y el margen solo actúa con ancho > 0.
            fog_margin: 0.0,
            fog_margin_start: 192.0,
            // F13-P8c: niebla vertical apagada por defecto; el juego la enciende en los
            // mundos verticales con --atmosphere (D13-5) y así P7/P8 no cambian.
            vertical_fog_start: 0.0,
            vertical_fog_width: 0.0,
            // P9: toda la calidad visual está apagada por defecto; sin flags la ruta
            // es exactamente la de P7/P8 (mismo shader, mismas ramas).
            quality_flags: 0,
            quality_white_point: 0.0,
            fog_height_scale: 32.0,
            fog_start: 0.0,
            aerial_half_distance: 0.0,
            // Sin anillo `×2`/`×4` no hay agua lejana con la que fundirse: apagado.
            water_detail_edge: 0.0,
            // Fase C: pleno día. Con estos valores la imagen es la de siempre.
            light_direction: SUN_DIRECTION,
            sky_light: [1.0; 3],
            light_color: [1.0; 3],
            aerial_scale: 1.0,
            star_visibility: 0.0,
            moon_illumination: 1.0,
            // Luna llena, opuesta al sol: bajo el horizonte a mediodía.
            moon_direction: [-SUN_DIRECTION[0], -SUN_DIRECTION[1], -SUN_DIRECTION[2]],
            twilight: 0.0,
            cloud_light: 1.0,
        }
    }
}

impl AtmosphereConfig {
    /// Preset subacuática (F9): el cielo y el terreno lejano convergen al color del agua. Parte
    /// de la configuración base (conserva la dirección solar, la calidad y la escala de niebla
    /// por altura) y sustituye colores, densidad y halo.
    pub fn underwater(self) -> Self {
        // Fase C: el agua se oscurece con la luz del cielo de la hora. De día la componente
        // máxima vale exactamente 1 y los colores son los de siempre.
        let light = self.sky_light[0]
            .max(self.sky_light[1])
            .max(self.sky_light[2])
            .clamp(0.0, 1.0);
        Self {
            fog_density: UNDERWATER_FOG_DENSITY,
            horizon_power: 1.0,
            sun_halo_strength: 0.0,
            horizon_color: [0.02, 0.17, 0.24].map(|c| c * light),
            zenith_color: [0.01, 0.07, 0.14].map(|c| c * light),
            fog_margin: 0.0,
            // Bajo el agua no hay tramo despejado: la turbidez empieza en el ojo.
            fog_start: 0.0,
            // Ni bruma pastel: el color lo pone el agua.
            aerial_half_distance: 0.0,
            ..self
        }
    }

    /// Deriva `k` a partir del radio de streaming en columnas de 32 bloques.
    ///
    /// Se toma una columna conservadora de margen y se fija `f=0.90` a esa distancia.
    /// Por tanto el borde geométrico del radio queda parcialmente mezclado, pero nunca se
    /// inventa terreno: solo se desvanece hacia el cielo direccional.
    pub fn for_stream_radius(radius: i32) -> Result<Self, AtmosphereError> {
        Self::for_stream_radius_from(radius, 0.0)
    }

    /// Como [Self::for_stream_radius], pero sin niebla en los primeros `fog_start` bloques.
    ///
    /// `k` se deriva para que la niebla siga alcanzando `f=0.90` a la misma distancia
    /// (una columna más allá del borde): lo que se despeja es el tramo cercano, no el
    /// borde. `fog_start` puede llegar como mucho a una columna antes del borde; con 0 el
    /// resultado es bit a bit el de [Self::for_stream_radius].
    pub fn for_stream_radius_from(radius: i32, fog_start: f32) -> Result<Self, AtmosphereError> {
        if !(1..=1_000_000).contains(&radius) {
            return Err(AtmosphereError::StreamRadius(radius));
        }
        let max_start = (f64::from(radius) - 1.0) * f64::from(STREAM_COLUMN_WORLD_SIZE);
        if !fog_start.is_finite() || fog_start < 0.0 || f64::from(fog_start) > max_start {
            return Err(AtmosphereError::FogStart(fog_start));
        }
        let distance =
            (f64::from(radius) + 1.0) * f64::from(STREAM_COLUMN_WORLD_SIZE) - f64::from(fog_start);
        let density = -(0.1f64).log2() / (distance * distance);
        // P8: el borde geométrico del streaming está a radius·32; el margen opcional
        // funde con el cielo la última franja que termina exactamente allí.
        let edge = f64::from(radius) * f64::from(STREAM_COLUMN_WORLD_SIZE);
        let config = Self {
            fog_density: density as f32,
            fog_margin_start: edge as f32,
            fog_start,
            ..Self::default()
        };
        config.validate()?;
        Ok(config)
    }

    /// Deriva `k` y `fog_margin_start` a partir de una **distancia visual en bloques**
    /// (`--view-radius B`), desacoplando la niebla horizontal del radio de streaming de detalle.
    ///
    /// La niebla exponencial alcanza `f = 0.90` en `view_distance` y el borde del margen
    /// horizontal (`fog_margin_start`) se fija en `view_distance` para cerrar a `f = 1.0` allí.
    pub fn for_view_distance(view_distance: f32) -> Result<Self, AtmosphereError> {
        Self::for_view_distance_from(view_distance, 0.0)
    }

    /// Como [`Self::for_view_distance`], dejando los primeros `fog_start` bloques despejados.
    ///
    /// `fog_start` puede llegar como mucho hasta `view_distance - 32` bloques (una columna de
    /// niebla antes del horizonte); con 0 coincide bit a bit con [`Self::for_view_distance`].
    pub fn for_view_distance_from(
        view_distance: f32,
        fog_start: f32,
    ) -> Result<Self, AtmosphereError> {
        if !view_distance.is_finite()
            || !(STREAM_COLUMN_WORLD_SIZE..=MAX_FOG_MARGIN_START).contains(&view_distance)
        {
            return Err(AtmosphereError::ViewDistance(view_distance));
        }
        let max_start = f64::from(view_distance) - f64::from(STREAM_COLUMN_WORLD_SIZE);
        if !fog_start.is_finite() || fog_start < 0.0 || f64::from(fog_start) > max_start {
            return Err(AtmosphereError::FogStart(fog_start));
        }
        let distance = f64::from(view_distance) - f64::from(fog_start);
        let density = -(0.1f64).log2() / (distance * distance);
        let config = Self {
            fog_density: density as f32,
            fog_margin_start: view_distance,
            fog_start,
            ..Self::default()
        };
        config.validate()?;
        Ok(config)
    }

    /// Fija el ancho del margen de niebla (P8); 0 lo apaga y conserva la imagen de P7.
    pub fn with_fog_margin(mut self, width: f32) -> Result<Self, AtmosphereError> {
        self.fog_margin = width;
        self.validate()?;
        Ok(self)
    }

    /// F13-P8c (D13-5): niebla vertical para fundir con el cielo el corte de la ventana
    /// de malla. `start` es la distancia al ojo donde f=1 (floor(M/2) · 32 con la
    /// ventana M impar por defecto) y `width` el ancho de la rampa. Con `width == 0` se apaga y la imagen
    /// vuelve a ser la de P7/P8.
    pub fn with_vertical_fog(mut self, start: f32, width: f32) -> Result<Self, AtmosphereError> {
        self.vertical_fog_start = start;
        self.vertical_fog_width = width;
        self.validate()?;
        Ok(self)
    }

    /// Sustituye solo la densidad, conservando la paleta y el halo deterministas.
    pub fn with_fog_density(mut self, density: f32) -> Result<Self, AtmosphereError> {
        self.fog_density = density;
        self.validate()?;
        Ok(self)
    }

    /// Multiplica la densidad de la niebla exponencial: 0 la apaga, 1 no cambia nada.
    ///
    /// Solo toca `k`: el margen horizontal y la niebla vertical siguen fundiendo el borde
    /// del streaming con el cielo, así que con 0 desaparece la bruma pero no aparece el corte.
    pub fn with_fog_scale(mut self, scale: f32) -> Result<Self, AtmosphereError> {
        if !scale.is_finite() || !(0.0..=MAX_FOG_SCALE).contains(&scale) {
            return Err(AtmosphereError::FogScale(scale));
        }
        self.fog_density *= scale;
        // La bruma pastel sigue a la niebla: más niebla la acerca y sin niebla desaparece.
        self.aerial_half_distance = if scale > 0.0 {
            (self.aerial_half_distance / scale).min(MAX_AERIAL_HALF_DISTANCE)
        } else {
            0.0
        };
        self.validate()?;
        Ok(self)
    }

    /// Enciende la perspectiva aérea con la mitad del tinte a `half_distance` bloques del
    /// final del tramo despejado; 0 la apaga.
    pub fn with_aerial(mut self, half_distance: f32) -> Result<Self, AtmosphereError> {
        self.aerial_half_distance = half_distance;
        self.validate()?;
        Ok(self)
    }

    /// F7-P9: enciende el conjunto de mejoras visuales indicado (0 = apagado).
    ///
    /// Es aditivo: no cambia ningún otro campo de la atmósfera. Con `flags == 0` la
    /// configuración vuelve a producir exactamente la imagen de P7.
    pub fn with_quality(mut self, flags: u32) -> Result<Self, AtmosphereError> {
        self.quality_flags = flags;
        self.validate()?;
        Ok(self)
    }

    /// F7-P9: punto blanco del tonemap (solo actúa con [QUALITY_TONEMAP]).
    pub fn with_quality_white_point(mut self, white_point: f32) -> Result<Self, AtmosphereError> {
        self.quality_white_point = white_point;
        self.validate()?;
        Ok(self)
    }

    /// F7-P9: escala de la niebla por altura (solo actúa con [QUALITY_FOG_HEIGHT]).
    pub fn with_fog_height_scale(mut self, scale: f32) -> Result<Self, AtmosphereError> {
        self.fog_height_scale = scale;
        self.validate()?;
        Ok(self)
    }

    /// F7-P9: ¿está encendida esta mejora **y** tiene parámetros válidos para actuar?
    ///
    /// El tonemap necesita un punto blanco > 0 y la niebla por altura una escala > 0:
    /// un bit encendido con su parámetro a 0 es una mejora inerte, declarada como tal.
    pub fn quality_active(&self, flag: u32) -> bool {
        match flag {
            QUALITY_TONEMAP => self.quality_flags & flag != 0 && self.quality_white_point > 0.0,
            QUALITY_FOG_HEIGHT => self.quality_flags & flag != 0 && self.fog_height_scale > 0.0,
            _ => self.quality_flags & flag != 0,
        }
    }

    /// Comprueba todos los valores y derivados que llegarán al uniform.
    pub fn validate(self) -> Result<(), AtmosphereError> {
        if !self.fog_density.is_finite() || !(0.0..=MAX_FOG_DENSITY).contains(&self.fog_density) {
            return Err(AtmosphereError::FogDensity(self.fog_density));
        }
        if !self.fog_margin.is_finite() || !(0.0..=MAX_FOG_MARGIN).contains(&self.fog_margin) {
            return Err(AtmosphereError::FogMargin(self.fog_margin));
        }
        if !self.fog_margin_start.is_finite()
            || !(MIN_FOG_MARGIN_START..=MAX_FOG_MARGIN_START).contains(&self.fog_margin_start)
        {
            return Err(AtmosphereError::FogMarginStart(self.fog_margin_start));
        }
        if self.fog_margin > 0.0 && self.fog_margin > self.fog_margin_start {
            // Un margen más ancho que su borde fundiría toda la escena, no una franja.
            return Err(AtmosphereError::FogMarginStart(self.fog_margin_start));
        }
        if !self.aerial_half_distance.is_finite()
            || !(0.0..=MAX_AERIAL_HALF_DISTANCE).contains(&self.aerial_half_distance)
        {
            return Err(AtmosphereError::AerialHalfDistance(
                self.aerial_half_distance,
            ));
        }
        if !self.fog_start.is_finite() || !(0.0..=MAX_FOG_MARGIN_START).contains(&self.fog_start) {
            return Err(AtmosphereError::FogStart(self.fog_start));
        }
        if !self.water_detail_edge.is_finite()
            || !(0.0..=MAX_WATER_DETAIL_EDGE).contains(&self.water_detail_edge)
        {
            return Err(AtmosphereError::WaterDetailEdge(self.water_detail_edge));
        }
        if !self.vertical_fog_width.is_finite()
            || !(0.0..=MAX_FOG_MARGIN).contains(&self.vertical_fog_width)
        {
            return Err(AtmosphereError::VerticalFogWidth(self.vertical_fog_width));
        }
        if !self.vertical_fog_start.is_finite()
            || !(0.0..=MAX_FOG_MARGIN_START).contains(&self.vertical_fog_start)
        {
            return Err(AtmosphereError::VerticalFogStart(self.vertical_fog_start));
        }
        if self.vertical_fog_width > 0.0 && self.vertical_fog_start < self.vertical_fog_width {
            // Una rampa que empieza antes del ojo fundiría toda la escena, no una franja.
            return Err(AtmosphereError::VerticalFogStart(self.vertical_fog_start));
        }
        if !self.horizon_power.is_finite()
            || !(0.1..=MAX_HORIZON_POWER).contains(&self.horizon_power)
        {
            return Err(AtmosphereError::HorizonPower(self.horizon_power));
        }
        if !self.sun_halo_strength.is_finite()
            || !(0.0..=MAX_SUN_HALO_STRENGTH).contains(&self.sun_halo_strength)
        {
            return Err(AtmosphereError::SunHaloStrength(self.sun_halo_strength));
        }
        if !self.sun_halo_exponent.is_finite()
            || !(1.0..=MAX_SUN_HALO_EXPONENT).contains(&self.sun_halo_exponent)
        {
            return Err(AtmosphereError::SunHaloExponent(self.sun_halo_exponent));
        }
        if self.quality_flags & !QUALITY_ALL != 0 {
            // Un bit desconocido no se ignora: podría activar una rama del shader que
            // esta versión del oráculo CPU no sabe reproducir.
            return Err(AtmosphereError::QualityFlags(self.quality_flags));
        }
        // 0 es el centinela de "apagado"; cualquier otro valor debe ser un punto blanco
        // utilizable o el tonemap no se puede validar.
        if !self.quality_white_point.is_finite()
            || !(self.quality_white_point == 0.0
                || (MIN_QUALITY_WHITE_POINT..=MAX_QUALITY_WHITE_POINT)
                    .contains(&self.quality_white_point))
        {
            return Err(AtmosphereError::QualityWhitePoint(self.quality_white_point));
        }
        if !self.fog_height_scale.is_finite()
            || !(MIN_FOG_HEIGHT_SCALE..=MAX_FOG_HEIGHT_SCALE).contains(&self.fog_height_scale)
        {
            return Err(AtmosphereError::FogHeightScale(self.fog_height_scale));
        }
        for value in [
            self.aerial_scale,
            self.star_visibility,
            self.moon_illumination,
            self.twilight,
            self.cloud_light,
        ] {
            if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                return Err(AtmosphereError::Daylight(value));
            }
        }
        for direction in [self.light_direction, self.moon_direction] {
            let length_squared: f32 = direction.iter().map(|v| v * v).sum();
            if !length_squared.is_finite() || length_squared <= 1.0e-12 {
                return Err(AtmosphereError::SunDirection);
            }
        }
        for color in [
            self.horizon_color,
            self.zenith_color,
            self.sun_color,
            self.sky_light,
            self.light_color,
        ] {
            for component in color {
                if !component.is_finite() || !(0.0..=MAX_COLOR_COMPONENT).contains(&component) {
                    return Err(AtmosphereError::ColorComponent(component));
                }
            }
        }
        let length_squared = self
            .sun_direction
            .iter()
            .map(|value| f64::from(*value) * f64::from(*value))
            .sum::<f64>();
        if self.sun_direction.iter().any(|value| !value.is_finite())
            || !length_squared.is_finite()
            || length_squared <= 1.0e-12
        {
            return Err(AtmosphereError::SunDirection);
        }
        let normalized = length_squared.sqrt();
        if !normalized.is_finite()
            || self
                .sun_direction
                .iter()
                .any(|value| !(f64::from(*value) / normalized).is_finite())
        {
            return Err(AtmosphereError::SunDirection);
        }
        let _ = self.fog_density * self.fog_density;
        Ok(())
    }

    /// Convierte a la estructura exacta que consume WGSL.
    pub fn uniform(self) -> Result<AtmosphereUniform, AtmosphereError> {
        self.validate()?;
        let length = self
            .sun_direction
            .iter()
            .map(|value| f64::from(*value) * f64::from(*value))
            .sum::<f64>()
            .sqrt();
        let direction = self
            .sun_direction
            .map(|value| (f64::from(value) / length) as f32);
        if direction.iter().any(|value| !value.is_finite()) {
            return Err(AtmosphereError::SunDirection);
        }
        // Misma normalización que el sol: con la luz dominante igual al sol (pleno día), el
        // vector que llega al shader es idéntico bit a bit.
        let light_length = self
            .light_direction
            .iter()
            .map(|value| f64::from(*value) * f64::from(*value))
            .sum::<f64>()
            .sqrt();
        let light = self
            .light_direction
            .map(|value| (f64::from(value) / light_length) as f32);
        let moon_length = self
            .moon_direction
            .iter()
            .map(|value| f64::from(*value) * f64::from(*value))
            .sum::<f64>()
            .sqrt();
        let moon = self
            .moon_direction
            .map(|value| (f64::from(value) / moon_length) as f32);
        Ok(AtmosphereUniform {
            params: [
                self.fog_density,
                self.horizon_power,
                self.sun_halo_strength,
                self.sun_halo_exponent,
            ],
            // F13-P8c: (x, y) margen horizontal de P8; (z, w) niebla vertical de D13-5.
            fog_margin: [
                self.fog_margin_start,
                self.fog_margin,
                self.vertical_fog_start,
                self.vertical_fog_width,
            ],
            // w = distancia de la perspectiva aérea; 0 la apaga (P7/P8 exacta).
            horizon_color: [
                self.horizon_color[0],
                self.horizon_color[1],
                self.horizon_color[2],
                self.aerial_half_distance,
            ],
            // w = escala de la luz directa de las nubes volumétricas (C6); 1 = la de siempre.
            zenith_color: [
                self.zenith_color[0],
                self.zenith_color[1],
                self.zenith_color[2],
                self.cloud_light,
            ],
            // w = borde del detalle ×1 (0 = sin fundido del agua); su rgb no cambia.
            sun_color: [
                self.sun_color[0],
                self.sun_color[1],
                self.sun_color[2],
                self.water_detail_edge,
            ],
            // w = distancia sin niebla; 0 deja la niebla de P7/P8 exacta.
            sun_direction: [direction[0], direction[1], direction[2], self.fog_start],
            // P9: la máscara viaja como entero exacto en un float (<= 2^7).
            quality: [
                self.quality_flags as f32,
                self.quality_white_point,
                self.fog_height_scale,
                0.0,
            ],
            daylight: [
                self.sky_light[0],
                self.sky_light[1],
                self.sky_light[2],
                self.aerial_scale,
            ],
            light: [light[0], light[1], light[2], self.star_visibility],
            light_color: [
                self.light_color[0],
                self.light_color[1],
                self.light_color[2],
                self.moon_illumination,
            ],
            // w = fuerza de la banda crepuscular (C6); 0 = apagada.
            moon: [moon[0], moon[1], moon[2], self.twilight],
        })
    }
}

/// Datos de parámetros con el layout real de WGSL: once vec4 = 176 B (la fase C añade los
/// cuatro últimos).
///
/// P8 añadió el sexto vec4 con el margen de niebla opcional (borde, ancho, 0, 0); P8c
/// usa (z, w) para la niebla vertical de D13-5 (inicio y ancho, 0 = apagada).
/// P9 añade el séptimo con la calidad visual opt-in (bits, punto blanco, escala de
/// niebla por altura, reservado). Con `quality.z = 0` el shader produce la imagen de
/// P7/P8 exacta; el tamaño pasa de 96 a 112 B y así se documenta en el documento de P9.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct AtmosphereUniform {
    pub params: [f32; 4],
    pub fog_margin: [f32; 4],
    pub horizon_color: [f32; 4],
    pub zenith_color: [f32; 4],
    pub sun_color: [f32; 4],
    pub sun_direction: [f32; 4],
    pub quality: [f32; 4],
    /// Fase C: rgb = luz del cielo; w = escala de la perspectiva aérea.
    pub daylight: [f32; 4],
    /// Fase C: xyz = luz dominante (normalizada); w = visibilidad de las estrellas.
    pub light: [f32; 4],
    /// Fase C: rgb = luz directa; w = fracción iluminada de la luna.
    pub light_color: [f32; 4],
    /// Fase C (C5): xyz = dirección de la luna (normalizada); w reservado.
    pub moon: [f32; 4],
}

const _: () = assert!(core::mem::size_of::<AtmosphereUniform>() == 176);

/// Datos de cámara que cambian naturalmente por frame: inversa, ojo y viewport.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct AtmosphereFrameUniform {
    pub inv_view_proj: [[f32; 4]; 4],
    pub eye: [f32; 4],
    pub viewport: [f32; 4],
}

const _: () = assert!(core::mem::size_of::<AtmosphereFrameUniform>() == 96);

impl AtmosphereFrameUniform {
    /// Construye datos finitos aun con una cámara inválida o singular.
    ///
    /// Equivale a [Self::from_camera_at_time] con tiempo 0: los consumidores que no
    /// animan el parpadeo de la antorcha no cambian ni un byte.
    pub fn from_camera(camera: Camera, width: u32, height: u32) -> Self {
        Self::from_camera_at_time(camera, width, height, 0.0)
    }

    /// Igual que [Self::from_camera] pero con el tiempo de render en segundos.
    ///
    /// P9: el parpadeo de la antorcha es puramente de render y se deriva de este
    /// tiempo; no entra en la simulación ni en la propagación de luz. Un tiempo no
    /// finito o negativo se acota a 0 para que el shader nunca vea NaN.
    pub fn from_camera_at_time(camera: Camera, width: u32, height: u32, time_seconds: f32) -> Self {
        let inv_view_proj = inverse_mat4(camera.view_proj).unwrap_or_else(identity_mat4);
        let eye = if camera.eye.iter().all(|value| value.is_finite()) {
            [camera.eye[0], camera.eye[1], camera.eye[2], 1.0]
        } else {
            [0.0, 0.0, 0.0, 1.0]
        };
        let time = if time_seconds.is_finite() {
            time_seconds.clamp(0.0, 86_400.0)
        } else {
            0.0
        };
        Self {
            inv_view_proj,
            eye,
            // P9: z = tiempo de render para el parpadeo determinista; w sigue libre.
            viewport: [width.max(1) as f32, height.max(1) as f32, time, 0.0],
        }
    }
}

/// Factor monotónico de niebla en CPU, independiente del shader productivo.
pub fn fog_factor(distance: f32, density: f32) -> f32 {
    if !distance.is_finite() || !density.is_finite() || distance <= 0.0 || density <= 0.0 {
        return 0.0;
    }
    let exponent = f64::from(distance) * f64::from(distance) * f64::from(density);
    if !exponent.is_finite() {
        return 1.0;
    }
    (1.0 - 2.0f64.powf(-exponent.clamp(0.0, 128.0))) as f32
}

/// Factor de niebla con un tramo inicial despejado de `start` unidades, oráculo CPU del
/// shader. Con `start <= 0` es exactamente [fog_factor].
pub fn fog_factor_from(distance: f32, density: f32, start: f32) -> f32 {
    if !start.is_finite() || start <= 0.0 {
        return fog_factor(distance, density);
    }
    fog_factor((distance - start).max(0.0), density)
}

/// Perspectiva aérea, oráculo CPU del shader: mezcla `color` hacia la bruma pastel según la
/// distancia (descontando el tramo despejado) y la exposición al cielo del fragmento
/// (`sky` en 0..1). Con `half_distance <= 0` devuelve `color` tal cual.
pub fn aerial_perspective(
    color: [f32; 3],
    horizon: [f32; 3],
    distance: f32,
    start: f32,
    half_distance: f32,
    sky: f32,
) -> [f32; 3] {
    if !half_distance.is_finite() || half_distance <= 0.0 || !distance.is_finite() {
        return color;
    }
    let start = if start.is_finite() {
        start.max(0.0)
    } else {
        0.0
    };
    let effective = (distance - start).max(0.0);
    // Curva cuadrática: lo cercano queda nítido y la bruma crece en la lejanía.
    let ratio = effective / half_distance;
    let amount = AERIAL_MAX * (1.0 - 2.0f32.powf(-ratio * ratio)) * sky.clamp(0.0, 1.0);
    std::array::from_fn(|i| {
        let haze = horizon[i] + (AERIAL_TINT[i] - horizon[i]) * AERIAL_LIGHTEN;
        color[i] + (haze - color[i]) * amount
    })
}

/// Factor de fundido del agua `×1` hacia la representación lejana, oráculo CPU de
/// `water_edge_fade` (`atmosphere_common.wgsl`).
///
/// `horizontal_distance` es la distancia en planta desde el ojo y `edge` el borde del
/// anillo de detalle (0 = sin anillo exterior). Vale 0 antes de
/// `edge - WATER_EDGE_FADE_WIDTH`, sube con `smoothstep` y satura en 1 desde `edge`: la
/// malla `×1` llega una columna más allá del radio nominal (la escalera de celdas `2×2`),
/// así que toda esa última franja ya sale fundida con la lejana.
pub fn water_edge_fade(horizontal_distance: f32, edge: f32) -> f32 {
    if !edge.is_finite() || edge <= 0.0 || !horizontal_distance.is_finite() {
        return 0.0;
    }
    // Con radios menores que la franja la rampa empieza en el ojo, no en negativo.
    let start = (edge - WATER_EDGE_FADE_WIDTH).max(0.0);
    let t = ((horizontal_distance - start) / (edge - start)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Profundidad de columna con la que la malla LOD lejana evaluaría el agua de un espesor
/// dado, oráculo CPU de `water_distant_depth` (`atmosphere_common.wgsl`).
///
/// El agua ×1 guarda el espesor continuo en el `pad` del vértice; la malla `×2`/`×4` guarda
/// una cubeta de 3 bits (`vx_mesh::lod::water_depth_bucket`, con los tramos 0..=1, 2..=3,
/// 4..=6, 7..=11, 12..=18, 19..=28, 29..=40 y >= 41). Para que el borde del detalle no
/// tenga escalón hay que pasar por la misma cuantización. El `pad` satura en 255 octavos
/// (`MAX_WATER_COLUMN_DEPTH`): una columna más honda no se puede distinguir de esa y cae en
/// la cubeta máxima, que es la del mar abierto.
pub fn water_bucket_depth(thickness_blocks: f32) -> f32 {
    if !thickness_blocks.is_finite() {
        return 1.0;
    }
    let depth = thickness_blocks.clamp(0.0, MAX_WATER_COLUMN_DEPTH);
    // Cubetas: 1, 2.5, 5, 9, 15, 24, 36 y 48 bloques.
    match depth {
        _ if depth >= MAX_WATER_COLUMN_DEPTH => 48.0,
        29.0.. => 36.0,
        19.0.. => 24.0,
        12.0.. => 15.0,
        7.0.. => 9.0,
        4.0.. => 5.0,
        2.0.. => 2.5,
        _ => 1.0,
    }
}
/// Factor de niebla con el margen opcional de P8, oráculo CPU del shader.
///
/// El margen es una rampa lineal en distancia de mundo que vale 0 antes de
/// `margin_start - margin_width` y 1 exactamente en `margin_start` (el borde
/// geométrico del streaming); el factor final es el máximo entre la niebla exponencial
/// y la rampa. Con ancho 0 o entradas no finitas devuelve exactamente
/// [fog_factor]: el margen apagado no puede cambiar la imagen de P7.
pub fn fog_factor_with_margin(
    distance: f32,
    density: f32,
    margin_start: f32,
    margin_width: f32,
) -> f32 {
    let base = fog_factor(distance, density);
    if !margin_width.is_finite()
        || !margin_start.is_finite()
        || margin_width <= 0.0
        || margin_start < margin_width
    {
        return base;
    }
    let begin = margin_start - margin_width;
    let ramp = ((distance - begin) / margin_width).clamp(0.0, 1.0);
    if !ramp.is_finite() {
        return base;
    }
    base.max(ramp)
}

/// F13-P8c (D13-5): rampa de niebla vertical, oráculo CPU del shader.
///
/// Vale 0 antes de `start - width` y 1 exactamente en `start` (el borde de la ventana
/// de malla vertical). Con `width == 0` o entradas incoherentes devuelve 0: la niebla
/// vertical apagada no puede cambiar la imagen de P7/P8.
pub fn vertical_fog_factor(dy: f32, start: f32, width: f32) -> f32 {
    if !dy.is_finite() || !start.is_finite() || !width.is_finite() || width <= 0.0 || start < width
    {
        return 0.0;
    }
    let distance = dy.abs();
    ((distance - (start - width)) / width).clamp(0.0, 1.0)
}

/// Factor de niebla completo de F13-P8c: base exponencial + margen horizontal de P8 +
/// rampa vertical de D13-5, el máximo de los tres (la definición del shader).
pub fn fog_factor_with_margins(
    distance: f32,
    density: f32,
    margin_start: f32,
    margin_width: f32,
    vertical_start: f32,
    vertical_width: f32,
    dy: f32,
) -> f32 {
    fog_factor_with_margin(distance, density, margin_start, margin_width).max(vertical_fog_factor(
        dy,
        vertical_start,
        vertical_width,
    ))
}

// ---------------------------------------------------------------------------
// F7-P9: oráculos CPU de la ruta de calidad.
//
// Son implementaciones independientes del WGSL, con la MISMA definición (no una
// copia literal): las pruebas comparan el píxel del shader contra estas funciones
// para detectar que la definición única de cielo/niebla se ha duplicado o desviado.
// ---------------------------------------------------------------------------

/// Luminancia Rec.709 de un color lineal (peso con el que se normaliza un tinte).
pub const LUMA_WEIGHTS: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// P9: cuánto se separa un tinte de la paleta del gris neutro (0 = gris de P7).
///
/// El tinte se normaliza a luminancia 1, así que la fuerza solo cambia el COLOR,
/// no el brillo: comparar P7 contra P9 mide tinte, no exposición.
pub const QUALITY_TINT_STRENGTH: f32 = 0.45;
/// P9: fuerza del tinte de la luz directa. Mayor que la del cielo para que la cara al sol
/// se vea cálida y la sombra, fría.
pub const QUALITY_SUN_TINT_STRENGTH: f32 = 0.85;
/// P9: parte del horizonte en el color que recibe una cara horizontal, que ve la cúpula
/// entera y no solo el cenit.
pub const QUALITY_DOME_HORIZON: f32 = 0.40;
/// P9: factor de rebote del suelo respecto al color del horizonte (por canal). Con el
/// horizonte azul del mediodía tiene que ser bastante más rojo que azul para verse cálido.
pub const QUALITY_GROUND_BOUNCE: [f32; 3] = [0.80, 0.50, 0.30];
/// P9: ganancia del lóbulo de dispersión frontal hacia el sol.
pub const QUALITY_INSCATTER_GAIN: f32 = 0.22;
/// P9: coseno del borde exterior del disco solar (radio angular ≈ 1,3°).
pub const QUALITY_SUN_DISC_OUTER: f32 = 0.999_74;
/// P9: coseno del borde interior (núcleo) del disco solar (radio ≈ 1,0°).
pub const QUALITY_SUN_DISC_INNER: f32 = 0.999_86;
/// P9: ganancia del núcleo del disco solar.
pub const QUALITY_SUN_DISC_GAIN: f32 = 2.5;
/// P9: amplitud del parpadeo de la antorcha (fracción de su intensidad).
pub const QUALITY_TORCH_FLICKER: f32 = 0.10;
/// P9: frecuencia de actualización del parpadeo, en Hz.
pub const QUALITY_TORCH_FLICKER_HZ: f32 = 15.0;

/// Luminancia Rec.709 de un color lineal.
pub fn luma(color: [f32; 3]) -> f32 {
    color[0] * LUMA_WEIGHTS[0] + color[1] * LUMA_WEIGHTS[1] + color[2] * LUMA_WEIGHTS[2]
}

/// Normaliza un color a luminancia 1 y lo mezcla con gris neutro.
///
/// Un color negro o no finito degrada a gris 1 (el tinte de P7): un tinte inválido
/// nunca puede amplificar la luz ni producir NaN.
pub fn normalized_tint(color: [f32; 3]) -> [f32; 3] {
    tint_with_strength(color, QUALITY_TINT_STRENGTH)
}

/// Como [`normalized_tint`], con la fuerza indicada (`0` = gris, `1` = color entero).
fn tint_with_strength(color: [f32; 3], strength: f32) -> [f32; 3] {
    let luminance = luma(color);
    if !luminance.is_finite() || luminance <= 1.0e-6 {
        return [1.0, 1.0, 1.0];
    }
    let mut out = [0.0f32; 3];
    for channel in 0..3 {
        let normalized = color[channel] / luminance;
        out[channel] = 1.0 + (normalized - 1.0) * strength;
    }
    out
}

/// P9: ambiente hemisférico de referencia (arriba cúpula, lados horizonte, abajo rebote).
///
/// Reproduce la rama [QUALITY_AMBIENT] del shader: el brillo conserva la escala de P7
/// `sky_curve · (0.55 + 0.45 · sun_dot)` y el color sale de la MISMA paleta de
/// [AtmosphereConfig]; el término direccional usa el color solar normalizado (sol
/// cálido) y el resto la paleta hemisférica (sombra fría).
pub fn ambient_hemispheric(
    config: &AtmosphereConfig,
    normal: [f32; 3],
    sun_dot: f32,
    sky_curve: f32,
) -> [f32; 3] {
    let side = config.horizon_color;
    let zenith = config.zenith_color;
    let up = [0, 1, 2].map(|k| zenith[k] + (side[k] - zenith[k]) * QUALITY_DOME_HORIZON);
    let ground = [
        side[0] * QUALITY_GROUND_BOUNCE[0],
        side[1] * QUALITY_GROUND_BOUNCE[1],
        side[2] * QUALITY_GROUND_BOUNCE[2],
    ];
    let ny = if normal[1].is_finite() {
        normal[1].clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let up_weight = ny.max(0.0);
    let down_weight = (-ny).max(0.0);
    let side_weight = 1.0 - up_weight - down_weight;
    let hemi = [
        up[0] * up_weight + side[0] * side_weight + ground[0] * down_weight,
        up[1] * up_weight + side[1] * side_weight + ground[1] * down_weight,
        up[2] * up_weight + side[2] * side_weight + ground[2] * down_weight,
    ];
    let hemi_tint = normalized_tint(hemi);
    let sun_tint = tint_with_strength(config.sun_color, QUALITY_SUN_TINT_STRENGTH);
    // Un sun_dot no finito degrada a 0 (sombra) en vez de propagar NaN.
    let sun_dot = if sun_dot.is_finite() {
        sun_dot.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut out = [0.0f32; 3];
    for channel in 0..3 {
        out[channel] = sky_curve * (0.55 * hemi_tint[channel] + 0.45 * sun_dot * sun_tint[channel]);
    }
    out
}

/// P9: tonemap de hombro con punto blanco.
///
/// Se eligió un hombro exponencial (C1 en la rodilla) en vez de la curva ACES-lite:
/// ACES comprime también las SOMBRAS (0,01 lineal → 0,0038), mientras que este hombro
/// es la identidad exacta por debajo de [QUALITY_TONEMAP_KNEE]. Es decir: el tonemap
/// solo toca la zona que en P7 se recortaba contra 1,0 — el problema medido (la luz
/// dinámica es aditiva y puede saturar) — y deja el resto de la imagen de P7 intacto.
///
/// La entrada se escala por `4 / white_point` (punto blanco 4 = sin escala). La salida
/// es lineal y el target sRGB la codifica una sola vez, así que el shader lo aplica al
/// color final ANTES de la codificación y DESPUÉS de mezclar la niebla: así el borde
/// del streaming sigue coincidiendo con el cielo tonemapado. Con `white_point == 0` es
/// la identidad, jamás NaN.
pub fn tonemap_shoulder(color: [f32; 3], white_point: f32) -> [f32; 3] {
    // Punto blanco apagado (0) o inválido: identidad exacta.
    if !white_point.is_finite() || white_point <= 0.0 {
        return color;
    }
    let scale = 4.0 / white_point;
    let knee = QUALITY_TONEMAP_KNEE;
    let span = 1.0 - knee;
    let mut out = [0.0f32; 3];
    for channel in 0..3 {
        let value = color[channel];
        if !value.is_finite() {
            // +inf se satura a blanco; NaN y -inf a negro. Nunca se propaga un NaN.
            out[channel] = if value > 0.0 { 1.0 } else { 0.0 };
            continue;
        }
        let x = (value * scale).max(0.0);
        let toned = if x <= knee {
            x
        } else {
            knee + span * (1.0 - (-(x - knee) / span).exp())
        };
        out[channel] = if toned.is_finite() {
            toned.clamp(0.0, 1.0)
        } else {
            1.0
        };
    }
    out
}

/// P9: constantes del ruido de gradiente entrelazado (IGN, Jiménez 2014).
///
/// Se prefiere IGN a una matriz de Bayer: un solo `fract` de un producto punto da un
/// patrón azul-ish sin tabla ni índices dinámicos, y la MISMA fórmula cabe en CPU y en
/// WGSL sin que se puedan desincronizar los 64 umbrales de una matriz.
pub const IGN_WEIGHTS: [f32; 2] = [0.067_110_56, 0.005_837_15];
/// P9: multiplicador final del IGN.
pub const IGN_SCALE: f32 = 52.982_919;

/// P9: desplazamiento de dithering en `[-0.5, +0.5)` LSB para un píxel.
///
/// El píxel se identifica por el centro de su celda (x + 0,5), igual que
/// `@builtin(position)` en el fragment shader.
pub fn dither_offset(x: u32, y: u32) -> f32 {
    let px = x as f32 + 0.5;
    let py = y as f32 + 0.5;
    let inner = (px * IGN_WEIGHTS[0] + py * IGN_WEIGHTS[1]).fract();
    (IGN_SCALE * inner).fract() - 0.5
}

/// P9: codificación sRGB de un valor lineal (la misma que aplica el target).
pub fn srgb_encode(linear: f32) -> f32 {
    let value = linear.clamp(0.0, 1.0);
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

/// P9: decodificación sRGB de un valor codificado.
pub fn srgb_decode(encoded: f32) -> f32 {
    let value = encoded.clamp(0.0, 1.0);
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// P9: dithering de ±0,5 LSB aplicado en espacio sRGB y devuelto a lineal.
///
/// Se hace en sRGB porque el paso de cuantización del target de 8 bits ocurre allí:
/// sumar ruido en lineal no reparte los niveles de forma uniforme. La ida y vuelta es
/// exactamente la que documenta el shader (una sola codificación efectiva en el target).
pub fn dither_linear(linear: f32, x: u32, y: u32) -> f32 {
    if !linear.is_finite() {
        return 0.0;
    }
    let encoded = srgb_encode(linear);
    let dithered = encoded + dither_offset(x, y) / 255.0;
    srgb_decode(dithered)
}

// ---------------------------------------------------------------------------
// Cielo y niebla de la ruta de calidad: oráculos del disco solar, el halo y la
// dispersión. El cielo de fondo dibuja el disco; la niebla NO, para que no se
// estampe sobre el terreno y el agua lejanos.
// ---------------------------------------------------------------------------

/// P9: altura solar donde empieza la rampa que apaga los términos solares.
///
/// Con el sol por encima de [SUN_ABOVE_HIGH] la rampa vale exactamente 1, así que el
/// cielo diurno no cambia. Por debajo de [SUN_ABOVE_LOW] vale 0: sin sol, no hay disco,
/// ni halo, ni dispersión solar.
pub const SUN_ABOVE_LOW: f32 = -0.02;
/// P9: altura solar a partir de la cual el disco, el halo y la dispersión lucen plenos.
pub const SUN_ABOVE_HIGH: f32 = 0.04;
/// P9: color cálido de la banda crepuscular (el mismo `TWILIGHT_WARM` del shader).
pub const TWILIGHT_WARM: [f32; 3] = [1.00, 0.42, 0.16];
/// P9: color frío del lado opuesto al sol en la banda crepuscular (`TWILIGHT_COOL`).
pub const TWILIGHT_COOL: [f32; 3] = [0.20, 0.16, 0.38];

fn dot3(left: [f32; 3], right: [f32; 3]) -> f32 {
    left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

/// Interpolación lineal por canal, la misma que `mix` de WGSL.
fn mix3(from: [f32; 3], to: [f32; 3], amount: f32) -> [f32; 3] {
    [0, 1, 2].map(|channel| from[channel] * (1.0 - amount) + to[channel] * amount)
}

/// `smoothstep` con los bordes saturados, igual que la función de WGSL.
fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let t = ((value - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Dirección unitaria segura: una entrada degenerada devuelve el cenit, como el shader.
fn normalized(direction: [f32; 3]) -> [f32; 3] {
    let length_squared = dot3(direction, direction);
    if length_squared > 1.0e-12 {
        let inverse = 1.0 / length_squared.sqrt();
        direction.map(|component| component * inverse)
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// P9: cuánto ilumina el sol el cielo (0 bajo el horizonte, 1 con el sol alto).
///
/// Es la compuerta de [sky_color], [sun_inscatter_quality] y [sun_disc_quality]: con el
/// sol bajo el horizonte no hay disco, ni halo, ni dispersión solar. Reproduce la rampa
/// `smoothstep(-0.02, 0.04, sun_dir.y)` del shader.
pub fn sun_above_horizon(sun_direction: [f32; 3]) -> f32 {
    smoothstep(SUN_ABOVE_LOW, SUN_ABOVE_HIGH, normalized(sun_direction)[1])
}

/// P9: gradiente del cielo (horizonte -> cenit), sin ningún término solar.
pub fn sky_gradient(config: &AtmosphereConfig, direction: [f32; 3]) -> [f32; 3] {
    let d = normalized(direction);
    let horizon = (d[1] * 0.5 + 0.5).clamp(0.0, 1.0);
    let gradient = horizon.powf(config.horizon_power);
    mix3(config.horizon_color, config.zenith_color, gradient)
}

/// P9: banda crepuscular (C6): naranja hacia el sol e índigo en el lado opuesto.
pub fn twilight_band(config: &AtmosphereConfig, color: [f32; 3], direction: [f32; 3]) -> [f32; 3] {
    let strength = config.twilight;
    if !strength.is_finite() || strength <= 0.0 {
        return color;
    }
    let d = normalized(direction);
    let sun = config.sun_direction;
    let flat_lengths =
        ((d[0] * d[0] + d[2] * d[2]) * (sun[0] * sun[0] + sun[2] * sun[2])).max(1.0e-8);
    let side = (d[0] * sun[0] + d[2] * sun[2]) / flat_lengths.sqrt() * 0.5 + 0.5;
    let band = (-d[1].abs() * 6.0).exp2();
    let tint = mix3(TWILIGHT_COOL, TWILIGHT_WARM, side * side);
    let amount = strength * band * (0.35 + 0.25 * side);
    mix3(color, tint, amount)
}

/// P9: cielo de P7 (gradiente + halo solar). El halo se apaga bajo el horizonte.
pub fn sky_color(config: &AtmosphereConfig, direction: [f32; 3]) -> [f32; 3] {
    let d = normalized(direction);
    let sun_dir = normalized(config.sun_direction);
    let alignment = dot3(d, sun_dir).max(0.0);
    let halo = alignment.powf(config.sun_halo_exponent)
        * config.sun_halo_strength
        * sun_above_horizon(config.sun_direction);
    let gradient = sky_gradient(config, d);
    [0, 1, 2].map(|channel| gradient[channel] + config.sun_color[channel] * halo)
}

/// P9: dispersión frontal suave hacia el sol. Sin el bit [QUALITY_INSCATTER] vale 0.
pub fn sun_inscatter_quality(config: &AtmosphereConfig, direction: [f32; 3]) -> [f32; 3] {
    if config.quality_flags & QUALITY_INSCATTER == 0 {
        return [0.0; 3];
    }
    let d = normalized(direction);
    let sun_dir = normalized(config.sun_direction);
    let alignment = dot3(d, sun_dir).max(0.0);
    let amount =
        alignment.powf(6.0) * QUALITY_INSCATTER_GAIN * sun_above_horizon(config.sun_direction);
    [0, 1, 2].map(|channel| config.sun_color[channel] * amount)
}

/// P9: disco solar. Sin el bit [QUALITY_SUN_DISC] o con el sol bajo el horizonte vale 0.
pub fn sun_disc_quality(config: &AtmosphereConfig, direction: [f32; 3]) -> [f32; 3] {
    if config.quality_flags & QUALITY_SUN_DISC == 0 {
        return [0.0; 3];
    }
    let d = normalized(direction);
    let sun_dir = normalized(config.sun_direction);
    let alignment = dot3(d, sun_dir).max(0.0);
    let disc = smoothstep(QUALITY_SUN_DISC_OUTER, QUALITY_SUN_DISC_INNER, alignment);
    let amount = disc * QUALITY_SUN_DISC_GAIN * sun_above_horizon(config.sun_direction);
    [0, 1, 2].map(|channel| config.sun_color[channel] * amount)
}

/// P9: cielo completo de la ruta de calidad: fondo + halo + dispersión + disco.
///
/// Es el color de [crate::atmosphere] que se pinta donde NO hay geometría
/// (`sky_atmosphere_quality.wgsl`). La niebla usa [sky_color_fog_quality].
pub fn sky_color_quality(config: &AtmosphereConfig, direction: [f32; 3]) -> [f32; 3] {
    let base = twilight_band(config, sky_color(config, direction), direction);
    let inscatter = sun_inscatter_quality(config, direction);
    let disc = sun_disc_quality(config, direction);
    [0, 1, 2].map(|channel| base[channel] + inscatter[channel] + disc[channel])
}

/// P9: color de la niebla de la ruta de calidad: el cielo completo sin el disco solar
/// (fondo + halo + dispersión, apagados bajo el horizonte).
///
/// Es [sky_color_quality] menos [sun_disc_quality]: el margen de P8 sigue fundiéndose sin
/// costura (el halo ancho se queda), pero nunca incluye el disco: si entrara aquí, se
/// estamparía sobre el terreno y el agua lejanos porque forma parte del COLOR de la
/// niebla, no de la profundidad.
pub fn sky_color_fog_quality(config: &AtmosphereConfig, direction: [f32; 3]) -> [f32; 3] {
    let base = twilight_band(config, sky_color(config, direction), direction);
    let inscatter = sun_inscatter_quality(config, direction);
    [0, 1, 2].map(|channel| base[channel] + inscatter[channel])
}

/// P9: `fog_color_quality(pixel)` del shader, evaluado en una dirección de vista.
pub fn fog_color_quality(config: &AtmosphereConfig, direction: [f32; 3]) -> [f32; 3] {
    sky_color_fog_quality(config, direction)
}

/// P9: niebla exponencial con densidad decreciente por altura respecto al ojo.
///
/// Aproximación declarada: la densidad se evalúa en el punto de mundo, no integrada a
/// lo largo del rayo. Es más densa por debajo del ojo (hasta cuatro veces la densidad
/// base) y se aclara por encima (cumbres). Con `height_scale <= 0`
/// devuelve exactamente [fog_factor]: la mejora apagada no cambia P7.
pub fn fog_factor_height(
    distance: f32,
    density: f32,
    world_y: f32,
    eye_y: f32,
    height_scale: f32,
) -> f32 {
    fog_factor_height_from(distance, density, world_y, eye_y, height_scale, 0.0)
}

/// Como [fog_factor_height], descontando el tramo despejado de `fog_start` igual que el
/// shader (`fog_distance_squared`). Con `start <= 0` es exactamente [fog_factor_height].
pub fn fog_factor_height_from(
    distance: f32,
    density: f32,
    world_y: f32,
    eye_y: f32,
    height_scale: f32,
    start: f32,
) -> f32 {
    let distance = if start.is_finite() && start > 0.0 && distance.is_finite() {
        (distance - start).max(0.0)
    } else {
        distance
    };
    let base = fog_factor(distance, density);
    if !height_scale.is_finite()
        || height_scale <= 0.0
        || !world_y.is_finite()
        || !eye_y.is_finite()
    {
        return base;
    }
    if !distance.is_finite() || distance <= 0.0 || density <= 0.0 {
        return 0.0;
    }
    // 2^((eye_y - world_y) / escala): 1 a la altura del ojo, >1 por debajo, <1 por encima.
    let octaves = (eye_y - world_y) / height_scale;
    // Dos octavas limitan la densidad en desniveles grandes, igual que en quality.wgsl.
    let scale = 2.0f32.powf(octaves.clamp(-64.0, 2.0));
    if !scale.is_finite() {
        return base;
    }
    fog_factor(distance, density * scale)
}

/// Cámara segura para la ruta P7; la ruta legacy conserva el valor original sin tocarlo.
pub fn sanitize_camera(camera: Camera) -> Camera {
    let matrix_ok = camera
        .view_proj
        .iter()
        .flatten()
        .all(|value| value.is_finite() && value.abs() <= 1.0e12);
    let eye_ok = camera
        .eye
        .iter()
        .all(|value| value.is_finite() && value.abs() <= 1.0e12);
    if matrix_ok && eye_ok && inverse_mat4(camera.view_proj).is_some() {
        camera
    } else {
        Camera::identity()
    }
}

fn identity_mat4() -> [[f32; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

/// Inversa 4x4 por Gauss-Jordan sobre f64, sin `unsafe` ni operaciones parciales.
fn inverse_mat4(input: [[f32; 4]; 4]) -> Option<[[f32; 4]; 4]> {
    let mut augmented = [[0.0f64; 8]; 4];
    for row in 0..4 {
        for column in 0..4 {
            let value = f64::from(input[column][row]);
            if !value.is_finite() {
                return None;
            }
            augmented[row][column] = value;
        }
        augmented[row][4 + row] = 1.0;
    }

    for column in 0..4 {
        let pivot = (column..4).max_by(|a, b| {
            augmented[*a][column]
                .abs()
                .total_cmp(&augmented[*b][column].abs())
        })?;
        if augmented[pivot][column].abs() <= 1.0e-12 {
            return None;
        }
        augmented.swap(column, pivot);
        let scale = augmented[column][column];
        for value in &mut augmented[column] {
            *value /= scale;
        }
        for row in 0..4 {
            if row == column {
                continue;
            }
            let factor = augmented[row][column];
            let pivot_row = augmented[column];
            for (target, source) in augmented[row].iter_mut().zip(pivot_row) {
                *target -= factor * source;
            }
        }
    }

    let mut inverse = [[0.0f32; 4]; 4];
    for row in 0..4 {
        for column in 0..4 {
            let value = augmented[row][4 + column];
            if !value.is_finite() || value.abs() > 1.0e30 {
                return None;
            }
            inverse[column][row] = value as f32;
        }
    }
    Some(inverse)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuracion_y_uniform_tienen_layout_y_derivados_finitos() {
        let config = AtmosphereConfig::for_stream_radius(6).expect("radio");
        let uniform = config.uniform().expect("uniform");
        // P8 lo llevó de 80 a 96 B con el vec4 del margen; P9 añade un séptimo vec4
        // (calidad visual opt-in) y la fase C cuatro más (día y noche): 176 B.
        assert_eq!(core::mem::size_of::<AtmosphereUniform>(), 176);
        assert_eq!(bytemuck::bytes_of(&uniform).len(), 176);
        // Por defecto, pleno día: luz del cielo y directa blancas, la luz es el sol.
        assert_eq!(uniform.daylight, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(uniform.light_color, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(&uniform.light[..3], &uniform.sun_direction[..3]);
        assert_eq!(uniform.quality, [0.0, 0.0, 32.0, 0.0], "calidad apagada");
        assert!(uniform
            .params
            .iter()
            .chain(uniform.sun_direction.iter())
            .chain(uniform.fog_margin.iter())
            .all(|value| value.is_finite()));
        // Por defecto el margen está apagado y el borde derivado es radius·32.
        assert_eq!(uniform.fog_margin, [192.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn el_margen_de_niebla_es_monotono_acotado_y_cero_es_p7_exacto() {
        let config = AtmosphereConfig::for_stream_radius(6).expect("radio");
        let density = config.fog_density;
        let (start, width) = (config.fog_margin_start, 32.0);
        let mut previous = 0.0;
        for distance in [
            0.0, 1.0, 32.0, 64.0, 128.0, 160.0, 191.0, 192.0, 256.0, 512.0,
        ] {
            let factor = fog_factor_with_margin(distance, density, start, width);
            assert!((0.0..=1.0).contains(&factor), "{distance}: {factor}");
            assert!(
                factor + 1.0e-6 >= previous,
                "no monotono en {distance}: {previous} -> {factor}"
            );
            previous = factor;
        }
        // La rampa alcanza 1 exactamente en el borde geométrico.
        assert!((fog_factor_with_margin(192.0, density, start, width) - 1.0).abs() < 1.0e-6);
        // Antes de la rampa el margen no cambia la niebla exponencial.
        for distance in [0.0, 32.0, 100.0, 159.0] {
            assert_eq!(
                fog_factor_with_margin(distance, density, start, width),
                fog_factor(distance, density),
                "{distance}"
            );
        }
        // Margen apagado = P7 exacto para cualquier distancia, incluidas inválidas.
        for distance in [0.0, 1.0, 192.0, f32::NAN, f32::INFINITY, -5.0] {
            assert_eq!(
                fog_factor_with_margin(distance, density, start, 0.0),
                fog_factor(distance, density),
                "{distance:?}"
            );
        }
        // Entradas de margen no finitas o incoherentes degradan a P7 sin NaN.
        for (start, width) in [
            (f32::NAN, 32.0),
            (192.0, f32::NAN),
            (192.0, f32::INFINITY),
            (10.0, 32.0),
            (0.0, 32.0),
        ] {
            let factor = fog_factor_with_margin(192.0, density, start, width);
            assert!(factor.is_finite(), "{start:?}/{width:?}: {factor}");
            assert_eq!(factor, fog_factor(192.0, density), "{start:?}/{width:?}");
        }
    }

    #[test]
    fn el_margen_se_valida_como_configuracion() {
        let base = AtmosphereConfig::for_stream_radius(6).expect("radio");
        for width in [-1.0, f32::NAN, f32::INFINITY, MAX_FOG_MARGIN * 2.0] {
            assert!(base.with_fog_margin(width).is_err(), "{width:?}");
        }
        // Un margen más ancho que su borde fundiría toda la escena: se rechaza.
        assert!(base.with_fog_margin(base.fog_margin_start + 1.0).is_err());
        // Un borde fuera de rango se rechaza incluso con margen apagado.
        let mut bad = base;
        bad.fog_margin_start = 0.0;
        assert!(bad.validate().is_err());
        let mut bad = base;
        bad.fog_margin_start = f32::NAN;
        assert!(bad.validate().is_err());
        // Un margen válido pasa y llega al uniform.
        let with_margin = base.with_fog_margin(32.0).expect("margen válido");
        let uniform = with_margin.uniform().expect("uniform");
        assert_eq!(uniform.fog_margin, [192.0, 32.0, 0.0, 0.0]);
    }

    #[test]
    fn la_niebla_vertical_es_monotona_y_cero_es_p7_exacto() {
        let density = AtmosphereConfig::for_stream_radius(6)
            .expect("radio")
            .fog_density;
        // Ventana M = 7 -> media ventana de 96 bloques; rampa de una sección (32 bloques).
        let (start, width) = (96.0, 32.0);
        let mut previous = 0.0;
        for dy in [0.0, 16.0, 32.0, 63.0, 64.0, 80.0, 95.0, 96.0, 128.0] {
            let factor = vertical_fog_factor(dy, start, width);
            assert!((0.0..=1.0).contains(&factor), "{dy}: {factor}");
            assert!(factor + 1.0e-6 >= previous, "no monótoma en {dy}");
            previous = factor;
        }
        assert_eq!(
            vertical_fog_factor(64.0, start, width),
            0.0,
            "antes de la rampa"
        );
        assert_eq!(
            vertical_fog_factor(96.0, start, width),
            1.0,
            "borde de la ventana"
        );
        assert_eq!(
            vertical_fog_factor(-96.0, start, width),
            1.0,
            "también hacia abajo"
        );
        // Apagada = P7/P8 exacto, para cualquier distancia vertical.
        for dy in [0.0, 32.0, 96.0, 4096.0, f32::NAN, f32::INFINITY, -96.0] {
            assert_eq!(
                fog_factor_with_margins(192.0, density, 192.0, 32.0, 0.0, 0.0, dy),
                fog_factor_with_margin(192.0, density, 192.0, 32.0),
                "{dy:?}"
            );
        }
        // Entradas incoherentes degradan a 0 sin NaN (M=1 no tiene franja: start=0).
        for (s, w) in [
            (96.0, 0.0),
            (0.0, 32.0),
            (16.0, 32.0),
            (f32::NAN, 32.0),
            (96.0, f32::NAN),
        ] {
            assert_eq!(vertical_fog_factor(1000.0, s, w), 0.0, "{s:?}/{w:?}");
        }
    }

    /// Contrato de D13-5: con la ventana de M secciones centrada en la sección de la
    /// cámara, el corte vertical está a `floor(M/2) · 32` bloques o más del ojo en las
    /// dos direcciones (rango [floor(M/2)·32, (floor(M/2)+1)·32) según el offset del ojo
    /// en su sección); la rampa de una sección llega a f=1 exactamente en el mínimo.
    #[test]
    fn la_niebla_vertical_cubre_el_corte_de_la_ventana_para_todas_las_m() {
        for m in [3, 5, 7, 9, 11, 13, 15] {
            let half = (m - 1) / 2;
            let start = (half * 32) as f32;
            let width = 32.0;
            for offset in 0..32 {
                let eye = offset as f32;
                // Distancias a los cortes de arriba y de abajo, como las calcula el
                // streamer: el ojo cae en cualquier punto de su sección de 32.
                let down = eye + (half * 32) as f32;
                let up = ((half + 1) * 32) as f32 - eye;
                assert!(down >= start && up >= start, "M={m} offset={offset}");
                assert_eq!(vertical_fog_factor(down, start, width), 1.0);
                assert_eq!(vertical_fog_factor(up, start, width), 1.0);
                assert_eq!(vertical_fog_factor(-down, start, width), 1.0);
            }
        }
    }

    #[test]
    fn la_niebla_vertical_se_valida_y_llega_al_uniform() {
        let base = AtmosphereConfig::for_stream_radius(6).expect("radio");
        assert_eq!(base.vertical_fog_width, 0.0, "apagada por defecto");
        for (start, width) in [
            (96.0, -1.0),
            (96.0, f32::NAN),
            (96.0, MAX_FOG_MARGIN * 2.0),
            (f32::NAN, 32.0),
            (f32::INFINITY, 32.0),
            (16.0, 32.0),
        ] {
            assert!(
                base.with_vertical_fog(start, width).is_err(),
                "{start:?}/{width:?}"
            );
        }
        let config = base.with_vertical_fog(96.0, 32.0).expect("niebla vertical");
        let uniform = config.uniform().expect("uniform");
        assert_eq!(uniform.fog_margin, [192.0, 0.0, 96.0, 32.0]);
    }

    #[test]
    fn densidad_rechaza_no_finitos_y_rangos_ambiguos() {
        let base = AtmosphereConfig::default();
        for density in [-1.0, f32::NAN, f32::INFINITY, MAX_FOG_DENSITY * 2.0] {
            assert!(base.with_fog_density(density).is_err(), "{density:?}");
        }
        assert!(AtmosphereConfig::for_stream_radius(0).is_err());
        assert!(AtmosphereConfig::for_stream_radius(-2).is_err());
    }

    #[test]
    fn niebla_es_monotona_acotada_y_k_cero_no_cambia() {
        let density = AtmosphereConfig::for_stream_radius(6)
            .expect("radio")
            .fog_density;
        let mut previous = 0.0;
        for distance in [0.0, 1.0, 32.0, 64.0, 128.0, 192.0, 256.0, 512.0] {
            let factor = fog_factor(distance, density);
            assert!((0.0..=1.0).contains(&factor));
            assert!(factor + 1.0e-6 >= previous);
            previous = factor;
        }
        assert_eq!(fog_factor(512.0, 0.0), 0.0);
        assert_eq!(fog_factor(f32::NAN, density), 0.0);
    }

    #[test]
    fn la_densidad_se_adapta_a_columnas_de_32_y_baja_con_el_radio() {
        let radius2 = AtmosphereConfig::for_stream_radius(2)
            .expect("radio 2")
            .fog_density;
        let radius6 = AtmosphereConfig::for_stream_radius(6)
            .expect("radio 6")
            .fog_density;
        let radius8 = AtmosphereConfig::for_stream_radius(8)
            .expect("radio 8")
            .fog_density;
        assert!(radius2 > radius6 && radius6 > radius8);
        assert!(fog_factor(64.0, radius2) < fog_factor(96.0, radius2));
        assert!(fog_factor(192.0, radius6) > 0.5);
    }

    /// Documenta la premisa que usa el shader de P7: una proyección con plano lejano en el
    /// infinito sigue siendo invertible, pero su punto de clip lejano tiene w=0. El shader
    /// detecta ese caso (`|w| <= 1e-6`) y usa la terna homogénea como dirección, que es
    /// justo una dirección (no un punto). La equivalencia de esa dirección con la de una
    /// proyección finita equivalente se comprueba de extremo a extremo en la regresión GPU
    /// `p7_el_rayo_del_cielo_no_colapsa_con_far_infinito`.
    #[test]
    fn proyeccion_con_far_infinito_es_invertible_y_deja_far_w_en_cero() {
        let near = 0.1f32;
        let infinite_far = Camera {
            view_proj: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, -1.0, -1.0],
                [-16.0, -16.0, -near, 0.0],
            ],
            eye: [16.0, 16.0, 0.0],
        };
        let inverse =
            inverse_mat4(infinite_far.view_proj).expect("far infinito debe ser invertible");
        let transform = |vector: [f32; 4]| -> [f32; 4] {
            let mut out = [0.0f32; 4];
            for (row, value) in out.iter_mut().enumerate() {
                *value = (0..4)
                    .map(|column| inverse[column][row] * vector[column])
                    .sum();
            }
            out
        };
        let near_clip = transform([0.0, 0.0, 0.0, 1.0]);
        let far_clip = transform([0.0, 0.0, 1.0, 1.0]);
        assert!(
            near_clip[3].abs() > 1.0e-6,
            "el plano cercano conserva w finito: {}",
            near_clip[3]
        );
        assert!(
            far_clip[3].abs() <= 1.0e-6,
            "el plano lejano infinito debe quedar en w=0: {}",
            far_clip[3]
        );
        assert!(far_clip[..3].iter().all(|value| value.is_finite()));
        assert!(
            far_clip[..3].iter().any(|value| value.abs() > 1.0e-3),
            "la terna homogénea no puede ser la dirección nula"
        );
        // La cámara es saneable: no se sustituye por la identidad.
        let safe = sanitize_camera(infinite_far);
        assert_eq!(safe.view_proj, infinite_far.view_proj);
        assert_eq!(safe.eye, infinite_far.eye);
    }

    // -----------------------------------------------------------------------
    // F7-P9: calidad visual opt-in.
    // -----------------------------------------------------------------------

    #[test]
    fn calidad_apagada_es_la_de_p7_y_cada_bit_es_independiente() {
        let config = AtmosphereConfig::for_stream_radius(6).expect("radio");
        // Por defecto: cero bits, tonemap inerte y ningún camino de calidad activo.
        assert_eq!(config.quality_flags, 0);
        for (_, flag) in QUALITY_FEATURE_NAMES {
            assert!(!config.quality_active(flag), "{flag:#x}");
        }
        let uniform = config.uniform().expect("uniform");
        assert_eq!(uniform.quality, [0.0, 0.0, 32.0, 0.0]);
        assert_eq!(
            uniform.fog_margin,
            [192.0, 0.0, 0.0, 0.0],
            "margen de P8 intacto"
        );

        // Encender un bit no enciende los demás. El tonemap necesita además su punto
        // blanco (sin él es una mejora inerte); se enciende junto a su parámetro.
        for (name, flag) in QUALITY_FEATURE_NAMES {
            let only = match flag {
                QUALITY_TONEMAP => config
                    .with_quality(flag)
                    .and_then(|config| config.with_quality_white_point(DEFAULT_QUALITY_WHITE_POINT))
                    .expect(name),
                _ => config.with_quality(flag).expect(name),
            };
            assert_eq!(only.quality_flags, flag, "{name}");
            assert!(only.quality_active(flag), "{name}");
            for (other_name, other) in QUALITY_FEATURE_NAMES {
                if other != flag {
                    assert!(!only.quality_active(other), "{name} encendió {other_name}");
                }
            }
        }
        // Apagar la máscara devuelve exactamente la configuración de P7/P8.
        let back = config
            .with_quality(QUALITY_ALL)
            .expect("todo")
            .with_quality(0)
            .expect("nada");
        assert_eq!(back, config);

        // El tonemap necesita punto blanco > 0: un bit encendido con el parámetro a cero
        // se declara inerte (no miente sobre su efecto). La niebla por altura tiene una
        // escala válida por defecto, así que su bit solo ya está activo.
        let inert = config
            .with_quality(QUALITY_TONEMAP | QUALITY_FOG_HEIGHT)
            .expect("bits");
        assert!(!inert.quality_active(QUALITY_TONEMAP));
        assert!(inert.quality_active(QUALITY_FOG_HEIGHT));
        let active = inert
            .with_quality_white_point(DEFAULT_QUALITY_WHITE_POINT)
            .expect("punto blanco")
            .with_fog_height_scale(24.0)
            .expect("escala");
        assert!(active.quality_active(QUALITY_TONEMAP));
        assert!(active.quality_active(QUALITY_FOG_HEIGHT));
        // bits = TONEMAP(0x02) | FOG_HEIGHT(0x10) = 18, el índice exacto que lee WGSL.
        assert_eq!(
            active.uniform().expect("uniform").quality,
            [18.0, DEFAULT_QUALITY_WHITE_POINT, 24.0, 0.0]
        );
    }

    #[test]
    fn la_mascara_de_calidad_rechaza_bits_y_parametros_invalidos() {
        let base = AtmosphereConfig::for_stream_radius(6).expect("radio");
        for flags in [QUALITY_ALL << 1, 0x8000_0000, QUALITY_ALL | (1 << 9)] {
            assert!(base.with_quality(flags).is_err(), "{flags:#x}");
        }
        for white_point in [
            f32::NAN,
            f32::INFINITY,
            -1.0,
            0.5,
            MAX_QUALITY_WHITE_POINT * 2.0,
        ] {
            assert!(
                base.with_quality_white_point(white_point).is_err(),
                "{white_point:?}"
            );
        }
        for scale in [
            f32::NAN,
            f32::INFINITY,
            0.0,
            -1.0,
            MAX_FOG_HEIGHT_SCALE * 2.0,
        ] {
            assert!(base.with_fog_height_scale(scale).is_err(), "{scale:?}");
        }
        // Los extremos válidos se aceptan (incluido el centinela 0 del tonemap).
        for white_point in [0.0, MIN_QUALITY_WHITE_POINT, MAX_QUALITY_WHITE_POINT] {
            assert!(
                base.with_quality_white_point(white_point).is_ok(),
                "{white_point}"
            );
        }
        for scale in [MIN_FOG_HEIGHT_SCALE, MAX_FOG_HEIGHT_SCALE] {
            assert!(base.with_fog_height_scale(scale).is_ok(), "{scale}");
        }
        // Un bit desconocido también lo rechaza el uniform, no solo el constructor.
        let mut bad = base;
        bad.quality_flags = 1 << 20;
        assert!(bad.uniform().is_err());
    }

    #[test]
    fn el_ambiente_hemisferico_tine_sin_cambiar_el_brillo_de_p7() {
        let config = AtmosphereConfig::for_stream_radius(6).expect("radio");
        let sun_dot = 0.4f32;
        let sky_curve = 0.6f32;
        let p7 = sky_curve * (0.55 + 0.45 * sun_dot);
        for normal in [
            [0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0],
            [1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ] {
            let ambient = ambient_hemispheric(&config, normal, sun_dot, sky_curve);
            let luminance = luma(ambient);
            // Los tintes se normalizan a luminancia 1: el brillo es el de P7 y lo único
            // que cambia es el color. Es la invariante que hace comparables P7 y P9.
            assert!(
                (luminance - p7).abs() < 2.0e-5,
                "normal {normal:?}: luma {luminance} vs P7 {p7}"
            );
            assert!(ambient
                .iter()
                .all(|value| value.is_finite() && *value >= 0.0));
        }
        // Sombra fría: una cara que no ve el sol se va al azul de la paleta.
        let shadow = ambient_hemispheric(&config, [0.0, 1.0, 0.0], 0.0, 1.0);
        assert!(
            shadow[2] > shadow[0],
            "el cenit debe ser más azul que rojo: {shadow:?}"
        );
        // Sol cálido: la componente direccional usa el color solar (r > b).
        let sun_tint = normalized_tint(config.sun_color);
        assert!(sun_tint[0] > sun_tint[2], "{sun_tint:?}");
        // Rebote del suelo: mirar al suelo es más cálido y oscuro por color que el cenit.
        let down = ambient_hemispheric(&config, [0.0, -1.0, 0.0], 0.0, 1.0);
        assert!(
            down[2] < shadow[2],
            "el rebote no puede ser más azul que el cenit"
        );
        // Entradas degeneradas: sin NaN y sin amplificar.
        let degenerate = ambient_hemispheric(&config, [f32::NAN, 0.0, 0.0], f32::NAN, 1.0);
        assert!(degenerate.iter().all(|value| value.is_finite()));
    }

    #[test]
    fn el_tonemap_comprime_las_altas_sin_recortar_y_es_identidad_apagado() {
        let white = DEFAULT_QUALITY_WHITE_POINT;
        let knee = QUALITY_TONEMAP_KNEE;
        let mut previous = -1.0;
        for value in [
            0.0f32, 0.01, 0.1, 0.5, 0.75, 1.0, 1.5, 2.0, 4.0, 16.0, 1.0e6,
        ] {
            let toned = tonemap_shoulder([value, value, value], white)[0];
            assert!((0.0..=1.0).contains(&toned), "{value}: {toned}");
            assert!(toned + 1.0e-6 >= previous, "{value}: no monotono");
            // La premisa del diseño: por debajo de la rodilla la imagen de P7 se
            // conserva EXACTA (no se aplastan las sombras como haría ACES).
            if value <= knee {
                assert!(
                    (toned - value).abs() < 1.0e-6,
                    "{value}: el tonemap tocó la zona lineal ({toned})"
                );
            }
            // Por encima solo comprime: es el recorte duro de P7 lo que se sustituye.
            if value > knee {
                assert!(
                    toned < value + 1.0e-6,
                    "{value}: el tonemap no comprime ({toned})"
                );
                assert!(toned <= 1.0);
            }
            previous = toned;
        }
        // El punto blanco deja el blanco cerca de 1 sin recortar a mitad de escala: el
        // nivel 8 (muy saturado en P7) sigue por debajo del blanco duro.
        assert!(tonemap_shoulder([white, white, white], white)[0] > 0.95);
        // El punto blanco 4 satura cerca de 4,4 en vez de recortar desde 1,0; un valor
        // extremo sí llega a 1,0 (nunca lo supera).
        assert!(tonemap_shoulder([4.0; 3], white)[0] < 1.0);
        assert!(tonemap_shoulder([white - 0.5; 3], white)[0] < 1.0);
        assert!(tonemap_shoulder([8.0; 3], white)[0] > tonemap_shoulder([2.0; 3], white)[0]);
        // Apagado (0) o inválido es la identidad exacta: sin flags no cambia un byte.
        for value in [0.0f32, 0.25, 1.0, 3.0] {
            assert_eq!(tonemap_shoulder([value; 3], 0.0), [value; 3]);
            assert_eq!(tonemap_shoulder([value; 3], f32::NAN), [value; 3]);
        }
        // Un valor no finito no propaga NaN al target.
        assert_eq!(
            tonemap_shoulder([f32::NAN, 0.0, f32::INFINITY], white)[0],
            0.0
        );
        assert_eq!(
            tonemap_shoulder([f32::NAN, 0.0, f32::INFINITY], white)[2],
            1.0
        );
    }

    #[test]
    fn el_dither_reparte_el_lsb_sin_cambiar_el_nivel_medio() {
        // IGN: acotado a ±0,5 LSB, determinista, de media ~0 y sin repetición de periodo
        // corto (lo contrario de un patrón de bandas). Se muestrea una rejilla de 64×64.
        let mut sum = 0.0f64;
        let mut minimum: f32 = 1.0;
        let mut maximum: f32 = -1.0;
        let mut buckets = [0usize; 8];
        for y in 0..64u32 {
            for x in 0..64u32 {
                let offset = dither_offset(x, y);
                assert!((-0.5..0.5).contains(&offset), "{x},{y}: {offset}");
                assert_eq!(offset, dither_offset(x, y), "determinista");
                sum += f64::from(offset);
                minimum = minimum.min(offset);
                maximum = maximum.max(offset);
                let bucket = (((offset + 0.5) * 8.0) as usize).min(7);
                buckets[bucket] += 1;
            }
        }
        let mean = sum / (64.0 * 64.0);
        assert!(mean.abs() < 0.02, "media {mean}");
        assert!(minimum < -0.35 && maximum > 0.35, "{minimum}..{maximum}");
        // Un histograma uniforme reparte ~1/8 por octava de LSB (margen amplio: IGN no
        // es una cuantización exacta, solo un ruido de gradiente bien distribuido).
        let expected = (64 * 64) / 8;
        for (index, count) in buckets.iter().enumerate() {
            assert!(
                *count > expected / 3 && *count < expected * 2,
                "bucket {index}: {count} vs {expected}"
            );
        }
        // En espacio sRGB el desplazamiento nunca supera medio nivel de 8 bits.
        for value in [0.0f32, 0.002, 0.05, 0.2, 0.5, 0.9, 1.0] {
            let encoded = srgb_encode(value);
            for y in 0..8u32 {
                for x in 0..8u32 {
                    let dithered = srgb_encode(dither_linear(value, x, y));
                    let delta = (dithered - encoded).abs() * 255.0;
                    // La ida y vuelta sRGB introduce redondeo de powf: se admite medio
                    // nivel más un margen de 1/100 de LSB.
                    assert!(delta <= 0.51, "{value} {x},{y}: {delta}");
                }
            }
        }
        // Ida y vuelta sRGB: sin dither, el valor lineal se conserva.
        for value in [0.0f32, 0.01, 0.25, 0.75, 1.0] {
            assert!((srgb_decode(srgb_encode(value)) - value).abs() < 1.0e-5);
        }
    }

    #[test]
    fn la_niebla_por_altura_espesa_los_valles_y_es_p7_con_escala_cero() {
        let density = AtmosphereConfig::for_stream_radius(6)
            .expect("radio")
            .fog_density;
        let distance = 96.0f32;
        let eye_y = 80.0f32;
        let at_eye = fog_factor_height(distance, density, eye_y, eye_y, 32.0);
        assert!((at_eye - fog_factor(distance, density)).abs() < 1.0e-6);
        let valley = fog_factor_height(distance, density, eye_y - 24.0, eye_y, 32.0);
        let summit = fog_factor_height(distance, density, eye_y + 24.0, eye_y, 32.0);
        assert!(
            valley > at_eye && at_eye > summit,
            "{valley} {at_eye} {summit}"
        );
        // Escala apagada o inválida: exactamente P7, también con entradas raras.
        for scale in [0.0f32, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                fog_factor_height(distance, density, eye_y - 50.0, eye_y, scale),
                fog_factor(distance, density),
                "{scale:?}"
            );
        }
        // Nunca sale del rango y no produce NaN.
        for world_y in [-1.0e6f32, 0.0, 79.0, 80.0, 1.0e6] {
            let factor = fog_factor_height(distance, density, world_y, eye_y, 32.0);
            assert!((0.0..=1.0).contains(&factor), "{world_y}: {factor}");
        }
        assert_eq!(fog_factor_height(f32::NAN, density, 0.0, eye_y, 32.0), 0.0);
    }

    #[test]
    fn la_niebla_por_altura_limita_el_aumento_de_densidad() {
        let density = 1.98e-7;
        let distance = 319.0;
        let sea = 384.0;
        let height_scale = 32.0;
        let maximum = fog_factor(distance, density * 4.0);
        for drop in [64.0, 190.0, 400.0] {
            assert_eq!(
                fog_factor_height(distance, density, sea, sea + drop, height_scale),
                maximum
            );
        }
    }

    #[test]
    fn los_nombres_de_las_mejoras_son_estables_y_completos() {
        assert_eq!(quality_flags_from_list("").expect("lista vacía"), 0);
        assert_eq!(
            quality_flags_from_list(" ambient , dither ").expect("lista"),
            QUALITY_AMBIENT | QUALITY_DITHER
        );
        assert_eq!(
            quality_flags_from_list("ambient,tonemap,dither,sundisc,fogheight,inscatter,torch")
                .expect("todas"),
            QUALITY_ALL
        );
        assert!(quality_flags_from_list("ambient,bruma").is_err());
        assert!(
            quality_flags_from_list("AMBIENT").is_err(),
            "nombres sensibles a mayúsculas"
        );
        for (name, flag) in QUALITY_FEATURE_NAMES {
            assert_eq!(quality_flag_from_name(name), Some(flag), "{name}");
            assert_eq!(quality_flag_names(flag), vec![name]);
        }
        // Los nombres no se repiten y cubren exactamente la máscara completa.
        let mut seen = 0u32;
        for (_, flag) in QUALITY_FEATURE_NAMES {
            assert_eq!(seen & flag, 0, "bit repetido {flag:#x}");
            seen |= flag;
        }
        assert_eq!(seen, QUALITY_ALL);
    }

    #[test]
    fn camara_invalida_singular_o_no_finita_se_vuelve_segura() {
        let singular = Camera::default();
        let safe = sanitize_camera(singular);
        assert_eq!(safe.view_proj, Camera::identity().view_proj);
        let mut invalid = Camera::identity();
        invalid.eye[0] = f32::NAN;
        assert_eq!(sanitize_camera(invalid).eye, [0.0; 3]);
        let frame = AtmosphereFrameUniform::from_camera(singular, 0, 0);
        assert_eq!(bytemuck::bytes_of(&frame).len(), 96);
        assert_eq!(frame.viewport, [1.0, 1.0, 0.0, 0.0]);
    }

    #[test]
    fn el_tramo_despejado_cero_es_la_niebla_de_siempre() {
        for radius in [1, 4, 6, 12] {
            let base = AtmosphereConfig::for_stream_radius(radius).expect("radio");
            let from = AtmosphereConfig::for_stream_radius_from(radius, 0.0).expect("tramo 0");
            assert_eq!(base, from, "radio {radius}");
            assert_eq!(
                bytemuck::bytes_of(&base.uniform().expect("uniform")),
                bytemuck::bytes_of(&from.uniform().expect("uniform")),
            );
            assert_eq!(base.uniform().expect("uniform").sun_direction[3], 0.0);
        }
        for distance in [0.0, 50.0, 192.0, f32::NAN] {
            let k = 0.000066;
            let base = fog_factor(distance, k);
            let from = fog_factor_from(distance, k, 0.0);
            assert!(
                base == from || (base.is_nan() && from.is_nan()),
                "{distance:?}"
            );
        }
    }

    #[test]
    fn el_tramo_despejado_conserva_la_niebla_del_borde() {
        let config = AtmosphereConfig::for_stream_radius_from(6, 96.0).expect("tramo 96");
        assert_eq!(config.fog_start, 96.0);
        assert_eq!(config.uniform().expect("uniform").sun_direction[3], 96.0);
        assert_eq!(config.fog_margin_start, 192.0, "el borde no se mueve");
        // Nada de niebla dentro del tramo; f = 0.90 una columna más allá del borde.
        assert_eq!(fog_factor_from(96.0, config.fog_density, 96.0), 0.0);
        assert_eq!(fog_factor_from(40.0, config.fog_density, 96.0), 0.0);
        let at_reference = fog_factor_from(224.0, config.fog_density, 96.0);
        assert!((at_reference - 0.9).abs() < 1.0e-4, "{at_reference}");
        // Como mucho (radio - 1) columnas despejadas.
        assert!(AtmosphereConfig::for_stream_radius_from(6, 160.0).is_ok());
        for bad in [160.5, -1.0, f32::NAN, f32::INFINITY] {
            assert!(
                matches!(
                    AtmosphereConfig::for_stream_radius_from(6, bad),
                    Err(AtmosphereError::FogStart(_))
                ),
                "{bad:?}"
            );
        }
        // Bajo el agua no hay tramo despejado.
        assert_eq!(config.underwater().fog_start, 0.0);
    }

    #[test]
    fn el_multiplicador_escala_solo_la_densidad() {
        let base = AtmosphereConfig::for_stream_radius(6)
            .expect("radio")
            .with_fog_margin(32.0)
            .expect("margen");
        let off = base.with_fog_scale(0.0).expect("apagada");
        assert_eq!(off.fog_density, 0.0);
        assert_eq!(off.fog_margin, 32.0, "el margen del borde se conserva");
        assert_eq!(fog_factor(150.0, off.fog_density), 0.0);
        let half = base.with_fog_scale(0.5).expect("mitad");
        assert_eq!(half.fog_density, base.fog_density * 0.5);
        assert_eq!(base.with_fog_scale(1.0).expect("igual"), base);
        for bad in [-0.1, 4.5, f32::NAN] {
            assert!(base.with_fog_scale(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn la_perspectiva_aerea_aclara_la_lejania_solo_bajo_el_cielo() {
        let horizon = [0.52, 0.68, 0.90];
        let color = [0.1, 0.3, 0.1];
        // Apagada, sin cielo o pegada al ojo: el color no cambia.
        assert_eq!(
            aerial_perspective(color, horizon, 200.0, 0.0, 0.0, 1.0),
            color
        );
        assert_eq!(
            aerial_perspective(color, horizon, 200.0, 0.0, 96.0, 0.0),
            color
        );
        assert_eq!(
            aerial_perspective(color, horizon, 0.0, 0.0, 96.0, 1.0),
            color
        );
        assert_eq!(
            aerial_perspective(color, horizon, 90.0, 96.0, 96.0, 1.0),
            color
        );
        // A media distancia lleva la mitad del tinte máximo hacia la bruma pastel.
        let mixed = aerial_perspective(color, horizon, 96.0, 0.0, 96.0, 1.0);
        for i in 0..3 {
            let haze = horizon[i] + (AERIAL_TINT[i] - horizon[i]) * AERIAL_LIGHTEN;
            let expected = color[i] + (haze - color[i]) * AERIAL_MAX * 0.5;
            assert!((mixed[i] - expected).abs() < 1.0e-6, "{i}: {mixed:?}");
        }
        // Nunca pasa del tinte máximo.
        let far = aerial_perspective(color, horizon, 1.0e6, 0.0, 96.0, 1.0);
        let haze_g = horizon[1] + (AERIAL_TINT[1] - horizon[1]) * AERIAL_LIGHTEN;
        assert!(far[1] <= color[1] + (haze_g - color[1]) * AERIAL_MAX + 1.0e-6);
    }

    #[test]
    fn la_perspectiva_aerea_viaja_en_el_uniform_y_sigue_a_la_niebla() {
        let base = AtmosphereConfig::for_stream_radius(6).expect("radio");
        assert_eq!(base.aerial_half_distance, 0.0, "apagada por defecto");
        assert_eq!(base.uniform().expect("uniform").horizon_color[3], 0.0);
        let aerial = base.with_aerial(96.0).expect("perspectiva");
        assert_eq!(aerial.uniform().expect("uniform").horizon_color[3], 96.0);
        assert_eq!(
            aerial
                .with_fog_scale(0.0)
                .expect("sin niebla")
                .aerial_half_distance,
            0.0
        );
        assert_eq!(
            aerial
                .with_fog_scale(2.0)
                .expect("doble")
                .aerial_half_distance,
            48.0
        );
        assert_eq!(aerial.underwater().aerial_half_distance, 0.0);
        for bad in [-1.0, f32::NAN, 1.0e6] {
            assert!(base.with_aerial(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn la_niebla_por_altura_descuenta_el_tramo_despejado() {
        let k = 0.000066;
        for distance in [0.0, 50.0, 150.0] {
            assert_eq!(
                fog_factor_height_from(distance, k, 380.0, 400.0, 32.0, 0.0),
                fog_factor_height(distance, k, 380.0, 400.0, 32.0)
            );
        }
        assert_eq!(
            fog_factor_height_from(90.0, k, 380.0, 400.0, 32.0, 96.0),
            0.0
        );
        assert_eq!(
            fog_factor_height_from(150.0, k, 380.0, 400.0, 32.0, 96.0),
            fog_factor_height(54.0, k, 380.0, 400.0, 32.0)
        );
    }

    #[test]
    fn la_niebla_por_distancia_visual_cierra_en_b_y_valida_rangos() {
        for view_blocks in [256.0_f32, 4096.0, 8192.0, 16_384.0] {
            let config =
                AtmosphereConfig::for_view_distance(view_blocks).expect("distancia visual válida");
            assert_eq!(config.fog_margin_start, view_blocks);
            assert_eq!(config.fog_start, 0.0);
            let at_edge = fog_factor(view_blocks, config.fog_density);
            assert!(
                (at_edge - 0.9).abs() < 1.0e-4,
                "en B={view_blocks} la niebla exponencial debe valer ~0.90: {at_edge}"
            );
            let with_margin = config
                .with_fog_margin((view_blocks * 0.1).clamp(32.0, MAX_FOG_MARGIN))
                .expect("margen válido");
            assert_eq!(
                fog_factor_with_margin(
                    view_blocks,
                    with_margin.fog_density,
                    with_margin.fog_margin_start,
                    with_margin.fog_margin
                ),
                1.0,
                "el margen debe cerrar a f=1 exactamente en B={view_blocks}"
            );
        }

        // Con tramo despejado `fog_start`, sigue cerrando a ~0.90 en B y vale 0 antes de start.
        let cleared =
            AtmosphereConfig::for_view_distance_from(4096.0, 512.0).expect("tramo válido");
        assert_eq!(cleared.fog_start, 512.0);
        assert_eq!(cleared.fog_margin_start, 4096.0);
        assert_eq!(fog_factor_from(512.0, cleared.fog_density, 512.0), 0.0);
        let at_b = fog_factor_from(4096.0, cleared.fog_density, 512.0);
        assert!((at_b - 0.9).abs() < 1.0e-4, "{at_b}");

        for bad_view in [0.0, 31.5, -10.0, f32::NAN, f32::INFINITY, 2.0e6] {
            assert!(
                matches!(
                    AtmosphereConfig::for_view_distance(bad_view),
                    Err(AtmosphereError::ViewDistance(_))
                ),
                "{bad_view:?}"
            );
        }
        for bad_start in [-1.0, 4065.0, f32::NAN, f32::INFINITY] {
            assert!(
                matches!(
                    AtmosphereConfig::for_view_distance_from(4096.0, bad_start),
                    Err(AtmosphereError::FogStart(_))
                ),
                "{bad_start:?}"
            );
        }
    }

    // -----------------------------------------------------------------------
    // El disco solar se queda en el cielo: la niebla no lo estampa.
    // -----------------------------------------------------------------------

    fn assert_close(actual: [f32; 3], expected: [f32; 3], tolerance: f32, context: &str) {
        for (channel, (left, right)) in actual.iter().zip(expected.iter()).enumerate() {
            assert!(
                (left - right).abs() <= tolerance,
                "{context}: canal {channel} {actual:?} frente a {expected:?}"
            );
        }
    }

    fn sum3(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
        [0, 1, 2].map(|channel| left[channel] + right[channel])
    }

    /// Configuración de día con toda la calidad encendida (sol de mediodía).
    fn dia_con_calidad() -> AtmosphereConfig {
        AtmosphereConfig::for_stream_radius(6)
            .expect("radio")
            .with_quality(QUALITY_ALL)
            .expect("máscara completa")
            .with_quality_white_point(DEFAULT_QUALITY_WHITE_POINT)
            .expect("punto blanco")
    }

    #[test]
    fn la_niebla_mirando_al_sol_no_lleva_el_disco_solar() {
        // (a) la niebla es exactamente el cielo sin el disco: en la dirección del sol el
        // cielo lleva el pico y la niebla no; fuera del disco (a ~6 grados) los dos
        // coinciden, así que el borde del streaming con niebla no deja costura.
        let config = dia_con_calidad();
        let sun_dir = normalized(config.sun_direction);
        let off = normalized([0.44, 0.80, 0.42]);
        assert_eq!(sun_disc_quality(&config, off), [0.0; 3], "sin disco lejos");
        for direction in [sun_dir, off, [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]] {
            let sky = sky_color_quality(&config, direction);
            let fog = fog_color_quality(&config, direction);
            let disc = sun_disc_quality(&config, direction);
            assert_close(sum3(fog, disc), sky, 1.0e-6, "niebla = cielo sin disco");
        }
        let sky = sky_color_quality(&config, sun_dir);
        let fog = fog_color_quality(&config, sun_dir);
        assert!(
            luma(sky) - luma(fog) > 1.5,
            "el disco solar (ganancia 2,5) debe verse en el cielo y no en la niebla: cielo {sky:?}, niebla {fog:?}"
        );
    }

    #[test]
    fn con_el_sol_bajo_el_horizonte_el_disco_aporta_cero() {
        let mut config = dia_con_calidad();
        config.sun_direction = normalized([0.36, -0.80, 0.48]);
        let sun_dir = normalized(config.sun_direction);
        assert_eq!(
            sun_above_horizon(config.sun_direction),
            0.0,
            "rampa cerrada"
        );
        // (b) el disco, la dispersión y el halo se apagan del todo.
        assert_eq!(sun_disc_quality(&config, sun_dir), [0.0; 3], "disco");
        assert_eq!(
            sun_inscatter_quality(&config, sun_dir),
            [0.0; 3],
            "dispersión"
        );
        assert_close(
            sky_color(&config, sun_dir),
            sky_gradient(&config, sun_dir),
            1.0e-6,
            "halo apagado de noche",
        );
        // Sin términos solares, cielo y niebla coinciden: no hay nada que estampar.
        for direction in [
            [0.0, 1.0, 0.0],
            [0.36, -0.80, 0.48],
            [0.0, -1.0, 0.0],
            [1.0, 0.0, 0.0],
        ] {
            assert_close(
                sky_color_quality(&config, direction),
                fog_color_quality(&config, direction),
                1.0e-6,
                "cielo y niebla sin sol",
            );
        }
        // La rampa es monótona y saturada en los extremos.
        assert_eq!(sun_above_horizon([0.36, SUN_ABOVE_LOW - 0.01, 0.48]), 0.0);
        assert_eq!(sun_above_horizon([0.36, SUN_ABOVE_HIGH + 0.01, 0.48]), 1.0);
        let mut previous = 0.0;
        for height in [-0.02f32, -0.01, 0.0, 0.01, 0.02, 0.03, 0.04] {
            let value = sun_above_horizon([0.36, height, 0.48]);
            assert!(value >= previous, "{height}: {value} < {previous}");
            previous = value;
        }
        assert!((previous - 1.0).abs() < 1.0e-6);
    }

    #[test]
    fn a_pleno_dia_el_cielo_de_calidad_conserva_la_formula_anterior() {
        // Con el sol alto la compuerta vale 1 exactamente: la fórmula del cielo es la de
        // antes (gradiente + halo + dispersión + disco) y no se atenúa nada.
        let config = dia_con_calidad();
        assert_eq!(sun_above_horizon(config.sun_direction), 1.0);
        let d = normalized([0.20, 0.60, -0.75]);
        let sun_dir = normalized(config.sun_direction);
        let alignment = dot3(d, sun_dir).max(0.0);
        let halo = alignment.powf(config.sun_halo_exponent) * config.sun_halo_strength;
        let inscatter = alignment.powf(6.0) * QUALITY_INSCATTER_GAIN;
        let disc = smoothstep(QUALITY_SUN_DISC_OUTER, QUALITY_SUN_DISC_INNER, alignment)
            * QUALITY_SUN_DISC_GAIN;
        let halo = [0, 1, 2].map(|channel| config.sun_color[channel] * halo);
        let inscatter = [0, 1, 2].map(|channel| config.sun_color[channel] * inscatter);
        let disc = [0, 1, 2].map(|channel| config.sun_color[channel] * disc);
        let legacy = sum3(sum3(sum3(sky_gradient(&config, d), halo), inscatter), disc);
        assert_close(
            sky_color_quality(&config, d),
            legacy,
            1.0e-6,
            "cielo diurno sin atenuación",
        );
    }

    #[test]
    fn el_fundido_del_agua_es_cero_antes_de_la_franja_y_uno_en_el_borde() {
        // Radio 8 columnas como el preset alto: el borde nominal está a 256 bloques y la
        // franja ocupa los últimos 64.
        let edge = 256.0;
        let start = edge - WATER_EDGE_FADE_WIDTH;
        assert_eq!(start, 192.0);
        // Dentro del anillo y en el arranque de la franja no se toca nada.
        for distance in [0.0, 1.0, 96.0, 191.0, 192.0] {
            assert_eq!(water_edge_fade(distance, edge), 0.0, "{distance}");
        }
        // En el borde y más allá el agua cercana es exactamente la lejana.
        for distance in [256.0, 257.0, 288.0, 1024.0] {
            assert_eq!(water_edge_fade(distance, edge), 1.0, "{distance}");
        }
        // Monótono y acotado en toda la franja, con el medio en 0.5.
        let mut previous = 0.0;
        for step in 0..=64u16 {
            let factor = water_edge_fade(start + f32::from(step), edge);
            assert!((0.0..=1.0).contains(&factor), "{step}: {factor}");
            assert!(factor >= previous, "no monótono en {step}: {factor}");
            previous = factor;
        }
        assert!((water_edge_fade(224.0, edge) - 0.5).abs() < 1.0e-6);
        // Sin anillo exterior (0) no hay fundido, por lejos que esté el fragmento: es la
        // imagen de siempre en los presets sin LOD.
        for distance in [0.0, 100.0, 256.0, 4096.0] {
            assert_eq!(water_edge_fade(distance, 0.0), 0.0, "{distance}");
        }
        // Entradas no finitas o negativas no producen NaN: se quedan en 0.
        assert_eq!(water_edge_fade(f32::NAN, edge), 0.0);
        assert_eq!(water_edge_fade(256.0, f32::NAN), 0.0);
        assert_eq!(water_edge_fade(256.0, -1.0), 0.0);
        // Radio menor que la franja: la rampa arranca en el ojo y sigue siendo monótona.
        assert_eq!(water_edge_fade(0.0, 32.0), 0.0);
        assert_eq!(water_edge_fade(32.0, 32.0), 1.0);
    }

    #[test]
    fn el_uniform_lleva_el_borde_del_detalle_del_agua() {
        // Por defecto no hay anillo exterior: w = 0 y la imagen del agua es la de siempre.
        let base = AtmosphereConfig::for_stream_radius(6).expect("radio");
        assert_eq!(base.water_detail_edge, 0.0);
        assert_eq!(base.uniform().expect("uniform").sun_color[3], 0.0);
        // El borde viaja en el cuarto componente del color solar (libre hasta ahora) y no
        // toca su rgb.
        let config = AtmosphereConfig {
            water_detail_edge: 256.0,
            ..base
        };
        let uniform = config.uniform().expect("uniform");
        assert_eq!(
            uniform.sun_color,
            [
                base.sun_color[0],
                base.sun_color[1],
                base.sun_color[2],
                256.0
            ]
        );
        // El tamaño del uniform no cambia: el campo reutiliza un componente reservado.
        assert_eq!(bytemuck::bytes_of(&uniform).len(), 176);
        // Un valor no finito o negativo se rechaza en vez de llegar al shader.
        for bad in [f32::NAN, f32::INFINITY, -1.0, MAX_WATER_DETAIL_EDGE + 1.0] {
            let config = AtmosphereConfig {
                water_detail_edge: bad,
                ..base
            };
            match config.uniform() {
                Err(AtmosphereError::WaterDetailEdge(value)) => {
                    assert_eq!(value.to_bits(), bad.to_bits(), "{bad}");
                }
                other => {
                    panic!("{bad}: se esperaba el error del borde del detalle, llegó {other:?}")
                }
            }
        }
    }

    #[test]
    fn la_profundidad_del_borde_usa_las_mismas_cubetas_que_la_malla_lejana() {
        // Mismos tramos que `vx_mesh::lod::water_depth_bucket` (0..=1, 2..=3, 4..=6,
        // 7..=11, 12..=18, 19..=28, 29..=40, >= 41) y mismas alturas que
        // `water_depth_from_bucket` en el shader.
        for (thickness, expected) in [
            (0.0, 1.0),
            (1.0, 1.0),
            (2.0, 2.5),
            (3.5, 2.5),
            (4.0, 5.0),
            (6.5, 5.0),
            (7.0, 9.0),
            (12.0, 15.0),
            (19.0, 24.0),
            (29.0, 36.0),
            (30.0, 36.0),
            (MAX_WATER_COLUMN_DEPTH - 0.125, 36.0),
        ] {
            assert_eq!(water_bucket_depth(thickness), expected, "{thickness}");
        }
        // El `pad` satura en 255 octavos: de ahí arriba la cubeta es la del mar abierto,
        // que es lo que la malla lejana guarda cuando no encuentra fondo.
        assert_eq!(MAX_WATER_COLUMN_DEPTH, 31.875);
        for saturated in [MAX_WATER_COLUMN_DEPTH, 40.0, 60.0, 1.0e6] {
            assert_eq!(water_bucket_depth(saturated), 48.0, "{saturated}");
        }
        // Entradas degeneradas no producen NaN ni valores fuera de las cubetas: lo no
        // finito se queda en la cubeta somera (el `pad` real nunca lo produce).
        assert_eq!(water_bucket_depth(f32::NAN), 1.0);
        assert_eq!(water_bucket_depth(f32::INFINITY), 1.0);
        assert_eq!(water_bucket_depth(-5.0), 1.0);
    }
}
