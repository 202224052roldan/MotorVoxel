//! Cielo según la hora (ciclo día/noche): sol, luna, paleta y luz.
//!
//! Todo se calcula en la CPU una vez por frame y llega al shader por el uniform de
//! atmósfera ([`AtmosphereConfig`]). Solo es presentación: la jugabilidad usa la hora entera
//! de `vx_core::sim::daytime`.
//!
//! - **Órbita del sol:** `sol(θ) = cos θ · R + sin θ · S`, con `S` = [`SUN_DIRECTION`] y `R` el
//!   vector horizontal perpendicular a `S`. `θ = 2π · fracción del día` desde el amanecer. A
//!   mediodía (`θ = π/2`) el sol es **exactamente** `S`, y pasa justo la mitad del ciclo sobre
//!   el horizonte.
//! - **Luna:** en la misma órbita, opuesta al sol en luna llena y desfasada un octavo de vuelta
//!   por fase.
//! - **Paleta:** fotogramas clave según la altura del sol. A pleno día devuelve los valores de
//!   siempre **sin tocarlos**, así que la imagen de mediodía es la de antes.

use super::{AtmosphereConfig, SUN_DIRECTION};

/// Color de la luz de luna: blanco con un tono azulado (decisión de diseño).
pub const MOON_LIGHT: [f32; 3] = [0.78, 0.86, 1.0];
/// Luz del cielo de noche con luna nueva y con luna llena (suelo jugable sin antorcha).
pub const NIGHT_SKY_LIGHT: (f32, f32) = (0.06, 0.12);
/// Intensidad de la luz directa de la luna llena (la del sol es 1).
pub const MOON_DIRECT: f32 = 0.35;
/// Altura del sol (componente y de su dirección) a partir de la cual es pleno día.
pub const FULL_DAY_HEIGHT: f32 = 0.30;
/// Fases de la luna por ciclo (igual que `vx_core::sim::daytime::MOON_PHASES`).
pub const MOON_PHASES: u8 = 8;
/// Escala de la luz directa de la luna en las nubes volumétricas (C6). Su dispersión suma más
/// de 1 y de día la recoge el tonemap; de noche, sin ella, las nubes salían casi tan claras
/// como a mediodía (p90 0,51 frente a 0,76 en la RX 5700). Con 0,35 quedan grises como la
/// capa 2D.
pub const MOON_CLOUD_SCALE: f32 = 0.35;

/// Fotograma clave de la paleta.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Key {
    /// Altura del sol (componente y de su dirección unitaria).
    height: f32,
    horizon: [f32; 3],
    zenith: [f32; 3],
    sun: [f32; 3],
    /// Luz del cielo (gris); la noche usa el color de la luna aparte.
    sky: f32,
    /// Escala de la perspectiva aérea (la bruma pastel).
    aerial: f32,
}

/// Paleta de pleno día: los valores de siempre de [`AtmosphereConfig::default`].
const DAY: Key = Key {
    height: FULL_DAY_HEIGHT,
    horizon: [0.52, 0.68, 0.90],
    zenith: [0.08, 0.20, 0.58],
    sun: [1.0, 0.78, 0.45],
    sky: 1.0,
    aerial: 1.0,
};

/// De la noche al día, por altura del sol creciente. Valores de partida, a ajustar con
/// capturas.
const KEYS: [Key; 5] = [
    Key {
        height: -0.25,
        horizon: [0.035, 0.05, 0.10],
        zenith: [0.006, 0.012, 0.035],
        sun: MOON_LIGHT,
        sky: 0.0, // la noche usa NIGHT_SKY_LIGHT con el color de la luna
        aerial: 0.0,
    },
    Key {
        height: -0.10,
        horizon: [0.20, 0.15, 0.30],
        zenith: [0.04, 0.05, 0.16],
        sun: [1.0, 0.45, 0.30],
        sky: 0.28,
        aerial: 0.2,
    },
    Key {
        height: 0.0,
        horizon: [0.85, 0.50, 0.36],
        zenith: [0.14, 0.16, 0.42],
        sun: [1.0, 0.50, 0.22],
        sky: 0.6,
        aerial: 0.6,
    },
    Key {
        height: 0.12,
        horizon: [0.66, 0.66, 0.78],
        zenith: [0.10, 0.19, 0.52],
        sun: [1.0, 0.66, 0.35],
        sky: 0.88,
        aerial: 0.9,
    },
    DAY,
];

