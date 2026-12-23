//! Hora del día (ciclo determinista día/noche derivado del tick entero).
//!
//! Todo es una función entera del tick, como el viento de las nubes ([`super::weather`]): no
//! hay estado que guardar ni que sincronizar, y dos máquinas con el mismo tick ven la misma
//! hora. La jugabilidad usa [`Daytime::is_night`] y [`Daytime::daylight_u8`], que no tocan
//! `f32` (AGENTS §9). La presentación (dirección del sol, colores) se calcula aparte.
//!
//! Convenciones (decisiones de diseño, spec §12):
//!
//! - Un ciclo dura **25 minutos reales** a 20 Hz: [`DAY_TICKS`] = 30 000 ticks, la mitad de
//!   día y la mitad de noche.
//! - El ciclo tiene 24 **horas de juego** de 1 250 ticks. La **fase 0 es el amanecer, a las
//!   06:00**; el sol se pone a las 18:00 (fase [`HALF_DAY_TICKS`]).
//! - Un mundo nuevo, o una sesión sin partida guardada, **empieza a las 07:00**. Una partida
//!   guardada sigue con su propio reloj.
//! - La luna tiene **8 fases**, una por día de juego; la fase 0 es la luna llena.

/// Ticks de un ciclo de día y noche por defecto: 25 minutos a 20 Hz.
pub const DAY_TICKS: u64 = 30_000;
/// Ticks de día (y de noche) del ciclo por defecto.
pub const HALF_DAY_TICKS: u64 = DAY_TICKS / 2;
/// Horas de juego por ciclo.
pub const GAME_HOURS: u64 = 24;
/// Ticks reales por minuto real a 20 Hz (para `--day-length`).
pub const TICKS_PER_REAL_MINUTE: u64 = 1_200;
/// Minuto del día en que sale el sol (06:00); la fase 0 del ciclo.
pub const SUNRISE_MINUTE: u32 = 6 * 60;
/// Minuto del día en que empieza un mundo nuevo (07:00).
pub const START_MINUTE: u32 = 7 * 60;
/// Días de juego de un ciclo lunar.
pub const MOON_PHASES: u64 = 8;
/// Minutos de un día de juego.
const MINUTES_PER_DAY: u64 = 24 * 60;
/// Rango admitido para `--day-length`, en minutos reales.
pub const DAY_LENGTH_RANGE: (u64, u64) = (1, 240);

/// Reloj de día y noche: duración del ciclo y hora del tick 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Daytime {
    day_ticks: u64,
    /// Fase (ticks desde el amanecer) que corresponde al tick 0.
    offset: u64,
}

impl Default for Daytime {
    fn default() -> Self {
        Self::new()
    }
}

impl Daytime {
    /// Ciclo de 25 minutos que empieza a las 07:00.
    pub fn new() -> Self {
        Self {
            day_ticks: DAY_TICKS,
            offset: 0,
        }
        .starting_at(START_MINUTE)
    }

    /// Cambia la duración del ciclo a `minutes` minutos reales (`--day-length`). La hora de
    /// arranque se conserva.
    pub fn with_day_minutes(self, minutes: u64) -> Result<Self, String> {
        let (lo, hi) = DAY_LENGTH_RANGE;
        if !(lo..=hi).contains(&minutes) {
            return Err(format!(
                "duración del día fuera de {lo}..={hi} minutos: {minutes}"
            ));
        }
        let start = self.clock_minutes(0);
        Ok(Self {
            day_ticks: minutes * TICKS_PER_REAL_MINUTE,
            offset: 0,
        }
        .starting_at(start))
    }

    /// Hace que el tick 0 caiga en el minuto del día `minute` (0..1440; `--time`).
    pub fn starting_at(self, minute: u32) -> Self {
        let minute = u64::from(minute) % MINUTES_PER_DAY;
        let since_sunrise =
            (minute + MINUTES_PER_DAY - u64::from(SUNRISE_MINUTE)) % MINUTES_PER_DAY;
        // Redondeo hacia arriba: así `clock_minutes(0)` devuelve exactamente `minute`.
        Self {
            offset: (since_sunrise * self.day_ticks).div_ceil(MINUTES_PER_DAY) % self.day_ticks,
            ..self
        }
    }

    /// Ticks de un ciclo completo.
    pub fn day_ticks(&self) -> u64 {
        self.day_ticks
    }

    /// Ticks de una hora de juego.
    pub fn ticks_per_hour(&self) -> u64 {
        self.day_ticks / GAME_HOURS
    }

    /// Ticks desde el último amanecer: `0..day_ticks`.
    pub fn phase(&self, tick: u64) -> u64 {
        let wrapped = tick % self.day_ticks;
        (wrapped + self.offset) % self.day_ticks
    }

    /// Días completos desde el tick 0 contando la hora de arranque.
    pub fn day_index(&self, tick: u64) -> u64 {
        // Sin sumar `tick + offset` directamente: con `u64::MAX` desbordaría.
        tick / self.day_ticks + (tick % self.day_ticks + self.offset) / self.day_ticks
    }

    /// El sol está bajo el horizonte (de 18:00 a 06:00).
    pub fn is_night(&self, tick: u64) -> bool {
        self.phase(tick) >= self.day_ticks / 2
    }

    /// Luz del día en `0..=255`: 255 a pleno día, 0 a plena noche y una rampa lineal de dos
    /// horas de juego centrada en el amanecer y en el ocaso (127–128 justo en el horizonte).
    pub fn daylight_u8(&self, tick: u64) -> u8 {
        let phase = self.phase(tick) as i64;
        let half = (self.day_ticks / 2) as i64;
        let full = self.day_ticks as i64;
        // Ticks hacia dentro del día desde el horizonte más cercano (negativo de noche).
        let into_day = if phase < half {
            phase.min(half - phase)
        } else {
            -(phase - half).min(full - phase)
        };
        let ramp = self.ticks_per_hour() as i64;
        ((into_day + ramp) * 255 / (2 * ramp)).clamp(0, 255) as u8
    }

