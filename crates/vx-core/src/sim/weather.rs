//! Clima mínimo de la fase A de las nubes (ADR-010): viento y cobertura deterministas.
//!
//! Todo es una función **cerrada** de `(semilla, tick)`: no hay acumulador que guardar ni
//! que sincronizar por red, y evaluar el tick 10 o el tick 10¹⁸ cuesta lo mismo. Las
//! posiciones se calculan en enteros Q16.16 (1 bloque = 65 536 unidades) y solo al final
//! se pasan a `f32`, ya reducidas al periodo del mapa de clima (AGENTS §9).
//!
//! La deriva de las nubes es la integral del viento:
//!
//! ```text
//! P(t) = v0 · t + A1 · s(t / T1 + φ1) + A2 · s(t / T2 + φ2)
//! ```
//!
//! donde `s` es una onda periódica de parábolas (forma de seno, derivada continua). La
//! velocidad instantánea es `P(t + 1) − P(t)`: la dirección gira despacio y hay rachas y
//! calmas en escalas de minutos.
//!
//! La spec de agua y clima (§5.1) define además lluvia, trueno y sus temporizadores; llegan
//! con la fase F3 y reutilizarán [`Weather::coverage`].

pub mod front;

use crate::tex::noise::splitmix64;

/// Unidades Q16.16 por bloque.
pub const Q16: i64 = 1 << 16;
/// Periodos del mapa de clima en bloques: la lectura base y la segunda lectura rotada.
/// Deben coincidir con `vx_render::clouds::LAYER_PERIODS` (lo fija un test del juego).
pub const LAYER_PERIODS: [i64; 2] = [4096, 2531];
/// Rotación de la segunda lectura en Q16 (37°: coseno y seno).
pub const LAYER_ROTATION_Q16: [i64; 2] = [52_339, 39_441];

/// Periodos de los dos armónicos del viento, en ticks (15 min y ≈ 6 min a 20 Hz).
const WIND_PERIODS: [u64; 2] = [18_000, 7_321];
/// Amplitud de los armónicos de posición, en bloques.
const WIND_AMPLITUDES: [i64; 2] = [300, 120];
/// Velocidad base de la deriva en Q16 bloques por tick: de 0,20 a 0,40 (4–8 m/s).
const BASE_SPEED_Q16: [i64; 2] = [13_107, 26_214];
/// Periodos de los armónicos de la cobertura, en ticks (20 min y ≈ 9 min).
const COVERAGE_PERIODS: [u64; 2] = [24_000, 11_113];
/// Cobertura media por semilla (0..=255) y amplitud de cada armónico.
const COVERAGE_BASE: [i64; 2] = [110, 150];
const COVERAGE_AMPLITUDES: [i64; 2] = [40, 20];

/// Dieciséis direcciones de la deriva base, en Q16 (vectores unitarios a pasos de 22,5°).
const DIRECTIONS_Q16: [[i64; 2]; 16] = [
    [65_536, 0],
    [60_547, 25_080],
    [46_341, 46_341],
    [25_080, 60_547],
    [0, 65_536],
    [-25_080, 60_547],
    [-46_341, 46_341],
    [-60_547, 25_080],
    [-65_536, 0],
    [-60_547, -25_080],
    [-46_341, -46_341],
    [-25_080, -60_547],
    [0, -65_536],
    [25_080, -60_547],
    [46_341, -46_341],
    [60_547, -25_080],
];

/// Estado de clima derivado de la semilla del mundo. Es `Copy` y no guarda nada del tiempo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Weather {
    velocity_q16: [i64; 2],
    phases: [[u64; 2]; 2],
    coverage_base: i64,
    coverage_phases: [u64; 2],
}

impl Weather {
    /// Fija dirección, velocidad, fases y cobertura media a partir de la semilla.
    pub fn new(seed: u64) -> Self {
        let mut state = seed ^ 0x6e75_6265_735f_4131; // «nubes_A1»
        let mut next = || {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            splitmix64(state)
        };
        let direction = DIRECTIONS_Q16[(next() >> 60) as usize];
        let speed = lerp_u16(BASE_SPEED_Q16, next());
        let velocity_q16 = direction.map(|axis| axis * speed / Q16);
        let phases = [
            [next() & 0xffff, next() & 0xffff],
            [next() & 0xffff, next() & 0xffff],
        ];
        let coverage_base = lerp_u16(COVERAGE_BASE, next());
        let coverage_phases = [next() & 0xffff, next() & 0xffff];
        Self {
            velocity_q16,
            phases,
            coverage_base,
            coverage_phases,
        }
    }

