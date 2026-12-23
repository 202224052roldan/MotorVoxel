//! Frente meteorológico de Mundo Clásico. Las otras generaciones conservan su cielo.
use super::{
    graphics::GraphicsPreset, stream::weather::RoofMap, App, Args, AtmosphereConfig, Streamer,
    WorldKind,
};
use vx_core::gen::{
    biome::{climate_at, Climate},
    surface_height,
};
use vx_core::sim::{
    weather::{
        front::{self, Front, WeatherKind},
        Weather, Q16,
    },
    TICK_HZ,
};
use vx_render::clouds::{CloudMode, CloudWeather, PrecipitationFrame};

mod config;
mod deck;
mod effects;
mod map;
mod snow;

#[cfg(test)]
mod intensity_tests;
#[cfg(test)]
mod regional_tests;
#[cfg(test)]
mod tests;

pub const USAGE: &str =
    "clima [auto|despejado|cirros|altoestratos|cumulos|nublado|cubierto|lluvia|nieve|tormenta] [1-5]";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Request {
    Show,
    Auto,
    Force(WeatherKind),
    At(WeatherKind, u8),
}

impl Request {
    pub fn parse(value: Option<&str>) -> Result<Self, String> {
        match value {
            None => Ok(Self::Show),
            Some(v) if v.eq_ignore_ascii_case("auto") => Ok(Self::Auto),
            Some(v) if v.eq_ignore_ascii_case("llovizna") => Ok(Self::At(WeatherKind::Rain, 1)),
            Some(v) if v.eq_ignore_ascii_case("ventisca") => Ok(Self::At(WeatherKind::Snow, 5)),
            Some(v) if v.contains(':') => {
                let (kind, level) = v.split_once(':').ok_or(USAGE)?;
                Self::Force(WeatherKind::parse(kind).ok_or(USAGE)?).with_level(level)
            }
            Some(v) => WeatherKind::parse(v)
                .map(Self::Force)
                .ok_or_else(|| USAGE.to_owned()),
        }
    }

    pub(crate) fn with_level(self, value: &str) -> Result<Self, String> {
        match (self, value.parse::<u8>()) {
            (Self::Force(kind @ (WeatherKind::Rain | WeatherKind::Snow)), Ok(level @ 1..=5)) => {
                Ok(Self::At(kind, level))
            }
            _ => Err("Usa clima lluvia 1-5 o clima nieve 1-5".to_owned()),
        }
    }

    fn selection(self) -> (Option<WeatherKind>, Option<u8>) {
        match self {
            Self::Force(kind) => (Some(kind), None),
            Self::At(kind, level) => (Some(kind), Some(level)),
            Self::Show | Self::Auto => (None, None),
        }
    }
}

impl App {
    pub(crate) fn run_weather(&mut self, request: Request) {
        if self.args.kind != WorldKind::VerticalBiomes {
            self.console
                .print("El clima está disponible en Mundo Clásico.");
            return;
        }
        if request == Request::Show {
            self.console.print(
                self.local_weather
                    .last
                    .map_or_else(|| "Sin nubes activas".to_owned(), |view| view.description()),
            );
            self.console.print(USAGE);
            return;
        }
        self.session_argv = crate::without_flags(&self.session_argv, &[("--clima", 1)]);
        let (forced, level) = request.selection();
        self.local_weather.forced = forced;
        self.local_weather.level = level;
        self.local_weather.preview_start = None;
        self.local_weather.deck.reset();
        if let Some(kind) = forced {
            let arg = level.map_or_else(
                || kind.label().to_owned(),
                |n| format!("{}:{n}", kind.label()),
            );
            self.console
                .print(format!("Clima fijo · {}", arg.replace(':', " ")));
            self.session_argv.extend(["--clima".to_owned(), arg]);
        } else {
            self.console.print("Clima automático");
        }
        if !self.args.clouds.is_some_and(CloudMode::enabled) {
            self.console
                .print("Activa las nubes con clouds 2d o clouds volumetric.");
        } else if !full_effects(self.args.graphics_preset, self.args.clouds) {
            self.console.print(
                "Capa simple con sonido. Para ver la precipitación usa Alto o Ultra con volumétricas.",
            );
        }
        if self.args.cloud_coverage.is_some() {
            self.console.print(
                "Cobertura fija activa. Usa clouds coverage auto para que la controle el clima.",
            );
        }
    }
}

