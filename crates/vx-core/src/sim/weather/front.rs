//! Frente meteorológico determinista del clima clásico (`WorldKind::VerticalBiomes`).
//!
//! Es una función pura y cerrada de `(semilla, tick, temperatura, humedad, altura, forzado)`:
//! no mantiene acumuladores ni estado entre frames, y evaluar el tick 0 o el tick `u64::MAX`
//! cuesta lo mismo (AGENTS §9).
//!
//! Una curva sinóptica única `u ∈ [0, 1]` ordena las fases del frente para garantizar por
//! construcción que primero se cubre el cielo, después llueve o nieva y solo entonces llega
//! la tormenta (y a la inversa al despejar). Una capa alta independiente proyecta cirros
//! (`Y = 8384`) y altoestratos (`Y = 3384`) cuando `coverage == 0`.
//!
//! La lógica se expone como librería pura para que el juego (`z_JUEGO`) la active únicamente
//! en `WorldKind::VerticalBiomes`; los demás mundos conservan su comportamiento original.

pub mod calendar;
pub mod regional;

use crate::gen::biome::SEA_LEVEL;
use crate::tex::noise::splitmix64;

// Las cotas de nube se expresan como altura absoluta (1 bloque = 1 m) sobre el mar Y384.
const _: () = assert!(SEA_LEVEL == 384);

const TICK_HZ: u64 = crate::sim::TICK_HZ as u64;
/// Duración de cada tramo del frente: 3 minutos (3 600 ticks a 20 Hz).
const FRONT_SLOT_TICKS: u64 = 180 * TICK_HZ;
/// Tiempo estable dentro del tramo antes de iniciar la transición (90 s).
const FRONT_HOLD_TICKS: u64 = 90 * TICK_HZ;
/// Duración de la transición suave entre tramos consecutivos (90 s).
const FRONT_TRANSITION_TICKS: u64 = FRONT_SLOT_TICKS - FRONT_HOLD_TICKS;
/// Número de tramos por ciclo barajado (10 × 3 min = 30 min).
const BLOCK_LEN: usize = 10;

/// Sal de dominio para barajar los tramos del frente («front_v1»).
const FRONT_SALT: u64 = 0x6672_6f6e_745f_7631;
/// Sal de dominio para los destellos de tormenta («flash_v1»).
const FLASH_SALT: u64 = 0x666c_6173_685f_7631;
/// Constante áurea de SplitMix64 para mezclar pasos del generador.
const SPLITMIX_STEP: u64 = 0x9e37_79b9_7f4a_7c15;

// Cotas de nubes (m absolutos = bloques, mar en Y = 384) y espesores característicos.
/// Base de estratos (`cubierto`): 250 m sobre el mar, `shape = 0.0`.
const STRATUS_BASE_Y: f64 = 634.0;
const STRATUS_TOP_Y: f64 = 884.0;
const STRATUS_SHAPE: f64 = 0.0;

/// Base de estratocúmulos (`nublado`): 700 m sobre el mar, `shape = 0.30`.
const STRATOCUMULUS_BASE_Y: f64 = 1084.0;
const STRATOCUMULUS_TOP_Y: f64 = 1484.0;
const STRATOCUMULUS_SHAPE: f64 = 0.30;

/// Base de cúmulos (`cumulos`): 1 000 m sobre el mar, `shape = 0.60`.
const CUMULUS_BASE_Y: f64 = 1384.0;
const CUMULUS_TOP_Y: f64 = 1834.0;
const CUMULUS_SHAPE: f64 = 0.60;

/// Base de nimboestratos (`lluvia` / `nieve`): 650 m sobre el mar, `shape = 0.15`.
const NIMBOSTRATUS_BASE_Y: f64 = 1034.0;
const NIMBOSTRATUS_RAIN_TOP_Y: f64 = 2234.0;
const NIMBOSTRATUS_SNOW_TOP_Y: f64 = 2134.0;
const NIMBOSTRATUS_SHAPE: f64 = 0.15;

/// Base de cumulonimbos (`tormenta`): 800 m sobre el mar, torres altas, `shape = 1.0`.
const CUMULONIMBUS_BASE_Y: f64 = 1184.0;
const CUMULONIMBUS_TOP_Y: f64 = 4384.0;
const CUMULONIMBUS_SHAPE: f64 = 1.0;

/// Altura de capa proyectada de altoestratos (3 000 m sobre el mar).
const ALTO_Y: f64 = 3384.0;
/// Altura de capa proyectada de cirros (8 000 m sobre el mar).
const CIRRUS_Y: f64 = 8384.0;
/// Umbral para distinguir `Cirrus` de `Alto` por altura de la capa alta.
const HIGH_KIND_SPLIT_Y: f64 = (ALTO_Y + CIRRUS_Y) * 0.5;

