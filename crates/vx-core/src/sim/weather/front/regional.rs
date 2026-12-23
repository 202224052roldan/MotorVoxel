//! Traslación espacial de frentes meteorológicos en coordenadas mundiales `(x, z)`.
//!
//! Convierte la posición horizontal del mundo en un desfase temporal continuo respecto al
//! origen `(0, 0)`, desplazando el patrón de `super::calendar::pattern` a velocidad y rumbo
//! fijos con curvatura suave en el eje perpendicular. El tiempo físico de los rayos se
//! conserva en `tick`.

use crate::tex::noise::splitmix64;
use std::f64::consts::PI;

/// Velocidad mínima admitida en cm/s (0,25 bloques/s).
const MIN_SPEED_CM_S: u32 = 25;
/// Velocidad máxima admitida en cm/s (100 bloques/s).
const MAX_SPEED_CM_S: u32 = 10_000;
/// Velocidad por defecto: 4 bloques/s (400 cm/s).
const DEFAULT_SPEED_CM_S: u32 = 400;
/// Rumbo por defecto: 25 grados desde `+X` hacia `+Z`.
const DEFAULT_BEARING_DEG: u16 = 25;
/// Anchura lateral característica por defecto de la curvatura del frente (bloques).
const DEFAULT_WIDTH_BLOCKS: u32 = 3_200;

/// Centímetros por bloque (1 bloque = 1 m).
const CM_PER_BLOCK: f64 = 100.0;
/// Frecuencia de simulación en ticks por segundo.
const TICK_HZ: f64 = crate::sim::TICK_HZ as f64;
/// Factor de conversión de grados a radianes.
const DEG_TO_RAD: f64 = PI / 180.0;
/// Normalización de 53 bits aleatorios a `[0, 1)`.
const HASH_NORM: f64 = 1.0 / (1u64 << 53) as f64;

/// Amplitud de la curvatura lateral relativa a `width_blocks`.
///
/// Con dos octavas normalizadas en `[-1, 1]`, el desplazamiento respecto al origen queda
/// acotado en `[-0.5 * width_blocks, +0.5 * width_blocks]` y la pendiente máxima es ~1.17.
const WARP_AMPLITUDE_FACTOR: f64 = 0.25;
const WARP_OCTAVE1_WEIGHT: f64 = 0.75;
const WARP_OCTAVE2_WEIGHT: f64 = 0.25;

/// Sales de dominio para las dos octavas del ruido lateral («warp_1v1», «warp_2v1»).
const WARP_SALT_1: u64 = 0x7761_7270_5f31_7631;
const WARP_SALT_2: u64 = 0x7761_7270_5f32_7631;

/// Recíprocos de `n * (n - 1)` para evaluar `cos(x)` por Horner hasta orden 18.
const COS_INV_PAIRS: [f64; 9] = [
    1.0 / 306.0,
    1.0 / 240.0,
    1.0 / 182.0,
    1.0 / 132.0,
    1.0 / 90.0,
    1.0 / 56.0,
    1.0 / 30.0,
    1.0 / 12.0,
    1.0 / 2.0,
];

/// Recíprocos de `n * (n - 1)` para evaluar `sin(x)` por Horner hasta orden 19.
const SIN_INV_PAIRS: [f64; 9] = [
    1.0 / 342.0,
    1.0 / 272.0,
    1.0 / 210.0,
    1.0 / 156.0,
    1.0 / 110.0,
    1.0 / 72.0,
    1.0 / 42.0,
    1.0 / 20.0,
    1.0 / 6.0,
];

/// Configuración completa de calendario y desplazamiento regional de frentes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Regional {
    pub calendar: super::calendar::Calendar,
    pub motion: Motion,
}

/// Parámetros físicos de traslación y curvatura del frente meteorológico.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Motion {
    /// Velocidad de traslación en centímetros por segundo (acotada a `25..=10_000`).
    pub speed_cm_s: u32,
    /// Rumbo en grados desde `+X` hacia `+Z`.
    pub bearing_deg: u16,
    /// Escala lateral en bloques de la curvatura perpendicular del borde (`0` = recto).
    pub width_blocks: u32,
}

impl Default for Motion {
    fn default() -> Self {
        Self {
            speed_cm_s: DEFAULT_SPEED_CM_S,
            bearing_deg: DEFAULT_BEARING_DEG,
            width_blocks: DEFAULT_WIDTH_BLOCKS,
        }
    }
}