/// Estado del cielo de un instante.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyState {
    pub sun_direction: [f32; 3],
    pub moon_direction: [f32; 3],
    /// Luz dominante: el sol de día, la luna de noche.
    pub light_direction: [f32; 3],
    pub horizon_color: [f32; 3],
    pub zenith_color: [f32; 3],
    pub sun_color: [f32; 3],
    /// Luz del cielo (color × intensidad) que multiplica el término de cielo del terreno.
    pub sky_light: [f32; 3],
    /// Luz directa (color × intensidad) de la luz dominante.
    pub light_color: [f32; 3],
    /// Escala de la perspectiva aérea (1 de día, 0 de noche).
    pub aerial_scale: f32,
    /// Visibilidad de las estrellas (0 de día, 1 de noche cerrada).
    pub star_visibility: f32,
    /// Fracción iluminada de la luna (1 llena, 0 nueva).
    pub moon_illumination: f32,
    /// Fuerza de la banda crepuscular (C6): 0 a pleno día y de noche cerrada.
    pub twilight: f32,
    /// Escala de la luz directa en las nubes volumétricas: 1 con el sol, [`MOON_CLOUD_SCALE`]
    /// con la luna.
    pub cloud_light: f32,
    /// Pleno día: la paleta y la luz son exactamente las de siempre.
    pub full_day: bool,
}

/// Vector horizontal perpendicular a [`SUN_DIRECTION`]: el punto del horizonte por el que
/// sale el sol.
fn sunrise_axis() -> [f64; 3] {
    let [x, _, z] = SUN_DIRECTION.map(f64::from);
    let length = (x * x + z * z).sqrt();
    [-z / length, 0.0, x / length]
}

fn orbit(angle: f64) -> [f32; 3] {
    let r = sunrise_axis();
    let s = SUN_DIRECTION.map(f64::from);
    let (sin, cos) = angle.sin_cos();
    [0, 1, 2].map(|k| (cos * r[k] + sin * s[k]) as f32)
}

/// Dirección del sol para una fracción del ciclo desde el amanecer (`0..1`).
pub fn sun_direction_at(day_fraction: f64) -> [f32; 3] {
    let fraction = day_fraction.rem_euclid(1.0);
    // Mediodía exacto: la constante de siempre, sin depender del redondeo de sin/cos.
    if fraction == 0.25 {
        return SUN_DIRECTION;
    }
    orbit(std::f64::consts::TAU * fraction)
}

/// Fracción iluminada de la luna para la fase `0..8` (0 = llena, 4 = nueva).
pub fn moon_illumination(moon_phase: u8) -> f32 {
    let angle =
        std::f64::consts::TAU * f64::from(moon_phase % MOON_PHASES) / f64::from(MOON_PHASES);
    ((1.0 + angle.cos()) * 0.5) as f32
}

/// Dirección de la luna: opuesta al sol en luna llena, desfasada un octavo por fase.
pub fn moon_direction_at(day_fraction: f64, moon_phase: u8) -> [f32; 3] {
    let lag = f64::from(moon_phase % MOON_PHASES) / f64::from(MOON_PHASES);
    orbit(std::f64::consts::TAU * (day_fraction + 0.5 + lag))
}

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * t)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Estado del cielo para una fracción del ciclo (`0` = amanecer, `0.25` = mediodía) y una
/// fase de la luna.
pub fn sky_state(day_fraction: f64, moon_phase: u8) -> SkyState {
    let sun_direction = sun_direction_at(day_fraction);
    let moon_direction = moon_direction_at(day_fraction, moon_phase);
    let illumination = moon_illumination(moon_phase);
    let height = sun_direction[1];
    if height >= FULL_DAY_HEIGHT {
        return SkyState {
            sun_direction,
            moon_direction,
            light_direction: sun_direction,
            horizon_color: DAY.horizon,
            zenith_color: DAY.zenith,
            sun_color: DAY.sun,
            sky_light: [1.0; 3],
            light_color: [1.0; 3],
            aerial_scale: 1.0,
            star_visibility: 0.0,
            moon_illumination: illumination,
            twilight: 0.0,
            cloud_light: 1.0,
            full_day: true,
        };
    }
    // Interpolación entre los dos fotogramas que rodean la altura del sol.
    let upper = KEYS
        .iter()
        .position(|key| key.height > height)
        .unwrap_or(KEYS.len() - 1);
    let (a, b, t) = if upper == 0 {
        (KEYS[0], KEYS[0], 0.0)
    } else {
        let (a, b) = (KEYS[upper - 1], KEYS[upper]);
        (a, b, smoothstep(a.height, b.height, height))
    };
    let night_sky = NIGHT_SKY_LIGHT.0 + (NIGHT_SKY_LIGHT.1 - NIGHT_SKY_LIGHT.0) * illumination;
    let key_sky = |key: Key| {
        if key.sky <= 0.0 {
            MOON_LIGHT.map(|c| c * night_sky)
        } else {
            // Nunca por debajo del suelo nocturno.
            [key.sky.max(night_sky); 3]
        }
    };
    let sky_light = mix3(key_sky(a), key_sky(b), t);
    // Luz directa: el sol se apaga al ponerse; de noche manda la luna si está sobre el
    // horizonte. Cerca del ocaso las dos valen casi cero, así que el cambio no salta.
    let sun_direct = smoothstep(-0.02, 0.10, height);
    let moon_direct = MOON_DIRECT * illumination * smoothstep(0.0, 0.10, moon_direction[1]);
    let (light_direction, light_color, cloud_light) = if height > 0.0 || sun_direct >= moon_direct {
        (sun_direction, [sun_direct; 3], 1.0)
    } else {
        (
            moon_direction,
            MOON_LIGHT.map(|c| c * moon_direct),
            MOON_CLOUD_SCALE,
        )
    };
    SkyState {
        sun_direction,
        moon_direction,
        light_direction,
        horizon_color: mix3(a.horizon, b.horizon, t),
        zenith_color: mix3(a.zenith, b.zenith, t),
        sun_color: mix3(a.sun, b.sun, t),
        sky_light,
        light_color,
        aerial_scale: a.aerial + (b.aerial - a.aerial) * t,
        star_visibility: 1.0 - smoothstep(-0.20, -0.04, height),
        moon_illumination: illumination,
        twilight: twilight_strength(height),
        cloud_light,
        full_day: false,
    }
}