/// Intensidad de capa alta para `cirros` y `altoestratos` (capas proyectadas intensas).
const CIRRUS_HIGH: f64 = 0.85;
const ALTO_HIGH: f64 = 0.90;

// Anclas de la curva sinóptica `u ∈ [0, 1]`.
const U_CLEAR: f64 = 0.04;
const U_FAIR: f64 = 0.25;
const U_BROKEN: f64 = 0.44;
const U_OVERCAST: f64 = 0.60;
const U_RAIN: f64 = 0.76;
const U_STORM: f64 = 0.95;

// Umbrales con holgura explícita: cobertura completa (0.66) antes de precipitación (0.68),
// y lluvia plena (0.76..0.86) antes de tormenta (0.86).
const COVER_START_U: f64 = 0.14;
const COVER_FULL_U: f64 = 0.66;
const OVERCAST_START_U: f64 = 0.32;
const OVERCAST_FULL_U: f64 = 0.66;
const PRECIP_START_U: f64 = 0.68;
const STORM_START_U: f64 = 0.86;

// Atenuación de la capa alta cuando empiezan a entrar nubes bajas.
const HIGH_FADE_START_U: f64 = 0.08;
const HIGH_FADE_END_U: f64 = 0.16;

// Valores de referencia en los estados estables y forzados.
const FAIR_COVERAGE: f64 = 0.38;
const BROKEN_COVERAGE: f64 = 0.72;
const BROKEN_OVERCAST: f64 = 0.30;
const OVERCAST_COVERAGE: f64 = 0.95;
const OVERCAST_AMOUNT: f64 = 0.90;
const RAIN_PRECIP: f64 = 0.80;
const SNOW_PRECIP: f64 = 0.75;

// Escala térmica y de humedad alineada con `gen::biome` (`u16` en 0..=65535).
// Desierto ≈ 0.27, badlands/tundra ≈ 0.38, pradera ≈ 0.45, selva ≈ 0.725.
const ARID_MIN_H: f64 = 0.32;
const HUMID_CEILING_FULL_H: f64 = 0.42;
const HUMID_FULL_H: f64 = 0.48;
/// Tope de la curva sinóptica en clima árido (sin cubierto cerrado, lluvia ni tormenta).
const ARID_MAX_U: f64 = 0.46;

// Enfriamiento por altitud calibrado con `SNOW_LINE = 640` en pradera (`t ≈ 0.49`).
const LAPSE_PER_BLOCK: f64 = 0.001_0;
const SNOW_FULL_T: f64 = 0.24;
const SNOW_START_T: f64 = 0.34;

// La variación máxima de 69 ticks y la cola de 10 dejan 12 s entre pulsos.
const FLASH_WINDOW_TICKS: u64 = 16 * TICK_HZ;
const FLASH_START_SPAN: u64 = 70;
const FLASH_MIN_STORM: f32 = 0.25;
/// Perfil suave unimodal (0,5 s a 20 Hz) con pico moderado de 0,55.
const FLASH_ENVELOPE: [f32; 10] = [0.28, 0.50, 0.55, 0.46, 0.36, 0.26, 0.18, 0.11, 0.06, 0.02];

/// Tipo de clima visible o forzado en el ciclo clásico.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WeatherKind {
    Clear,
    Fair,
    Broken,
    Overcast,
    Rain,
    Snow,
    Storm,
    Cirrus,
    Alto,
}

impl WeatherKind {
    /// Todos los tipos de clima en orden estable.
    pub const ALL: [Self; 9] = [
        Self::Clear,
        Self::Fair,
        Self::Broken,
        Self::Overcast,
        Self::Rain,
        Self::Snow,
        Self::Storm,
        Self::Cirrus,
        Self::Alto,
    ];

    /// Interpreta un nombre de clima en español sin distinguir mayúsculas ni espacios extremos.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_lowercase().as_str() {
            "despejado" => Some(Self::Clear),
            "cumulos" | "cúmulos" => Some(Self::Fair),
            "nublado" => Some(Self::Broken),
            "cubierto" => Some(Self::Overcast),
            "lluvia" => Some(Self::Rain),
            "nieve" => Some(Self::Snow),
            "tormenta" => Some(Self::Storm),
            "cirros" => Some(Self::Cirrus),
            "altoestratos" => Some(Self::Alto),
            _ => None,
        }
    }

    /// Etiqueta canónica en español compatible con [`Self::parse`].
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Clear => "despejado",
            Self::Fair => "cumulos",
            Self::Broken => "nublado",
            Self::Overcast => "cubierto",
            Self::Rain => "lluvia",
            Self::Snow => "nieve",
            Self::Storm => "tormenta",
            Self::Cirrus => "cirros",
            Self::Alto => "altoestratos",
        }
    }
}

