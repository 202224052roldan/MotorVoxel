//! Reloj controlable de día y noche para la consola y el bucle del juego.
//!
//! Mantiene el tiempo virtual en microsegundos enteros (`u64`), sin acumuladores de coma
//! flotante (AGENTS §9), junto con el estado de pausa, un multiplicador de velocidad entero en
//! milésimas y el [`Daytime`] activo. Es un módulo puro: no lee `Instant` ni depende del bucle
//! de ventana, por lo que puede probarse con duraciones sintéticas y ser determinista.

use std::fmt::Write as _;
use std::time::Duration;

use vx_core::sim::daytime::{format_clock, Daytime, SUNRISE_MINUTE};
use vx_core::sim::TICK_US;
use vx_render::atmosphere::daylight::{sky_state, SkyState};

/// Escala entera de la velocidad: `1000` equivale a tiempo real (`1.0`).
const SPEED_SCALE: u32 = 1_000;
/// Multiplicador máximo de velocidad admitido (`0.0..=100.0`).
pub(super) const MAX_SPEED: f64 = 100.0;
/// Minutos de un día de juego (`24 * 60`).
const MINUTES_PER_DAY: u64 = 24 * 60;

/// Reloj con estado del ciclo de día y noche del juego.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameClock {
    daytime: Daytime,
    virtual_us: u64,
    frozen: bool,
    /// Velocidad en milésimas (entero): `1000` = tiempo real (`1.0`).
    speed_milli: u32,
}

impl GameClock {
    /// Crea un reloj en el tick 0 a velocidad de tiempo real (`1.0`).
    pub fn new(daytime: Daytime, frozen: bool) -> Self {
        Self {
            daytime,
            virtual_us: 0,
            frozen,
            speed_milli: SPEED_SCALE,
        }
    }

    /// Avanza el reloj según el tiempo real `real` y el multiplicador actual.
    ///
    /// Si está congelado (o la velocidad es `0`) no modifica el tiempo virtual. El cálculo usa
    /// aritmética entera en `u128` con saturación en `u64`, sin acumular coma flotante.
    pub fn advance(&mut self, real: Duration) {
        if self.frozen || self.speed_milli == 0 {
            return;
        }
        let real_us = real.as_micros();
        let scaled_us = real_us.saturating_mul(u128::from(self.speed_milli));
        let raw_us = scaled_us / u128::from(SPEED_SCALE);
        let delta_us = u64::try_from(raw_us).unwrap_or(u64::MAX);
        self.virtual_us = self.virtual_us.saturating_add(delta_us);
    }

    /// Tick entero actual (`virtual_us / TICK_US`).
    pub fn tick(&self) -> u64 {
        self.virtual_us / TICK_US
    }

    /// Referencia al [`Daytime`] que traduce ticks en hora del día y fase lunar.
    pub fn daytime(&self) -> &Daytime {
        &self.daytime
    }

    /// Indica si el reloj está congelado.
    pub fn frozen(&self) -> bool {
        self.frozen
    }

    /// Congela o reanuda el reloj en el instante actual sin alterar el tiempo virtual.
    pub fn set_frozen(&mut self, frozen: bool) {
        self.frozen = frozen;
    }

    /// Multiplicador de velocidad actual (`speed_milli / 1000`).
    pub fn speed(&self) -> f64 {
        f64::from(self.speed_milli) / f64::from(SPEED_SCALE)
    }

    /// Fija el multiplicador de velocidad (finito en `0.0..=100.0`, redondeado a milésimas).
    ///
    /// Una velocidad de `0.0` detiene el avance sin modificar [`Self::frozen`].
    pub fn set_speed(&mut self, speed: f64) -> Result<(), String> {
        if !speed.is_finite() || !(0.0..=MAX_SPEED).contains(&speed) {
            return Err(format!("velocidad fuera de 0..={MAX_SPEED}: {speed}"));
        }
        let milli = (speed * f64::from(SPEED_SCALE)).round().max(0.0) as u32;
        self.speed_milli = milli;
        Ok(())
    }

    /// Minuto actual del día en `0..1440`.
    pub fn clock_minutes(&self) -> u32 {
        self.daytime.clock_minutes(self.tick())
    }

