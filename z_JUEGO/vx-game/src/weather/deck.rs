//! Altura visible de las nubes bajas, con un ritmo de cambio limitado.
//!
//! El frente se evalúa en la columna del jugador y todo el cielo comparte una sola banda.
//! Al volar rápido, la humedad y el retardo del frente cambian en pocos segundos y la base
//! pasa por familias de nubes de alturas muy distintas (1384 → 634 → 1034), así que el cielo
//! entero subía y bajaba a la vez. Aquí la banda persigue a la del frente sin prisa. Es solo
//! presentación: la lluvia, la cobertura y la nieve siguen saliendo del frente local.

use super::Front;
use vx_core::sim::TICK_HZ;

/// Velocidad vertical máxima de la base, en bloques por segundo.
const BASE_SPEED: f32 = 6.0;
/// Velocidad máxima de la cima: las torres de tormenta crecen miles de bloques.
const TOP_SPEED: f32 = 24.0;
/// Cambio máximo de la forma (`0..=1`) por segundo.
const SHAPE_SPEED: f32 = 0.02;
/// Constante de tiempo en segundos con la que se frena al llegar.
const EASE_SECONDS: f32 = 8.0;
/// Un salto horizontal mayor entre dos frames es un teletransporte.
const TELEPORT_BLOCKS: f32 = 64.0;
/// Un parón largo no se recupera de golpe.
const MAX_STEP_SECONDS: f64 = 1.0;

#[derive(Clone, Copy, Debug)]
struct State {
    band: [f32; 3],
    clock: (u64, f32),
    eye: [f32; 2],
}

/// Banda `(base, cima, forma)` que se está mostrando.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Deck(Option<State>);

impl Deck {
    /// La próxima banda se toma tal cual (clima fijado por consola, mundo nuevo).
    pub fn reset(&mut self) {
        self.0 = None;
    }

    /// Sustituye la banda del frente por la visible en este instante.
    pub fn follow(&mut self, front: &mut Front, clock: (u64, f32), eye: [f32; 3]) {
        let target = [front.base_y, front.top_y, front.shape];
        let eye = [eye[0], eye[2]];
        let band = match self.0 {
            Some(last) if (eye[0] - last.eye[0]).hypot(eye[1] - last.eye[1]) < TELEPORT_BLOCKS => {
                let dt = seconds_between(last.clock, clock);
                let ease = 1.0 - (-dt / EASE_SECONDS).exp();
                let speeds = [BASE_SPEED, TOP_SPEED, SHAPE_SPEED];
                std::array::from_fn(|k| {
                    let limit = speeds[k] * dt;
                    last.band[k] + ((target[k] - last.band[k]) * ease).clamp(-limit, limit)
                })
            }
            _ => target,
        };
        self.0 = Some(State { band, clock, eye });
        [front.base_y, front.top_y, front.shape] = band;
    }
}