/// Estado instantáneo del frente meteorológico.
///
/// Todos los factores están normalizados en `[0, 1]`, salvo `base_y`, `top_y` e `high_y`,
/// que son cotas absolutas en bloques (1 bloque = 1 m, mar en `Y = 384`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Front {
    pub coverage: f32,
    pub overcast: f32,
    pub precipitation: f32,
    pub snow: f32,
    pub storm: f32,
    pub flash: f32,
    pub base_y: f32,
    pub top_y: f32,
    pub shape: f32,
    pub high: f32,
    pub high_y: f32,
    pub kind: WeatherKind,
}

#[derive(Clone, Copy, Debug)]
struct Regime {
    u: f64,
    high: f64,
    high_y: f64,
}

/// Una baraja por media hora, con mayor frecuencia de cúmulos y bancos.
const BASE_CYCLE: [WeatherKind; BLOCK_LEN] = {
    use WeatherKind::*;
    [
        Clear, Cirrus, Alto, Fair, Fair, Broken, Broken, Overcast, Rain, Storm,
    ]
};

fn regime(kind: WeatherKind) -> Regime {
    use WeatherKind::*;
    let (u, high, high_y) = match kind {
        Clear => (U_CLEAR, 0.0, CIRRUS_Y),
        Cirrus => (U_CLEAR, CIRRUS_HIGH, CIRRUS_Y),
        Alto => (U_CLEAR, ALTO_HIGH, ALTO_Y),
        Fair => (U_FAIR, 0.0, CIRRUS_Y),
        Broken => (U_BROKEN, 0.0, CIRRUS_Y),
        Overcast => (U_OVERCAST, 0.0, CIRRUS_Y),
        Rain | Snow => (U_RAIN, 0.0, ALTO_Y),
        Storm => (U_STORM, 0.0, ALTO_Y),
    };
    Regime { u, high, high_y }
}

/// Evalúa el frente meteorológico para `(seed, tick)` y las condiciones locales de la columna.
///
/// `temperature` y `humidity` siguen la escala `u16` de `gen::biome` (`0..=65535`) y
/// `surface_y` es la altura en bloques sobre la que se evalúa la cota de nieve. Si `forced`
/// es `Some`, se garantiza ese tipo de clima de forma estable en cualquier condición local.
#[must_use]
pub fn sample(
    seed: u64,
    tick: u64,
    temperature: u16,
    humidity: u16,
    surface_y: i32,
    forced: Option<WeatherKind>,
) -> Front {
    // La vista previa recorre las mismas curvas que el clima natural.
    let snow_local = match forced {
        Some(WeatherKind::Snow) => 1.0,
        Some(WeatherKind::Rain) => 0.0,
        _ => snow_factor(temperature, surface_y),
    };
    let (prev, next, t, humidity_n) = if let Some(kind) = forced {
        (regime(kind), regime(kind), 0.0, 1.0)
    } else {
        let slot = tick / FRONT_SLOT_TICKS;
        let elapsed = (tick % FRONT_SLOT_TICKS).saturating_sub(FRONT_HOLD_TICKS);
        (
            regime_at_slot(seed, slot),
            regime_at_slot(seed, slot + 1),
            elapsed as f64 / FRONT_TRANSITION_TICKS as f64,
            f64::from(humidity) / f64::from(u16::MAX),
        )
    };
    evaluate(seed, tick, snow_local, humidity_n, prev, next, t)
}