fn full_effects(preset: Option<GraphicsPreset>, mode: Option<CloudMode>) -> bool {
    matches!(preset, Some(GraphicsPreset::High | GraphicsPreset::Ultra))
        && mode == Some(CloudMode::Volumetric)
}

fn expanded(preset: Option<GraphicsPreset>) -> bool {
    matches!(
        preset,
        Some(GraphicsPreset::Medium | GraphicsPreset::High | GraphicsPreset::Ultra)
    )
}

fn scale_cover(front: &mut Front) {
    let intensity = front.precipitation;
    front.coverage *= 1.0 - 0.27 * front.overcast * (1.0 - intensity);
    front.overcast *= 0.55 + 0.45 * intensity;
}

struct Column {
    at: [i32; 2],
    climate: Climate,
    height: i32,
}

#[derive(Default)]
pub(crate) struct LocalWeather {
    pub roofs: RoofMap,
    settings: Option<config::Settings>,
    grid: map::Grid,
    snow: snow::Pack,
    pub effects: effects::Effects,
    column: Option<Column>,
    /// Altura visible de las nubes bajas; sigue al frente con un ritmo limitado.
    deck: deck::Deck,
    forced: Option<WeatherKind>,
    level: Option<u8>,
    preview_start: Option<u64>,
    last: Option<View>,
}

impl LocalWeather {
    pub fn from_args(argv: &[String]) -> Self {
        let mut state = Self::default();
        if let Some(values) = argv.windows(2).rfind(|w| w[0] == "--clima") {
            if let Ok(request) = Request::parse(Some(&values[1])) {
                (state.forced, state.level) = request.selection();
            }
        }
        state
    }

    pub(crate) fn change_day_length(&mut self, minutes: u64) {
        if self.settings.is_some() {
            self.settings = Some(config::Settings::load(Some(minutes)));
            self.grid.reset();
            self.snow = snow::Pack::default();
        }
    }

    pub(crate) fn layers(
        &mut self,
        args: &Args,
        view: Option<View>,
        world: &Streamer,
        eye: [f32; 3],
        light: [f32; 3],
    ) -> (
        Option<vx_render::clouds::FrontMap<'_>>,
        Option<vx_render::clouds::SnowCoverFrame<'_>>,
    ) {
        let Some((settings, view)) = self
            .settings
            .zip(view)
            .filter(|_| expanded(args.graphics_preset))
        else {
            self.grid.reset();
            self.snow = snow::Pack::default();
            return (None, None);
        };
        let preview = self.forced.is_some() || args.cloud_coverage.is_some();
        let map = if preview {
            self.grid.reset();
            None
        } else {
            Some(self.grid.update(&settings.region, view, eye))
        };
        let cover = self.snow.frame(
            settings,
            view,
            preview,
            (&mut self.roofs, world),
            eye,
            light,
        );
        (map, cover)
    }