    /// Minuto del día (0..1440) para el log y la interfaz.
    pub fn clock_minutes(&self, tick: u64) -> u32 {
        let since_sunrise = self.phase(tick) * MINUTES_PER_DAY / self.day_ticks;
        ((since_sunrise + u64::from(SUNRISE_MINUTE)) % MINUTES_PER_DAY) as u32
    }

    /// Fase de la luna en `0..8`: 0 = llena, 4 = nueva. Cambia al amanecer.
    pub fn moon_phase(&self, tick: u64) -> u8 {
        (self.day_index(tick) % MOON_PHASES) as u8
    }
}

/// Interpreta `HH:MM` (00:00–23:59) como minuto del día.
pub fn parse_clock(value: &str) -> Option<u32> {
    let (hours, minutes) = value.split_once(':')?;
    let hours: u32 = hours.parse().ok()?;
    let minutes: u32 = minutes.parse().ok()?;
    (hours < 24 && minutes < 60 && value.len() <= 5).then_some(hours * 60 + minutes)
}

/// `HH:MM` de un minuto del día.
pub fn format_clock(minute: u32) -> String {
    format!("{:02}:{:02}", (minute / 60) % 24, minute % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_mundo_nuevo_empieza_a_las_siete() {
        let time = Daytime::new();
        assert_eq!(time.phase(0), 1_250);
        assert_eq!(time.clock_minutes(0), START_MINUTE);
        assert!(!time.is_night(0));
        assert_eq!(time.daylight_u8(0), 255);
    }

    #[test]
    fn el_dia_y_la_noche_duran_lo_mismo() {
        let time = Daytime::new().starting_at(SUNRISE_MINUTE);
        let nights = (0..DAY_TICKS).filter(|&t| time.is_night(t)).count() as u64;
        assert_eq!(nights, HALF_DAY_TICKS);
        assert!(!time.is_night(0));
        assert!(!time.is_night(HALF_DAY_TICKS - 1));
        assert!(time.is_night(HALF_DAY_TICKS));
        assert!(time.is_night(DAY_TICKS - 1));
        assert!(!time.is_night(DAY_TICKS));
        assert_eq!(time.clock_minutes(HALF_DAY_TICKS), 18 * 60);
    }

    #[test]
    fn la_luz_sube_y_baja_sin_saltos() {
        let time = Daytime::new().starting_at(0);
        let mut previous = time.daylight_u8(0);
        assert_eq!(previous, 0, "medianoche");
        for tick in 1..2 * DAY_TICKS {
            let now = time.daylight_u8(tick);
            assert!(now.abs_diff(previous) <= 1, "salto en el tick {tick}");
            previous = now;
        }
        let noon = Daytime::new().starting_at(12 * 60);
        assert_eq!(noon.daylight_u8(0), 255);
        let sunrise = Daytime::new().starting_at(SUNRISE_MINUTE);
        assert!((127..=128).contains(&sunrise.daylight_u8(0)));
    }

    #[test]
    fn la_hora_se_lee_y_se_escribe() {
        assert_eq!(parse_clock("07:00"), Some(420));
        assert_eq!(parse_clock("23:59"), Some(1439));
        assert_eq!(parse_clock("24:00"), None);
        assert_eq!(parse_clock("7"), None);
        assert_eq!(parse_clock("07:60"), None);
        assert_eq!(parse_clock("07:00:00"), None);
        assert_eq!(format_clock(420), "07:00");
        for minute in [0, 359, 360, 420, 720, 1080, 1439] {
            let time = Daytime::new().starting_at(minute);
            assert_eq!(time.clock_minutes(0), minute, "{}", format_clock(minute));
        }
    }

    #[test]
    fn la_duracion_se_cambia_y_conserva_la_hora() {
        let short = Daytime::new().with_day_minutes(2).expect("2 min");
        assert_eq!(short.day_ticks(), 2_400);
        assert_eq!(short.clock_minutes(0), START_MINUTE);
        assert_eq!(short.ticks_per_hour(), 100);
        assert!(Daytime::new().with_day_minutes(0).is_err());
        assert!(Daytime::new().with_day_minutes(241).is_err());
    }

    #[test]
    fn la_luna_cambia_cada_amanecer_en_un_ciclo_de_ocho() {
        let time = Daytime::new().starting_at(SUNRISE_MINUTE);
        for day in 0..20 {
            assert_eq!(
                u64::from(time.moon_phase(day * DAY_TICKS)),
                day % MOON_PHASES
            );
            assert_eq!(
                time.moon_phase(day * DAY_TICKS + DAY_TICKS - 1),
                (day % MOON_PHASES) as u8
            );
        }
        // Empezando a las 07:00, el primer amanecer llega tras 23 horas de juego.
        let time = Daytime::new();
        assert_eq!(time.moon_phase(0), 0);
        assert_eq!(time.moon_phase(DAY_TICKS - 1_250), 1);
    }

    #[test]
    fn es_determinista_y_no_desborda() {
        let a = Daytime::new();
        let b = Daytime::new();
        for tick in [0, 1, 29_999, 30_000, 123_456_789, u64::MAX - 1, u64::MAX] {
            assert_eq!(a.phase(tick), b.phase(tick));
            assert!(a.phase(tick) < DAY_TICKS);
            assert_eq!(a.daylight_u8(tick), b.daylight_u8(tick));
            assert!(a.moon_phase(tick) < 8);
            assert!(a.clock_minutes(tick) < 1440);
        }
    }
}