/// Las rutas clásica y regional comparten las curvas físicas y el reloj de descargas.
fn evaluate(
    seed: u64,
    tick: u64,
    snow_local: f64,
    humidity_n: f64,
    prev: Regime,
    next: Regime,
    t: f64,
) -> Front {
    let blend = smoothstep01(t);
    let moisture = smoothstep(ARID_MIN_H, HUMID_FULL_H, humidity_n);
    let moisture_ceiling = smoothstep(ARID_MIN_H, HUMID_CEILING_FULL_H, humidity_n);
    let u_max = ARID_MAX_U + (1.0 - ARID_MAX_U) * moisture_ceiling;
    let u_eff = (lerp(prev.u, next.u, blend) * u_max).clamp(0.0, 1.0);

    let coverage = coverage_curve(u_eff);
    let overcast = overcast_curve(u_eff);
    let rain_target = lerp(RAIN_PRECIP, SNOW_PRECIP, snow_local);
    let precipitation = (precip_curve(u_eff, rain_target) * moisture).clamp(0.0, 1.0);
    let storm_moisture = smoothstep(0.45, 0.85, moisture);
    let storm = (storm_curve(u_eff) * storm_moisture).clamp(0.0, 1.0);
    let snow = if precipitation > 0.0 {
        snow_local.clamp(0.0, 1.0)
    } else {
        0.0
    };

    let (base_y, top_y, shape) = cloud_deck(u_eff, snow_local);
    let (raw_high, high_y) = blend_high(prev, next, t);
    let high_fade = 1.0 - smoothstep(HIGH_FADE_START_U, HIGH_FADE_END_U, u_eff);
    let high = (raw_high * high_fade).clamp(0.0, 1.0);

    let storm_f32 = storm as f32;
    let flash = storm_flash(seed, tick, storm_f32);
    let coverage_f32 = coverage as f32;
    let overcast_f32 = overcast as f32;
    let precipitation_f32 = precipitation as f32;
    let snow_f32 = snow as f32;
    let high_f32 = high as f32;
    let high_y_f32 = high_y as f32;

    let kind = classify_front(
        coverage_f32,
        overcast_f32,
        precipitation_f32,
        snow_f32,
        storm_f32,
        high_f32,
        high_y_f32,
    );

    Front {
        coverage: coverage_f32,
        overcast: overcast_f32,
        precipitation: precipitation_f32,
        snow: snow_f32,
        storm: storm_f32,
        flash,
        base_y: base_y as f32,
        top_y: top_y as f32,
        shape: shape.clamp(0.0, 1.0) as f32,
        high: high_f32,
        high_y: high_y_f32,
        kind,
    }
}

/// Devuelve el régimen asignado a `slot` dentro de un bloque barajado determinista.
fn regime_at_slot(seed: u64, slot: u64) -> Regime {
    let block = slot / BLOCK_LEN as u64;
    let index = (slot % BLOCK_LEN as u64) as usize;
    let mut cycle = BASE_CYCLE;
    let mut state = seed ^ FRONT_SALT ^ block.wrapping_mul(SPLITMIX_STEP);
    // Barajado Fisher-Yates sin estado global: cada bloque de 30 min garantiza variedad.
    for i in (1..BLOCK_LEN).rev() {
        state = state.wrapping_add(SPLITMIX_STEP);
        let j = (splitmix64(state) % (i as u64 + 1)) as usize;
        cycle.swap(i, j);
    }
    regime(cycle[index])
}

/// Sin humedad efectiva ningún régimen natural puede acumular nieve, ni siquiera en altura.
#[must_use]
pub fn can_precipitate(humidity: u16) -> bool {
    f64::from(humidity) / f64::from(u16::MAX) > ARID_MIN_H
}

/// Fracción de nieve en `[0, 1]` según temperatura y altitud sobre el nivel del mar.
#[must_use]
pub fn snow_factor(temperature: u16, surface_y: i32) -> f64 {
    let temp_n = f64::from(temperature) / f64::from(u16::MAX);
    let above_sea = (f64::from(surface_y) - f64::from(SEA_LEVEL)).max(0.0);
    let effective_t = temp_n - above_sea * LAPSE_PER_BLOCK;
    1.0 - smoothstep(SNOW_FULL_T, SNOW_START_T, effective_t)
}

/// Interpolación cúbica entre los puntos de control, constante en los extremos.
fn curve(u: f64, points: &[(f64, f64)]) -> f64 {
    for pair in points.windows(2) {
        let [(x0, y0), (x1, y1)] = [pair[0], pair[1]];
        if u <= x1 {
            return lerp(y0, y1, smoothstep(x0, x1, u));
        }
    }
    points.last().map_or(0.0, |p| p.1)
}

fn coverage_curve(u: f64) -> f64 {
    curve(
        u,
        &[
            (COVER_START_U, 0.0),
            (U_FAIR, FAIR_COVERAGE),
            (U_BROKEN, BROKEN_COVERAGE),
            (U_OVERCAST, OVERCAST_COVERAGE),
            (COVER_FULL_U, 1.0),
        ],
    )
}

fn overcast_curve(u: f64) -> f64 {
    curve(
        u,
        &[
            (OVERCAST_START_U, 0.0),
            (U_BROKEN, BROKEN_OVERCAST),
            (U_OVERCAST, OVERCAST_AMOUNT),
            (OVERCAST_FULL_U, 1.0),
        ],
    )
}