    pub fn update(
        &mut self,
        args: &Args,
        world: &Streamer,
        eye: [f32; 3],
        wind: &Weather,
    ) -> Option<View> {
        self.last = None;
        if args.kind != WorldKind::VerticalBiomes || !args.clouds.is_some_and(CloudMode::enabled) {
            self.deck.reset();
            return None;
        }
        let at = [eye[0].floor() as i32, eye[2].floor() as i32];
        if self.column.as_ref().is_some_and(|col| col.at != at) {
            self.column = None;
        }
        let col = self.column.get_or_insert_with(|| Column {
            at,
            climate: climate_at(args.seed, at[0], at[1]),
            height: surface_height(args.kind, at[0], at[1], args.seed),
        });
        let (tick, alpha) = world.weather_clock();
        let regional = expanded(args.graphics_preset);
        if regional && self.settings.is_none() {
            self.settings = Some(config::Settings::load(args.day_length));
        }
        let mut front =
            if let Some(settings) = self.settings.filter(|_| regional && self.forced.is_none()) {
                front::regional::sample(
                    &settings.region,
                    args.seed.into(),
                    tick,
                    at,
                    col.climate.temperature,
                    col.climate.humidity,
                    col.height,
                )
            } else {
                front::sample(
                    u64::from(args.seed),
                    tick,
                    col.climate.temperature,
                    col.climate.humidity,
                    col.height,
                    match (self.forced, self.level) {
                        (Some(WeatherKind::Rain), Some(5)) => Some(WeatherKind::Storm),
                        _ => self.forced,
                    },
                )
            };
        if let Some(level) = self.level {
            front.precipitation = [0.10, 0.28, 0.50, 0.78, 1.0][usize::from(level - 1)];
            front.snow = if self.forced == Some(WeatherKind::Snow) {
                1.0
            } else {
                0.0
            };
        }
        if self.forced.is_some() && front.storm > 0.0 {
            front.flash = front::storm_flash(
                u64::from(args.seed),
                tick.saturating_sub(*self.preview_start.get_or_insert(tick)),
                front.storm,
            );
        }
        if self.forced.is_none() || self.level.is_some() {
            // En automático la misma curva varía de forma continua antes y
            // después del frente. Los niveles de consola solo fijan cinco puntos.
            scale_cover(&mut front);
        }
        if let Some(fixed) = args.cloud_coverage {
            // El control manual también despeja la precipitación y restituye la luz.
            let weight = (fixed / front.coverage.max(0.01)).min(1.0);
            front.coverage = fixed;
            front.high = 0.0;
            front.overcast *= weight;
            front.precipitation *= weight;
            front.storm *= weight;
            front.flash *= weight;
        }
        self.deck.follow(&mut front, (tick, alpha), eye);
        let gust = 1.0 + 0.55 * front.storm + 0.85 * front.snow * front.precipitation.powi(2);
        let view = View {
            front,
            tick,
            alpha,
            seed: args.seed,
            full: full_effects(args.graphics_preset, args.clouds),
            wind: wind
                .velocity_q16(tick)
                .map(|v| v as f32 * TICK_HZ as f32 * gust / Q16 as f32),
        };
        self.last = Some(view);
        Some(view)
    }
}

fn canonical_f32_bits(value: f32) -> u32 {
    if value == 0.0 {
        0.0f32.to_bits()
    } else if value.is_nan() {
        f32::NAN.to_bits()
    } else {
        value.to_bits()
    }
}

/// Factores efectivos de [`View::apply_light`] tras atenuar por altura.
/// No incluye `tick` para que los frames estacionarios no reescriban la atmósfera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LightKey([u32; 4]);

#[derive(Clone, Copy, Debug)]
struct LightFactors {
    cover: f32,
    rain: f32,
    storm: f32,
    flash: f32,
}

impl LightFactors {
    fn is_zero(self) -> bool {
        self.cover == 0.0 && self.rain == 0.0 && self.storm == 0.0 && self.flash == 0.0
    }

