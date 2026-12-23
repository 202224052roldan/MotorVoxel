//! Espesor visual sobre las caras expuestas. El historial se reconstruye con el reloj
//! guardado, sin simular columnas descargadas ni escribir bloques o datos de partida.
use super::{
    climate_at, config::Settings, front::regional, surface_height, Climate, Front, RoofMap,
    Streamer, View, WorldKind,
};
use vx_render::clouds::SnowCoverFrame;

const SIDE: usize = 32;
const STEP: i32 = 16;
const POINTS: usize = 4;
const REFRESH: u64 = 10;
const SAMPLES: u64 = 64;
const MAX_FULL: usize = (SAMPLES - 1) as usize;
const GRID_POINTS: usize = POINTS * POINTS;

#[derive(Default)]
pub(super) struct Pack {
    stamp: Option<(u64, [i32; 2], bool)>,
    sample: Option<(u64, [i32; 2])>,
    grid: [[f32; POINTS]; POINTS],
    cache: Option<Box<HistoryCache>>,
    preview_tick: Option<u64>,
    preview_depth: f32,
    cells: Vec<[f32; 2]>,
    visible: bool,
}

fn rate(snow: f32, rain: f32, settings: Settings) -> f32 {
    if snow > 0.0 {
        snow / settings.buildup as f32
    } else {
        -(1.0 + 2.0 * rain) / settings.thaw as f32
    }
}

fn advance(depth: f32, snow: f32, rain: f32, ticks: u64, settings: Settings) -> f32 {
    (depth + ticks as f32 * rate(snow, rain, settings)).clamp(0.0, 1.0)
}

/// Ventana acotada y anclada a la época del mundo. El mismo lugar y tick producen el
/// mismo manto aunque el jugador haya estado lejos, con un máximo de 64 intervalos.
#[cfg(test)]
fn history(settings: Settings, seed: u32, tick: u64, at: [i32; 2]) -> f32 {
    let c = climate_at(seed, at[0], at[1]);
    let height = surface_height(WorldKind::VerticalBiomes, at[0], at[1], seed);
    // Temperatura y cota naturales son estables en esta columna.
    if super::front::snow_factor(c.temperature, height) == 0.0 {
        return 0.0;
    }
    let step = (settings.buildup + settings.thaw).div_ceil(SAMPLES - 1);
    let mut t = (tick / step).saturating_sub(SAMPLES - 1) * step;
    let mut depth = 0.0;
    while t < tick {
        let end = t.saturating_add(step).min(tick);
        let f = regional::sample(
            &settings.region,
            seed.into(),
            t + (end - t) / 2,
            at,
            c.temperature,
            c.humidity,
            height,
        );
        depth = advance(
            depth,
            f.precipitation * f.snow,
            f.precipitation * (1.0 - f.snow),
            end - t,
            settings,
        );
        t = end;
    }
    depth
}

#[derive(Clone, Copy)]
struct Column {
    climate: Climate,
    height: i32,
}

/// Fuentes de muestreo puras; en pruebas permiten contar llamadas sin cambiar el algoritmo.
trait Source {
    fn climate(&mut self, seed: u32, at: [i32; 2]) -> Climate;
    fn height(&mut self, seed: u32, at: [i32; 2]) -> i32;
    fn front(
        &mut self,
        settings: &Settings,
        seed: u32,
        tick: u64,
        at: [i32; 2],
        column: Column,
    ) -> Front;
}

struct WorldSource;

impl Source for WorldSource {
    fn climate(&mut self, seed: u32, at: [i32; 2]) -> Climate {
        climate_at(seed, at[0], at[1])
    }

    fn height(&mut self, seed: u32, at: [i32; 2]) -> i32 {
        surface_height(WorldKind::VerticalBiomes, at[0], at[1], seed)
    }

    fn front(
        &mut self,
        settings: &Settings,
        seed: u32,
        tick: u64,
        at: [i32; 2],
        column: Column,
    ) -> Front {
        regional::sample(
            &settings.region,
            seed.into(),
            tick,
            at,
            column.climate.temperature,
            column.climate.humidity,
            column.height,
        )
    }
}

struct SampleCtx<'a, S> {
    seed: u32,
    settings: Settings,
    step: u64,
    source: &'a mut S,
}

impl<S: Source> SampleCtx<'_, S> {
    fn slot_delta(&mut self, slot: u64, at: [i32; 2], column: Column) -> f32 {
        let start = slot * self.step;
        let f = self
            .source
            .front(&self.settings, self.seed, start + self.step / 2, at, column);
        self.step as f32
            * rate(
                f.precipitation * f.snow,
                f.precipitation * (1.0 - f.snow),
                self.settings,
            )
    }
}