fn precip_curve(u: f64, rain_target: f64) -> f64 {
    curve(
        u,
        &[
            (PRECIP_START_U, 0.0),
            (U_RAIN, rain_target),
            (STORM_START_U, rain_target),
            (U_STORM, 1.0),
        ],
    )
}

fn storm_curve(u: f64) -> f64 {
    smoothstep(STORM_START_U, U_STORM, u)
}

/// Interpola `(base_y, top_y, shape)` entre las familias de nubes del frente.
fn cloud_deck(u: f64, snow_local: f64) -> (f64, f64, f64) {
    let rain_top_y = lerp(NIMBOSTRATUS_RAIN_TOP_Y, NIMBOSTRATUS_SNOW_TOP_Y, snow_local);
    let deck = |a, b, c, d, e| {
        curve(
            u,
            &[
                (U_FAIR, a),
                (U_BROKEN, b),
                (U_OVERCAST, c),
                (U_RAIN, d),
                (U_STORM, e),
            ],
        )
    };
    (
        deck(
            CUMULUS_BASE_Y,
            STRATOCUMULUS_BASE_Y,
            STRATUS_BASE_Y,
            NIMBOSTRATUS_BASE_Y,
            CUMULONIMBUS_BASE_Y,
        ),
        deck(
            CUMULUS_TOP_Y,
            STRATOCUMULUS_TOP_Y,
            STRATUS_TOP_Y,
            rain_top_y,
            CUMULONIMBUS_TOP_Y,
        ),
        deck(
            CUMULUS_SHAPE,
            STRATOCUMULUS_SHAPE,
            STRATUS_SHAPE,
            NIMBOSTRATUS_SHAPE,
            CUMULONIMBUS_SHAPE,
        ),
    )
}

/// Interpola capas altas evitando saltos de `high_y` mientras la capa sigue visible.
fn blend_high(prev: Regime, next: Regime, t: f64) -> (f64, f64) {
    if prev.high <= 0.0 && next.high <= 0.0 {
        return (0.0, CIRRUS_Y);
    }
    if prev.high <= 0.0 {
        return (next.high * smoothstep01(t), next.high_y);
    }
    if next.high <= 0.0 {
        return (prev.high * (1.0 - smoothstep01(t)), prev.high_y);
    }
    if (prev.high_y - next.high_y).abs() < 1.0 {
        return (lerp(prev.high, next.high, smoothstep01(t)), prev.high_y);
    }
    if t < 0.5 {
        (prev.high * (1.0 - smoothstep01(t * 2.0)), prev.high_y)
    } else {
        (next.high * smoothstep01((t - 0.5) * 2.0), next.high_y)
    }
}

/// Envolvente única de luz y descarga. Cada ventana produce como máximo
/// un rayo y la probabilidad crece con la actividad eléctrica del frente.
pub fn storm_flash(seed: u64, tick: u64, storm: f32) -> f32 {
    if storm < FLASH_MIN_STORM {
        return 0.0;
    }
    let window = tick / FLASH_WINDOW_TICKS;
    let in_window = tick % FLASH_WINDOW_TICKS;
    let base = seed ^ FLASH_SALT ^ window.wrapping_mul(SPLITMIX_STEP);
    let roll = splitmix64(base.wrapping_add(SPLITMIX_STEP)) & 0xffff;
    let threshold = (65_536.0 * storm.clamp(0.0, 1.0)) as u64;
    if roll >= threshold {
        return 0.0;
    }
    let start =
        TICK_HZ + splitmix64(base.wrapping_add(SPLITMIX_STEP.wrapping_mul(2))) % FLASH_START_SPAN;
    if in_window < start {
        return 0.0;
    }
    let age = (in_window - start) as usize;
    FLASH_ENVELOPE
        .get(age)
        .map_or(0.0, |&amp| (amp * storm).clamp(0.0, 1.0))
}

fn classify_front(
    coverage: f32,
    overcast: f32,
    precipitation: f32,
    snow: f32,
    storm: f32,
    high: f32,
    high_y: f32,
) -> WeatherKind {
    if storm >= 0.35 {
        WeatherKind::Storm
    } else if precipitation >= 0.05 {
        if snow >= 0.5 {
            WeatherKind::Snow
        } else {
            WeatherKind::Rain
        }
    } else if overcast >= 0.65 {
        WeatherKind::Overcast
    } else if coverage >= 0.55 {
        WeatherKind::Broken
    } else if coverage > 0.05 {
        WeatherKind::Fair
    } else if high >= 0.30 {
        if high_y >= HIGH_KIND_SPLIT_Y as f32 {
            WeatherKind::Cirrus
        } else {
            WeatherKind::Alto
        }
    } else {
        WeatherKind::Clear
    }
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    if edge1 <= edge0 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    smoothstep01((x - edge0) / (edge1 - edge0))
}