    fn key(self) -> LightKey {
        LightKey([self.cover, self.rain, self.storm, self.flash].map(canonical_f32_bits))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct View {
    front: Front,
    pub tick: u64,
    pub alpha: f32,
    seed: u32,
    full: bool,
    wind: [f32; 2],
}

impl View {
    pub fn description(self) -> String {
        let f = self.front;
        let kind = if f.precipitation > 0.0 {
            let level = 1 + [0.19, 0.39, 0.64, 0.89]
                .iter()
                .filter(|&&n| f.precipitation >= n)
                .count();
            format!("{} {level}/5", f.kind.label())
        } else {
            f.kind.label().to_owned()
        };
        if !self.full {
            return format!("clima · {kind} · capa simple");
        }
        if self.coverage() < 0.01 && f.high < 0.01 {
            return format!("clima · {kind}");
        }
        let y = if f.coverage >= 0.01 {
            f.base_y
        } else {
            f.high_y
        };
        format!("clima · {kind} · base Y {y:.0}")
    }

    pub fn coverage(self) -> f32 {
        if self.full {
            self.front.coverage
        } else {
            self.front.coverage.max(self.front.high * 0.75)
        }
    }

    pub fn clouds(self) -> CloudWeather {
        let f = self.front;
        if self.full {
            CloudWeather {
                band: [f.base_y, f.top_y, f.shape, f.overcast],
                climate: [f.high_y, f.high, f.storm, f.precipitation],
            }
        } else {
            CloudWeather {
                band: [0.0, 0.0, 0.0, f.overcast],
                ..Default::default()
            }
        }
    }

    pub fn precipitation<'a>(
        self,
        roofs: &'a mut RoofMap,
        world: &Streamer,
        eye: [f32; 3],
        light: [f32; 3],
    ) -> Option<PrecipitationFrame<'a>> {
        let f = self.front;
        if !self.full || f.precipitation < 0.005 || eye[1] > f.base_y + 16.0 {
            return None;
        }
        let (origin, roofs) = roofs.for_precipitation(world, eye);
        Some(PrecipitationFrame {
            tick: self.tick,
            alpha: self.alpha,
            seed: self.seed,
            intensity: f.precipitation,
            snow: f.snow,
            wind: self.wind,
            light,
            base_y: f.base_y,
            origin,
            roofs,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(front: Front, tick: u64, alpha: f32, full: bool) -> Self {
        Self {
            front,
            tick,
            alpha,
            seed: 1,
            full,
            wind: [0.0; 2],
        }
    }

    fn light_factors(self, eye_y: f32) -> Option<LightFactors> {
        if !self.full {
            return None;
        }
        let f = self.front;
        let below = 1.0 - ((eye_y - f.base_y) / (f.top_y - f.base_y).max(1.0)).clamp(0.0, 1.0);
        let factors = LightFactors {
            cover: f.overcast * below,
            rain: f.precipitation * below,
            storm: f.storm * below,
            flash: f.flash * below,
        };
        (!factors.is_zero()).then_some(factors)
    }

    /// Clave de iluminación climática efectiva en `eye_y`; `None` cuando no altera el cielo.
    pub(crate) fn light_key(self, eye_y: f32) -> Option<LightKey> {
        self.light_factors(eye_y).map(LightFactors::key)
    }

    /// Se parte del cielo de esa hora ya teñido por el bioma. La cubierta filtra
    /// más luz directa que difusa, sin oscurecer las antorchas ni el inventario.
    pub fn apply_light(self, sky: &mut AtmosphereConfig, eye_y: f32) {
        let Some(LightFactors {
            cover,
            rain,
            storm,
            flash,
        }) = self.light_factors(eye_y)
        else {
            return;
        };
        let direct = (1.0 - 0.84 * cover - 0.10 * rain).max(0.04);
        let diffuse = 1.0 - 0.20 * cover - 0.13 * rain - 0.17 * storm;
        for (i, tint) in [0.86, 0.94, 1.0].into_iter().enumerate() {
            sky.sky_light[i] =
                sky.sky_light[i] * diffuse * (1.0 - cover * (1.0 - tint)) + flash * tint * 0.35;
            sky.light_color[i] *= direct;
            sky.sun_color[i] *= direct;
        }
        for color in [&mut sky.horizon_color, &mut sky.zenith_color] {
            let luma = color[0] * 0.213 + color[1] * 0.715 + color[2] * 0.072;
            for (c, tint) in color.iter_mut().zip([0.87, 0.94, 1.0]) {
                *c = (*c + (luma * tint - *c) * cover) * diffuse + 0.42 * flash * tint;
            }
        }
        sky.sun_halo_strength *= direct;
        sky.star_visibility *= 1.0 - cover;
        sky.twilight *= direct;
        sky.aerial_scale *= diffuse;
        sky.cloud_light *= 1.0 - 0.48 * cover;
        sky.fog_density = (sky.fog_density * (1.0 + 0.55 * rain + 0.7 * storm))
            .min(vx_render::atmosphere::MAX_FOG_DENSITY);
    }
}

#[cfg(test)]
mod light_key_tests {
    use super::*;

    fn storm_front() -> Front {
        let mut front = front::sample(1, 0, 0, 0, 384, Some(WeatherKind::Storm));
        front.flash = 0.0;
        front
    }

    #[test]
    fn clave_de_luz_estacionaria_ignora_tick_y_altura_bajo_la_base() {
        let front = storm_front();
        let a = View::for_test(front, 0, 0.0, true);
        let b = View::for_test(front, 50_000, 0.75, true);
        let key_low = a.light_key(384.0).expect("tormenta activa");
        assert_eq!(Some(key_low), b.light_key(600.0));
        assert_eq!(Some(key_low), b.light_key(front.base_y));

        let base = AtmosphereConfig::for_stream_radius(3).expect("radio válido");
        let (mut sky_a, mut sky_b) = (base, base);
        a.apply_light(&mut sky_a, 384.0);
        b.apply_light(&mut sky_b, front.base_y);
        assert_eq!(sky_a, sky_b);

        // -0.0 se normaliza a +0.0 y no dispara subidas espurias.
        let mut neg_zero = front;
        neg_zero.flash = -0.0;
        assert_eq!(
            Some(key_low),
            View::for_test(neg_zero, 1, 0.25, true).light_key(384.0)
        );
        let mut all_zero = front;
        all_zero.overcast = -0.0;
        all_zero.precipitation = 0.0;
        all_zero.storm = -0.0;
        all_zero.flash = -0.0;
        let zero_view = View::for_test(all_zero, 0, 0.0, true);
        assert_eq!(zero_view.light_key(384.0), None);
        let mut untouched = base;
        zero_view.apply_light(&mut untouched, 384.0);
        assert_eq!(untouched, base);
    }

    #[test]
    fn clave_de_luz_detecta_cambios_de_factores_destello_altura_y_desactivacion() {
        let base_front = storm_front();
        let eye_y = base_front.base_y - 10.0;
        let baseline = View::for_test(base_front, 0, 0.0, true)
            .light_key(eye_y)
            .expect("tormenta activa");

        let mutations: [fn(&mut Front); 4] = [
            |f| f.overcast *= 0.5,
            |f| f.precipitation *= 0.5,
            |f| f.storm *= 0.5,
            |f| f.flash = 0.6,
        ];
        for mutate in mutations {
            let mut changed = base_front;
            mutate(&mut changed);
            assert_ne!(
                View::for_test(changed, 0, 0.0, true).light_key(eye_y),
                Some(baseline)
            );
        }

        // El destello cambia la clave y al apagarse vuelve a la clave base.
        let mut flashing = base_front;
        flashing.flash = 0.8;
        let flash_hi = View::for_test(flashing, 1, 0.0, true).light_key(eye_y);
        flashing.flash = 0.3;
        let flash_lo = View::for_test(flashing, 2, 0.0, true).light_key(eye_y);
        flashing.flash = 0.0;
        let flash_off = View::for_test(flashing, 3, 0.0, true).light_key(eye_y);
        assert_ne!(flash_hi, Some(baseline));
        assert_ne!(flash_hi, flash_lo);
        assert_eq!(flash_off, Some(baseline));

        // Dentro de la nube atenúa por altura; por encima ignora incluso destellos.
        let mid_a = base_front.base_y + (base_front.top_y - base_front.base_y) * 0.25;
        let mid_b = base_front.base_y + (base_front.top_y - base_front.base_y) * 0.75;
        let storm_view = View::for_test(base_front, 0, 0.0, true);
        let key_a = storm_view.light_key(mid_a);
        let key_b = storm_view.light_key(mid_b);
        assert!(key_a.is_some() && key_b.is_some());
        assert_ne!(key_a, Some(baseline));
        assert_ne!(key_a, key_b);
        flashing.flash = 1.0;
        let above_view = View::for_test(flashing, 4, 0.0, true);
        assert_eq!(above_view.light_key(base_front.top_y), None);
        assert_eq!(above_view.light_key(base_front.top_y + 500.0), None);

        // Desactivar `full` o despejar devuelve `None` y no modifica el cielo.
        let base_sky = AtmosphereConfig::for_stream_radius(3).expect("radio válido");
        let disabled = View::for_test(flashing, 5, 0.0, false);
        assert_eq!(disabled.light_key(eye_y), None);
        let mut sky = base_sky;
        disabled.apply_light(&mut sky, eye_y);
        assert_eq!(sky, base_sky);
        above_view.apply_light(&mut sky, base_front.top_y + 10.0);
        assert_eq!(sky, base_sky);
    }
}