fn slot_index(slot: u64) -> usize {
    (slot % MAX_FULL as u64) as usize
}

fn point_coord(first: [i32; 2], x: usize, z: usize) -> [i32; 2] {
    [
        first[0].saturating_add(x as i32 * STEP),
        first[1].saturating_add(z as i32 * STEP),
    ]
}

fn interval_step(settings: Settings) -> u64 {
    (settings.buildup + settings.thaw).div_ceil(SAMPLES - 1)
}

/// Ventana circular acotada de los hasta 63 intervalos completos previos a `tick`.
struct IntervalWindow {
    start_slot: u64,
    end_slot: u64,
    prefix_depth: f32,
    deltas: Vec<f32>,
}

impl IntervalWindow {
    fn new(free_deltas: &mut Vec<Vec<f32>>) -> Self {
        let deltas = if let Some(mut buf) = free_deltas.pop() {
            buf.resize(MAX_FULL, 0.0);
            buf
        } else {
            vec![0.0; MAX_FULL]
        };
        Self {
            start_slot: 0,
            end_slot: 0,
            prefix_depth: 0.0,
            deltas,
        }
    }

    fn eval<S: Source>(
        &mut self,
        ctx: &mut SampleCtx<'_, S>,
        tick: u64,
        at: [i32; 2],
        column: Column,
    ) -> f32 {
        let new_end = tick / ctx.step;
        let new_start = new_end.saturating_sub(SAMPLES - 1);
        let ov_start = self.start_slot.max(new_start);
        let ov_end = self.end_slot.min(new_end);
        // Al ser `new_end - new_start <= MAX_FULL`, los índices módulo MAX_FULL de los
        // huecos nuevos no pisan ninguna entrada reutilizada de `[ov_start, ov_end)`.
        if new_start == self.start_slot && new_end >= self.end_slot {
            for slot in self.end_slot..new_end {
                let step_delta = ctx.slot_delta(slot, at, column);
                self.deltas[slot_index(slot)] = step_delta;
                self.prefix_depth = (self.prefix_depth + step_delta).clamp(0.0, 1.0);
            }
        } else if ov_start < ov_end {
            for slot in (new_start..ov_start).chain(ov_end..new_end) {
                self.deltas[slot_index(slot)] = ctx.slot_delta(slot, at, column);
            }
            // Se repliega en el mismo orden desde cero para conservar la aritmética f32.
            let mut depth = 0.0;
            for slot in new_start..new_end {
                depth = (depth + self.deltas[slot_index(slot)]).clamp(0.0, 1.0);
            }
            self.prefix_depth = depth;
        } else {
            let mut depth = 0.0;
            for slot in new_start..new_end {
                let step_delta = ctx.slot_delta(slot, at, column);
                self.deltas[slot_index(slot)] = step_delta;
                depth = (depth + step_delta).clamp(0.0, 1.0);
            }
            self.prefix_depth = depth;
        }
        self.start_slot = new_start;
        self.end_slot = new_end;

        let tail_start = new_end * ctx.step;
        if tail_start < tick {
            let len = tick - tail_start;
            let f = ctx
                .source
                .front(&ctx.settings, ctx.seed, tail_start + len / 2, at, column);
            advance(
                self.prefix_depth,
                f.precipitation * f.snow,
                f.precipitation * (1.0 - f.snow),
                len,
                ctx.settings,
            )
        } else {
            self.prefix_depth
        }
    }
}

enum ColumnState {
    Dry,
    Snowy {
        column: Column,
        window: IntervalWindow,
        last_eval: Option<(u64, f32)>,
    },
}

struct PointCache {
    at: [i32; 2],
    state: ColumnState,
}

impl PointCache {
    fn new<S: Source>(
        at: [i32; 2],
        ctx: &mut SampleCtx<'_, S>,
        free_deltas: &mut Vec<Vec<f32>>,
    ) -> Self {
        let column = Column {
            climate: ctx.source.climate(ctx.seed, at),
            height: ctx.source.height(ctx.seed, at),
        };
        // Temperatura y cota naturales son estables en esta columna.
        let state = if !super::front::can_precipitate(column.climate.humidity)
            || super::front::snow_factor(column.climate.temperature, column.height) == 0.0
        {
            ColumnState::Dry
        } else {
            ColumnState::Snowy {
                column,
                window: IntervalWindow::new(free_deltas),
                last_eval: None,
            }
        };
        Self { at, state }
    }