/// Parámetros precalculados para obtener el retardo espacial de muchos puntos con `(motion, seed)`.
#[derive(Clone, Copy, Debug)]
pub struct Lag {
    ticks_per_block: f64,
    dir: (f64, f64),
    warp: Option<Warp>,
}

#[derive(Clone, Copy, Debug)]
struct Warp {
    width: f64,
    inv_w1: f64,
    inv_w2: f64,
    seed1: u64,
    seed2: u64,
    raw_at_origin: f64,
}

impl Lag {
    /// Precalcula dirección, escala temporal y origen del ruido para `(motion, seed)`.
    #[must_use]
    pub fn new(motion: &Motion, seed: u64) -> Self {
        let speed_cm_s = motion.speed_cm_s.clamp(MIN_SPEED_CM_S, MAX_SPEED_CM_S);
        let ticks_per_block = (CM_PER_BLOCK * TICK_HZ) / f64::from(speed_cm_s);
        let dir = direction(motion.bearing_deg);
        let warp = (motion.width_blocks != 0).then(|| {
            let width = f64::from(motion.width_blocks);
            let inv_w1 = 1.0 / width;
            let inv_w2 = 2.0 * inv_w1;
            let seed1 = seed ^ WARP_SALT_1;
            let seed2 = seed ^ WARP_SALT_2;
            // En `q = 0`, `floor(0) = 0` y `frac = 0`, así que el ruido coincide con la celda 0.
            let raw_at_origin = WARP_OCTAVE1_WEIGHT * cell_value(0, seed1)
                + WARP_OCTAVE2_WEIGHT * cell_value(0, seed2);
            Warp {
                width,
                inv_w1,
                inv_w2,
                seed1,
                seed2,
                raw_at_origin,
            }
        });
        Self {
            ticks_per_block,
            dir,
            warp,
        }
    }

    /// Ticks que tarda el frente en avanzar un bloque con la velocidad acotada.
    #[must_use]
    #[inline]
    pub fn ticks_per_block(&self) -> f64 {
        self.ticks_per_block
    }

    /// Retardo temporal en ticks `i128` para la posición horizontal `at`.
    #[must_use]
    #[inline]
    pub fn ticks(&self, at: [i32; 2]) -> i128 {
        if at == [0, 0] {
            return 0;
        }
        let (dx, dz) = self.dir;
        let x = f64::from(at[0]);
        let z = f64::from(at[1]);
        // Coordenada longitudinal `s` (avance) y transversal `q` (curvatura rígida).
        let s = x * dx + z * dz;
        let q = -x * dz + z * dx;
        let warp = match self.warp {
            Some(w) if q != 0.0 => {
                let raw_at_q = WARP_OCTAVE1_WEIGHT * value_noise_1d(q * w.inv_w1, w.seed1)
                    + WARP_OCTAVE2_WEIGHT * value_noise_1d(q * w.inv_w2, w.seed2);
                w.width * WARP_AMPLITUDE_FACTOR * (raw_at_q - w.raw_at_origin)
            }
            _ => 0.0,
        };
        ((s + warp) * self.ticks_per_block).round() as i128
    }
}

/// Evalúa el frente desplazado en `(x, z)` para `(seed, tick)` y las condiciones locales.
///
/// En `at == [0, 0]` el desfase temporal es exactamente cero. El tiempo físico de los rayos
/// se evalúa siempre con `tick`, mientras que el calendario recibe el tick desfasado `i128`
/// para soportar regiones alejadas y valores negativos sin saltos ni desbordamientos.
#[must_use]
pub fn sample(
    config: &Regional,
    seed: u64,
    tick: u64,
    at: [i32; 2],
    temperature: u16,
    humidity: u16,
    surface_y: i32,
) -> super::Front {
    let lag = time_lag_ticks(&config.motion, seed, at);
    sample_with_lag(config, seed, tick, lag, temperature, humidity, surface_y)
}

/// Evalúa el frente reutilizando un retardo espacial `lag_ticks` precalculado con [`Lag::ticks`].
///
/// El tiempo físico de los rayos se evalúa siempre con `tick`, conservando equivalencia exacta
/// con [`sample`] cuando `lag_ticks` corresponde a la misma `(config.motion, seed, at)`.
#[must_use]
pub fn sample_with_lag(
    config: &Regional,
    seed: u64,
    tick: u64,
    lag_ticks: i128,
    temperature: u16,
    humidity: u16,
    surface_y: i32,
) -> super::Front {
    let snow_local = super::snow_factor(temperature, surface_y);
    let humidity_n = f64::from(humidity) / f64::from(u16::MAX);
    let effective_tick = i128::from(tick).saturating_sub(lag_ticks);
    let (prev, next, t) = super::calendar::pattern(seed, effective_tick, &config.calendar);
    super::evaluate(seed, tick, snow_local, humidity_n, prev, next, t)
}

