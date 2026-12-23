//! Calendario meteorológico determinista de ciclos largos para el frente clásico.
//!
//! Organiza el tiempo en ciclos de `cycle_days` días con días totalmente despejados,
//! días con lluvia prolongada (y tormenta opcional centrada) y días normales que
//! conservan la baraja de `super::regime_at_slot`. Toda consulta es una función pura
//! de `(seed, tick, config)` sin estado ni asignaciones en memoria, con soporte para
//! ticks negativos (desfase espacial o temporal) y entradas extremas sin pánico.

use super::{
    blend_high, lerp, regime, regime_at_slot, smoothstep01, Regime, WeatherKind, BLOCK_LEN,
    FRONT_HOLD_TICKS, FRONT_SLOT_TICKS, FRONT_TRANSITION_TICKS, SPLITMIX_STEP,
};
use crate::sim::daytime::{DAY_LENGTH_RANGE, DAY_TICKS, TICKS_PER_REAL_MINUTE};
use crate::tex::noise::splitmix64;

/// Límite mínimo de duración de ciclo (días).
const MIN_CYCLE_DAYS: u32 = 1;
/// Límite máximo de duración de ciclo (días).
const MAX_CYCLE_DAYS: u32 = 32;
/// Límite mínimo de duración del día (1 minuto real a 20 Hz).
const MIN_DAY_TICKS: u64 = DAY_LENGTH_RANGE.0 * TICKS_PER_REAL_MINUTE;
/// Límite máximo de duración del día (240 minutos reales a 20 Hz).
const MAX_DAY_TICKS: u64 = DAY_LENGTH_RANGE.1 * TICKS_PER_REAL_MINUTE;

/// Sal de dominio para barajar los días de cada ciclo («calendar»).
const CALENDAR_SALT: u64 = 0x6361_6c65_6e64_6172;
/// Sal de dominio para mezclar la mitad alta de índices `i128` («high_i12»).
const HIGH_WORD_SALT: u64 = 0x6869_6768_5f69_3132;

const FRONT_SLOT_TICKS_I128: i128 = FRONT_SLOT_TICKS as i128;
const BLOCK_LEN_I128: i128 = BLOCK_LEN as i128;

/// Configuración del calendario de ciclos largos para el clima clásico.
///
/// Rangos efectivos (acotados sin pánico al evaluar [`pattern`]):
/// - `day_ticks`: `1..=240` minutos reales (`1 200..=288 000` ticks a 20 Hz).
/// - `cycle_days`: `1..=32`.
/// - `clear_days + wet_days <= cycle_days`.
/// - `rain_ticks <= day_ticks`.
/// - `storm_ticks <= rain_ticks` (`0` desactiva la tormenta dentro de la lluvia prolongada).
/// - `transition_ticks`: `1..=day_ticks / 2`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Calendar {
    /// Duración de un día completo en ticks.
    pub day_ticks: u64,
    /// Número de días por ciclo barajado.
    pub cycle_days: u32,
    /// Días totalmente despejados por ciclo.
    pub clear_days: u32,
    /// Días con ventana de lluvia prolongada por ciclo.
    pub wet_days: u32,
    /// Duración continua de la lluvia en cada día lluvioso (en ticks).
    pub rain_ticks: u64,
    /// Duración de las transiciones suaves entre regímenes (en ticks).
    pub transition_ticks: u64,
    /// Duración de la tormenta centrada dentro de la lluvia prolongada (`0` la apaga).
    pub storm_ticks: u64,
}