/// Segundos de juego entre dos relojes; cero si el reloj retrocede.
fn seconds_between(from: (u64, f32), to: (u64, f32)) -> f32 {
    let ticks = to.0 as i128 - from.0 as i128;
    let elapsed = (ticks as f64 + f64::from(to.1) - f64::from(from.1)) / f64::from(TICK_HZ);
    elapsed.clamp(0.0, MAX_STEP_SECONDS) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{weather::config, WorldKind};
    use vx_core::gen::{biome::climate_at, surface_height};
    use vx_core::sim::weather::front::{regional, sample, WeatherKind};

    const FLY_SPRINT: f64 = 22.0;

    /// Vuelo recto a 20 Hz. Devuelve la mayor velocidad vertical (bloques/s) de la base y
    /// cuántas veces cambia de sentido tras moverse más de 40 bloques.
    fn flight(seed: u32, smooth: bool) -> (f32, u32) {
        let settings = config::Settings::default();
        let mut deck = Deck::default();
        let (mut last, mut speed) = (None::<f32>, 0.0f32);
        let (mut pivot, mut sign, mut turns) = (0.0f32, 0.0f32, 0);
        for step in 0..6_000u64 {
            let tick = 100_000 + step;
            let x = (step as f64 * FLY_SPRINT / f64::from(TICK_HZ)) as f32;
            let at = [x.floor() as i32, 0];
            let climate = climate_at(seed, at[0], at[1]);
            let mut front = regional::sample(
                &settings.region,
                seed.into(),
                tick,
                at,
                climate.temperature,
                climate.humidity,
                surface_height(WorldKind::VerticalBiomes, at[0], at[1], seed),
            );
            if smooth {
                deck.follow(&mut front, (tick, 0.0), [x, 500.0, 0.0]);
            }
            let base = front.base_y;
            if let Some(previous) = last {
                speed = speed.max((base - previous).abs() * TICK_HZ as f32);
            } else {
                pivot = base;
            }
            let moved = base - pivot;
            if moved.abs() > 40.0 {
                if sign * moved < 0.0 {
                    turns += 1;
                }
                sign = moved.signum();
                pivot = base;
            } else if sign * moved > 0.0 {
                pivot = base;
            }
            last = Some(base);
        }
        (speed, turns)
    }

    #[test]
    fn volar_rapido_no_hace_saltar_la_altura_de_las_nubes() {
        let mut worst = 0.0f32;
        for seed in [42, 20_261_027, 3_807_351_656, 4_171_481_938] {
            let (raw, raw_turns) = flight(seed, false);
            let (shown, turns) = flight(seed, true);
            println!("[nubes] semilla {seed}: frente {raw:.0} b/s y {raw_turns} vaivenes | visible {shown:.1} b/s y {turns}");
            assert!(shown <= BASE_SPEED * 1.02, "semilla {seed}: {shown} b/s");
            worst = worst.max(raw);
        }
        assert!(
            worst > BASE_SPEED * 5.0,
            "el vuelo ya no reproduce el salto: {worst} b/s"
        );
    }

    fn storm_and_stratus() -> (Front, Front) {
        let at = |kind| sample(1, 0, 40_000, 40_000, 384, Some(kind));
        (at(WeatherKind::Storm), at(WeatherKind::Overcast))
    }

    #[test]
    fn la_banda_llega_a_la_del_frente_y_solo_salta_al_teletransportarse() {
        let (storm, stratus) = storm_and_stratus();
        let mut deck = Deck::default();
        let mut shown = storm;
        deck.follow(&mut shown, (0, 0.0), [0.0; 3]);
        assert_eq!(shown, storm, "la primera banda es la del frente");

        // Sin tiempo no se mueve; con tiempo converge sin perder base < cima.
        let mut shown = stratus;
        deck.follow(&mut shown, (0, 0.0), [1.0, 0.0, 0.0]);
        assert_eq!(shown.base_y, storm.base_y);
        assert_eq!(shown.coverage, stratus.coverage, "la cobertura es la local");
        for tick in 1..=20 * 400 {
            shown = stratus;
            deck.follow(&mut shown, (tick, 0.0), [1.0, 0.0, 0.0]);
            assert!(shown.top_y > shown.base_y + 1.0);
        }
        assert!((shown.base_y - stratus.base_y).abs() < 1.0);
        assert!((shown.top_y - stratus.top_y).abs() < 1.0);

        // Un reloj que retrocede no la mueve; un salto de posición sí la fija.
        let mut shown = storm;
        deck.follow(&mut shown, (5, 0.0), [1.0, 0.0, 0.0]);
        assert!((shown.base_y - stratus.base_y).abs() < 1.0);
        let mut shown = storm;
        deck.follow(&mut shown, (6, 0.0), [5_000.0, 0.0, 0.0]);
        assert_eq!(shown, storm);
        deck.reset();
        let mut shown = stratus;
        deck.follow(&mut shown, (7, 0.0), [5_000.0, 0.0, 0.0]);
        assert_eq!(shown, stratus);
    }

    #[test]
    fn el_ritmo_no_depende_de_los_fps() {
        let (storm, stratus) = storm_and_stratus();
        let run = |frames_per_tick: u32| {
            let mut deck = Deck::default();
            let mut shown = storm;
            deck.follow(&mut shown, (0, 0.0), [0.0; 3]);
            for frame in 1..=20 * 30 * frames_per_tick {
                let clock = (
                    u64::from(frame / frames_per_tick),
                    (frame % frames_per_tick) as f32 / frames_per_tick as f32,
                );
                shown = stratus;
                deck.follow(&mut shown, clock, [0.0; 3]);
            }
            shown.base_y
        };
        assert!((run(1) - run(8)).abs() < 1.0);
    }
}