#[cfg(test)]
/// Tick efectivo `i128` visto en `at` tras restar el retardo espacial del frente.
#[inline]
fn local_tick(motion: &Motion, seed: u64, tick: u64, at: [i32; 2]) -> i128 {
    i128::from(tick) - time_lag_ticks(motion, seed, at)
}

/// Retardo temporal en ticks para trasladar el patrón a lo largo del rumbo con borde curvo.
#[inline]
fn time_lag_ticks(motion: &Motion, seed: u64, at: [i32; 2]) -> i128 {
    if at == [0, 0] {
        return 0;
    }
    Lag::new(motion, seed).ticks(at)
}

/// Vector unitario `(cos θ, sin θ)` determinista (sin `libm`), con `θ` de `+X` hacia `+Z`.
#[inline]
fn direction(bearing_deg: u16) -> (f64, f64) {
    let deg = bearing_deg % 360;
    let quadrant = deg / 90;
    let local = deg % 90;
    if local == 0 {
        return match quadrant {
            0 => (1.0, 0.0),
            1 => (0.0, 1.0),
            2 => (-1.0, 0.0),
            _ => (0.0, -1.0),
        };
    }
    let (c, s) = if local <= 45 {
        cos_sin_0_45(f64::from(local) * DEG_TO_RAD)
    } else {
        let (comp_c, comp_s) = cos_sin_0_45(f64::from(90 - local) * DEG_TO_RAD);
        (comp_s, comp_c)
    };
    match quadrant {
        0 => (c, s),
        1 => (-s, c),
        2 => (-c, -s),
        _ => (s, -c),
    }
}

/// Evalúa `(cos x, sin x)` en `[0, π/4]` con polinomios de Horner (error < 1e-15).
#[inline]
fn cos_sin_0_45(x: f64) -> (f64, f64) {
    let x2 = x * x;
    let mut cos = 1.0;
    for inv in COS_INV_PAIRS {
        cos = 1.0 - x2 * cos * inv;
    }
    let mut sin = 1.0;
    for inv in SIN_INV_PAIRS {
        sin = 1.0 - x2 * sin * inv;
    }
    (cos, sin * x)
}

/// Ruido de valor 1D con suavizado quíntico (`C²`) en `[-1.0, 1.0)`.
#[inline]
fn value_noise_1d(u: f64, seed: u64) -> f64 {
    // Se usa `i64` para evitar desbordamiento con `width_blocks = 1` en extremos de `i32`.
    let cell = u.floor() as i64;
    let frac = u - cell as f64;
    let fade = frac * frac * frac * (frac * (frac * 6.0 - 15.0) + 10.0);
    let a = cell_value(cell, seed);
    let b = cell_value(cell.wrapping_add(1), seed);
    a + (b - a) * fade
}