impl Default for Calendar {
    fn default() -> Self {
        Self {
            day_ticks: DAY_TICKS,
            cycle_days: 5,
            clear_days: 1,
            wet_days: 1,
            rain_ticks: 15 * TICKS_PER_REAL_MINUTE,
            transition_ticks: FRONT_TRANSITION_TICKS,
            storm_ticks: 2 * TICKS_PER_REAL_MINUTE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DayKind {
    Normal,
    Clear,
    Wet,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FeatureKind {
    Clear,
    Rain,
    Storm,
}

impl FeatureKind {
    fn regime(self) -> Regime {
        match self {
            Self::Clear => regime(WeatherKind::Clear),
            Self::Rain => regime(WeatherKind::Rain),
            Self::Storm => regime(WeatherKind::Storm),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Feature {
    /// Inicio del tramo plano relativo al comienzo del día consultado (`d = 0`).
    start: i64,
    /// Fin exclusivo del tramo plano relativo al comienzo del día consultado (`d = 0`).
    end: i64,
    kind: FeatureKind,
    /// Meseta de tormenta centrada relativa al comienzo del día consultado (`d = 0`),
    /// presente solo cuando cabe con `transition_ticks` de margen a cada lado.
    storm: Option<(i64, i64)>,
}

/// Devuelve `(prev, next, t)` para `(seed, tick)` según el calendario `config`.
///
/// `t` es el parámetro lineal en `[0, 1]` previo a `smoothstep01`. Acepta ticks
/// negativos y configuraciones extremas sin pánico ni asignaciones.
pub(super) fn pattern(seed: u64, tick: i128, config: &Calendar) -> (Regime, Regime, f64) {
    let cfg = sanitize(config);
    let day_ticks = cfg.day_ticks as i64;
    let t = cfg.transition_ticks as i64;
    let day_ticks_i128 = i128::from(cfg.day_ticks);
    let day = tick.div_euclid(day_ticks_i128);
    let pos = tick.rem_euclid(day_ticks_i128) as i64;
    let cur = feature_of_day(seed, day, 0, &cfg);

    if let Some(cur) = cur {
        if cur.kind == FeatureKind::Clear {
            if pos < t {
                if let Some(prev) = feature_of_day(seed, day - 1, -1, &cfg) {
                    if prev.kind != FeatureKind::Clear && prev.end + t > cur.start {
                        return eval_between(seed, tick, pos, t, Some(prev), Some(cur));
                    }
                }
            } else if pos >= day_ticks - t {
                if let Some(next) = feature_of_day(seed, day + 1, 1, &cfg) {
                    if next.kind != FeatureKind::Clear && next.start - t < cur.end {
                        return eval_between(seed, tick, pos, t, Some(cur), Some(next));
                    }
                }
            }
            let clear = FeatureKind::Clear.regime();
            return (clear, clear, 0.0);
        }
        if pos < cur.start {
            let prev = feature_of_day(seed, day - 1, -1, &cfg);
            return eval_between(seed, tick, pos, t, prev, Some(cur));
        }
        if pos < cur.end {
            return eval_feature(cur, pos, t);
        }
        let next = feature_of_day(seed, day + 1, 1, &cfg);
        return eval_between(seed, tick, pos, t, Some(cur), next);
    }

    // En un día normal, los vecinos están separados al menos por `day_ticks >= 2 * t`,
    // así que solo pueden influir en las franjas de transición de cada extremo.
    if pos < t {
        let prev = feature_of_day(seed, day - 1, -1, &cfg);
        return eval_between(seed, tick, pos, t, prev, None);
    }
    if pos >= day_ticks - t {
        let next = feature_of_day(seed, day + 1, 1, &cfg);
        return eval_between(seed, tick, pos, t, None, next);
    }
    normal_pattern(seed, tick)
}

/// Devuelve las duraciones efectivas del calendario, incluidas las rampas recortadas
/// para dejar espacio a los días despejados. El mapa y la simulación comparten estos límites.
#[must_use]
pub fn sanitize(config: &Calendar) -> Calendar {
    let day_ticks = config.day_ticks.clamp(MIN_DAY_TICKS, MAX_DAY_TICKS);
    let cycle_days = config.cycle_days.clamp(MIN_CYCLE_DAYS, MAX_CYCLE_DAYS);
    let clear_days = config.clear_days.min(cycle_days);
    let wet_days = config.wet_days.min(cycle_days - clear_days);
    let mut transition_ticks = config.transition_ticks.clamp(1, day_ticks / 2);
    let mut rain_ticks = config.rain_ticks.min(day_ticks);
    // Si no hay dos jornadas normales que separen sol y lluvia, las rampas
    // deben caber dentro del día húmedo. Nunca invadir el día de cielo limpio.
    if clear_days > 0 && wet_days > 0 && cycle_days - clear_days - wet_days < 2 {
        // Ocho segundos como máximo para cada rampa forzada en un día corto.
        let reserve = transition_ticks.min(8 * super::TICK_HZ);
        rain_ticks = rain_ticks.min(day_ticks - 2 * reserve);
        transition_ticks = transition_ticks.min((day_ticks - rain_ticks) / 2);
    }
    let storm_ticks = config.storm_ticks.min(rain_ticks);
    Calendar {
        day_ticks,
        cycle_days,
        clear_days,
        wet_days,
        rain_ticks,
        transition_ticks,
        storm_ticks,
    }
}

/// Mezcla `i128` en `u64` preservando exactamente el rango `0..=u64::MAX`.
fn fold_i128(value: i128) -> u64 {
    let bits = value as u128;
    let lo = bits as u64;
    let hi = (bits >> 64) as u64;
    if hi == 0 {
        lo
    } else {
        lo ^ splitmix64(hi ^ HIGH_WORD_SALT)
    }
}

/// Determina el tipo de día dentro de su ciclo de forma determinista y sin asignaciones.
fn day_kind(seed: u64, day: i128, cfg: &Calendar) -> DayKind {
    let cycle_len = cfg.cycle_days as usize;
    let cycle = day.div_euclid(i128::from(cfg.cycle_days));
    let index = day.rem_euclid(i128::from(cfg.cycle_days)) as usize;
    let clear = cfg.clear_days as usize;
    let wet = cfg.wet_days as usize;
    let normal = cycle_len - clear - wet;

    if clear == cycle_len {
        return DayKind::Clear;
    }
    if wet == cycle_len {
        return DayKind::Wet;
    }
    if normal == cycle_len {
        return DayKind::Normal;
    }

    let mut state = seed ^ CALENDAR_SALT ^ fold_i128(cycle).wrapping_mul(SPLITMIX_STEP);

    // Si la lluvia con sus dos transiciones excede el día y hay al menos dos días normales,
    // separamos los bloques despejado y húmedo (y dejamos el índice 0 normal) para aislarlos
    // incluso entre ciclos consecutivos.
    if clear > 0
        && wet > 0
        && cfg.rain_ticks + 2 * cfg.transition_ticks > cfg.day_ticks
        && normal >= 2
    {
        let extra = normal - 2;
        state = state.wrapping_add(SPLITMIX_STEP);
        let lead_extra = (splitmix64(state) % (extra as u64 + 1)) as usize;
        let rem_extra = extra - lead_extra;
        state = state.wrapping_add(SPLITMIX_STEP);
        let mid_extra = (splitmix64(state) % (rem_extra as u64 + 1)) as usize;

        let lead = 1 + lead_extra;
        let clear_end = lead + clear;
        let wet_start = clear_end + 1 + mid_extra;
        let wet_end = wet_start + wet;
        return if index >= lead && index < clear_end {
            DayKind::Clear
        } else if index >= wet_start && index < wet_end {
            DayKind::Wet
        } else {
            DayKind::Normal
        };
    }

    let mut days = [DayKind::Normal; MAX_CYCLE_DAYS as usize];
    for slot in days.iter_mut().take(clear) {
        *slot = DayKind::Clear;
    }
    for slot in days.iter_mut().skip(clear).take(wet) {
        *slot = DayKind::Wet;
    }
    for i in (1..cycle_len).rev() {
        state = state.wrapping_add(SPLITMIX_STEP);
        let j = (splitmix64(state) % (i as u64 + 1)) as usize;
        days.swap(i, j);
    }
    days[index]
}

/// Cota conservadora para omitir un mapa completo. En los márgenes del día
/// puede influir el régimen vecino, así que se mantiene el muestreo normal.
#[must_use]
pub fn clear_interval(seed: u64, first: i128, last: i128, config: &Calendar) -> bool {
    let cfg = sanitize(config);
    if first > last || cfg.clear_days == 0 {
        return false;
    }
    if cfg.clear_days == cfg.cycle_days {
        return true;
    }
    let length = i128::from(cfg.day_ticks);
    let margin = i128::from(cfg.transition_ticks);
    let day = first.div_euclid(length);
    day == last.div_euclid(length)
        && first.rem_euclid(length) >= margin
        && last.rem_euclid(length) < length - margin
        && day_kind(seed, day, &cfg) == DayKind::Clear
}

/// Construye la meseta fija (despejada o húmeda) de `day` en coordenadas relativas a `d = 0`.
fn feature_of_day(seed: u64, day: i128, rel_day: i64, cfg: &Calendar) -> Option<Feature> {
    let day_ticks = cfg.day_ticks as i64;
    let origin = rel_day * day_ticks;
    match day_kind(seed, day, cfg) {
        DayKind::Clear => Some(Feature {
            start: origin,
            end: origin + day_ticks,
            kind: FeatureKind::Clear,
            storm: None,
        }),
        DayKind::Wet if cfg.rain_ticks > 0 => {
            let rain_ticks = cfg.rain_ticks as i64;
            let t = cfg.transition_ticks as i64;
            // Intenta centrar en el mediodía de las horas de luz (1/4 del ciclo si fase 0 = alba),
            // manteniéndose dentro del día mientras quepan ambas transiciones.
            let rain_start = if rain_ticks + 2 * t <= day_ticks {
                (day_ticks / 4 - rain_ticks / 2).clamp(t, day_ticks - rain_ticks - t)
            } else {
                (day_ticks - rain_ticks) / 2
            };
            let start = origin + rain_start;
            let end = start + rain_ticks;
            let storm_ticks = cfg.storm_ticks as i64;
            let (kind, storm) = if storm_ticks == 0 {
                (FeatureKind::Rain, None)
            } else if rain_ticks >= storm_ticks + 2 * t {
                let storm_start = start + (rain_ticks - storm_ticks) / 2;
                (
                    FeatureKind::Rain,
                    Some((storm_start, storm_start + storm_ticks)),
                )
            } else {
                // Sin margen para bajar y subir suavemente, el tramo húmedo sostiene tormenta.
                (FeatureKind::Storm, None)
            };
            Some(Feature {
                start,
                end,
                kind,
                storm,
            })
        }
        DayKind::Normal | DayKind::Wet => None,
    }
}

/// Evalúa el interior de una meseta fija, incluida la tormenta centrada si la hay.
fn eval_feature(feature: Feature, pos: i64, t: i64) -> (Regime, Regime, f64) {
    if let Some((storm_start, storm_end)) = feature.storm {
        if pos >= storm_start - t && pos < storm_start {
            return (
                FeatureKind::Rain.regime(),
                FeatureKind::Storm.regime(),
                linear(pos, storm_start - t, t),
            );
        }
        if pos >= storm_start && pos < storm_end {
            let storm = FeatureKind::Storm.regime();
            return (storm, storm, 0.0);
        }
        if pos >= storm_end && pos < storm_end + t {
            return (
                FeatureKind::Storm.regime(),
                FeatureKind::Rain.regime(),
                linear(pos, storm_end, t),
            );
        }
    }
    let edge = feature.kind.regime();
    (edge, edge, 0.0)
}

/// Resuelve el hueco o la transición entre las mesetas vecinas `left` y `right`.
fn eval_between(
    seed: u64,
    tick: i128,
    pos: i64,
    t: i64,
    left: Option<Feature>,
    right: Option<Feature>,
) -> (Regime, Regime, f64) {
    let shift = |target_pos: i64| tick.saturating_add(i128::from(target_pos - pos));
    match (left, right) {
        (None, None) => normal_pattern(seed, tick),
        (Some(l), None) => {
            if pos < l.end + t {
                let to = collapse_normal(seed, shift(l.end + t));
                (l.kind.regime(), to, linear(pos, l.end, t))
            } else {
                normal_pattern(seed, tick)
            }
        }
        (None, Some(r)) => {
            let fade_start = r.start - t;
            if pos >= fade_start {
                let from = collapse_normal(seed, shift(fade_start));
                (from, r.kind.regime(), linear(pos, fade_start, t))
            } else {
                normal_pattern(seed, tick)
            }
        }
        (Some(l), Some(r)) => {
            let gap = r.start - l.end;
            if l.kind == r.kind && l.kind != FeatureKind::Clear && gap > 1 && gap <= 2 * t {
                // Dos jornadas húmedas contiguas conservan sus propias ventanas,
                // con un intervalo cubierto que une suavemente las dos lluvias.
                let mid = l.end + gap / 2;
                let cloudy = regime(WeatherKind::Overcast);
                return if pos < mid {
                    (l.kind.regime(), cloudy, linear(pos, l.end, mid - l.end))
                } else {
                    (cloudy, r.kind.regime(), linear(pos, mid, r.start - mid))
                };
            }
            if gap >= 2 * t {
                if pos < l.end + t {
                    let to = collapse_normal(seed, shift(l.end + t));
                    (l.kind.regime(), to, linear(pos, l.end, t))
                } else if pos >= r.start - t {
                    let fade_start = r.start - t;
                    let from = collapse_normal(seed, shift(fade_start));
                    (from, r.kind.regime(), linear(pos, fade_start, t))
                } else {
                    normal_pattern(seed, tick)
                }
            } else if l.kind == r.kind {
                let edge = l.kind.regime();
                (edge, edge, 0.0)
            } else if gap >= t {
                (l.kind.regime(), r.kind.regime(), linear(pos, l.end, gap))
            } else if l.kind == FeatureKind::Clear {
                let fade_start = r.start - t;
                if pos >= fade_start {
                    (l.kind.regime(), r.kind.regime(), linear(pos, fade_start, t))
                } else {
                    let clear = FeatureKind::Clear.regime();
                    (clear, clear, 0.0)
                }
            } else if pos < l.end + t {
                (l.kind.regime(), r.kind.regime(), linear(pos, l.end, t))
            } else {
                let clear = FeatureKind::Clear.regime();
                (clear, clear, 0.0)
            }
        }
    }
}

/// Patrón clásico original extendido a `i128` sin duplicar la baraja de `regime_at_slot`.
fn normal_pattern(seed: u64, tick: i128) -> (Regime, Regime, f64) {
    let slot = tick.div_euclid(FRONT_SLOT_TICKS_I128);
    let in_slot = tick.rem_euclid(FRONT_SLOT_TICKS_I128) as u64;
    let elapsed = in_slot.saturating_sub(FRONT_HOLD_TICKS);
    (
        regime_at_slot_i128(seed, slot),
        regime_at_slot_i128(seed, slot + 1),
        elapsed as f64 / FRONT_TRANSITION_TICKS as f64,
    )
}

/// Reutiliza `regime_at_slot` manteniendo coincidencia exacta en `0..=u64::MAX`.
fn regime_at_slot_i128(seed: u64, slot: i128) -> Regime {
    let block = slot.div_euclid(BLOCK_LEN_I128);
    let index = slot.rem_euclid(BLOCK_LEN_I128) as u64;
    let effective_seed = seed ^ fold_i128(block).wrapping_mul(SPLITMIX_STEP);
    regime_at_slot(effective_seed, index)
}

/// Compacta el patrón normal en un único régimen para enlazar sin salto con una transición.
fn collapse_normal(seed: u64, tick: i128) -> Regime {
    let (prev, next, t) = normal_pattern(seed, tick);
    let (high, high_y) = blend_high(prev, next, t);
    Regime {
        u: lerp(prev.u, next.u, smoothstep01(t)),
        high,
        high_y,
    }
}

/// Progreso lineal interior `(0, 1)` sobre `len` ticks para no duplicar las mesetas
/// en los extremos de la transición.
fn linear(pos: i64, start: i64, len: i64) -> f64 {
    if len <= 0 {
        return if pos >= start { 1.0 } else { 0.0 };
    }
    ((pos - start + 1) as f64 / (len + 1) as f64).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::weather::front::{ALTO_Y, CIRRUS_Y, U_CLEAR, U_RAIN, U_STORM};

    #[test]
    fn el_atajo_de_cielo_despejado_excluye_las_transiciones_y_dias_vecinos() {
        let cfg = sanitize(&Calendar {
            cycle_days: 3,
            clear_days: 1,
            wet_days: 1,
            day_ticks: 1200,
            transition_ticks: 40,
            ..Calendar::default()
        });
        let len = i128::from(cfg.day_ticks);
        let margin = i128::from(cfg.transition_ticks);
        let mut skipped = 0;
        for day in -6..6 {
            let start = day * len + margin;
            let end = (day + 1) * len - margin - 1;
            assert!(!clear_interval(42, start - 1, end, &cfg));
            assert!(!clear_interval(42, start, end + 1, &cfg));
            assert!(!clear_interval(42, start, end + len, &cfg));
            if clear_interval(42, start, end, &cfg) {
                skipped += 1;
                for tick in start..=end {
                    let (u, high, _, _) = eval(42, tick, &cfg);
                    assert_eq!((u, high), (U_CLEAR, 0.0));
                }
            }
        }
        assert_eq!(skipped, 4);
    }

    fn eval(seed: u64, tick: i128, cfg: &Calendar) -> (f64, f64, f64, f64) {
        let (prev, next, t) = pattern(seed, tick, cfg);
        assert!(t.is_finite() && (0.0..=1.0).contains(&t), "t={t}");
        let u = lerp(prev.u, next.u, smoothstep01(t));
        let (high, high_y) = blend_high(prev, next, t);
        assert!(u.is_finite() && (0.0..=1.0).contains(&u), "u={u}");
        assert!(
            high.is_finite() && (0.0..=1.0).contains(&high),
            "high={high}"
        );
        assert!(
            high_y.is_finite() && (ALTO_Y..=CIRRUS_Y).contains(&high_y),
            "high_y={high_y}"
        );
        (u, high, high_y, t)
    }

    fn assert_continuous_range(seed: u64, start: i128, end: i128, cfg: &Calendar, max_step: f64) {
        let mut prev = eval(seed, start, cfg);
        for tick in (start + 1)..=end {
            let cur = eval(seed, tick, cfg);
            assert!(
                (cur.0 - prev.0).abs() <= max_step,
                "salto de u en tick={tick}: {} -> {} (cfg={cfg:?})",
                prev.0,
                cur.0
            );
            assert!(
                (cur.1 - prev.1).abs() <= max_step,
                "salto de high en tick={tick}: {} -> {} (cfg={cfg:?})",
                prev.1,
                cur.1
            );
            if prev.1 > 1.0e-4 && cur.1 > 1.0e-4 {
                assert!(
                    (cur.2 - prev.2).abs() < 1.0e-3,
                    "salto de high_y en tick={tick}: {} -> {} (cfg={cfg:?})",
                    prev.2,
                    cur.2
                );
            }
            prev = cur;
        }
    }

    #[test]
    fn valores_por_defecto_coinciden_con_el_diseno() {
        let cfg = Calendar::default();
        assert_eq!(cfg.day_ticks, 30_000);
        assert_eq!(cfg.cycle_days, 5);
        assert_eq!(cfg.clear_days, 1);
        assert_eq!(cfg.wet_days, 1);
        assert_eq!(cfg.rain_ticks, 18_000);
        assert_eq!(cfg.transition_ticks, 1_800);
        assert_eq!(cfg.storm_ticks, 2_400);
    }

    #[test]
    fn conteo_por_ciclo_y_determinismo_en_dias_positivos_y_negativos() {
        let cfg = Calendar::default();
        for seed in [0, 7, 42, 999] {
            for cycle in -4i128..4 {
                let mut clear = 0;
                let mut wet = 0;
                let mut normal = 0;
                for offset in 0..i128::from(cfg.cycle_days) {
                    let day = cycle * i128::from(cfg.cycle_days) + offset;
                    let kind = day_kind(seed, day, &cfg);
                    assert_eq!(kind, day_kind(seed, day, &cfg));
                    match kind {
                        DayKind::Clear => clear += 1,
                        DayKind::Wet => wet += 1,
                        DayKind::Normal => normal += 1,
                    }
                }
                assert_eq!(clear, cfg.clear_days, "seed={seed} cycle={cycle}");
                assert_eq!(wet, cfg.wet_days, "seed={seed} cycle={cycle}");
                assert_eq!(
                    normal,
                    cfg.cycle_days - cfg.clear_days - cfg.wet_days,
                    "seed={seed} cycle={cycle}"
                );
            }
        }
        let differs = (-10i128..10).any(|d| day_kind(1, d, &cfg) != day_kind(2, d, &cfg));
        assert!(differs, "semillas distintas deben variar los ciclos");
    }

    #[test]
    fn dias_despejados_son_sin_nubes_todo_el_dia_y_con_bordes_suaves() {
        let configs = [
            Calendar::default(),
            Calendar {
                cycle_days: 2,
                clear_days: 1,
                wet_days: 1,
                ..Calendar::default()
            },
            Calendar {
                day_ticks: 1_200,
                cycle_days: 5,
                clear_days: 1,
                wet_days: 1,
                rain_ticks: 1_200,
                transition_ticks: 600,
                storm_ticks: 0,
            },
        ];
        for cfg in configs {
            let d_ticks = i128::from(cfg.day_ticks);
            let clear_day = (-10i128..10)
                .find(|&d| day_kind(11, d, &cfg) == DayKind::Clear)
                .expect("debe haber día despejado");
            let start = clear_day * d_ticks;
            let end = start + d_ticks;
            for tick in start..end {
                let (u, high, _, _) = eval(11, tick, &cfg);
                assert_eq!(u, U_CLEAR, "tick={tick} cfg={cfg:?}");
                assert_eq!(high, 0.0, "tick={tick} cfg={cfg:?}");
            }
            assert_continuous_range(
                11,
                start - i128::from(cfg.transition_ticks),
                end + i128::from(cfg.transition_ticks),
                &cfg,
                0.01,
            );
        }
    }

    #[test]
    fn dia_lluvioso_mantiene_lluvia_continua_y_tormenta_centrada() {
        let cfg = Calendar::default();
        let d_ticks = i128::from(cfg.day_ticks);
        let wet_day = (-10i128..10)
            .find(|&d| day_kind(13, d, &cfg) == DayKind::Wet)
            .expect("debe haber día lluvioso");
        let start = wet_day * d_ticks;

        let feature = feature_of_day(13, wet_day, 0, &cfg).expect("meseta húmeda");
        assert_eq!((feature.start, feature.end), (1_800, 19_800));
        assert_eq!(feature.storm, Some((9_600, 12_000)));
        for p in feature.start..feature.end {
            assert!(
                eval(13, start + i128::from(p), &cfg).0 >= U_RAIN - 1.0e-12,
                "lluvia interrumpida en p={p}"
            );
        }

        let storm_ticks_seen: Vec<i64> = (feature.start..feature.end)
            .filter(|&p| (eval(13, start + i128::from(p), &cfg).0 - U_STORM).abs() < 1.0e-12)
            .collect();
        assert_eq!(storm_ticks_seen.len() as u64, cfg.storm_ticks);
        assert_eq!(
            storm_ticks_seen.first().copied(),
            Some(9_600),
            "tormenta centrada dentro de [1_800, 19_800)"
        );
        assert_eq!(storm_ticks_seen.last().copied(), Some(11_999));

        // Sin tormenta: permanece en `U_RAIN` toda la ventana húmeda.
        let no_storm = Calendar {
            storm_ticks: 0,
            ..cfg
        };
        for p in feature.start..feature.end {
            let (u, _, _, _) = eval(13, start + i128::from(p), &no_storm);
            assert_eq!(u, U_RAIN, "tormenta debe estar desactivada en p={p}");
        }
    }

    #[test]
    fn lluvia_corta_se_centra_en_horas_de_luz_y_larga_supera_medio_dia() {
        let short = Calendar {
            rain_ticks: 9_600,
            storm_ticks: 1_200,
            ..Calendar::default()
        };
        let short_feature = feature_of_day(
            5,
            (0..10i128)
                .find(|&d| day_kind(5, d, &short) == DayKind::Wet)
                .expect("día lluvioso"),
            0,
            &short,
        )
        .expect("meseta húmeda");
        assert_eq!((short_feature.start + short_feature.end) / 2, 7_500);

        let long = Calendar {
            rain_ticks: 29_000,
            storm_ticks: 4_000,
            cycle_days: 2,
            clear_days: 1,
            wet_days: 1,
            ..Calendar::default()
        };
        let wet_day = (0..4i128)
            .find(|&d| day_kind(5, d, &long) == DayKind::Wet)
            .expect("día lluvioso");
        let start = wet_day * i128::from(long.day_ticks);
        let rain_count = (0..i128::from(long.day_ticks))
            .filter(|&p| eval(5, start + p, &long).0 >= U_RAIN - 1.0e-12)
            .count() as u64;
        assert_eq!(rain_count, long.rain_ticks);
        assert_continuous_range(5, 0, 2 * i128::from(long.day_ticks), &long, 0.01);
    }

    #[test]
    fn margen_estrecho_de_tormenta_mantiene_continuidad() {
        for (rain_ticks, storm_ticks) in [(2_400, 2_400), (3_000, 2_400)] {
            let cfg = Calendar {
                rain_ticks,
                storm_ticks,
                ..Calendar::default()
            };
            let d_ticks = i128::from(cfg.day_ticks);
            let wet_day = (0..10i128)
                .find(|&d| day_kind(3, d, &cfg) == DayKind::Wet)
                .expect("día lluvioso");
            let start = wet_day * d_ticks;
            let feature = feature_of_day(3, wet_day, 0, &cfg).expect("meseta húmeda");
            assert_eq!((feature.end - feature.start) as u64, rain_ticks);
            assert_eq!(feature.storm, None);
            for p in feature.start..feature.end {
                assert_eq!(eval(3, start + i128::from(p), &cfg).0, U_STORM, "p={p}");
            }
            assert_continuous_range(3, start - 2_000, start + d_ticks + 2_000, &cfg, 0.01);
        }
    }

    #[test]
    fn dias_normales_incluyen_toda_la_variedad_meteorologica() {
        let cfg = Calendar::default();
        let d_ticks = i128::from(cfg.day_ticks);
        let mut saw_clear = false;
        let mut saw_cirrus = false;
        let mut saw_alto = false;
        let mut saw_cloud = false;
        let mut saw_precip = false;
        let mut saw_storm = false;

        for day in -20i128..20 {
            if day_kind(17, day, &cfg) != DayKind::Normal {
                continue;
            }
            let start = day * d_ticks + i128::from(cfg.transition_ticks);
            let end = (day + 1) * d_ticks - i128::from(cfg.transition_ticks);
            for tick in (start..end).step_by(300) {
                let (u, high, high_y, _) = eval(17, tick, &cfg);
                if u <= 0.14 && high < 0.1 {
                    saw_clear = true;
                }
                if high >= 0.5 && high_y > 6_000.0 {
                    saw_cirrus = true;
                }
                if high >= 0.5 && high_y < 5_000.0 {
                    saw_alto = true;
                }
                if (0.20..0.65).contains(&u) {
                    saw_cloud = true;
                }
                if (0.72..0.85).contains(&u) {
                    saw_precip = true;
                }
                if u >= 0.90 {
                    saw_storm = true;
                }
            }
        }
        assert!(
            saw_clear && saw_cirrus && saw_alto && saw_cloud && saw_precip && saw_storm,
            "variedad incompleta: clear={saw_clear} cirrus={saw_cirrus} alto={saw_alto} cloud={saw_cloud} precip={saw_precip} storm={saw_storm}"
        );
    }

    #[test]
    fn continuidad_en_limites_de_dia_y_cruce_de_cero() {
        let cfg = Calendar::default();
        assert_continuous_range(23, -150_000, 150_000, &cfg, 0.01);

        let tight = Calendar {
            day_ticks: 1_200,
            cycle_days: 2,
            clear_days: 1,
            wet_days: 1,
            rain_ticks: 1_200,
            transition_ticks: 600,
            storm_ticks: 1_200,
        };
        assert_continuous_range(29, -4_800, 4_800, &tight, 0.01);

        let clear_only_gap = Calendar {
            day_ticks: 1_200,
            cycle_days: 3,
            clear_days: 2,
            wet_days: 0,
            rain_ticks: 0,
            transition_ticks: 600,
            storm_ticks: 0,
        };
        assert_continuous_range(31, -7_200, 7_200, &clear_only_gap, 0.01);
    }

    #[test]
    fn entradas_y_configuraciones_extremas_no_hacen_panico() {
        let configs = [
            Calendar {
                day_ticks: 0,
                cycle_days: 0,
                clear_days: u32::MAX,
                wet_days: u32::MAX,
                rain_ticks: u64::MAX,
                transition_ticks: 0,
                storm_ticks: u64::MAX,
            },
            Calendar {
                day_ticks: u64::MAX,
                cycle_days: u32::MAX,
                clear_days: 0,
                wet_days: 100,
                rain_ticks: u64::MAX,
                transition_ticks: u64::MAX,
                storm_ticks: u64::MAX,
            },
            Calendar {
                day_ticks: 1,
                cycle_days: 32,
                clear_days: 0,
                wet_days: 0,
                rain_ticks: 0,
                transition_ticks: 1,
                storm_ticks: 0,
            },
            Calendar {
                day_ticks: 288_000,
                cycle_days: 32,
                clear_days: 16,
                wet_days: 16,
                rain_ticks: 288_000,
                transition_ticks: 1,
                storm_ticks: 0,
            },
        ];
        let ticks = [
            i128::MIN,
            i128::MIN + 1,
            -1,
            0,
            1,
            i128::from(u64::MAX),
            i128::from(u64::MAX) + 1,
            i128::MAX - 1,
            i128::MAX,
        ];
        for cfg in configs {
            for tick in ticks {
                let _ = eval(u64::MAX, tick, &cfg);
            }
        }
    }

    #[test]
    fn slot_normal_coincide_con_front_en_rango_u64_y_cruza_sin_salto() {
        for slot in [0u64, 1, 9, 10, 11, 1_234, u64::MAX - 1, u64::MAX] {
            let expected = regime_at_slot(77, slot);
            let got = regime_at_slot_i128(77, i128::from(slot));
            assert_eq!(got.u, expected.u, "slot={slot}");
            assert_eq!(got.high, expected.high, "slot={slot}");
            assert_eq!(got.high_y, expected.high_y, "slot={slot}");
        }
        let cfg = Calendar {
            clear_days: 0,
            wet_days: 0,
            ..Calendar::default()
        };
        assert_continuous_range(77, -10_000, 10_000, &cfg, 0.01);
        let boundary = (i128::from(u64::MAX) + 1) * FRONT_SLOT_TICKS_I128;
        assert_continuous_range(77, boundary - 2_000, boundary + 2_000, &cfg, 0.01);
    }

    #[test]
    fn lluvia_cero_en_dia_humedo_se_comporta_como_dia_normal() {
        let wet_zero = Calendar {
            clear_days: 0,
            wet_days: 5,
            rain_ticks: 0,
            storm_ticks: 0,
            ..Calendar::default()
        };
        let normal_only = Calendar {
            clear_days: 0,
            wet_days: 0,
            ..wet_zero
        };
        for tick in (-5_000i128..5_000).step_by(250) {
            assert_eq!(eval(9, tick, &wet_zero), eval(9, tick, &normal_only));
        }
    }
}