fn smoothstep01(t: f64) -> f64 {
    let u = t.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPERATE_T: u16 = 32_112; // ≈ 0.490 (pradera)
    const TUNDRA_T: u16 = 12_452; // ≈ 0.190 (tundra)
    const DESERT_H: u16 = 17_694; // ≈ 0.270 (desierto)
    const HUMID_H: u16 = 47_513; // ≈ 0.725 (selva)
    const SEA_Y_I32: i32 = 384;

    fn assert_in_bounds(front: Front) {
        for (name, value) in [
            ("coverage", front.coverage),
            ("overcast", front.overcast),
            ("precipitation", front.precipitation),
            ("snow", front.snow),
            ("storm", front.storm),
            ("flash", front.flash),
            ("shape", front.shape),
            ("high", front.high),
        ] {
            assert!(
                value.is_finite() && (0.0..=1.0).contains(&value),
                "{name} fuera de [0, 1]: {value} ({front:?})"
            );
        }
        assert!(front.base_y.is_finite() && front.base_y > 0.0);
        assert!(front.top_y.is_finite() && front.top_y > front.base_y);
        assert!(
            front.high_y.is_finite() && (ALTO_Y as f32..=CIRRUS_Y as f32).contains(&front.high_y),
            "high_y fuera de rango: {}",
            front.high_y
        );
    }

    #[test]
    fn parse_y_label_hacen_ida_y_vuelta() {
        for kind in WeatherKind::ALL {
            let label = kind.label();
            assert_eq!(WeatherKind::parse(label), Some(kind), "label={label}");
            assert_eq!(
                WeatherKind::parse(&format!("  {}  ", label.to_ascii_uppercase())),
                Some(kind),
                "mayúsculas={label}"
            );
        }
        assert_eq!(WeatherKind::parse("cúmulos"), Some(WeatherKind::Fair));
        assert_eq!(WeatherKind::parse("CÚMULOS"), Some(WeatherKind::Fair));
        assert_eq!(WeatherKind::parse(""), None);
        assert_eq!(WeatherKind::parse("rain"), None);
        assert_eq!(WeatherKind::parse("huracan"), None);
    }

    #[test]
    fn misma_entrada_da_mismo_frente_y_soporta_ticks_extremos() {
        for tick in [0, 1, 1_799, 1_800, 3_600, 1_000_000, u64::MAX - 1, u64::MAX] {
            let a = sample(42, tick, TEMPERATE_T, HUMID_H, SEA_Y_I32, None);
            let b = sample(42, tick, TEMPERATE_T, HUMID_H, SEA_Y_I32, None);
            assert_eq!(a, b, "tick={tick}");
            assert_in_bounds(a);
        }
        let seeds_differ = (0..10).any(|s| {
            sample(
                1,
                s * FRONT_SLOT_TICKS,
                TEMPERATE_T,
                HUMID_H,
                SEA_Y_I32,
                None,
            ) != sample(
                2,
                s * FRONT_SLOT_TICKS,
                TEMPERATE_T,
                HUMID_H,
                SEA_Y_I32,
                None,
            )
        });
        assert!(
            seeds_differ,
            "semillas distintas deben producir frentes distintos"
        );
    }

    #[test]
    fn forzados_son_estables_y_respetan_alturas_y_formas() {
        for kind in WeatherKind::ALL {
            for tick in [0, 500, 20_000, u64::MAX] {
                // Incluso en clima árido o extremo, el modo forzado se garantiza.
                let temp = if kind == WeatherKind::Rain {
                    0
                } else {
                    u16::MAX
                };
                let front = sample(99, tick, temp, 0, SEA_Y_I32, Some(kind));
                assert_in_bounds(front);
                assert_eq!(front.kind, kind, "tick={tick}");
                if kind != WeatherKind::Storm {
                    assert_eq!(front.flash, 0.0, "kind={kind:?} no debe destellar");
                    assert_eq!(
                        front,
                        sample(99, 0, temp, 0, SEA_Y_I32, Some(kind)),
                        "kind={kind:?} debe ser constante"
                    );
                }
                match kind {
                    WeatherKind::Clear => assert_eq!(front.coverage, 0.0),
                    WeatherKind::Fair => {
                        assert_eq!(front.base_y, 1384.0);
                        assert_eq!(front.shape, 0.60);
                    }
                    WeatherKind::Broken => {
                        assert_eq!(front.base_y, 1084.0);
                        assert_eq!(front.shape, 0.30);
                    }
                    WeatherKind::Overcast => {
                        assert_eq!(front.base_y, 634.0);
                        assert_eq!(front.shape, 0.0);
                        assert_eq!(front.precipitation, 0.0);
                    }
                    WeatherKind::Rain => {
                        assert_eq!(front.base_y, 1034.0);
                        assert_eq!(front.shape, 0.15);
                        assert!(front.precipitation > 0.5);
                        assert_eq!(front.snow, 0.0);
                    }
                    WeatherKind::Snow => {
                        assert_eq!(front.base_y, 1034.0);
                        assert_eq!(front.shape, 0.15);
                        assert!(front.precipitation > 0.5);
                        assert_eq!(front.snow, 1.0);
                    }
                    WeatherKind::Storm => {
                        assert_eq!(front.base_y, 1184.0);
                        assert_eq!(front.shape, 1.0);
                        assert!(front.top_y > 3000.0, "cumulonimbo debe formar torres");
                        assert_eq!(front.storm, 1.0);
                        assert_eq!(front.precipitation, 1.0);
                    }
                    WeatherKind::Cirrus => {
                        assert_eq!(front.coverage, 0.0);
                        assert_eq!(front.high_y, 8384.0);
                        assert!(front.high >= 0.7);
                    }
                    WeatherKind::Alto => {
                        assert_eq!(front.coverage, 0.0);
                        assert_eq!(front.high_y, 3384.0);
                        assert!(front.high >= 0.7);
                    }
                }
            }
        }
    }

    #[test]
    fn primero_cubre_despues_llueve_y_transiciona_suave() {
        let mut prev = sample(7, 0, TEMPERATE_T, HUMID_H, SEA_Y_I32, None);
        assert_in_bounds(prev);
        for tick in 1..36_000u64 {
            let cur = sample(7, tick, TEMPERATE_T, HUMID_H, SEA_Y_I32, None);
            assert_in_bounds(cur);
            if cur.precipitation > 0.0 {
                assert!(
                    cur.coverage >= 0.99 && cur.overcast >= 0.99,
                    "tick={tick}: precipitando sin cielo cubierto ({cur:?})"
                );
            }
            if cur.storm > 0.0 {
                assert!(
                    cur.precipitation >= 0.70 && cur.coverage >= 0.99 && cur.overcast >= 0.99,
                    "tick={tick}: tormenta sin lluvia plena ({cur:?})"
                );
            }
            if cur.flash > 0.0 {
                assert!(
                    cur.storm >= FLASH_MIN_STORM,
                    "tick={tick}: destello fuera de tormenta ({cur:?})"
                );
            }
            assert!((cur.coverage - prev.coverage).abs() < 0.02, "tick={tick}");
            assert!((cur.overcast - prev.overcast).abs() < 0.02, "tick={tick}");
            assert!(
                (cur.precipitation - prev.precipitation).abs() < 0.03,
                "tick={tick}"
            );
            assert!((cur.storm - prev.storm).abs() < 0.03, "tick={tick}");
            assert!((cur.high - prev.high).abs() < 0.02, "tick={tick}");
            if prev.high > 1.0e-4 && cur.high > 1.0e-4 {
                assert!(
                    (cur.high_y - prev.high_y).abs() < 1.0e-3,
                    "tick={tick}: high_y saltó de {} a {} estando visible",
                    prev.high_y,
                    cur.high_y
                );
            }
            prev = cur;
        }
    }

    #[test]
    fn todos_los_regimenes_aparecen_en_el_ciclo_natural() {
        let mut seen_warm = Vec::new();
        let mut seen_cold = Vec::new();
        for slot in 0..BLOCK_LEN as u64 {
            let tick = slot * FRONT_SLOT_TICKS + 10;
            seen_warm.push(sample(13, tick, TEMPERATE_T, HUMID_H, SEA_Y_I32, None).kind);
            seen_cold.push(sample(13, tick, TUNDRA_T, HUMID_H, SEA_Y_I32, None).kind);
        }
        for kind in WeatherKind::ALL {
            if kind == WeatherKind::Snow {
                assert!(
                    seen_cold.contains(&WeatherKind::Snow),
                    "falta nieve en frío"
                );
            } else {
                assert!(
                    seen_warm.contains(&kind),
                    "falta {kind:?} en el ciclo cálido húmedo: {seen_warm:?}"
                );
            }
        }
    }

    #[test]
    fn evita_lluvia_en_clima_arido() {
        for humidity in [0, 10_000, DESERT_H, 20_971] {
            for seed in 0..4u64 {
                let mut saw_high_or_fair = false;
                for tick in (0..72_000u64).step_by(300) {
                    let front = sample(seed, tick, 46_530, humidity, SEA_Y_I32, None);
                    assert_in_bounds(front);
                    assert_eq!(front.precipitation, 0.0, "h={humidity} tick={tick}");
                    assert_eq!(front.storm, 0.0, "h={humidity} tick={tick}");
                    assert_eq!(front.flash, 0.0, "h={humidity} tick={tick}");
                    if matches!(
                        front.kind,
                        WeatherKind::Cirrus | WeatherKind::Alto | WeatherKind::Fair
                    ) {
                        saw_high_or_fair = true;
                    }
                }
                assert!(saw_high_or_fair, "cielo árido congelado en seed={seed}");
            }
        }
    }

    #[test]
    fn nieve_segun_temperatura_altitud_y_transicion_mixta() {
        let rain_slot = (0..BLOCK_LEN as u64)
            .map(|s| s * FRONT_SLOT_TICKS + 10)
            .find(|&t| {
                sample(5, t, TEMPERATE_T, HUMID_H, SEA_Y_I32, None).kind == WeatherKind::Rain
            })
            .expect("el ciclo de 30 min contiene un tramo de lluvia");

        let warm_low = sample(5, rain_slot, TEMPERATE_T, HUMID_H, 384, None);
        let cold_low = sample(5, rain_slot, TUNDRA_T, HUMID_H, 384, None);
        let mixed_slope = sample(5, rain_slot, TEMPERATE_T, HUMID_H, 584, None);
        let snow_line = sample(5, rain_slot, TEMPERATE_T, HUMID_H, 640, None);

        assert_eq!(warm_low.snow, 0.0);
        assert_eq!(warm_low.kind, WeatherKind::Rain);
        assert_eq!(cold_low.snow, 1.0);
        assert_eq!(cold_low.kind, WeatherKind::Snow);
        assert!(
            mixed_slope.snow > 0.0 && mixed_slope.snow < 1.0,
            "falta transición mixta en ladera: {}",
            mixed_slope.snow
        );
        assert_eq!(snow_line.snow, 1.0);
        assert_eq!(snow_line.kind, WeatherKind::Snow);

        let mut last = 0.0f32;
        for y in (384..=700).step_by(8) {
            let cur = sample(5, rain_slot, TEMPERATE_T, HUMID_H, y, None).snow;
            assert!(cur >= last, "la nieve debe ser monótona en altura (y={y})");
            last = cur;
        }
    }

    #[test]
    fn destello_breve_suave_escaso_y_sin_estrobo() {
        let mut total_pulses = 0usize;
        for seed in 0..4u64 {
            let mut in_pulse = false;
            let mut pulse_len = 0u64;
            let mut last_end: Option<u64> = None;
            let mut prev = 0.0f32;
            let mut falling = false;
            let mut seed_pulses = 0usize;

            for tick in 0..24_000u64 {
                let flash = sample(
                    seed,
                    tick,
                    TEMPERATE_T,
                    HUMID_H,
                    SEA_Y_I32,
                    Some(WeatherKind::Storm),
                )
                .flash;
                assert!(
                    (0.0..=0.55).contains(&flash),
                    "destello demasiado intenso: {flash}"
                );
                if flash > 0.0 {
                    if !in_pulse {
                        if let Some(end) = last_end {
                            assert!(
                                tick - end >= 240,
                                "destellos demasiado seguidos en seed={seed}: gap={}",
                                tick - end
                            );
                        }
                        in_pulse = true;
                        pulse_len = 1;
                        falling = false;
                        seed_pulses += 1;
                    } else {
                        pulse_len += 1;
                        assert!(
                            pulse_len <= FLASH_ENVELOPE.len() as u64,
                            "pulso demasiado largo: {pulse_len}"
                        );
                        if falling {
                            assert!(flash <= prev, "doble pico (estrobo) en tick={tick}");
                        } else if flash < prev {
                            falling = true;
                        }
                    }
                } else if in_pulse {
                    in_pulse = false;
                    last_end = Some(tick);
                }
                prev = flash;
            }
            assert!(seed_pulses >= 1, "sin destellos en 20 min (seed={seed})");
            total_pulses += seed_pulses;
        }
        assert!(total_pulses > 0);
    }
}