    fn eval<S: Source>(&mut self, ctx: &mut SampleCtx<'_, S>, tick: u64) -> f32 {
        let ColumnState::Snowy {
            column,
            window,
            last_eval,
        } = &mut self.state
        else {
            return 0.0;
        };
        if let Some((_, depth)) = (*last_eval).filter(|&(t, _)| t == tick) {
            return depth;
        }
        let depth = window.eval(ctx, tick, self.at, *column);
        *last_eval = Some((tick, depth));
        depth
    }
}

/// Caché en heap de los 16 puntos de la rejilla indexados por coordenada mundial.
struct HistoryCache {
    seed: u32,
    settings: Settings,
    points: Vec<PointCache>,
    scratch: Vec<PointCache>,
    free_deltas: Vec<Vec<f32>>,
}

impl HistoryCache {
    fn new(seed: u32, settings: Settings) -> Self {
        Self {
            seed,
            settings,
            points: Vec::with_capacity(GRID_POINTS),
            scratch: Vec::with_capacity(GRID_POINTS),
            free_deltas: Vec::new(),
        }
    }

    fn reset(&mut self, seed: u32, settings: Settings) {
        self.recycle_evicted();
        self.scratch.clear();
        self.seed = seed;
        self.settings = settings;
    }

    fn recycle_evicted(&mut self) {
        for entry in self.points.drain(..) {
            if let ColumnState::Snowy { window, .. } = entry.state {
                self.free_deltas.push(window.deltas);
            }
        }
    }

    fn refresh<S: Source>(
        &mut self,
        eval_tick: u64,
        first: [i32; 2],
        source: &mut S,
    ) -> [[f32; POINTS]; POINTS] {
        let mut ctx = SampleCtx {
            seed: self.seed,
            settings: self.settings,
            step: interval_step(self.settings),
            source,
        };
        self.scratch.clear();
        let mut grid = [[0.0; POINTS]; POINTS];
        let mut missing_mask: u16 = 0;
        // Reutilizar primero las entradas que siguen dentro de la rejilla al cruzar STEP.
        for idx in 0..GRID_POINTS {
            let [x, z] = [idx % POINTS, idx / POINTS];
            let at = point_coord(first, x, z);
            if let Some(pos) = self.points.iter().position(|entry| entry.at == at) {
                let mut entry = self.points.swap_remove(pos);
                grid[z][x] = entry.eval(&mut ctx, eval_tick);
                self.scratch.push(entry);
            } else {
                missing_mask |= 1u16 << idx;
            }
        }
        self.recycle_evicted();
        if missing_mask != 0 {
            for idx in 0..GRID_POINTS {
                if (missing_mask & (1u16 << idx)) == 0 {
                    continue;
                }
                let [x, z] = [idx % POINTS, idx / POINTS];
                let at = point_coord(first, x, z);
                let mut entry = PointCache::new(at, &mut ctx, &mut self.free_deltas);
                grid[z][x] = entry.eval(&mut ctx, eval_tick);
                self.scratch.push(entry);
            }
        }
        std::mem::swap(&mut self.points, &mut self.scratch);
        grid
    }
}

fn interpolate(points: &[[f32; POINTS]; POINTS], offset: [i32; 2]) -> f32 {
    let [x, z] = offset.map(|v| (v / STEP) as usize);
    let [u, v] = offset.map(|v| (v % STEP) as f32 / STEP as f32);
    let row = |i: usize| points[i][x] * (1.0 - u) + points[i][x + 1] * u;
    row(z) * (1.0 - v) + row(z + 1) * v
}

impl Pack {
    fn amounts(
        &mut self,
        settings: Settings,
        view: View,
        preview: bool,
        first: [i32; 2],
        eye: [i32; 2],
    ) -> [[f32; POINTS]; POINTS] {
        self.amounts_with(settings, view, preview, first, eye, &mut WorldSource)
    }