    /// Salta al minuto del día `minute` (`0..1440`, módulo 1440) sin retroceder de día ni
    /// cambiar [`Daytime`].
    ///
    /// Si ya estamos en ese mismo minuto, se alinea al tick actual para evitar saltar un día
    /// completo por unos pocos ticks dentro del mismo minuto. En caso contrario, calcula la
    /// fase desde el amanecer equivalente a `minute` (con el mismo redondeo hacia arriba que
    /// [`Daytime::starting_at`]) y avanza hasta esa fase en el ciclo actual o, si ya pasó hoy,
    /// en el día siguiente. Así `day_index(tick)` nunca disminuye.
    pub fn set_clock(&mut self, minute: u32) {
        let target_minute = minute % MINUTES_PER_DAY as u32;
        let current_tick = self.tick();
        if self.daytime.clock_minutes(current_tick) == target_minute {
            self.set_tick(current_tick);
            return;
        }
        let day_ticks = self.daytime.day_ticks();
        let current_phase = self.daytime.phase(current_tick);
        let target_phase = phase_for_minute(day_ticks, target_minute);
        let delta_ticks = if target_phase >= current_phase {
            target_phase - current_phase
        } else {
            day_ticks - current_phase + target_phase
        };
        self.set_tick(current_tick.saturating_add(delta_ticks));
    }

    /// Sitúa el reloj directamente en el tick indicado (`virtual_us = tick * TICK_US`,
    /// saturando en `u64::MAX`).
    pub fn set_tick(&mut self, tick: u64) {
        self.virtual_us = tick.saturating_mul(TICK_US);
    }

    /// Cambia la duración del día en minutos reales conservando la hora actual (±1 minuto por
    /// redondeo entero) y sin retroceder de día.
    ///
    /// Se proyecta la fase actual de forma proporcional al nuevo ciclo (`u128` entero) y se
    /// reconstruye el tick a partir de `day_index * new_day_ticks + target_phase - offset`
    /// usando `new_daytime.phase(0)` como offset. En el día 0, si el redondeo entero queda un
    /// tick por debajo del offset de arranque, satura en el tick 0 conservando el día 0 y la
    /// hora de inicio.
    pub fn set_day_minutes(&mut self, minutes: u64) -> Result<(), String> {
        let new_daytime = self.daytime.with_day_minutes(minutes)?;
        let old_tick = self.tick();
        let old_day = self.daytime.day_index(old_tick);
        let old_phase = self.daytime.phase(old_tick);
        let old_day_ticks = self.daytime.day_ticks();

        let new_day_ticks = new_daytime.day_ticks();
        let new_offset = new_daytime.phase(0);
        let scaled_phase =
            u128::from(old_phase) * u128::from(new_day_ticks) / u128::from(old_day_ticks);
        let target_phase = scaled_phase as u64;
        let total = u128::from(old_day) * u128::from(new_day_ticks) + u128::from(target_phase);
        let new_tick_u128 = total.saturating_sub(u128::from(new_offset));
        let new_tick = u64::try_from(new_tick_u128).unwrap_or(u64::MAX);

        self.daytime = new_daytime;
        self.set_tick(new_tick);
        Ok(())
    }

    /// Estado del cielo en el instante actual, interpolando dentro del tick salvo cuando el
    /// reloj está congelado (`alpha = 0`).
    pub fn sky_state(&self) -> SkyState {
        let tick = self.tick();
        let alpha = if self.frozen {
            0.0
        } else {
            (self.virtual_us % TICK_US) as f64 / TICK_US as f64
        };
        let fraction = (self.daytime.phase(tick) as f64 + alpha) / self.daytime.day_ticks() as f64;
        sky_state(fraction, self.daytime.moon_phase(tick))
    }

    /// Línea `[time]` del informe: hora, día/noche, luz, fase lunar, índice de día y sufijos
    /// de pausa o velocidad distinta de `1.0`.
    pub fn report(&self) -> String {
        let tick = self.tick();
        let mut line = format!(
            "[time] {} | {} | luz {}/255 | luna {}/8 | día {}",
            format_clock(self.daytime.clock_minutes(tick)),
            if self.daytime.is_night(tick) {
                "noche"
            } else {
                "día"
            },
            self.daytime.daylight_u8(tick),
            self.daytime.moon_phase(tick),
            self.daytime.day_index(tick)
        );
        if self.frozen {
            line.push_str(" | congelada");
        }
        if self.speed_milli != SPEED_SCALE {
            let _ = write!(line, " | x{}", self.speed());
        }
        line
    }
}

/// Fase (ticks desde el amanecer) correspondiente al minuto del día `minute` (`0..1440`),
/// usando el mismo redondeo hacia arriba que [`Daytime::starting_at`].
fn phase_for_minute(day_ticks: u64, minute: u32) -> u64 {
    let minute = u64::from(minute) % MINUTES_PER_DAY;
    let since_sunrise = (minute + MINUTES_PER_DAY - u64::from(SUNRISE_MINUTE)) % MINUTES_PER_DAY;
    (since_sunrise * day_ticks).div_ceil(MINUTES_PER_DAY) % day_ticks
}

#[cfg(test)]
mod tests;