/// Fuerza de la banda crepuscular (C6) según la altura del sol: máxima con el sol justo en el
/// horizonte, nula a partir de 0,28 (antes del pleno día) y con la noche cerrada (−0,18).
pub fn twilight_strength(sun_height: f32) -> f32 {
    smoothstep(-0.18, -0.02, sun_height) * (1.0 - smoothstep(0.06, 0.28, sun_height))
}

impl SkyState {
    /// Aplica el estado a una configuración ya construida (con la niebla por bioma, si la
    /// hay). El horizonte del bioma pasa a ser un **tinte relativo** sobre el de la hora:
    /// a pleno día se conserva tal cual.
    pub fn apply(&self, config: AtmosphereConfig) -> AtmosphereConfig {
        let mut config = config;
        config.sun_direction = self.sun_direction;
        config.light_direction = self.light_direction;
        config.sky_light = self.sky_light;
        config.light_color = self.light_color;
        config.aerial_scale = self.aerial_scale;
        config.star_visibility = self.star_visibility;
        config.moon_illumination = self.moon_illumination;
        config.moon_direction = self.moon_direction;
        config.twilight = self.twilight;
        config.cloud_light = self.cloud_light;
        if !self.full_day {
            let tint = [0, 1, 2].map(|k| config.horizon_color[k] / DAY.horizon[k]);
            config.horizon_color = [0, 1, 2].map(|k| self.horizon_color[k] * tint[k]);
            config.zenith_color = self.zenith_color;
            config.sun_color = self.sun_color;
        }
        config
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn length(v: [f32; 3]) -> f32 {
        (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
    }

    #[test]
    fn a_mediodia_el_sol_es_el_de_siempre() {
        assert_eq!(sun_direction_at(0.25), SUN_DIRECTION);
        assert_eq!(sun_direction_at(1.25), SUN_DIRECTION);
        let noon = sky_state(0.25, 0);
        assert!(noon.full_day);
        let config = AtmosphereConfig::default();
        assert_eq!(
            noon.apply(config),
            config,
            "el mediodía no cambia la configuración"
        );
        // La luna llena de la configuración por defecto es la del mediodía del ciclo.
        let moon = noon.moon_direction;
        let default_moon = config.moon_direction;
        for k in 0..3 {
            assert!(
                (moon[k] - default_moon[k]).abs() < 1.0e-6,
                "{moon:?} frente a {default_moon:?}"
            );
        }
    }

    #[test]
    fn el_sol_pasa_medio_ciclo_sobre_el_horizonte() {
        let above = (0..10_000)
            .filter(|i| sun_direction_at(f64::from(*i) / 10_000.0)[1] > 0.0)
            .count();
        assert!((4_998..=5_000).contains(&above), "{above}");
        let sunrise = sun_direction_at(0.0);
        let sunset = sun_direction_at(0.5);
        assert!(sunrise[1].abs() < 1.0e-6 && sunset[1].abs() < 1.0e-6);
        // Sale y se pone por lados opuestos.
        assert!(sunrise[0] * sunset[0] + sunrise[2] * sunset[2] < -0.99);
        for i in 0..100 {
            let v = sun_direction_at(f64::from(i) / 100.0);
            assert!((length(v) - 1.0).abs() < 1.0e-5);
        }
    }

    #[test]
    fn la_luna_llena_esta_frente_al_sol_y_la_nueva_no_brilla() {
        assert!((moon_illumination(0) - 1.0).abs() < 1.0e-6);
        assert!(moon_illumination(4) < 1.0e-6);
        let sun = sun_direction_at(0.75);
        let moon = moon_direction_at(0.75, 0);
        let dot: f32 = (0..3).map(|k| sun[k] * moon[k]).sum();
        assert!(dot < -0.999, "{dot}");
        assert!(moon[1] > 0.5, "a medianoche la luna llena está alta");
    }

    #[test]
    fn la_noche_es_oscura_pero_jugable_y_azulada() {
        let full = sky_state(0.75, 0);
        let new = sky_state(0.75, 4);
        assert!(!full.full_day);
        assert!(
            (full.sky_light[2] - 0.12).abs() < 1.0e-4,
            "{:?}",
            full.sky_light
        );
        assert!(
            (new.sky_light[2] - 0.06).abs() < 1.0e-4,
            "{:?}",
            new.sky_light
        );
        assert!(full.sky_light[2] > full.sky_light[0], "tono azulado");
        assert_eq!(
            full.light_direction, full.moon_direction,
            "de noche ilumina la luna"
        );
        assert!(
            new.light_color.iter().all(|c| *c < 1.0e-6),
            "luna nueva sin luz directa"
        );
        assert_eq!(full.star_visibility, 1.0);
        assert_eq!(full.aerial_scale, 0.0);
    }

    #[test]
    fn la_banda_crepuscular_solo_rodea_el_ocaso() {
        assert_eq!(sky_state(0.25, 0).twilight, 0.0, "mediodía");
        assert_eq!(sky_state(0.75, 0).twilight, 0.0, "medianoche");
        assert_eq!(twilight_strength(FULL_DAY_HEIGHT), 0.0);
        assert_eq!(twilight_strength(-0.25), 0.0);
        // En el ocaso (fracción 0,5, sol en el horizonte) la banda está a tope.
        let sunset = sky_state(0.5, 0);
        assert!(sunset.twilight > 0.95, "{}", sunset.twilight);
        assert!(sky_state(0.0, 0).twilight > 0.95, "también al amanecer");
    }

    #[test]
    fn la_luna_alumbra_menos_las_nubes_volumetricas() {
        assert_eq!(sky_state(0.25, 0).cloud_light, 1.0);
        assert_eq!(sky_state(0.45, 0).cloud_light, 1.0, "tarde: aún el sol");
        assert_eq!(sky_state(0.75, 0).cloud_light, MOON_CLOUD_SCALE);
    }

    #[test]
    fn el_ciclo_no_da_saltos() {
        let mut previous = sky_state(0.0, 0);
        for i in 1..=3_000 {
            let now = sky_state(f64::from(i) / 3_000.0, 0);
            for k in 0..3 {
                assert!(
                    (now.sky_light[k] - previous.sky_light[k]).abs() < 0.02,
                    "luz del cielo en {i}"
                );
                assert!(
                    (now.horizon_color[k] - previous.horizon_color[k]).abs() < 0.03,
                    "horizonte en {i}"
                );
                assert!(
                    (now.light_color[k] - previous.light_color[k]).abs() < 0.03,
                    "luz directa en {i}"
                );
            }
            assert!(
                (now.twilight - previous.twilight).abs() < 0.03,
                "banda crepuscular en {i}"
            );
            previous = now;
        }
    }

    #[test]
    fn bajo_el_agua_la_noche_tambien_oscurece() {
        let base = AtmosphereConfig::default();
        // De día, el preset submarino es el de siempre.
        assert_eq!(
            sky_state(0.25, 0).apply(base).underwater(),
            base.underwater()
        );
        let night = sky_state(0.75, 0).apply(base).underwater();
        let day = base.underwater();
        for k in 0..3 {
            assert!(night.horizon_color[k] < day.horizon_color[k] * 0.2);
            assert!(night.zenith_color[k] < day.zenith_color[k] * 0.2);
        }
    }

    #[test]
    fn el_horizonte_del_bioma_se_conserva_como_tinte() {
        let swamp = AtmosphereConfig {
            horizon_color: [0.40, 0.55, 0.50],
            ..AtmosphereConfig::default()
        };
        let dusk = sky_state(0.48, 0);
        let applied = dusk.apply(swamp);
        let ratio = applied.horizon_color[1] / dusk.horizon_color[1];
        assert!((ratio - 0.55 / 0.68).abs() < 1.0e-4, "{ratio}");
        // A mediodía el horizonte del bioma no cambia.
        assert_eq!(
            sky_state(0.25, 0).apply(swamp).horizon_color,
            swamp.horizon_color
        );
    }
}