    fn amounts_with<S: Source>(
        &mut self,
        settings: Settings,
        view: View,
        preview: bool,
        first: [i32; 2],
        eye: [i32; 2],
        source: &mut S,
    ) -> [[f32; POINTS]; POINTS] {
        if preview {
            // Las pruebas manuales duran una sesión. Al pasar de nieve a sol
            // se conserva el espesor alcanzado para que el deshielo sea gradual.
            let elapsed = self
                .preview_tick
                .replace(view.tick)
                .map_or(0, |last| view.tick.saturating_sub(last));
            let f = view.front;
            self.preview_depth = advance(
                self.preview_depth,
                f.precipitation * f.snow,
                f.precipitation * (1.0 - f.snow),
                elapsed,
                settings,
            );
            return [[self.preview_depth; POINTS]; POINTS];
        }
        self.preview_tick = None;
        // Caminar un bloque solo desplaza las tapas. La historia se comparte
        // hasta cruzar una celda de 16 bloques o vencer el siguiente medio segundo.
        let key = (view.tick / REFRESH, first);
        let cache = self
            .cache
            .get_or_insert_with(|| Box::new(HistoryCache::new(view.seed, settings)));
        let config_changed = cache.seed != view.seed || cache.settings != settings;
        if config_changed {
            cache.reset(view.seed, settings);
        }
        // Si toda la rejilla es árida o cálida no cambia al avanzar el reloj.
        // Cruzar una franja o cambiar de mundo sí puede traer puntos nevados.
        if config_changed
            || self.sample.is_none_or(|(_, at)| at != first)
            || (self.sample != Some(key)
                && cache
                    .points
                    .iter()
                    .any(|p| matches!(p.state, ColumnState::Snowy { .. })))
        {
            self.grid = cache.refresh(key.0 * REFRESH, first, source);
            self.sample = Some(key);
        }
        self.preview_depth = interpolate(&self.grid, [eye[0] - first[0], eye[1] - first[1]]);
        self.grid
    }