/// Valor pseudoaleatorio determinista de una celda entera en `[-1.0, 1.0)`.
#[inline]
fn cell_value(cell: i64, seed: u64) -> f64 {
    let h = splitmix64((cell as u64) ^ seed);
    let unit = (h >> 11) as f64 * HASH_NORM;
    unit * 2.0 - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPERATE_T: u16 = 32_112; // ≈ 0.490 (pradera)
    const TUNDRA_T: u16 = 12_452; // ≈ 0.190 (tundra)
    const DESERT_H: u16 = 17_694; // ≈ 0.270 (desierto)
    const HUMID_H: u16 = 47_513; // ≈ 0.725 (selva)
    const SEA_Y_I32: i32 = 384;

    fn assert_front_in_bounds(front: super::super::Front, ctx: &str) {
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
                "{ctx}: {name} fuera de [0, 1]: {value} ({front:?})"
            );
        }
        assert!(
            front.base_y.is_finite() && front.base_y > 0.0,
            "{ctx}: base_y inválido: {}",
            front.base_y
        );
        assert!(
            front.top_y.is_finite() && front.top_y > front.base_y,
            "{ctx}: top_y inválido: {} <= {}",
            front.top_y,
            front.base_y
        );
        assert!(
            front.high_y.is_finite() && front.high_y > 0.0,
            "{ctx}: high_y inválido: {}",
            front.high_y
        );
    }

    fn assert_same_weather_except_flash(
        a: super::super::Front,
        b: super::super::Front,
        tol: f32,
        ctx: &str,
    ) {
        assert!(
            (a.coverage - b.coverage).abs() <= tol,
            "{ctx}: coverage {a:?} vs {b:?}"
        );
        assert!(
            (a.overcast - b.overcast).abs() <= tol,
            "{ctx}: overcast {a:?} vs {b:?}"
        );
        assert!(
            (a.precipitation - b.precipitation).abs() <= tol,
            "{ctx}: precipitation {a:?} vs {b:?}"
        );
        assert!((a.snow - b.snow).abs() <= tol, "{ctx}: snow {a:?} vs {b:?}");
        assert!(
            (a.storm - b.storm).abs() <= tol,
            "{ctx}: storm {a:?} vs {b:?}"
        );
        assert!(
            (a.shape - b.shape).abs() <= tol,
            "{ctx}: shape {a:?} vs {b:?}"
        );
        assert!((a.high - b.high).abs() <= tol, "{ctx}: high {a:?} vs {b:?}");
        if tol == 0.0 {
            assert_eq!(a.base_y, b.base_y, "{ctx}: base_y");
            assert_eq!(a.top_y, b.top_y, "{ctx}: top_y");
            assert_eq!(a.high_y, b.high_y, "{ctx}: high_y");
            assert_eq!(a.kind, b.kind, "{ctx}: kind");
        }
    }

    fn direct_from_effective_tick(
        cfg: &Regional,
        seed: u64,
        physical_tick: u64,
        effective_tick: i128,
        temperature: u16,
        humidity: u16,
        surface_y: i32,
    ) -> super::super::Front {
        let snow_local = super::super::snow_factor(temperature, surface_y);
        let humidity_n = f64::from(humidity) / f64::from(u16::MAX);
        let (prev, next, t) = super::super::calendar::pattern(seed, effective_tick, &cfg.calendar);
        super::super::evaluate(seed, physical_tick, snow_local, humidity_n, prev, next, t)
    }

    #[test]
    fn valores_por_defecto_coinciden_con_la_especificacion() {
        let motion = Motion::default();
        assert_eq!(motion.speed_cm_s, 400, "4 bloques/s en cm/s");
        assert_eq!(motion.bearing_deg, 25, "25° desde +X hacia +Z");
        assert_eq!(motion.width_blocks, 3_200, "anchura lateral ~3200 bloques");
        assert_eq!(Regional::default().motion, motion);
    }

    #[test]
    fn trigonometria_determinista_es_unitaria_y_exacta() {
        assert_eq!(direction(0), (1.0, 0.0));
        assert_eq!(direction(90), (0.0, 1.0));
        assert_eq!(direction(180), (-1.0, 0.0));
        assert_eq!(direction(270), (0.0, -1.0));
        assert_eq!(direction(360), (1.0, 0.0));
        assert_eq!(direction(450), (0.0, 1.0));

        let half = 0.5_f64;
        let sqrt2_2 = 0.5_f64.sqrt();
        let sqrt3_2 = 3.0_f64.sqrt() * 0.5;
        for (deg, exp_c, exp_s) in [
            (30, sqrt3_2, half),
            (45, sqrt2_2, sqrt2_2),
            (60, half, sqrt3_2),
            (120, -half, sqrt3_2),
            (150, -sqrt3_2, half),
            (210, -sqrt3_2, -half),
            (240, -half, -sqrt3_2),
            (300, half, -sqrt3_2),
            (330, sqrt3_2, -half),
        ] {
            let (c, s) = direction(deg);
            assert!(
                (c - exp_c).abs() < 1.0e-14 && (s - exp_s).abs() < 1.0e-14,
                "deg={deg}: got=({c}, {s}) exp=({exp_c}, {exp_s})"
            );
        }

        for deg in 0..360u16 {
            let (c, s) = direction(deg);
            let norm2 = c * c + s * s;
            assert!((norm2 - 1.0).abs() < 1.0e-14, "deg={deg}: norm2={norm2}");
            let (opp_c, opp_s) = direction(deg + 180);
            assert!(
                (c + opp_c).abs() < 1.0e-14 && (s + opp_s).abs() < 1.0e-14,
                "deg={deg}: simetría 180° rota"
            );
            let (q_c, q_s) = direction(deg + 90);
            assert!(
                (q_c + s).abs() < 1.0e-14 && (q_s - c).abs() < 1.0e-14,
                "deg={deg}: simetría 90° rota"
            );
        }
    }

    #[test]
    fn sin_desplazamiento_en_el_origen() {
        for seed in [0, 7, 42, u64::MAX] {
            for speed_cm_s in [0, 25, 400, 10_000, u32::MAX] {
                for bearing_deg in [0, 25, 90, 180, 270, 385, u16::MAX] {
                    for width_blocks in [0, 1, 3_200, u32::MAX] {
                        let cfg = Regional {
                            calendar: super::super::calendar::Calendar::default(),
                            motion: Motion {
                                speed_cm_s,
                                bearing_deg,
                                width_blocks,
                            },
                        };
                        for tick in [0, 1, 12_345, u64::MAX - 1, u64::MAX] {
                            let eff = local_tick(&cfg.motion, seed, tick, [0, 0]);
                            assert_eq!(
                                eff,
                                i128::from(tick),
                                "origen desplazado con seed={seed} motion={:?} tick={tick}",
                                cfg.motion
                            );
                        }
                        let got =
                            sample(&cfg, seed, 5_000, [0, 0], TEMPERATE_T, HUMID_H, SEA_Y_I32);
                        let exp = direct_from_effective_tick(
                            &cfg,
                            seed,
                            5_000,
                            5_000,
                            TEMPERATE_T,
                            HUMID_H,
                            SEA_Y_I32,
                        );
                        assert_eq!(got, exp, "origen debe coincidir con el calendario directo");
                    }
                }
            }
        }
    }

    #[test]
    fn traslacion_rigida_con_velocidad_y_rumbo_conocidos() {
        let seed = 19;
        // Verificación exacta en los 4 rumbos cardinales con velocidades representativas.
        for speed_cm_s in [25u32, 400, 2_000, 10_000] {
            let speed_blocks_per_tick = f64::from(speed_cm_s) / (CM_PER_BLOCK * TICK_HZ);
            let dt = 4_000u64;
            let dist = (speed_blocks_per_tick * dt as f64).round() as i32;
            for (bearing_deg, offset) in [
                (0u16, [dist, 0]),
                (90u16, [0, dist]),
                (180u16, [-dist, 0]),
                (270u16, [0, -dist]),
            ] {
                let cfg = Regional {
                    calendar: super::super::calendar::Calendar::default(),
                    motion: Motion {
                        speed_cm_s,
                        bearing_deg,
                        width_blocks: 0,
                    },
                };
                let t0 = 15_000u64;
                let t1 = t0 + dt;
                let eff0 = local_tick(&cfg.motion, seed, t0, [0, 0]);
                let eff1 = local_tick(&cfg.motion, seed, t1, offset);
                assert_eq!(
                    eff1, eff0,
                    "speed={speed_cm_s} bearing={bearing_deg} offset={offset:?}"
                );
                let f0 = sample(&cfg, seed, t0, [0, 0], TEMPERATE_T, HUMID_H, SEA_Y_I32);
                let f1 = sample(&cfg, seed, t1, offset, TEMPERATE_T, HUMID_H, SEA_Y_I32);
                assert_same_weather_except_flash(
                    f0,
                    f1,
                    0.0,
                    &format!("speed={speed_cm_s} bearing={bearing_deg}"),
                );
            }
        }

        // Rumbo oblicuo y frente curvado por defecto: 250 s a 4 bloques/s = 1000 bloques.
        let cfg = Regional::default();
        let (dx, dz) = direction(cfg.motion.bearing_deg);
        let dt = 5_000u64;
        let dist = 1_000.0;
        let shifted = [(dx * dist).round() as i32, (dz * dist).round() as i32];
        let eff_origin = local_tick(&cfg.motion, seed, 20_000, [0, 0]);
        let eff_shifted = local_tick(&cfg.motion, seed, 20_000 + dt, shifted);
        assert!(
            (eff_shifted - eff_origin).abs() <= 5,
            "deriva excesiva al trasladar el frente oblicuo: origin={eff_origin} shifted={eff_shifted}"
        );
        let a = sample(&cfg, seed, 20_000, [0, 0], TEMPERATE_T, HUMID_H, SEA_Y_I32);
        let b = sample(
            &cfg,
            seed,
            20_000 + dt,
            shifted,
            TEMPERATE_T,
            HUMID_H,
            SEA_Y_I32,
        );
        assert_same_weather_except_flash(a, b, 0.08, "traslación oblicua por defecto");

        // Un jugador quieto ve pasar distintos climas durante un ciclo completo.
        let cycle_ticks = u64::from(cfg.calendar.cycle_days) * cfg.calendar.day_ticks;
        assert!(
            cycle_ticks > 0,
            "el ciclo por defecto debe tener duración positiva"
        );
        let mut kinds = Vec::new();
        for tick in (0..cycle_ticks).step_by(600) {
            let kind = sample(
                &cfg,
                seed,
                tick,
                [250, -180],
                TEMPERATE_T,
                HUMID_H,
                SEA_Y_I32,
            )
            .kind;
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        assert!(
            kinds.len() >= 3,
            "un jugador quieto debe observar el frente cambiar: {kinds:?}"
        );
    }

    #[test]
    fn diferencia_regional_a_kilometros_y_curvatura_perpendicular() {
        let cfg = Regional::default();
        let seed = 42;
        let cycle_ticks = u64::from(cfg.calendar.cycle_days) * cfg.calendar.day_ticks;
        assert!(cycle_ticks > 0);
        // Dos jugadores separados varios kilómetros coinciden en climas distintos.
        let saw_different_weather = (0..cycle_ticks).step_by(600).any(|tick| {
            let here = sample(&cfg, seed, tick, [0, 0], TEMPERATE_T, HUMID_H, SEA_Y_I32).kind;
            let far = sample(
                &cfg,
                seed,
                tick,
                [4_000, 0],
                TEMPERATE_T,
                HUMID_H,
                SEA_Y_I32,
            )
            .kind;
            here != far
        });
        assert!(
            saw_different_weather,
            "jugadores a 4 km deben ver distinto clima en algún momento del ciclo"
        );

        // Curvatura sobre el eje perpendicular (-sin θ, cos θ).
        let straight = Motion {
            width_blocks: 0,
            ..cfg.motion
        };
        let (dx, dz) = direction(cfg.motion.bearing_deg);
        let (nx, nz) = (-dz, dx);
        let mut min_lag = i128::MAX;
        let mut max_lag = i128::MIN;
        for step in (0..=16_000i32).step_by(400) {
            let at = [
                (nx * f64::from(step)).round() as i32,
                (nz * f64::from(step)).round() as i32,
            ];
            let straight_lag = time_lag_ticks(&straight, seed, at);
            assert!(
                straight_lag.abs() <= 10,
                "frente recto no debe variar lateralmente: step={step} lag={straight_lag}"
            );
            let curved_lag = time_lag_ticks(&cfg.motion, seed, at);
            min_lag = min_lag.min(curved_lag);
            max_lag = max_lag.max(curved_lag);
        }
        assert!(
            max_lag - min_lag > 500,
            "la curvatura lateral debe ser apreciable: span={}",
            max_lag - min_lag
        );

        // Sin saltos a paso de 1 bloque sobre el eje perpendicular.
        let mut prev_lag = time_lag_ticks(&cfg.motion, seed, [0, 0]);
        for step in 1..=6_400i32 {
            let at = [
                (nx * f64::from(step)).round() as i32,
                (nz * f64::from(step)).round() as i32,
            ];
            let lag = time_lag_ticks(&cfg.motion, seed, at);
            let jump = (lag - prev_lag).abs();
            assert!(
                jump <= 20,
                "salto excesivo en curvatura perpendicular en step={step}: {prev_lag} -> {lag}"
            );
            prev_lag = lag;
        }
    }

    #[test]
    fn determinismo_negativos_continuidad_y_extremos() {
        let cfg = Regional::default();
        let seed = 123;

        // Tick 0 con posición adelantada produce tiempo efectivo negativo continuo.
        let neg_eff = local_tick(&cfg.motion, seed, 0, [2_000, 1_000]);
        assert!(
            neg_eff < 0,
            "el desfase adelantado en tick=0 debe ser negativo: {neg_eff}"
        );
        let f_a = sample(
            &cfg,
            seed,
            0,
            [2_000, 1_000],
            TEMPERATE_T,
            HUMID_H,
            SEA_Y_I32,
        );
        let f_b = sample(
            &cfg,
            seed,
            0,
            [2_000, 1_000],
            TEMPERATE_T,
            HUMID_H,
            SEA_Y_I32,
        );
        assert_eq!(f_a, f_b, "el muestreo debe ser determinista");
        assert_front_in_bounds(f_a, "tick=0 negativo");

        // Continuidad alrededor de 0 y de fronteras de celda del ruido (±width_blocks).
        for base in [-3_200i32, 0, 3_200] {
            let mut prev_x = time_lag_ticks(&cfg.motion, seed, [base - 8, -1_600]);
            let mut prev_z = time_lag_ticks(&cfg.motion, seed, [-1_600, base - 8]);
            for delta in -7..=8i32 {
                let cur_x = time_lag_ticks(&cfg.motion, seed, [base + delta, -1_600]);
                let cur_z = time_lag_ticks(&cfg.motion, seed, [-1_600, base + delta]);
                assert!(
                    (cur_x - prev_x).abs() <= 12,
                    "discontinuidad en X={}: {prev_x} -> {cur_x}",
                    base + delta
                );
                assert!(
                    (cur_z - prev_z).abs() <= 12,
                    "discontinuidad en Z={}: {prev_z} -> {cur_z}",
                    base + delta
                );
                prev_x = cur_x;
                prev_z = cur_z;
            }
        }

        // Acotamiento de speed_cm_s en 25..=10_000.
        let at = [1_234, -567];
        for (raw, clamped) in [(0, 25), (24, 25), (10_001, 10_000), (u32::MAX, 10_000)] {
            let m_raw = Motion {
                speed_cm_s: raw,
                ..cfg.motion
            };
            let m_clamped = Motion {
                speed_cm_s: clamped,
                ..cfg.motion
            };
            assert_eq!(
                time_lag_ticks(&m_raw, seed, at),
                time_lag_ticks(&m_clamped, seed, at),
                "speed_cm_s={raw} debe acotarse a {clamped}"
            );
        }

        // Coordenadas, ticks y parámetros extremos sin pánicos ni desbordamientos.
        for tick in [0, 1, u64::MAX - 1, u64::MAX] {
            for pos in [
                [i32::MIN, i32::MIN],
                [i32::MIN, i32::MAX],
                [i32::MAX, i32::MIN],
                [i32::MAX, i32::MAX],
                [-10_000, -10_000],
            ] {
                for (speed_cm_s, width_blocks, bearing_deg) in
                    [(0, 0, 0), (25, 1, u16::MAX), (10_000, u32::MAX, 385)]
                {
                    let ext_cfg = Regional {
                        calendar: cfg.calendar,
                        motion: Motion {
                            speed_cm_s,
                            bearing_deg,
                            width_blocks,
                        },
                    };
                    let front = sample(&ext_cfg, seed, tick, pos, TEMPERATE_T, HUMID_H, SEA_Y_I32);
                    assert_front_in_bounds(
                        front,
                        &format!("tick={tick} pos={pos:?} motion={:?}", ext_cfg.motion),
                    );
                }
            }
        }
    }

    #[test]
    fn rayos_conservan_tiempo_fisico_y_biomas_son_locales() {
        let cfg = Regional {
            calendar: super::super::calendar::Calendar::default(),
            motion: Motion {
                speed_cm_s: 400,
                bearing_deg: 0,
                width_blocks: 0,
            },
        };
        let cycle_ticks = u64::from(cfg.calendar.cycle_days) * cfg.calendar.day_ticks;
        assert!(cycle_ticks > 0);

        let mut verified_flash = false;
        let mut verified_biomes = false;

        'search: for seed in 0..8u64 {
            for tick in (0..cycle_ticks).step_by(60) {
                let origin = sample(&cfg, seed, tick, [0, 0], TEMPERATE_T, HUMID_H, SEA_Y_I32);
                if origin.precipitation > 0.5 && !verified_biomes {
                    let cold = sample(&cfg, seed, tick, [0, 0], TUNDRA_T, HUMID_H, SEA_Y_I32);
                    let arid = sample(&cfg, seed, tick, [0, 0], TEMPERATE_T, DESERT_H, SEA_Y_I32);
                    assert_eq!(cold.snow, 1.0, "el frío local debe producir nieve");
                    assert_eq!(arid.precipitation, 0.0, "el clima árido debe evitar lluvia");
                    verified_biomes = true;
                }
                if origin.storm >= 0.25 && !verified_flash {
                    for t in tick..tick.saturating_add(600) {
                        // Con `bearing = 0`, `width = 0` y `speed = 400`, `[4, 0]` desfasa -20 ticks.
                        let shifted_at = [4, 0];
                        let eff = local_tick(&cfg.motion, seed, t, shifted_at);
                        let shifted =
                            sample(&cfg, seed, t, shifted_at, TEMPERATE_T, HUMID_H, SEA_Y_I32);
                        assert_ne!(eff, i128::from(t));
                        assert_eq!(
                            shifted.flash,
                            super::super::storm_flash(seed, t, shifted.storm),
                            "flash debe depender del tick físico {t}"
                        );
                        if shifted.storm >= 0.25 && shifted.flash > 0.0 {
                            let wrong_flash =
                                super::super::storm_flash(seed, eff.max(0) as u64, shifted.storm);
                            assert_ne!(
                                shifted.flash, wrong_flash,
                                "el pulso en tick físico {t} no debe coincidir con el tick desfasado {eff}"
                            );
                            verified_flash = true;
                            if verified_biomes {
                                break 'search;
                            }
                            break;
                        }
                    }
                }
            }
        }
        assert!(
            verified_biomes,
            "no se encontró precipitación en el ciclo para comprobar biomas"
        );
        assert!(
            verified_flash,
            "no se encontró destello en tormenta para verificar tiempo físico"
        );
    }

    #[test]
    fn lag_precalculado_y_sample_with_lag_equivalen_a_sample() {
        let positions = [
            [0, 0],
            [-128, -256],
            [128, 0],
            [2_048, -1_536],
            [i32::MIN, i32::MAX],
            [i32::MAX, i32::MIN],
        ];
        let motions = [
            Motion::default(),
            Motion {
                speed_cm_s: 0,
                bearing_deg: 0,
                width_blocks: 0,
            },
            Motion {
                speed_cm_s: 10_000,
                bearing_deg: 90,
                width_blocks: 1,
            },
            Motion {
                speed_cm_s: u32::MAX,
                bearing_deg: 385,
                width_blocks: u32::MAX,
            },
        ];
        for seed in [0, 42, u64::MAX] {
            for motion in motions {
                let cfg = Regional {
                    calendar: super::super::calendar::Calendar::default(),
                    motion,
                };
                let lag = Lag::new(&cfg.motion, seed);
                let expected_tpb = (CM_PER_BLOCK * TICK_HZ)
                    / f64::from(motion.speed_cm_s.clamp(MIN_SPEED_CM_S, MAX_SPEED_CM_S));
                assert_eq!(lag.ticks_per_block(), expected_tpb);
                for at in positions {
                    let cached_lag = lag.ticks(at);
                    assert_eq!(
                        cached_lag,
                        time_lag_ticks(&cfg.motion, seed, at),
                        "seed={seed} motion={motion:?} at={at:?}"
                    );
                    for (tick, temp, hum) in [
                        (0, TEMPERATE_T, HUMID_H),
                        (12_345, TUNDRA_T, HUMID_H),
                        (u64::MAX, TEMPERATE_T, DESERT_H),
                    ] {
                        let expected = sample(&cfg, seed, tick, at, temp, hum, SEA_Y_I32);
                        let got =
                            sample_with_lag(&cfg, seed, tick, cached_lag, temp, hum, SEA_Y_I32);
                        assert_eq!(
                            got, expected,
                            "seed={seed} motion={motion:?} at={at:?} tick={tick}"
                        );
                    }
                }
            }
        }

        // Verifica preservación exacta de la hora física de relámpagos con desfase no nulo.
        let cfg = Regional {
            calendar: super::super::calendar::Calendar::default(),
            motion: Motion {
                speed_cm_s: 400,
                bearing_deg: 0,
                width_blocks: 0,
            },
        };
        let lag = Lag::new(&cfg.motion, 0);
        let at = [256, 0];
        let lag_at = lag.ticks(at);
        assert_ne!(lag_at, 0);
        let cycle_ticks = u64::from(cfg.calendar.cycle_days) * cfg.calendar.day_ticks;
        let mut saw_flash = false;
        'search: for seed in 0..8u64 {
            let seeded_lag = Lag::new(&cfg.motion, seed).ticks(at);
            for tick in (0..cycle_ticks).step_by(60) {
                let probe = sample(&cfg, seed, tick, at, TEMPERATE_T, HUMID_H, SEA_Y_I32);
                if probe.storm >= 0.25 {
                    for t in tick..tick.saturating_add(600) {
                        let expected = sample(&cfg, seed, t, at, TEMPERATE_T, HUMID_H, SEA_Y_I32);
                        if expected.flash > 0.0 {
                            let got = sample_with_lag(
                                &cfg,
                                seed,
                                t,
                                seeded_lag,
                                TEMPERATE_T,
                                HUMID_H,
                                SEA_Y_I32,
                            );
                            assert_eq!(got, expected);
                            assert_eq!(got.flash, super::super::storm_flash(seed, t, got.storm));
                            saw_flash = true;
                            break 'search;
                        }
                    }
                }
            }
        }
        assert!(
            saw_flash,
            "no se encontró destello para verificar sample_with_lag"
        );
    }
}
