//! El frente se muestrea en coordenadas del mundo, incluso sobre terreno descargado.
//! El mapa no necesita generar columnas. La GPU interpola entre puntos.
use super::{climate_at, front::regional, scale_cover, View};
use vx_render::clouds::{FrontMap, FRONT_SIDE, FRONT_STEP};

const SIDE: usize = FRONT_SIDE;
const HALF: i32 = SIDE as i32 / 2;
const CELL_COUNT: usize = SIDE * SIDE;
const TICK_HZ: u64 = vx_core::sim::TICK_HZ as u64;
/// Tope temporal entre refrescos: 2 s (40 ticks a 20 Hz).
const MAX_REFRESH_TICKS: u64 = 2 * TICK_HZ;
/// Fracción espacial de `FRONT_STEP` (16 bloques) permitida entre refrescos.
const STEP_DIVISOR: f64 = 8.0;
/// Muestras mínimas por transición o evento corto para no saltarlo.
const EVENT_DIVISOR: u64 = 8;

#[derive(Clone, Copy)]
struct Cell {
    temperature: u16,
    humidity: u16,
    lag: i128,
}

struct SpatialState {
    seed: u32,
    config: regional::Regional,
    center: [i32; 2],
    lag: regional::Lag,
    refresh_ticks: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    seed: u32,
    config: regional::Regional,
    full: bool,
    center: [i32; 2],
    bucket: u64,
}

#[derive(Default)]
pub(super) struct Grid {
    spatial: Option<SpatialState>,
    cells: Vec<Cell>,
    stamp: Option<Stamp>,
    pixels: Vec<[u8; 2]>,
    max_coverage: f32,
    lag_range: [i128; 2],
}

/// Cadencia de refresco en ticks acotada por velocidad real, eventos cortos y tope temporal.
fn refresh_ticks(config: &regional::Regional, lag: &regional::Lag) -> u64 {
    let travel = f64::from(FRONT_STEP) / STEP_DIVISOR * lag.ticks_per_block();
    let mut ticks = MAX_REFRESH_TICKS.min(travel as u64);
    let cal = super::front::calendar::sanitize(&config.calendar);
    if cal.clear_days > 0 || cal.wet_days > 0 {
        ticks = ticks.min(cal.transition_ticks / EVENT_DIVISOR);
    }
    if cal.wet_days > 0 && cal.rain_ticks > 0 {
        ticks = ticks.min(cal.rain_ticks / EVENT_DIVISOR);
        if cal.storm_ticks > 0 {
            ticks = ticks.min(cal.storm_ticks / EVENT_DIVISOR);
        }
        let gap = cal.day_ticks - cal.rain_ticks;
        if cal.wet_days >= 2 && gap > 1 && gap <= 2 * cal.transition_ticks {
            ticks = ticks.min(gap / 2 / EVENT_DIVISOR);
        }
    }
    ticks.max(1)
}

fn sample_cell(seed: u32, lag: &regional::Lag, center: [i32; 2], nx: i32, nz: i32) -> Cell {
    let at = [
        center[0]
            .saturating_add(nx - HALF)
            .saturating_mul(FRONT_STEP),
        center[1]
            .saturating_add(nz - HALF)
            .saturating_mul(FRONT_STEP),
    ];
    let local = climate_at(seed, at[0], at[1]);
    Cell {
        temperature: local.temperature,
        humidity: local.humidity,
        lag: lag.ticks(at),
    }
}