    pub(super) fn frame(
        &mut self,
        settings: Settings,
        view: View,
        preview: bool,
        terrain: (&mut RoofMap, &Streamer),
        eye: [f32; 3],
        light: [f32; 3],
    ) -> Option<SnowCoverFrame<'_>> {
        if settings.depth_mm == 0 {
            return None;
        }
        let (roofs, world) = terrain;
        let pos = [eye[0], eye[2]].map(|v| v.floor() as i32);
        let origin = pos.map(|p| p.saturating_sub(SIDE as i32 / 2));
        let stamp = (view.tick / REFRESH, origin, preview);
        let changed = self.stamp != Some(stamp);
        if changed {
            self.stamp = Some(stamp);
            let first = origin.map(|p| p.div_euclid(STEP) * STEP);
            let grid = self.amounts(settings, view, preview, first, pos);
            self.visible = false;
            if grid.iter().flatten().any(|&n| n > 0.0) {
                let depth_mm = f32::from(settings.depth_mm);
                let depth_at = |x: i32, z: i32| {
                    interpolate(&grid, [x - first[0], z - first[1]]) * depth_mm * 0.001
                };
                self.visible =
                    roofs.fill_snow_cells(world, eye, origin, depth_at, &mut self.cells)?;
            }
        }
        self.visible.then(|| SnowCoverFrame {
            origin,
            cells: changed.then_some(self.cells.as_slice()),
            light,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acumula_en_proporcion_satura_y_se_funde_con_lluvia_o_sol() {
        let cfg = Settings::default();
        assert_eq!(advance(0.0, 0.5, 0.0, cfg.buildup, cfg), 0.5);
        assert_eq!(advance(0.5, 1.0, 0.0, cfg.buildup, cfg), 1.0);
        assert_eq!(advance(1.0, 0.0, 0.0, cfg.thaw, cfg), 0.0);
        assert!(
            advance(1.0, 0.0, 1.0, cfg.thaw / 2, cfg) < advance(1.0, 0.0, 0.0, cfg.thaw / 2, cfg)
        );
    }

    #[test]
    fn historia_de_montana_reproducible_sin_cargar_el_mundo() {
        let mut cfg = Settings::default();
        let calendar = &mut cfg.region.calendar;
        calendar.cycle_days = 1;
        calendar.clear_days = 0;
        calendar.wet_days = 1;
        calendar.rain_ticks = calendar.day_ticks;
        let at = [535, 518];
        let depth = history(cfg, 129, cfg.buildup, at);
        assert!(depth > 0.6);
        assert_eq!(history(cfg, 129, 0, at), 0.0);
        assert_eq!(history(cfg, 129, cfg.buildup, at), depth);
        assert_eq!(history(cfg, 11, cfg.buildup, at), 0.0);
        assert!(history(cfg, 129, u64::MAX, at).is_finite());
    }

    fn snowy_settings() -> Settings {
        let mut cfg = Settings::default();
        let calendar = &mut cfg.region.calendar;
        calendar.cycle_days = 1;
        calendar.clear_days = 0;
        calendar.wet_days = 1;
        calendar.rain_ticks = calendar.day_ticks;
        cfg
    }

    fn make_view(seed: u32, tick: u64, front: Front) -> View {
        View {
            front,
            tick,
            alpha: 0.0,
            seed,
            full: true,
            wind: [0.0; 2],
        }
    }

    fn synthetic_front(tick: u64, at: [i32; 2], snow_amount: f32) -> Front {
        let snowing = (tick / 134 + u64::from(at[0].unsigned_abs() / 16)).is_multiple_of(2);
        let precipitation = if snowing { snow_amount } else { 0.0 };
        let snow = if snowing { 1.0 } else { 0.0 };
        Front {
            coverage: 1.0,
            overcast: 1.0,
            precipitation,
            snow,
            storm: 0.0,
            flash: 0.0,
            base_y: 1034.0,
            top_y: 2134.0,
            shape: 0.15,
            high: 0.0,
            high_y: 3384.0,
            kind: if snowing {
                vx_core::sim::weather::front::WeatherKind::Snow
            } else {
                vx_core::sim::weather::front::WeatherKind::Overcast
            },
        }
    }

    fn reference_history_with<F: Fn(u64, [i32; 2], Column) -> Front>(
        settings: Settings,
        tick: u64,
        at: [i32; 2],
        column: Column,
        sample_front: F,
    ) -> f32 {
        if vx_core::sim::weather::front::snow_factor(column.climate.temperature, column.height)
            == 0.0
        {
            return 0.0;
        }
        let step = (settings.buildup + settings.thaw).div_ceil(SAMPLES - 1);
        let mut t = (tick / step).saturating_sub(SAMPLES - 1) * step;
        let mut depth = 0.0;
        while t < tick {
            let end = t.saturating_add(step).min(tick);
            let f = sample_front(t + (end - t) / 2, at, column);
            let snow = f.precipitation * f.snow;
            let rain = f.precipitation * (1.0 - f.snow);
            let delta = if snow > 0.0 {
                snow / settings.buildup as f32
            } else {
                -(1.0 + 2.0 * rain) / settings.thaw as f32
            };
            depth = (depth + (end - t) as f32 * delta).clamp(0.0, 1.0);
            t = end;
        }
        depth
    }

    fn reference_world_lattice(
        settings: Settings,
        seed: u32,
        tick: u64,
        first: [i32; 2],
    ) -> [[f32; POINTS]; POINTS] {
        std::array::from_fn(|z| {
            std::array::from_fn(|x| {
                let at = [
                    first[0].saturating_add(x as i32 * STEP),
                    first[1].saturating_add(z as i32 * STEP),
                ];
                let column = Column {
                    climate: climate_at(seed, at[0], at[1]),
                    height: surface_height(WorldKind::VerticalBiomes, at[0], at[1], seed),
                };
                reference_history_with(settings, tick, at, column, |sample_tick, pos, col| {
                    regional::sample(
                        &settings.region,
                        seed.into(),
                        sample_tick,
                        pos,
                        col.climate.temperature,
                        col.climate.humidity,
                        col.height,
                    )
                })
            })
        })
    }

    fn reference_synthetic_lattice(
        settings: Settings,
        column: Column,
        tick: u64,
        first: [i32; 2],
    ) -> [[f32; POINTS]; POINTS] {
        std::array::from_fn(|z| {
            std::array::from_fn(|x| {
                let at = [
                    first[0].saturating_add(x as i32 * STEP),
                    first[1].saturating_add(z as i32 * STEP),
                ];
                reference_history_with(settings, tick, at, column, |sample_tick, pos, _| {
                    synthetic_front(sample_tick, pos, 0.6)
                })
            })
        })
    }

    fn assert_grid_bits(got: [[f32; POINTS]; POINTS], want: [[f32; POINTS]; POINTS], ctx: &str) {
        for z in 0..POINTS {
            for x in 0..POINTS {
                assert_eq!(
                    got[z][x].to_bits(),
                    want[z][x].to_bits(),
                    "{ctx} en ({x}, {z}): got={} want={}",
                    got[z][x],
                    want[z][x]
                );
            }
        }
    }

    struct SyntheticSource {
        column: Column,
    }

    impl Source for SyntheticSource {
        fn climate(&mut self, _seed: u32, _at: [i32; 2]) -> Climate {
            self.column.climate
        }

        fn height(&mut self, _seed: u32, _at: [i32; 2]) -> i32 {
            self.column.height
        }

        fn front(
            &mut self,
            _settings: &Settings,
            _seed: u32,
            tick: u64,
            at: [i32; 2],
            _column: Column,
        ) -> Front {
            synthetic_front(tick, at, 0.6)
        }
    }

    struct CountingSource<S> {
        inner: S,
        climate_calls: usize,
        height_calls: usize,
        front_calls: usize,
    }

    impl<S> CountingSource<S> {
        fn new(inner: S) -> Self {
            Self {
                inner,
                climate_calls: 0,
                height_calls: 0,
                front_calls: 0,
            }
        }

        fn take_counts(&mut self) -> (usize, usize, usize) {
            let counts = (self.climate_calls, self.height_calls, self.front_calls);
            self.climate_calls = 0;
            self.height_calls = 0;
            self.front_calls = 0;
            counts
        }
    }

    impl<S: Source> Source for CountingSource<S> {
        fn climate(&mut self, seed: u32, at: [i32; 2]) -> Climate {
            self.climate_calls += 1;
            self.inner.climate(seed, at)
        }

        fn height(&mut self, seed: u32, at: [i32; 2]) -> i32 {
            self.height_calls += 1;
            self.inner.height(seed, at)
        }

        fn front(
            &mut self,
            settings: &Settings,
            seed: u32,
            tick: u64,
            at: [i32; 2],
            column: Column,
        ) -> Front {
            self.front_calls += 1;
            self.inner.front(settings, seed, tick, at, column)
        }
    }

    #[test]
    fn cache_equivale_a_referencia_en_saltos_extremos_y_config() {
        let mut cfg = snowy_settings();
        let step = interval_step(cfg);
        let front = synthetic_front(0, [0, 0], 0.0);
        let mut pack = Pack::default();

        // Incluye `[535, 518]` en el índice `(1, 1)`, además de saltos atrás/adelante y u64::MAX.
        let mountain_first = [535 - STEP, 518 - STEP];
        for (tick, first, seed) in [
            (0, mountain_first, 129),
            (REFRESH, mountain_first, 129),
            (step * 3 + 10, mountain_first, 129),
            (step * 2, mountain_first, 129),
            (step * 62 + 120, mountain_first, 129),
            (step * 63 + 20, mountain_first, 129),
            (step * 64 + 20, mountain_first, 129),
            (step * 62 + 10, mountain_first, 129),
            (step * 500 + 30, mountain_first, 129),
            (step * 20 + 10, mountain_first, 129),
            (u64::MAX, mountain_first, 129),
            (0, mountain_first, 129),
            (step * 64 + 20, [-32, -48], 129),
            (step * 64 + 20, [-16, -32], 129),
            (step * 64 + 20, [-16, -32], 11),
            (step * 64 + 20, [-16, -32], 129),
        ] {
            let eye = [first[0] + STEP, first[1] + STEP];
            let got = pack.amounts(cfg, make_view(seed, tick, front), false, first, eye);
            let want = reference_world_lattice(cfg, seed, (tick / REFRESH) * REFRESH, first);
            assert_grid_bits(
                got,
                want,
                &format!("tick={tick} first={first:?} seed={seed}"),
            );
        }

        // Invalidación por configuración en la misma clave `(tick / REFRESH, first)`.
        let fixed_tick = step * 64 + 20;
        let eye = [mountain_first[0] + STEP, mountain_first[1] + STEP];
        cfg.region.motion.bearing_deg = 120;
        assert_grid_bits(
            pack.amounts(
                cfg,
                make_view(129, fixed_tick, front),
                false,
                mountain_first,
                eye,
            ),
            reference_world_lattice(cfg, 129, (fixed_tick / REFRESH) * REFRESH, mountain_first),
            "cambio de rumbo",
        );

        cfg.region.calendar.clear_days = 1;
        cfg.region.calendar.wet_days = 0;
        assert_grid_bits(
            pack.amounts(
                cfg,
                make_view(129, fixed_tick, front),
                false,
                mountain_first,
                eye,
            ),
            reference_world_lattice(cfg, 129, (fixed_tick / REFRESH) * REFRESH, mountain_first),
            "cambio de calendario",
        );

        cfg.buildup = 20;
        cfg.thaw = 20;
        assert_grid_bits(
            pack.amounts(
                cfg,
                make_view(129, fixed_tick, front),
                false,
                mountain_first,
                eye,
            ),
            reference_world_lattice(cfg, 129, (fixed_tick / REFRESH) * REFRESH, mountain_first),
            "cambio de buildup/thaw (step=1)",
        );
    }

    #[test]
    fn cache_cuenta_muestras_en_refresco_cruce_y_movimiento() {
        let cfg = Settings::default();
        assert_eq!(interval_step(cfg), 134);
        let column = Column {
            climate: Climate {
                temperature: 0,
                humidity: u16::MAX,
            },
            height: 700,
        };
        let front = synthetic_front(0, [0, 0], 0.0);
        let mut source = CountingSource::new(SyntheticSource { column });
        let mut pack = Pack::default();

        let mut step_check = |tick: u64,
                              first: [i32; 2],
                              eye_delta: [i32; 2],
                              expected_counts: (usize, usize, usize),
                              label: &str| {
            let eye = [first[0] + eye_delta[0], first[1] + eye_delta[1]];
            let got = pack.amounts_with(
                cfg,
                make_view(7, tick, front),
                false,
                first,
                eye,
                &mut source,
            );
            assert_eq!(source.take_counts(), expected_counts, "{label}");
            let want = reference_synthetic_lattice(cfg, column, (tick / REFRESH) * REFRESH, first);
            assert_grid_bits(got, want, label);
        };

        // Arranque: 16 puntos nevados × (63 completos + 1 parcial) = 1024 muestras.
        step_check(10_000, [0, 0], [16, 16], (16, 16, 1024), "inicial");
        // Mismo intervalo de refresco caminando 1 bloque: 0 muestras.
        step_check(10_005, [0, 0], [17, 16], (0, 0, 0), "mismo refresco");
        // Segundo refresco dentro del intervalo 74 (`9916..10050`): solo 1 parcial por punto.
        step_check(10_010, [0, 0], [16, 16], (0, 0, 16), "segundo refresco");
        // Cruce exacto al múltiplo `75 * 134 = 10_050`: 1 completo nuevo y 0 parciales.
        step_check(10_050, [0, 0], [16, 16], (0, 0, 16), "cruce exacto");
        // Cruce al intervalo 76 (`10_184..`) con cola parcial: 1 completo + 1 parcial por punto.
        step_check(10_190, [0, 0], [16, 16], (0, 0, 32), "cruce con parcial");
        // Desplazamiento +STEP en X al mismo tick: 12 reutilizados y 4 nuevos.
        step_check(10_190, [STEP, 0], [16, 16], (4, 4, 256), "movimiento +X");
        // Desplazamiento +STEP en Z en el siguiente refresco: 12 parciales + 4 nuevos.
        step_check(
            10_200,
            [STEP, STEP],
            [16, 16],
            (4, 4, 268),
            "movimiento +Z y refresco",
        );
        // Retroceso de 1 intervalo con solape de 62 entradas (`10_050`, sin parcial).
        step_check(
            10_050,
            [STEP, STEP],
            [16, 16],
            (0, 0, 16),
            "salto atrás exacto",
        );
        // Retroceso de 1 intervalo con solape de 62 entradas y cola parcial (`10_040`).
        step_check(
            10_040,
            [STEP, STEP],
            [16, 16],
            (0, 0, 32),
            "salto atrás parcial",
        );
    }

    #[test]
    fn una_cima_arida_no_evalua_historial_y_vuelve_a_nevar_al_cambiar_de_semilla() {
        let cfg = snowy_settings();
        let mut pack = Pack::default();
        let front = synthetic_front(0, [0; 2], 1.0);
        for (seed, humidity) in [(1, 0), (2, u16::MAX)] {
            let column = Column {
                climate: Climate {
                    temperature: 0,
                    humidity,
                },
                height: 1400,
            };
            let mut source = CountingSource::new(SyntheticSource { column });
            for tick in [10_000, 10_010] {
                pack.amounts_with(
                    cfg,
                    make_view(seed, tick, front),
                    false,
                    [0; 2],
                    [16; 2],
                    &mut source,
                );
            }
            let (climates, heights, samples) = source.take_counts();
            assert_eq!((climates, heights), (16, 16));
            assert_eq!(samples > 0, humidity != 0);
        }
    }

    #[test]
    fn cachea_sitios_sin_nieve_con_cero_muestras_regionales() {
        let cfg = Settings::default();
        let column = Column {
            climate: Climate {
                temperature: u16::MAX,
                humidity: 0,
            },
            height: 384,
        };
        let front = synthetic_front(0, [0, 0], 0.0);
        let mut source = CountingSource::new(SyntheticSource { column });
        let mut pack = Pack::default();

        assert_eq!(
            pack.amounts_with(
                cfg,
                make_view(3, 10_000, front),
                false,
                [0, 0],
                [16, 16],
                &mut source
            ),
            [[0.0; POINTS]; POINTS]
        );
        assert_eq!(source.take_counts(), (16, 16, 0));

        assert_eq!(
            pack.amounts_with(
                cfg,
                make_view(3, 10_010, front),
                false,
                [0, 0],
                [16, 16],
                &mut source
            ),
            [[0.0; POINTS]; POINTS]
        );
        assert_eq!(source.take_counts(), (0, 0, 0));

        assert_eq!(
            pack.amounts_with(
                cfg,
                make_view(3, 10_190, front),
                false,
                [0, 0],
                [16, 16],
                &mut source
            ),
            [[0.0; POINTS]; POINTS]
        );
        assert_eq!(source.take_counts(), (0, 0, 0));

        assert_eq!(
            pack.amounts_with(
                cfg,
                make_view(3, 10_190, front),
                false,
                [STEP, 0],
                [32, 16],
                &mut source
            ),
            [[0.0; POINTS]; POINTS]
        );
        assert_eq!(source.take_counts(), (4, 4, 0));

        assert_eq!(
            pack.amounts_with(
                cfg,
                make_view(9, 10_190, front),
                false,
                [STEP, 0],
                [32, 16],
                &mut source
            ),
            [[0.0; POINTS]; POINTS]
        );
        assert_eq!(source.take_counts(), (16, 16, 0));
    }

    #[test]
    fn preview_permanece_separado_de_la_cache_de_historia() {
        let cfg = Settings::default();
        let column = Column {
            climate: Climate {
                temperature: 0,
                humidity: u16::MAX,
            },
            height: 700,
        };
        let mut source = CountingSource::new(SyntheticSource { column });
        let mut pack = Pack::default();

        let snow_front = Front {
            precipitation: 1.0,
            snow: 1.0,
            ..synthetic_front(0, [0, 0], 1.0)
        };
        let sun_front = synthetic_front(134, [0, 0], 0.0);

        let normal = pack.amounts_with(
            cfg,
            make_view(5, 10_000, sun_front),
            false,
            [0, 0],
            [16, 16],
            &mut source,
        );
        assert_eq!(source.take_counts(), (16, 16, 1024));
        let base_depth = interpolate(&normal, [16, 16]);
        assert!(base_depth > 0.0 && base_depth < 0.9, "base={base_depth}");

        let start = pack.amounts_with(
            cfg,
            make_view(5, 10_010, snow_front),
            true,
            [0, 0],
            [16, 16],
            &mut source,
        );
        assert_eq!(start, [[base_depth; POINTS]; POINTS]);
        let after_snow = pack.amounts_with(
            cfg,
            make_view(5, 10_010 + cfg.buildup / 2, snow_front),
            true,
            [0, 0],
            [16, 16],
            &mut source,
        );
        assert!(after_snow[0][0] > base_depth);
        let after_sun = pack.amounts_with(
            cfg,
            make_view(5, 10_010 + cfg.buildup / 2 + cfg.thaw / 4, sun_front),
            true,
            [0, 0],
            [16, 16],
            &mut source,
        );
        assert!(after_sun[0][0] < after_snow[0][0]);
        assert_eq!(source.take_counts(), (0, 0, 0));

        // Al salir de preview se recupera la caché intacta sin recalcular.
        let restored = pack.amounts_with(
            cfg,
            make_view(5, 10_000, sun_front),
            false,
            [0, 0],
            [16, 16],
            &mut source,
        );
        assert_eq!(source.take_counts(), (0, 0, 0));
        assert_grid_bits(restored, normal, "vuelta de preview");

        let next = pack.amounts_with(
            cfg,
            make_view(5, 10_010, sun_front),
            false,
            [0, 0],
            [16, 16],
            &mut source,
        );
        assert_eq!(source.take_counts(), (0, 0, 16));
        assert_grid_bits(
            next,
            reference_synthetic_lattice(cfg, column, 10_010, [0, 0]),
            "refresco tras preview",
        );
    }

    #[test]
    fn ventana_directa_en_u64_max_y_paso_uno() {
        let column = Column {
            climate: Climate {
                temperature: 0,
                humidity: u16::MAX,
            },
            height: 700,
        };
        for (buildup, thaw, expected_step) in [(2400, 6000, 134), (20, 20, 1), (63, 63, 2)] {
            let cfg = Settings {
                buildup,
                thaw,
                ..Settings::default()
            };
            assert_eq!(interval_step(cfg), expected_step);
            let mut source = CountingSource::new(SyntheticSource { column });
            let mut free = Vec::new();
            let mut window = IntervalWindow::new(&mut free);
            for tick in [u64::MAX - 1, u64::MAX, 0] {
                let got = {
                    let mut ctx = SampleCtx {
                        seed: 1,
                        settings: cfg,
                        step: expected_step,
                        source: &mut source,
                    };
                    window.eval(&mut ctx, tick, [16, 32], column)
                };
                let want =
                    reference_history_with(cfg, tick, [16, 32], column, |sample_tick, pos, _| {
                        synthetic_front(sample_tick, pos, 0.6)
                    });
                assert_eq!(
                    got.to_bits(),
                    want.to_bits(),
                    "step={expected_step} tick={tick}: got={got} want={want}"
                );
                let counts = source.take_counts();
                if expected_step == 1 && tick == u64::MAX {
                    assert_eq!(counts, (0, 0, 1));
                }
                if tick == 0 {
                    assert_eq!(counts, (0, 0, 0));
                }
            }
        }
    }
}