    /// Deriva acumulada en Q16 sin envolver (`i128`: no desborda en ningún `u64`).
    fn drift_q16(&self, tick: u64) -> [i128; 2] {
        std::array::from_fn(|axis| {
            let linear = i128::from(self.velocity_q16[axis]) * i128::from(tick);
            let meander: i128 = (0..2)
                .map(|k| {
                    let wave = wave_q31(tick, WIND_PERIODS[k], self.phases[axis][k]);
                    (i128::from(WIND_AMPLITUDES[k] * Q16) * i128::from(wave)) >> 31
                })
                .sum();
            linear + meander
        })
    }

    /// Desplazamiento de la capa `layer` (0 = base, 1 = rotada) en Q16, ya envuelto a
    /// `[0, periodo · Q16)`.
    pub fn layer_offset_q16(&self, tick: u64, layer: usize) -> [i64; 2] {
        let [x, z] = self.drift_q16(tick);
        let [x, z] = if layer == 0 {
            [x, z]
        } else {
            let [c, s] = LAYER_ROTATION_Q16.map(i128::from);
            [(x * c - z * s) >> 16, (x * s + z * c) >> 16]
        };
        let period = i128::from(LAYER_PERIODS[layer.min(1)] * Q16);
        [x, z].map(|value| value.rem_euclid(period) as i64)
    }

    /// Desplazamiento de las dos capas en fracciones de su periodo (`[0, 1)`), con
    /// `alpha ∈ [0, 1]` entre `tick` y `tick + 1`. Devuelve `[x0, z0, x1, z1]`.
    ///
    /// La interpolación toma el camino corto del toro, así que no salta al dar la vuelta.
    pub fn layer_offsets_uv(&self, tick: u64, alpha: f32) -> [f32; 4] {
        let alpha = if alpha.is_finite() {
            f64::from(alpha.clamp(0.0, 1.0))
        } else {
            0.0
        };
        let mut out = [0.0; 4];
        for layer in 0..2 {
            let period = LAYER_PERIODS[layer] * Q16;
            let now = self.layer_offset_q16(tick, layer);
            let next = self.layer_offset_q16(tick.saturating_add(1), layer);
            for axis in 0..2 {
                let delta = wrap_signed(next[axis] - now[axis], period);
                let position = (now[axis] as f64 + delta as f64 * alpha).rem_euclid(period as f64);
                out[layer * 2 + axis] = (position / period as f64) as f32;
            }
        }
        out
    }

    /// Velocidad del viento en Q16 bloques por tick (`[x, z]`): la derivada discreta de la
    /// deriva. La lluvia de F3 la usará para inclinar las gotas.
    pub fn velocity_q16(&self, tick: u64) -> [i64; 2] {
        let now = self.drift_q16(tick);
        let next = self.drift_q16(tick.saturating_add(1));
        [0, 1].map(|axis| (next[axis] - now[axis]) as i64)
    }

    /// Cobertura de nubes en `0..=255` (0 = despejado). Cambia despacio con dos armónicos.
    pub fn coverage(&self, tick: u64) -> u8 {
        let wave: i64 = (0..2)
            .map(|k| {
                let wave = wave_q31(tick, COVERAGE_PERIODS[k], self.coverage_phases[k]);
                ((i128::from(COVERAGE_AMPLITUDES[k]) * i128::from(wave)) >> 31) as i64
            })
            .sum();
        (self.coverage_base + wave).clamp(0, 255) as u8
    }
}

/// Interpola `[lo, hi]` con los 16 bits altos de un hash.
fn lerp_u16([lo, hi]: [i64; 2], hash: u64) -> i64 {
    lo + (hi - lo) * (hash >> 48) as i64 / 0xffff
}

/// Escala de [`wave_q31`]: la onda vale `±WAVE_ONE` en sus extremos.
const WAVE_ONE: i64 = 1 << 31;

/// Onda periódica de periodo `period` ticks y fase `phase` (en 1/65 536 de periodo), con
/// valores en `[-2³¹, 2³¹]`. Cada medio periodo es una parábola, así que la derivada es
/// continua (como un seno, sin `sin` ni tablas). La fase interna tiene 32 bits para que el
/// redondeo no meta tirones en la velocidad.
fn wave_q31(tick: u64, period: u64, phase: u64) -> i64 {
    let position = (u128::from(tick % period) << 32) / u128::from(period);
    let fraction = (position as u64 + (phase << 16)) & 0xffff_ffff;
    let half = (fraction & 0x7fff_ffff) as i128; // dentro del medio periodo
    let bump = (4 * half * (i128::from(WAVE_ONE) - half)) >> 31; // 0..=2³¹
    let value = bump as i64;
    if fraction < 0x8000_0000 {
        value
    } else {
        -value
    }
}