impl Grid {
    pub(super) fn update(
        &mut self,
        config: &regional::Regional,
        view: View,
        eye: [f32; 3],
    ) -> FrontMap<'_> {
        let center = [eye[0], eye[2]].map(|v| (v.floor() as i32).div_euclid(FRONT_STEP));
        let (refresh, needs_sync) = match self.spatial.as_ref() {
            Some(state) if state.seed == view.seed && state.config == *config => {
                (state.refresh_ticks, state.center != center)
            }
            _ => (0, true),
        };
        let refresh = if needs_sync {
            let refresh = self.sync_spatial(config, view.seed, center);
            self.lag_range = self
                .cells
                .iter()
                .fold([i128::MAX, i128::MIN], |[lo, hi], cell| {
                    [lo.min(cell.lag), hi.max(cell.lag)]
                });
            refresh
        } else {
            refresh
        };
        let bucket = view.tick / refresh;
        let next_stamp = Stamp {
            seed: view.seed,
            config: *config,
            full: view.full,
            center,
            bucket,
        };
        if self.stamp == Some(next_stamp) {
            return FrontMap {
                pixels: None,
                max_coverage: self.max_coverage,
            };
        }
        let must_upload = self.stamp.is_none_or(|prev| {
            prev.seed != next_stamp.seed
                || prev.config != next_stamp.config
                || prev.full != next_stamp.full
                || prev.center != next_stamp.center
        });
        let changed = self.fill_pixels(config, view, bucket * refresh);
        self.stamp = Some(next_stamp);
        FrontMap {
            pixels: (must_upload || changed).then_some(self.pixels.as_slice()),
            max_coverage: self.max_coverage,
        }
    }

    pub(super) fn reset(&mut self) {
        self.stamp = None;
        self.spatial = None;
    }

    fn sync_spatial(&mut self, config: &regional::Regional, seed: u32, center: [i32; 2]) -> u64 {
        let (lag, refresh, prev_center) = match self.spatial.as_ref() {
            Some(state) if state.seed == seed && state.config == *config => {
                (state.lag, state.refresh_ticks, Some(state.center))
            }
            _ => {
                let lag = regional::Lag::new(&config.motion, seed.into());
                let refresh = refresh_ticks(config, &lag);
                (lag, refresh, None)
            }
        };
        let side = SIDE as i64;
        if let Some(old_center) = prev_center {
            let dx = i64::from(center[0]) - i64::from(old_center[0]);
            let dz = i64::from(center[1]) - i64::from(old_center[1]);
            let shift = dz * side + dx;
            if self.cells.len() == CELL_COUNT
                && dx.unsigned_abs() < SIDE as u64
                && dz.unsigned_abs() < SIDE as u64
                && shift != 0
            {
                let step = |cells: &mut [Cell], dst: usize| {
                    let nx = (dst % SIDE) as i64;
                    let nz = (dst / SIDE) as i64;
                    let ox = nx + dx;
                    let oz = nz + dz;
                    if (0..side).contains(&ox) && (0..side).contains(&oz) {
                        cells[dst] = cells[(dst as i64 + shift) as usize];
                    } else {
                        cells[dst] = sample_cell(seed, &lag, center, nx as i32, nz as i32);
                    }
                };
                // Si `shift > 0` cada lectura es posterior a `dst`; si es negativo, anterior.
                if shift > 0 {
                    for dst in 0..CELL_COUNT {
                        step(&mut self.cells, dst);
                    }
                } else {
                    for dst in (0..CELL_COUNT).rev() {
                        step(&mut self.cells, dst);
                    }
                }
                if let Some(state) = self.spatial.as_mut() {
                    state.center = center;
                }
                return refresh;
            }
        }
        self.cells.clear();
        self.cells.reserve(CELL_COUNT);
        for nz in 0..SIDE as i32 {
            for nx in 0..SIDE as i32 {
                self.cells.push(sample_cell(seed, &lag, center, nx, nz));
            }
        }
        self.spatial = Some(SpatialState {
            seed,
            config: *config,
            center,
            lag,
            refresh_ticks: refresh,
        });
        refresh
    }

    fn fill_pixels(&mut self, config: &regional::Regional, view: View, sample_tick: u64) -> bool {
        let same_len = self.pixels.len() == CELL_COUNT;
        if !same_len {
            self.pixels.resize(CELL_COUNT, [0; 2]);
        }
        let mut changed = !same_len;
        let mut peak = 0;
        let seed = u64::from(view.seed);
        // La capa 2D también usa el frente. Solo se puede omitir la evaluación
        // si todos los tiempos locales del mapa están en una meseta despejada.
        let tick = i128::from(sample_tick);
        if super::front::calendar::clear_interval(
            seed,
            tick.saturating_sub(self.lag_range[1]),
            tick.saturating_sub(self.lag_range[0]),
            &config.calendar,
        ) {
            if self.max_coverage != 0.0 || self.pixels.iter().any(|&p| p != [0; 2]) {
                self.pixels.fill([0; 2]);
                self.max_coverage = 0.0;
                changed = true;
            }
            return changed;
        }
        for (cell, dst) in self.cells.iter().zip(self.pixels.iter_mut()) {
            // Solo se necesitan cobertura y gris, independientes de la altura de las cimas.
            let mut f = regional::sample_with_lag(
                config,
                seed,
                sample_tick,
                cell.lag,
                cell.temperature,
                cell.humidity,
                vx_core::gen::biome::SEA_LEVEL,
            );
            scale_cover(&mut f);
            let cover = if view.full {
                f.coverage
            } else {
                f.coverage.max(f.high * 0.75)
            };
            let pixel = [cover, f.overcast].map(|v| (255.0 * v).round() as u8);
            peak = peak.max(pixel[0]);
            if *dst != pixel {
                *dst = pixel;
                changed = true;
            }
        }
        self.max_coverage = f32::from(peak) / 255.0;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(seed: u32, tick: u64, full: bool) -> View {
        let front = regional::sample(
            &regional::Regional::default(),
            seed.into(),
            tick,
            [0, 0],
            0,
            0,
            vx_core::gen::biome::SEA_LEVEL,
        );
        View {
            front,
            tick,
            alpha: 0.0,
            seed,
            full,
            wind: [0.0; 2],
        }
    }

    fn reference_pixels(
        config: &regional::Regional,
        seed: u32,
        sample_tick: u64,
        center: [i32; 2],
        full: bool,
    ) -> (Vec<[u8; 2]>, f32) {
        let mut pixels = Vec::with_capacity(CELL_COUNT);
        let mut peak = 0;
        for z in -HALF..=HALF {
            for x in -HALF..=HALF {
                let at = [
                    center[0].saturating_add(x).saturating_mul(FRONT_STEP),
                    center[1].saturating_add(z).saturating_mul(FRONT_STEP),
                ];
                let local = climate_at(seed, at[0], at[1]);
                let mut f = regional::sample(
                    config,
                    seed.into(),
                    sample_tick,
                    at,
                    local.temperature,
                    local.humidity,
                    vx_core::gen::biome::SEA_LEVEL,
                );
                scale_cover(&mut f);
                let cover = if full {
                    f.coverage
                } else {
                    f.coverage.max(f.high * 0.75)
                };
                let pixel = [cover, f.overcast].map(|v| (255.0 * v).round() as u8);
                peak = peak.max(pixel[0]);
                pixels.push(pixel);
            }
        }
        (pixels, f32::from(peak) / 255.0)
    }

    #[test]
    fn cadencia_se_acota_por_velocidad_eventos_y_tope() {
        let check = |config: regional::Regional, expected: u64| {
            let lag = regional::Lag::new(&config.motion, 7);
            assert_eq!(refresh_ticks(&config, &lag), expected, "cfg={config:?}");
        };
        let default = regional::Regional::default();
        check(default, MAX_REFRESH_TICKS);

        let mut slow = default;
        slow.motion.speed_cm_s = 0;
        check(slow, MAX_REFRESH_TICKS);

        let mut medium_fast = default;
        medium_fast.motion.speed_cm_s = 2_000;
        check(medium_fast, 16);

        let mut fast = default;
        fast.motion.speed_cm_s = u32::MAX;
        check(fast, 3);

        let mut short_transition = default;
        short_transition.calendar.transition_ticks = 20;
        check(short_transition, 2);
        short_transition.calendar.transition_ticks = 1;
        check(short_transition, 1);

        let mut short_rain = default;
        short_rain.calendar.rain_ticks = 20;
        short_rain.calendar.storm_ticks = 0;
        check(short_rain, 2);

        let mut short_storm = default;
        short_storm.calendar.rain_ticks = 100;
        short_storm.calendar.storm_ticks = 20;
        check(short_storm, 2);

        let mut tight_days = default;
        tight_days.calendar.cycle_days = 2;
        tight_days.calendar.clear_days = 1;
        tight_days.calendar.wet_days = 1;
        tight_days.calendar.day_ticks = 1_200;
        tight_days.calendar.rain_ticks = 1_100;
        tight_days.calendar.transition_ticks = 600;
        check(tight_days, 20);

        let mut wet_gap = default;
        wet_gap.calendar.clear_days = 0;
        wet_gap.calendar.wet_days = 2;
        wet_gap.calendar.day_ticks = 30_000;
        wet_gap.calendar.rain_ticks = 29_900;
        wet_gap.calendar.transition_ticks = 1_800;
        check(wet_gap, 6);

        let mut normal_only = default;
        normal_only.calendar.clear_days = 0;
        normal_only.calendar.wet_days = 0;
        normal_only.calendar.transition_ticks = 10;
        check(normal_only, MAX_REFRESH_TICKS);
    }

    #[test]
    fn cache_temporal_y_omision_de_subida_sin_cambios() {
        let mut clear = regional::Regional::default();
        clear.calendar.clear_days = clear.calendar.cycle_days;
        clear.calendar.wet_days = 0;
        let mut grid = Grid::default();
        let mut eye = [0.5, 410.0, 0.5];

        let first = grid.update(&clear, view(17, 0, true), eye);
        assert!(first.pixels.is_some());
        assert_eq!(first.max_coverage, 0.0);

        let same_bucket = grid.update(&clear, view(17, MAX_REFRESH_TICKS - 1, true), eye);
        assert!(same_bucket.pixels.is_none());

        let next_bucket = grid.update(&clear, view(17, MAX_REFRESH_TICKS, true), eye);
        assert!(next_bucket.pixels.is_none());
        assert_eq!(grid.stamp.expect("stamp activo").bucket, 1);

        eye[0] += FRONT_STEP as f32;
        let moved = grid.update(&clear, view(17, MAX_REFRESH_TICKS, true), eye);
        assert!(moved.pixels.is_some());

        // Con transición rápida, dos cubetas distintas con bytes diferentes sí suben textura.
        let mut rapid = regional::Regional::default();
        rapid.calendar.cycle_days = 1;
        rapid.calendar.clear_days = 0;
        rapid.calendar.wet_days = 1;
        rapid.calendar.day_ticks = 1_200;
        rapid.calendar.rain_ticks = 20;
        rapid.calendar.transition_ticks = 20;
        rapid.calendar.storm_ticks = 0;
        let lag = regional::Lag::new(&rapid.motion, 17);
        let refresh = refresh_ticks(&rapid, &lag);
        assert_eq!(refresh, 2);

        let mut rapid_grid = Grid::default();
        let base_eye = [0.5, 410.0, 0.5];
        let base_map = rapid_grid.update(&rapid, view(17, 0, true), base_eye);
        let base_pixels = base_map.pixels.expect("primera carga").to_vec();
        let mut saw_change = false;
        for step in 1..600u64 {
            let tick = step * refresh;
            let frame = rapid_grid.update(&rapid, view(17, tick, true), base_eye);
            if let Some(pixels) = frame.pixels {
                assert_ne!(pixels, base_pixels.as_slice());
                let (exp_px, exp_max) = reference_pixels(&rapid, 17, tick, [0, 0], true);
                assert_eq!(pixels, exp_px.as_slice());
                assert_eq!(frame.max_coverage, exp_max);
                saw_change = true;
                break;
            }
        }
        assert!(saw_change, "debió detectar el evento rápido");
    }

    #[test]
    fn solape_negativo_e_invalidaciones_por_reset_seed_config_y_full() {
        let cfg = regional::Regional::default();
        let mut grid = Grid::default();
        let seed = 31;
        let tick = 10_000;
        let lag = regional::Lag::new(&cfg.motion, seed.into());
        let refresh = refresh_ticks(&cfg, &lag);
        let sample_tick = (tick / refresh) * refresh;

        let eye_for = |center: [i32; 2]| {
            [
                center[0] as f32 * FRONT_STEP as f32 + 0.25,
                410.0,
                center[1] as f32 * FRONT_STEP as f32 + 0.25,
            ]
        };

        let centers = [
            [-3, -2],
            [-2, -2],
            [-3, -2],
            [-3, -1],
            [-3, -2],
            [-4, -1],
            [-3, -2],
            [37, -42],
        ];
        for center in centers {
            let frame = grid.update(&cfg, view(seed, tick, true), eye_for(center));
            let (exp_px, exp_max) = reference_pixels(&cfg, seed, sample_tick, center, true);
            assert_eq!(frame.pixels, Some(exp_px.as_slice()), "center={center:?}");
            assert_eq!(frame.max_coverage, exp_max, "center={center:?}");
        }

        let center = *centers.last().expect("último centro");
        let eye = eye_for(center);

        // `reset` limpia el estado temporal y espacial y fuerza la siguiente carga.
        grid.reset();
        assert!(grid.stamp.is_none());
        assert!(grid.spatial.is_none());
        let after_reset = grid.update(&cfg, view(seed, tick, true), eye);
        let (exp_px, exp_max) = reference_pixels(&cfg, seed, sample_tick, center, true);
        assert_eq!(after_reset.pixels, Some(exp_px.as_slice()));
        assert_eq!(after_reset.max_coverage, exp_max);

        // Cambiar `full` (modo 2D) invalida la subida y conserva la equivalencia.
        let low_2d = grid.update(&cfg, view(seed, tick, false), eye);
        let (exp_2d, exp_2d_max) = reference_pixels(&cfg, seed, sample_tick, center, false);
        assert_eq!(low_2d.pixels, Some(exp_2d.as_slice()));
        assert_eq!(low_2d.max_coverage, exp_2d_max);

        // Cambiar `seed` invalida la caché espacial y temporal.
        let new_seed = 97;
        let new_seed_refresh =
            refresh_ticks(&cfg, &regional::Lag::new(&cfg.motion, new_seed.into()));
        let new_seed_tick = (tick / new_seed_refresh) * new_seed_refresh;
        let by_seed = grid.update(&cfg, view(new_seed, tick, false), eye);
        let (exp_seed, exp_seed_max) =
            reference_pixels(&cfg, new_seed, new_seed_tick, center, false);
        assert_eq!(by_seed.pixels, Some(exp_seed.as_slice()));
        assert_eq!(by_seed.max_coverage, exp_seed_max);
        assert_eq!(grid.spatial.as_ref().expect("spatial").seed, new_seed);

        // Cambiar `config` invalida la caché espacial, temporal y la cadencia.
        let mut new_cfg = cfg;
        new_cfg.motion.bearing_deg = 120;
        new_cfg.motion.speed_cm_s = 2_000;
        let new_cfg_refresh = refresh_ticks(
            &new_cfg,
            &regional::Lag::new(&new_cfg.motion, new_seed.into()),
        );
        assert_eq!(new_cfg_refresh, 16);
        let new_cfg_tick = (tick / new_cfg_refresh) * new_cfg_refresh;
        let by_cfg = grid.update(&new_cfg, view(new_seed, tick, false), eye);
        let (exp_cfg, exp_cfg_max) =
            reference_pixels(&new_cfg, new_seed, new_cfg_tick, center, false);
        assert_eq!(by_cfg.pixels, Some(exp_cfg.as_slice()));
        assert_eq!(by_cfg.max_coverage, exp_cfg_max);
        assert_eq!(
            grid.spatial.as_ref().expect("spatial").refresh_ticks,
            new_cfg_refresh
        );

        // `tick = u64::MAX` mantiene cuantización segura sin desbordamiento.
        let max_sample = (u64::MAX / new_cfg_refresh) * new_cfg_refresh;
        let at_max = grid.update(&new_cfg, view(new_seed, u64::MAX, false), eye);
        let (exp_max_px, exp_max_cov) =
            reference_pixels(&new_cfg, new_seed, max_sample, center, false);
        if let Some(pixels) = at_max.pixels {
            assert_eq!(pixels, exp_max_px.as_slice());
        }
        assert_eq!(at_max.max_coverage, exp_max_cov);
    }
}