/// Lleva una diferencia de posiciones al intervalo `(-periodo/2, periodo/2]`.
fn wrap_signed(delta: i64, period: i64) -> i64 {
    let wrapped = delta.rem_euclid(period);
    if wrapped > period / 2 {
        wrapped - period
    } else {
        wrapped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn misma_semilla_y_tick_dan_el_mismo_clima() {
        let a = Weather::new(20_261_027);
        let b = Weather::new(20_261_027);
        for tick in [0, 1, 19, 7_321, 1_000_000, u64::MAX / 3] {
            assert_eq!(a.layer_offset_q16(tick, 0), b.layer_offset_q16(tick, 0));
            assert_eq!(a.layer_offset_q16(tick, 1), b.layer_offset_q16(tick, 1));
            assert_eq!(a.coverage(tick), b.coverage(tick));
        }
        assert_ne!(Weather::new(1), Weather::new(2));
    }

    #[test]
    fn los_desplazamientos_quedan_dentro_del_periodo() {
        let weather = Weather::new(7);
        for tick in [0, 5, 123_456, u64::MAX - 1, u64::MAX] {
            for (layer, blocks) in LAYER_PERIODS.iter().enumerate() {
                let period = blocks * Q16;
                for value in weather.layer_offset_q16(tick, layer) {
                    assert!((0..period).contains(&value), "{tick} capa {layer}: {value}");
                }
            }
            for value in weather.layer_offsets_uv(tick, 0.5) {
                assert!((0.0..1.0).contains(&value), "{tick}: {value}");
            }
        }
    }

    #[test]
    fn el_viento_es_suave_y_acotado() {
        // A 20 Hz, 30 m/s son 1,5 bloques por tick: la spec (§5.1) no pasa de ahí.
        let limit = 3 * Q16 / 2;
        for seed in 0..32 {
            let weather = Weather::new(seed);
            let mut previous = weather.velocity_q16(0);
            for tick in (0..40_000).step_by(37) {
                let velocity = weather.velocity_q16(tick);
                let following = weather.velocity_q16(tick + 1);
                for (now, next) in velocity.iter().zip(following) {
                    assert!(now.abs() <= limit, "semilla {seed} tick {tick}");
                    // Sin saltos: la velocidad cambia poco de un tick al siguiente.
                    let step = next - now;
                    assert!(step.abs() <= 64, "salto de {step} en el tick {tick}");
                }
                previous = velocity;
            }
            assert!(previous != [0, 0]);
        }
    }

    #[test]
    fn la_interpolacion_no_salta_al_dar_la_vuelta_al_periodo() {
        let weather = Weather::new(99);
        let mut last = weather.layer_offsets_uv(0, 0.0);
        for tick in 0..40_000u64 {
            for alpha in [0.25, 0.5, 0.75, 1.0] {
                let now = weather.layer_offsets_uv(tick, alpha);
                for (a, b) in now.iter().zip(last) {
                    let mut delta = (a - b).abs();
                    delta = delta.min(1.0 - delta); // distancia en el toro
                    assert!(delta < 1.0e-3, "tick {tick}: {b} → {a}");
                }
                last = now;
            }
        }
    }

    #[test]
    fn la_cobertura_cambia_despacio_y_no_se_sale_del_rango() {
        for seed in 0..32 {
            let weather = Weather::new(seed);
            let values: Vec<u8> = (0..48_000)
                .step_by(100)
                .map(|t| weather.coverage(t))
                .collect();
            assert!(
                values.iter().all(|&v| (40..=220).contains(&v)),
                "semilla {seed}"
            );
            assert!(values.windows(2).all(|w| w[0].abs_diff(w[1]) <= 4));
            assert!(values.iter().max() != values.iter().min());
        }
    }

    #[test]
    fn la_onda_es_continua_y_simetrica() {
        assert_eq!(wave_q31(0, 1000, 0), 0);
        assert_eq!(wave_q31(250, 1000, 0), WAVE_ONE);
        assert_eq!(wave_q31(750, 1000, 0), -WAVE_ONE);
        // Pendiente máxima de la parábola: 8 · 2³¹ por periodo.
        for tick in 0..2000 {
            let step = wave_q31(tick + 1, 1000, 0) - wave_q31(tick, 1000, 0);
            assert!(
                step.abs() <= 8 * WAVE_ONE / 1000 + 16,
                "tick {tick}: {step}"
            );
        }
    }
}
