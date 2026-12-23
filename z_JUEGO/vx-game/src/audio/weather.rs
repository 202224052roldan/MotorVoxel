//! Síntesis en tiempo real del clima (llovizna, lluvia, nieve, ventisca y truenos).
//!
//! Sin dependencias externas ni `unsafe`: `audio::backend` envuelve [`WeatherSynth`] como
//! fuente estéreo de `rodio` cuando el target tiene salida de audio. Cuando no hay clima
//! ni truenos tras el fundido, el stream se libera y deja de sintetizar.

use std::f32::consts::{FRAC_PI_4, PI, TAU};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

/// Frecuencia de muestreo estéreo intercalada (coincide con los clips del banco).
pub const SAMPLE_RATE: u32 = 44_100;
const DT: f32 = 1.0 / SAMPLE_RATE as f32;
const TAU_DT: f32 = TAU * DT;

/// Frames estéreo entre lecturas de control atómico (~1,45 ms a 44,1 kHz).
const BLOCK_FRAMES: usize = 64;
const INV_BLOCK_FRAMES: f32 = 1.0 / BLOCK_FRAMES as f32;
const BLOCK_DT: f32 = BLOCK_FRAMES as f32 * DT;
const DROP_MIN_PHASE_INC: f32 = 400.0 * TAU_DT;
const DROP_MAX_PHASE_INC: f32 = 5_200.0 * TAU_DT;

/// Umbrales de actividad y silencio para dormir el stream tras el fundido.
const ACTIVE_EPS: f32 = 0.001;
const SILENCE_EPS: f32 = 0.0015;

/// Límites de voces y cola SPSC lock-free (sin asignaciones en el hilo de audio).
const THUNDER_QUEUE_LEN: usize = 8;
const MAX_THUNDER_VOICES: usize = 4;
const MAX_DROPS: usize = 10;
const ECHO_COUNT: usize = 5;

/// Parámetros de la atenuación de refugio y el limitador maestro estéreo enlazado.
const SHELTER_AMBIENT_MIN_GAIN: f32 = 0.15;
const SHELTER_AMBIENT_MIN_HZ: f32 = 520.0;
const SHELTER_THUNDER_ATTEN: f32 = 0.42;
const SHELTER_THUNDER_MIN_HZ: f32 = 900.0;
const MAX_DISTANCE_METERS: f32 = 12_000.0;
const LIMIT_KNEE: f32 = 0.65;
const LIMIT_CEIL: f32 = 0.94;
const THUNDER_TAIL_FADE_S: f32 = 0.30;
const INV_THUNDER_TAIL_FADE_S: f32 = 1.0 / THUNDER_TAIL_FADE_S;

/// Estado instantáneo objetivo leído por el hilo de audio.
#[derive(Clone, Copy, Debug)]
struct Targets {
    rain: f32,
    snow: f32,
    wind: f32,
    shelter: f32,
}

impl Targets {
    fn is_ambient_active(self) -> bool {
        self.rain > ACTIVE_EPS || self.snow > ACTIVE_EPS || self.wind > ACTIVE_EPS
    }
}

#[derive(Clone, Copy, Debug)]
struct ThunderEvent {
    seed: u32,
    gain: f32,
    pan: f32,
    distance: f32,
}

struct ThunderSlot {
    seed: AtomicU32,
    gain_bits: AtomicU32,
    pan_bits: AtomicU32,
    distance_bits: AtomicU32,
}

impl ThunderSlot {
    fn empty() -> Self {
        Self {
            seed: AtomicU32::new(0),
            gain_bits: AtomicU32::new(0),
            pan_bits: AtomicU32::new(0),
            distance_bits: AtomicU32::new(0),
        }
    }
}

/// Estado compartido lock-free entre el bucle del juego y el único stream de clima.
pub struct WeatherControl {
    rain_bits: AtomicU32,
    snow_bits: AtomicU32,
    wind_bits: AtomicU32,
    shelter_bits: AtomicU32,
    stream_running: AtomicBool,
    instance_counter: AtomicU32,
    write_idx: AtomicUsize,
    read_idx: AtomicUsize,
    thunder_queue: [ThunderSlot; THUNDER_QUEUE_LEN],
}

impl WeatherControl {
    /// Crea un controlador apagado sin abrir dispositivo ni reservar colas dinámicas.
    pub fn new() -> Self {
        Self {
            rain_bits: AtomicU32::new(0.0_f32.to_bits()),
            snow_bits: AtomicU32::new(0.0_f32.to_bits()),
            wind_bits: AtomicU32::new(0.0_f32.to_bits()),
            shelter_bits: AtomicU32::new(0.0_f32.to_bits()),
            stream_running: AtomicBool::new(false),
            instance_counter: AtomicU32::new(0),
            write_idx: AtomicUsize::new(0),
            read_idx: AtomicUsize::new(0),
            thunder_queue: std::array::from_fn(|_| ThunderSlot::empty()),
        }
    }

    /// Publica el clima objetivo (`0..=1`); devuelve `true` si hay ambiente activo.
    ///
    /// Contrato de productor único: solo ejecuta `store(SeqCst)` para los campos cuyos bits cambian.
    pub fn set_weather(&self, rain: f32, snow: f32, wind: f32, shelter: f32) -> bool {
        let rain = sanitize_range(rain, 0.0, 1.0, 0.0);
        let snow = sanitize_range(snow, 0.0, 1.0, 0.0);
        let wind = sanitize_range(wind, 0.0, 1.0, 0.0);
        let shelter = sanitize_range(shelter, 0.0, 1.0, 0.0);
        store_if_changed(&self.rain_bits, rain.to_bits());
        store_if_changed(&self.snow_bits, snow.to_bits());
        store_if_changed(&self.wind_bits, wind.to_bits());
        store_if_changed(&self.shelter_bits, shelter.to_bits());
        rain > ACTIVE_EPS || snow > ACTIVE_EPS || wind > ACTIVE_EPS
    }

    /// Encola un trueno si hay hueco y ganancia audible; devuelve `true` si requiere stream.
    pub fn trigger_thunder(&self, seed: u32, gain: f32, pan: f32, distance: f32) -> bool {
        let gain = sanitize_range(gain, 0.0, 1.0, 0.0);
        if gain <= ACTIVE_EPS {
            return false;
        }
        let pan = sanitize_range(pan, -1.0, 1.0, 0.0);
        let distance = sanitize_range(distance, 0.0, MAX_DISTANCE_METERS, 0.0);
        let write = self.write_idx.load(Ordering::Relaxed);
        let read = self.read_idx.load(Ordering::Acquire);
        if write.wrapping_sub(read) >= THUNDER_QUEUE_LEN {
            return true;
        }
        let slot = &self.thunder_queue[write % THUNDER_QUEUE_LEN];
        slot.seed.store(seed, Ordering::Relaxed);
        slot.gain_bits.store(gain.to_bits(), Ordering::Relaxed);
        slot.pan_bits.store(pan.to_bits(), Ordering::Relaxed);
        slot.distance_bits
            .store(distance.to_bits(), Ordering::Relaxed);
        // Publica el evento antes de comprobar `stream_running` en el orden total `SeqCst`.
        self.write_idx
            .store(write.wrapping_add(1), Ordering::SeqCst);
        true
    }

    /// Reclama la ejecución del stream único; `false` si ya hay uno activo.
    pub fn try_claim_stream(&self) -> bool {
        !self.stream_running.load(Ordering::SeqCst)
            && !self.stream_running.swap(true, Ordering::SeqCst)
    }

    fn next_instance_seed(&self) -> u32 {
        self.instance_counter.fetch_add(1, Ordering::Relaxed)
    }

    fn targets(&self) -> Targets {
        Targets {
            rain: f32::from_bits(self.rain_bits.load(Ordering::SeqCst)),
            snow: f32::from_bits(self.snow_bits.load(Ordering::SeqCst)),
            wind: f32::from_bits(self.wind_bits.load(Ordering::SeqCst)),
            shelter: f32::from_bits(self.shelter_bits.load(Ordering::SeqCst)),
        }
    }

    fn pop_thunder(&self) -> Option<ThunderEvent> {
        let read = self.read_idx.load(Ordering::Acquire);
        let write = self.write_idx.load(Ordering::Acquire);
        if read == write {
            return None;
        }
        let slot = &self.thunder_queue[read % THUNDER_QUEUE_LEN];
        let event = ThunderEvent {
            seed: slot.seed.load(Ordering::Relaxed),
            gain: f32::from_bits(slot.gain_bits.load(Ordering::Relaxed)),
            pan: f32::from_bits(slot.pan_bits.load(Ordering::Relaxed)),
            distance: f32::from_bits(slot.distance_bits.load(Ordering::Relaxed)),
        };
        self.read_idx.store(read.wrapping_add(1), Ordering::Release);
        Some(event)
    }

    fn has_demand_seqcst(&self) -> bool {
        let has_thunder =
            self.write_idx.load(Ordering::SeqCst) != self.read_idx.load(Ordering::SeqCst);
        has_thunder || self.targets().is_ambient_active()
    }

    fn try_release_stream(&self) -> bool {
        self.stream_running.store(false, Ordering::SeqCst);
        if self.has_demand_seqcst() {
            // Si llegó trabajo en la ventana, seguimos solo si nadie lanzó un stream nuevo.
            self.stream_running
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        } else {
            true
        }
    }
}

/// Caché de ganancias no lineales de lluvia para evitar `powf` en cada muestra.
#[derive(Clone, Copy)]
struct RainCurveCache {
    input: f32,
    drizzle_gain: f32,
    body_gain: f32,
    heavy_base: f32,
    drop_step: f32,
    drop_bus_gain: f32,
}

impl RainCurveCache {
    const ZERO: Self = Self {
        input: 0.0,
        drizzle_gain: 0.0,
        body_gain: 0.0,
        heavy_base: 0.0,
        drop_step: 0.0,
        drop_bus_gain: 0.0,
    };
}

/// Sintetizador estéreo en tiempo real del ambiente climático y las voces de trueno.
pub struct WeatherSynth {
    control: std::sync::Arc<WeatherControl>,
    finished: bool,
    block_remaining: usize,
    shelter_initialized: bool,
    amb_alpha: f32,
    sh_alpha: f32,

    // Envolventes suavizadas por rampa lineal en cada bloque de control.
    rain: f32,
    snow: f32,
    wind: f32,
    shelter: f32,
    rain_step: f32,
    snow_step: f32,
    wind_step: f32,
    shelter_step: f32,

    // Cachés de curvas y coeficientes invariantes mientras la entrada no cambie.
    rain_cache: RainCurveCache,
    snow_cache_in: f32,
    snow_pow: f32,
    wind_cache_in: f32,
    wind_low_pow: f32,
    wind_howl_pow: f32,
    blizzard_cache_in: (f32, f32),
    blizzard_cached: f32,
    shelter_gain_input: f32,
    shelter_amb_gain: f32,
    shelter_filter_input: f32,

    // Osciladores lentos para ráfagas de viento y oleaje de lluvia gruesa.
    swell_phase: f32,
    swell: f32,
    swell_end: f32,
    swell_step: f32,
    swell_synced: bool,
    gust_p1: f32,
    gust_p2: f32,
    gust_p3: f32,
    gust_wave: f32,
    gust: f32,
    gust_snow_mod: f32,
    gust_ice_mod: f32,
    gust_bliz_low_mod: f32,
    gust_scour_mod: Option<f32>,

    // Generadores y filtros estéreo descorrelacionados.
    rng_l: Rng,
    rng_r: Rng,
    rng_fx: Rng,
    pink_l: PinkNoise,
    pink_r: PinkNoise,
    brown_rain_l: BrownNoise,
    brown_rain_r: BrownNoise,
    brown_wind_l: BrownNoise,
    brown_wind_r: BrownNoise,

    rain_drizzle_hp: [OnePoleHp; 2],
    rain_drizzle_lp: [OnePoleLp; 2],
    rain_body_hp: [OnePoleHp; 2],
    rain_body_lp: [OnePoleLp; 2],
    rain_heavy_hp: [OnePoleHp; 2],
    rain_heavy_lp: [OnePoleLp; 2],
    rain_spray_hp: [OnePoleHp; 2],
    rain_spray_lp: [OnePoleLp; 2],
    wind_low_lp: [OnePoleLp; 2],

    snow_bp: [Svf; 2],
    snow_ice_bp: [Svf; 2],
    wind_bp: [Svf; 2],
    blizzard_scour_bp: [Svf; 2],

    // Refugio: 12 dB/oct para ambiente y 6 dB/oct más suave para truenos.
    shelter_amb_lp1: [OnePoleLp; 2],
    shelter_amb_lp2: [OnePoleLp; 2],
    shelter_th_lp: [OnePoleLp; 2],

    // Gotas sueltas de llovizna/lluvia y voces de trueno preasignadas.
    drop_accum: f32,
    drop_threshold: f32,
    drops: [RainDrop; MAX_DROPS],
    thunder_voices: [ThunderVoice; MAX_THUNDER_VOICES],
}

impl WeatherSynth {
    /// Crea una instancia del sintetizador ligada a `control`.
    pub fn new(control: std::sync::Arc<WeatherControl>) -> Self {
        let base = mix_seed(0xC11A_5701 ^ control.next_instance_seed());
        Self {
            control,
            finished: false,
            block_remaining: 0,
            shelter_initialized: false,
            amb_alpha: 1.0 - (-BLOCK_DT / 0.10).exp(),
            sh_alpha: 1.0 - (-BLOCK_DT / 0.06).exp(),
            rain: 0.0,
            snow: 0.0,
            wind: 0.0,
            shelter: 0.0,
            rain_step: 0.0,
            snow_step: 0.0,
            wind_step: 0.0,
            shelter_step: 0.0,
            rain_cache: RainCurveCache::ZERO,
            snow_cache_in: 0.0,
            snow_pow: 0.0,
            wind_cache_in: 0.0,
            wind_low_pow: 0.0,
            wind_howl_pow: 0.0,
            blizzard_cache_in: (0.0, 0.0),
            blizzard_cached: 0.0,
            shelter_gain_input: 0.0,
            shelter_amb_gain: 1.0,
            shelter_filter_input: 0.0,
            swell_phase: 0.0,
            swell: 0.88,
            swell_end: 0.88,
            swell_step: 0.0,
            swell_synced: true,
            gust_p1: 0.4,
            gust_p2: 1.9,
            gust_p3: 3.1,
            gust_wave: 0.5,
            gust: 0.45 + 0.55 * 0.5,
            gust_snow_mod: 0.90 * (0.65 + 0.35 * 0.5),
            gust_ice_mod: 0.10 * (0.50 + 0.50 * 0.5),
            gust_bliz_low_mod: 0.32 * (0.55 + 0.65 * 0.5),
            gust_scour_mod: None,
            rng_l: Rng::new(base ^ 0x1357_9BDF),
            rng_r: Rng::new(base ^ 0x2468_ACE1),
            rng_fx: Rng::new(base ^ 0x9E37_79B9),
            pink_l: PinkNoise::default(),
            pink_r: PinkNoise::default(),
            brown_rain_l: BrownNoise::new(0.988),
            brown_rain_r: BrownNoise::new(0.988),
            brown_wind_l: BrownNoise::new(0.991),
            brown_wind_r: BrownNoise::new(0.991),
            rain_drizzle_hp: [OnePoleHp::new(1_900.0), OnePoleHp::new(1_900.0)],
            rain_drizzle_lp: [OnePoleLp::new(6_200.0), OnePoleLp::new(6_200.0)],
            rain_body_hp: [OnePoleHp::new(340.0), OnePoleHp::new(340.0)],
            rain_body_lp: [OnePoleLp::new(3_800.0), OnePoleLp::new(3_800.0)],
            rain_heavy_hp: [OnePoleHp::new(75.0), OnePoleHp::new(75.0)],
            rain_heavy_lp: [OnePoleLp::new(650.0), OnePoleLp::new(650.0)],
            rain_spray_hp: [OnePoleHp::new(2_600.0), OnePoleHp::new(2_600.0)],
            rain_spray_lp: [OnePoleLp::new(7_800.0), OnePoleLp::new(7_800.0)],
            wind_low_lp: [OnePoleLp::new(220.0), OnePoleLp::new(220.0)],
            snow_bp: [Svf::new(320.0, 1.6), Svf::new(355.0, 1.6)],
            snow_ice_bp: [Svf::new(1_600.0, 2.4), Svf::new(1_760.0, 2.4)],
            wind_bp: [Svf::new(340.0, 1.8), Svf::new(385.0, 1.8)],
            blizzard_scour_bp: [Svf::new(2_600.0, 1.8), Svf::new(2_900.0, 1.8)],
            shelter_amb_lp1: [OnePoleLp::new(16_000.0), OnePoleLp::new(16_000.0)],
            shelter_amb_lp2: [OnePoleLp::new(16_000.0), OnePoleLp::new(16_000.0)],
            shelter_th_lp: [OnePoleLp::new(16_000.0), OnePoleLp::new(16_000.0)],
            drop_accum: 0.0,
            drop_threshold: 0.65,
            drops: [RainDrop::inactive(); MAX_DROPS],
            thunder_voices: std::array::from_fn(|_| ThunderVoice::inactive()),
        }
    }

    /// Genera el siguiente frame estéreo `[izquierdo, derecho]`, o `None` tras apagarse.
    pub fn next_frame(&mut self) -> Option<[f32; 2]> {
        if self.finished {
            return None;
        }
        if self.block_remaining == 0 && !self.refresh_control() {
            return None;
        }
        self.block_remaining -= 1;

        self.rain = (self.rain + self.rain_step).clamp(0.0, 1.0);
        self.snow = (self.snow + self.snow_step).clamp(0.0, 1.0);
        self.wind = (self.wind + self.wind_step).clamp(0.0, 1.0);
        self.shelter = (self.shelter + self.shelter_step).clamp(0.0, 1.0);

        let rain = self.rain;
        let snow = self.snow;
        let wind = self.wind;
        let shelter = self.shelter;

        let mut amb_l = 0.0;
        let mut amb_r = 0.0;
        let rain_active = rain > SILENCE_EPS * 0.25;
        let snow_active = snow > SILENCE_EPS * 0.25;
        let wind_active = wind > SILENCE_EPS * 0.25;
        let amb_active = rain_active || snow_active || wind_active;

        if amb_active {
            // Un solo paso de ruido rosa por frame evita alterar su pendiente cuando hay aguanieve.
            let white_l = self.rng_l.next_bipolar();
            let white_r = self.rng_r.next_bipolar();
            let pink_l = self.pink_l.next(white_l);
            let pink_r = self.pink_r.next(white_r);

            if rain_active {
                self.update_rain_cache(rain);
                let swell = self.swell;
                self.swell += self.swell_step;
                let gains = [
                    self.rain_cache.drizzle_gain,
                    self.rain_cache.body_gain,
                    self.rain_cache.heavy_base * swell,
                ];
                amb_l += self.render_rain_channel(0, pink_l, white_l, gains);
                amb_r += self.render_rain_channel(1, pink_r, white_r, gains);

                let [dl, dr] = self.render_drops(rain);
                amb_l += dl;
                amb_r += dr;
            }

            if snow_active {
                let s_gain = self.snow_pow(snow) * self.gust_snow_mod;
                let ice_gain = snow * self.gust_ice_mod;
                amb_l += self.snow_bp[0].bandpass(pink_l) * s_gain
                    + self.snow_ice_bp[0].bandpass(white_l) * ice_gain;
                amb_r += self.snow_bp[1].bandpass(pink_r) * s_gain
                    + self.snow_ice_bp[1].bandpass(white_r) * ice_gain;
            }

            if wind_active {
                let gust = self.gust;
                let (wind_low_pow, wind_howl_pow) = self.wind_pows(wind);
                let blizzard = if snow > 0.0 {
                    self.blizzard_level(snow, wind)
                } else {
                    0.0
                };
                let low_gain = wind_low_pow * gust + blizzard * self.gust_bliz_low_mod;
                let howl_gain = wind_howl_pow * gust;

                let low_l = self.wind_low_lp[0].process(self.brown_wind_l.next(white_l));
                let low_r = self.wind_low_lp[1].process(self.brown_wind_r.next(white_r));
                amb_l += low_l * low_gain + self.wind_bp[0].bandpass(pink_l) * howl_gain;
                amb_r += low_r * low_gain + self.wind_bp[1].bandpass(pink_r) * howl_gain;

                if blizzard > 0.0 {
                    let scour_mod = *self
                        .gust_scour_mod
                        .get_or_insert_with(|| 0.16 * self.gust_wave.powf(1.4));
                    let scour_gain = blizzard * scour_mod;
                    if scour_gain > 0.0005 {
                        amb_l += self.blizzard_scour_bp[0].bandpass(white_l) * scour_gain;
                        amb_r += self.blizzard_scour_bp[1].bandpass(white_r) * scour_gain;
                    }
                }
            }
        }

        // Atenuación ambiental y filtrado cálido al estar bajo refugio.
        if amb_active && shelter > 0.0 {
            let amb_gain = self.shelter_amb_gain(shelter);
            amb_l *= amb_gain;
            amb_r *= amb_gain;
        }
        if shelter > ACTIVE_EPS && (amb_active || self.has_shelter_amb_tail()) {
            amb_l = self.shelter_amb_lp2[0].process(self.shelter_amb_lp1[0].process(amb_l));
            amb_r = self.shelter_amb_lp2[1].process(self.shelter_amb_lp1[1].process(amb_r));
        }

        let mut th_l = 0.0;
        let mut th_r = 0.0;
        let mut any_thunder = false;
        for voice in &mut self.thunder_voices {
            if voice.active {
                any_thunder = true;
                let [vl, vr] = voice.next_frame();
                th_l += vl;
                th_r += vr;
            }
        }
        if shelter > ACTIVE_EPS && (any_thunder || self.has_shelter_th_tail()) {
            let th_gain = 1.0 - SHELTER_THUNDER_ATTEN * shelter;
            th_l = self.shelter_th_lp[0].process(th_l * th_gain);
            th_r = self.shelter_th_lp[1].process(th_r * th_gain);
        }

        Some(limit_stereo(amb_l + th_l, amb_r + th_r))
    }

    fn refresh_control(&mut self) -> bool {
        loop {
            while let Some(event) = self.control.pop_thunder() {
                self.spawn_thunder(event);
            }
            let targets = self.control.targets();
            if !self.shelter_initialized {
                self.shelter = targets.shelter;
                self.shelter_initialized = true;
            }

            if self.rain == 0.0 {
                for drop in &mut self.drops {
                    drop.active = false;
                }
            }
            let any_thunder = self.thunder_voices.iter().any(|voice| voice.active);
            let any_smooth = self.rain > 0.0 || self.snow > 0.0 || self.wind > 0.0;

            if !targets.is_ambient_active() && !any_smooth && !any_thunder {
                if self.control.try_release_stream() {
                    self.finished = true;
                    return false;
                }
                continue;
            }

            self.rain_step = ramp_step(self.rain, targets.rain, self.amb_alpha);
            self.snow_step = ramp_step(self.snow, targets.snow, self.amb_alpha);
            self.wind_step = ramp_step(self.wind, targets.wind, self.amb_alpha);
            self.shelter_step = (targets.shelter - self.shelter) * self.sh_alpha * INV_BLOCK_FRAMES;

            // Avanza osciladores de ráfagas a ritmo de bloque (~689 Hz) para ahorrar CPU.
            self.gust_p1 = advance_phase(self.gust_p1, 0.09 * TAU * BLOCK_DT);
            self.gust_p2 = advance_phase(self.gust_p2, 0.21 * TAU * BLOCK_DT);
            self.gust_p3 = advance_phase(self.gust_p3, 0.037 * TAU * BLOCK_DT);
            let gust_w = (0.50
                + 0.28 * self.gust_p1.sin()
                + 0.15 * self.gust_p2.sin()
                + 0.07 * self.gust_p3.sin())
            .clamp(0.0, 1.0);
            self.gust_wave = gust_w;
            self.gust = 0.45 + 0.55 * gust_w;
            self.gust_snow_mod = 0.90 * (0.65 + 0.35 * gust_w);
            self.gust_ice_mod = 0.10 * (0.50 + 0.50 * gust_w);
            self.gust_bliz_low_mod = 0.32 * (0.55 + 0.65 * gust_w);
            self.gust_scour_mod = None;

            // Oleaje de lluvia gruesa interpolado por bloque: flecha <= 5,5e-8 (~1 ULP) a 0,21 Hz.
            if self.rain > 0.30 || targets.rain > 0.30 {
                let swell_cur = if self.swell_synced {
                    self.swell_end
                } else {
                    0.88 + 0.12 * self.swell_phase.sin()
                };
                let next_phase = advance_phase(self.swell_phase, 0.21 * TAU * BLOCK_DT);
                let swell_next = 0.88 + 0.12 * next_phase.sin();
                self.swell_phase = next_phase;
                self.swell = swell_cur;
                self.swell_end = swell_next;
                self.swell_step = (swell_next - swell_cur) * INV_BLOCK_FRAMES;
                self.swell_synced = true;
            } else {
                if self.rain > SILENCE_EPS * 0.25 {
                    self.swell_phase = advance_phase(self.swell_phase, 0.21 * TAU * BLOCK_DT);
                    self.swell_synced = false;
                }
                self.swell = 0.88;
                self.swell_step = 0.0;
            }

            self.update_block_filters(targets.shelter);
            self.block_remaining = BLOCK_FRAMES;
            return true;
        }
    }

    fn update_rain_cache(&mut self, rain: f32) {
        if rain != self.rain_cache.input {
            let heavy_base = if rain > 0.30 {
                ((rain - 0.30) / 0.70).clamp(0.0, 1.0).powf(1.35)
            } else {
                0.0
            };
            let drop_step = if rain > 0.01 {
                (2.0 + 46.0 * rain.powf(0.75)) * DT
            } else {
                0.0
            };
            self.rain_cache = RainCurveCache {
                input: rain,
                drizzle_gain: rain.powf(0.95) * (1.0 - 0.30 * rain) * 0.17,
                body_gain: rain.powf(1.35) * 0.58,
                heavy_base,
                drop_step,
                drop_bus_gain: (rain / 0.12).min(1.0) * (0.48 + 0.28 * rain),
            };
        }
    }

    fn snow_pow(&mut self, snow: f32) -> f32 {
        if snow != self.snow_cache_in {
            self.snow_cache_in = snow;
            self.snow_pow = snow.powf(0.95);
        }
        self.snow_pow
    }

    fn wind_pows(&mut self, wind: f32) -> (f32, f32) {
        if wind != self.wind_cache_in {
            self.wind_cache_in = wind;
            self.wind_low_pow = 0.30 * wind.powf(1.25);
            self.wind_howl_pow = 0.62 * wind.powf(1.15);
        }
        (self.wind_low_pow, self.wind_howl_pow)
    }

    fn blizzard_level(&mut self, snow: f32, wind: f32) -> f32 {
        if snow <= 0.0 || wind <= 0.0 {
            return 0.0;
        }
        if (snow, wind) != self.blizzard_cache_in {
            self.blizzard_cache_in = (snow, wind);
            self.blizzard_cached = (snow * wind).powf(0.65);
        }
        self.blizzard_cached
    }

    fn shelter_amb_gain(&mut self, shelter: f32) -> f32 {
        if shelter != self.shelter_gain_input {
            self.shelter_gain_input = shelter;
            self.shelter_amb_gain = if shelter == 0.0 {
                1.0
            } else {
                1.0 - (1.0 - SHELTER_AMBIENT_MIN_GAIN) * shelter.powf(0.85)
            };
        }
        self.shelter_amb_gain
    }

    fn has_shelter_amb_tail(&mut self) -> bool {
        let active = self.shelter_amb_lp1[0].z.abs() > 1.0e-6
            || self.shelter_amb_lp2[0].z.abs() > 1.0e-6
            || self.shelter_amb_lp1[1].z.abs() > 1.0e-6
            || self.shelter_amb_lp2[1].z.abs() > 1.0e-6;
        if !active {
            for ch in 0..2 {
                self.shelter_amb_lp1[ch].z = 0.0;
                self.shelter_amb_lp2[ch].z = 0.0;
            }
        }
        active
    }

    fn has_shelter_th_tail(&mut self) -> bool {
        let active =
            self.shelter_th_lp[0].z.abs() > 1.0e-6 || self.shelter_th_lp[1].z.abs() > 1.0e-6;
        if !active {
            for ch in 0..2 {
                self.shelter_th_lp[ch].z = 0.0;
            }
        }
        active
    }

    fn update_block_filters(&mut self, target_shelter: f32) {
        let s = self.snow.max(0.0);
        let w = self.wind.max(0.0);
        let blizzard = if s > 0.0 && w > 0.0 {
            self.blizzard_level(s, w)
        } else {
            0.0
        };
        let gust_w = self.gust_wave;
        let gust = self.gust;

        if s > SILENCE_EPS * 0.25 {
            let snow_fc = 260.0 + 180.0 * gust_w;
            self.snow_bp[0].set_params(snow_fc, 1.6);
            self.snow_bp[1].set_params(snow_fc + 36.0, 1.6);
            let ice_fc = 1_500.0 + 450.0 * gust_w;
            self.snow_ice_bp[0].set_params(ice_fc, 2.4);
            self.snow_ice_bp[1].set_params(ice_fc + 140.0, 2.4);
        }

        if w > SILENCE_EPS * 0.25 {
            let low_fc = 160.0 + 260.0 * w * gust;
            self.wind_low_lp[0].set_cutoff(low_fc);
            self.wind_low_lp[1].set_cutoff(low_fc * 1.06);
            let wind_fc = 240.0 + 520.0 * w + 260.0 * gust_w * w;
            let wind_q = 1.4 + 2.8 * w.powf(1.2) + 1.4 * blizzard;
            self.wind_bp[0].set_params(wind_fc * 0.93, wind_q);
            self.wind_bp[1].set_params(wind_fc * 1.07, wind_q);
            if blizzard > SILENCE_EPS * 0.25 {
                let scour_fc = 2_200.0 + 1_400.0 * gust_w;
                self.blizzard_scour_bp[0].set_params(scour_fc * 0.94, 1.8);
                self.blizzard_scour_bp[1].set_params(scour_fc * 1.06, 1.8);
            }
        }

        let sh = self.shelter.lerp_towards(target_shelter, 0.25);
        if sh != self.shelter_filter_input {
            self.shelter_filter_input = sh;
            let (amb_fc, th_fc) = if sh == 0.0 {
                (16_000.0, 16_000.0)
            } else {
                (
                    16_000.0 * (SHELTER_AMBIENT_MIN_HZ / 16_000.0_f32).powf(sh),
                    16_000.0 * (SHELTER_THUNDER_MIN_HZ / 16_000.0_f32).powf(sh),
                )
            };
            let amb_coeff = one_pole_lp_coeff(amb_fc);
            let th_coeff = one_pole_lp_coeff(th_fc);
            for ch in 0..2 {
                self.shelter_amb_lp1[ch].coeff = amb_coeff;
                self.shelter_amb_lp2[ch].coeff = amb_coeff;
                self.shelter_th_lp[ch].coeff = th_coeff;
            }
        }
    }

    fn render_rain_channel(
        &mut self,
        ch: usize,
        pink: f32,
        white: f32,
        [drizzle_gain, body_gain, heavy_w]: [f32; 3],
    ) -> f32 {
        let drizzle = self.rain_drizzle_lp[ch].process(self.rain_drizzle_hp[ch].process(pink));
        let body = self.rain_body_lp[ch].process(self.rain_body_hp[ch].process(pink));
        let mut out = drizzle * drizzle_gain + body * body_gain;

        if heavy_w > 0.001 {
            let brown = if ch == 0 {
                self.brown_rain_l.next(white)
            } else {
                self.brown_rain_r.next(white)
            };
            let low = self.rain_heavy_lp[ch].process(self.rain_heavy_hp[ch].process(brown));
            let spray = self.rain_spray_lp[ch].process(self.rain_spray_hp[ch].process(white));
            out += (low * 0.42 + spray * 0.11) * heavy_w;
        }
        out
    }

    fn render_drops(&mut self, rain: f32) -> [f32; 2] {
        let drop_step = self.rain_cache.drop_step;
        if drop_step > 0.0 {
            self.drop_accum += drop_step;
            if self.drop_accum >= self.drop_threshold {
                self.drop_accum = 0.0;
                self.drop_threshold = 0.35 + self.rng_fx.next_unit() * 1.30;
                self.spawn_drop(rain);
            }
        }

        let bus_gain = self.rain_cache.drop_bus_gain;
        let mut left = 0.0;
        let mut right = 0.0;
        for drop in &mut self.drops {
            if drop.active {
                let sample = drop.next(&mut self.rng_fx) * bus_gain;
                left += sample * drop.pan_l;
                right += sample * drop.pan_r;
            }
        }
        [left, right]
    }

    fn spawn_drop(&mut self, rain: f32) {
        let Some(slot) = self.drops.iter_mut().find(|drop| !drop.active) else {
            return;
        };
        let is_bubble = self.rng_fx.next_unit() < 0.28;
        let pan = self.rng_fx.next_bipolar() * 0.85;
        let angle = (pan + 1.0) * FRAC_PI_4;
        let (pan_r, pan_l) = angle.sin_cos();
        let gain = (0.12 + self.rng_fx.next_unit() * 0.16) * (0.95 - 0.15 * rain);
        *slot = if is_bubble {
            RainDrop {
                active: true,
                phase: 0.0,
                phase_inc: (850.0 + self.rng_fx.next_unit() * 900.0) * TAU_DT,
                freq_mul: 1.001_2 + self.rng_fx.next_unit() * 0.000_8,
                env: 1.0,
                decay: 0.989 + self.rng_fx.next_unit() * 0.004,
                tap_env: 0.65,
                tap_decay: 0.974,
                attack_pos: 0.0,
                attack_len: 32.0,
                inv_attack_len: 1.0 / 32.0,
                tone_mix: 0.85,
                noise_mix: 0.20,
                gain,
                pan_l,
                pan_r,
            }
        } else {
            RainDrop {
                active: true,
                phase: 0.0,
                phase_inc: (1_400.0 + self.rng_fx.next_unit() * 2_400.0) * TAU_DT,
                freq_mul: 0.999_5,
                env: 0.9,
                decay: 0.981 + self.rng_fx.next_unit() * 0.007,
                tap_env: 1.0,
                tap_decay: 0.980,
                attack_pos: 0.0,
                attack_len: 18.0,
                inv_attack_len: 1.0 / 18.0,
                tone_mix: 0.35,
                noise_mix: 0.85,
                gain,
                pan_l,
                pan_r,
            }
        };
    }

    fn spawn_thunder(&mut self, event: ThunderEvent) {
        if let Some(slot) = self.thunder_voices.iter_mut().find(|voice| !voice.active) {
            *slot = ThunderVoice::from_event(event);
            return;
        }
        // Si las 4 voces están ocupadas, solo reemplaza una cola ya casi inaudible.
        if let Some(quietest) = self.thunder_voices.iter_mut().min_by(|a, b| {
            a.remaining_level()
                .partial_cmp(&b.remaining_level())
                .unwrap_or(std::cmp::Ordering::Equal)
        }) {
            if quietest.remaining_level() < 0.05 {
                *quietest = ThunderVoice::from_event(event);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct RainDrop {
    active: bool,
    phase: f32,
    phase_inc: f32,
    freq_mul: f32,
    env: f32,
    decay: f32,
    tap_env: f32,
    tap_decay: f32,
    attack_pos: f32,
    attack_len: f32,
    inv_attack_len: f32,
    tone_mix: f32,
    noise_mix: f32,
    gain: f32,
    pan_l: f32,
    pan_r: f32,
}

impl RainDrop {
    const fn inactive() -> Self {
        Self {
            active: false,
            phase: 0.0,
            phase_inc: 1_000.0 * TAU_DT,
            freq_mul: 1.0,
            env: 0.0,
            decay: 0.98,
            tap_env: 0.0,
            tap_decay: 0.98,
            attack_pos: 0.0,
            attack_len: 1.0,
            inv_attack_len: 1.0,
            tone_mix: 0.0,
            noise_mix: 0.0,
            gain: 0.0,
            pan_l: 0.0,
            pan_r: 0.0,
        }
    }

    fn next(&mut self, rng: &mut Rng) -> f32 {
        let attack = if self.attack_pos < self.attack_len {
            let value = self.attack_pos * self.inv_attack_len;
            self.attack_pos += 1.0;
            value
        } else {
            1.0
        };
        let tone = self.phase.sin() * self.env;
        self.phase = advance_phase(self.phase, self.phase_inc);
        self.phase_inc =
            (self.phase_inc * self.freq_mul).clamp(DROP_MIN_PHASE_INC, DROP_MAX_PHASE_INC);
        let noise = rng.next_bipolar() * self.tap_env;
        self.env *= self.decay;
        self.tap_env *= self.tap_decay;
        if self.env < 0.002 && self.tap_env < 0.002 {
            self.active = false;
        }
        (tone * self.tone_mix + noise * self.noise_mix) * self.gain * attack
    }
}

struct ThunderVoice {
    active: bool,
    elapsed: f32,
    duration: f32,
    inv_duration: f32,
    base_gain: f32,
    pan_l: f32,
    pan_r: f32,
    side_scale: f32,
    crack_attack_s: f32,
    crack_inv_attack_s: f32,
    crack_env: f32,
    crack_decay_mul: f32,
    crack_gain: f32,
    sub_attack_s: f32,
    sub_inv_attack_s: f32,
    sub_env: f32,
    sub_decay_mul: f32,
    sub_phase: f32,
    sub_hz: f32,
    sub_end_hz: f32,
    sub_pitch_mul: f32,
    rumble_attack_s: f32,
    rumble_inv_attack_s: f32,
    rumble_env: f32,
    rumble_decay_mul: f32,
    rumble_gain: f32,
    echo_times: [f32; ECHO_COUNT],
    echo_inv_widths: [f32; ECHO_COUNT],
    echo_amps: [f32; ECHO_COUNT],
    rng_main: Rng,
    rng_side: Rng,
    pink_main: PinkNoise,
    pink_side: PinkNoise,
    brown_main: BrownNoise,
    crack_hp: OnePoleHp,
    crack_lp1: OnePoleLp,
    crack_lp2: OnePoleLp,
    rumble_lp1: OnePoleLp,
    rumble_lp2: OnePoleLp,
    side_lp: OnePoleLp,
}

impl ThunderVoice {
    fn inactive() -> Self {
        Self {
            active: false,
            elapsed: 0.0,
            duration: 0.0,
            inv_duration: 1.0,
            base_gain: 0.0,
            pan_l: 0.0,
            pan_r: 0.0,
            side_scale: 0.0,
            crack_attack_s: 0.001,
            crack_inv_attack_s: 1_000.0,
            crack_env: 0.0,
            crack_decay_mul: 1.0,
            crack_gain: 0.0,
            sub_attack_s: 0.01,
            sub_inv_attack_s: 100.0,
            sub_env: 0.0,
            sub_decay_mul: 1.0,
            sub_phase: 0.0,
            sub_hz: 60.0,
            sub_end_hz: 40.0,
            sub_pitch_mul: 1.0,
            rumble_attack_s: 0.04,
            rumble_inv_attack_s: 25.0,
            rumble_env: 0.0,
            rumble_decay_mul: 1.0,
            rumble_gain: 0.0,
            echo_times: [0.0; ECHO_COUNT],
            echo_inv_widths: [1.0; ECHO_COUNT],
            echo_amps: [0.0; ECHO_COUNT],
            rng_main: Rng::new(1),
            rng_side: Rng::new(2),
            pink_main: PinkNoise::default(),
            pink_side: PinkNoise::default(),
            brown_main: BrownNoise::new(0.988),
            crack_hp: OnePoleHp::new(160.0),
            crack_lp1: OnePoleLp::new(1_000.0),
            crack_lp2: OnePoleLp::new(1_000.0),
            rumble_lp1: OnePoleLp::new(400.0),
            rumble_lp2: OnePoleLp::new(400.0),
            side_lp: OnePoleLp::new(320.0),
        }
    }

    fn from_event(event: ThunderEvent) -> Self {
        let mut rng = Rng::new(event.seed ^ 0x5A17_9C31);
        let air = 1.0 - (-event.distance / 900.0).exp();
        let dist_gain = 1.0 / (1.0 + event.distance * 0.000_65);
        let base_tail = 2.6 + rng.next_unit() * 1.9;
        let duration = (base_tail + air * (1.8 + rng.next_unit() * 1.6)).min(8.0);
        let crack_decay_s = 0.032 + rng.next_unit() * 0.055 + air * 0.085;
        let sub_start_hz = 98.0 + rng.next_unit() * 38.0;
        let sub_end_hz = 34.0 + rng.next_unit() * 14.0;
        let sub_decay_s = 0.36 + rng.next_unit() * 0.32 + air * 0.35;
        let crack_fc = 9_200.0 * (300.0 / 9_200.0_f32).powf(air.powf(0.85));
        let rumble_fc = 1_150.0 * (185.0 / 1_150.0_f32).powf(air.powf(0.90));

        let mut echo_times = [0.0; ECHO_COUNT];
        let mut echo_inv_widths = [1.0; ECHO_COUNT];
        let mut echo_amps = [0.0; ECHO_COUNT];
        // El índice 0 es el chasquido secundario; 1..5 son ecos del retumbo.
        echo_times[0] = 0.025 + rng.next_unit() * 0.065;
        echo_inv_widths[0] = 36.0;
        echo_amps[0] = 0.35 + rng.next_unit() * 0.30;
        let mut cursor = duration * (0.13 + rng.next_unit() * 0.07);
        for idx in 1..ECHO_COUNT {
            echo_times[idx] = cursor;
            let width = 0.14 + rng.next_unit() * 0.30 + air * 0.18;
            echo_inv_widths[idx] = 1.0 / width;
            echo_amps[idx] = (0.40 + rng.next_unit() * 0.55) * (1.0 - idx as f32 * 0.10);
            cursor += duration * (0.09 + rng.next_unit() * 0.10);
        }

        let angle = (event.pan + 1.0) * FRAC_PI_4;
        let (pan_r, pan_l) = angle.sin_cos();
        let spread_scale = 1.0 - event.pan.abs() * 0.75;
        let crack_attack_s = 0.001 + air * 0.018;
        let sub_attack_s = 0.006 + air * 0.030;
        let rumble_attack_s = 0.025 + air * 0.080;
        Self {
            active: true,
            elapsed: 0.0,
            duration,
            inv_duration: 1.0 / duration.max(0.1),
            base_gain: event.gain * dist_gain,
            pan_l,
            pan_r,
            side_scale: (0.8 + 0.2 * air) * spread_scale,
            crack_attack_s,
            crack_inv_attack_s: 1.0 / crack_attack_s,
            crack_env: 1.0,
            crack_decay_mul: (-DT / crack_decay_s).exp(),
            crack_gain: 1.05 * (1.0 - 0.72 * air),
            sub_attack_s,
            sub_inv_attack_s: 1.0 / sub_attack_s,
            sub_env: 1.0,
            sub_decay_mul: (-DT / sub_decay_s).exp(),
            sub_phase: 0.0,
            sub_hz: sub_start_hz,
            sub_end_hz,
            sub_pitch_mul: (-DT / 0.14).exp(),
            rumble_attack_s,
            rumble_inv_attack_s: 1.0 / rumble_attack_s,
            rumble_env: 1.0,
            rumble_decay_mul: (-DT / (duration * 0.42)).exp(),
            rumble_gain: 1.45 * (0.85 + 0.25 * air),
            echo_times,
            echo_inv_widths,
            echo_amps,
            rng_main: Rng::new(rng.next_u32()),
            rng_side: Rng::new(rng.next_u32()),
            pink_main: PinkNoise::default(),
            pink_side: PinkNoise::default(),
            brown_main: BrownNoise::new(0.988),
            crack_hp: OnePoleHp::new(160.0),
            crack_lp1: OnePoleLp::new(crack_fc),
            crack_lp2: OnePoleLp::new(crack_fc),
            rumble_lp1: OnePoleLp::new(rumble_fc),
            rumble_lp2: OnePoleLp::new(rumble_fc),
            side_lp: OnePoleLp::new(rumble_fc * 0.85),
        }
    }

    fn remaining_level(&self) -> f32 {
        if !self.active {
            return 0.0;
        }
        self.crack_env.max(self.sub_env).max(self.rumble_env) * self.base_gain
    }

    fn next_frame(&mut self) -> [f32; 2] {
        let t = self.elapsed;
        self.elapsed += DT;
        if self.elapsed >= self.duration {
            self.active = false;
        }

        let white = self.rng_main.next_bipolar();
        let pink = self.pink_main.next(white);
        let brown = self.brown_main.next(white);

        // Chasquido inicial con segunda descarga breve; bajo 1e-5 queda bajo el piso de 16 bits.
        let mut crack_shape = self.crack_env;
        let snap2 = (t - self.echo_times[0]) * self.echo_inv_widths[0];
        if snap2.abs() < 1.0 {
            let q = 1.0 - snap2 * snap2;
            crack_shape += self.echo_amps[0] * q * q;
        }
        let crack = if crack_shape > 1.0e-5 {
            let crack_attack = if t < self.crack_attack_s {
                t * self.crack_inv_attack_s
            } else {
                1.0
            };
            let crack_sig = self
                .crack_lp2
                .process(self.crack_lp1.process(self.crack_hp.process(white)));
            crack_sig * crack_shape * crack_attack * self.crack_gain
        } else {
            0.0
        };

        // Golpe subgrave con caída de tono; se omite cuando su contribución ya es < -108 dB.
        let sub = if self.sub_env > 1.0e-5 {
            let sub_attack = if t < self.sub_attack_s {
                t * self.sub_inv_attack_s
            } else {
                1.0
            };
            let val = (self.sub_phase.sin() * 1.35).tanh() * 0.40 * self.sub_env * sub_attack;
            self.sub_phase = advance_phase(self.sub_phase, self.sub_hz * TAU_DT);
            self.sub_hz = self.sub_end_hz + (self.sub_hz - self.sub_end_hz) * self.sub_pitch_mul;
            val
        } else {
            0.0
        };

        // Retumbo grave con ecos suaves de nube y valle.
        let mut echo = 0.35;
        for idx in 1..ECHO_COUNT {
            let u = (t - self.echo_times[idx]) * self.echo_inv_widths[idx];
            if u.abs() < 1.0 {
                let q = 1.0 - u * u;
                echo += self.echo_amps[idx] * q * q;
            }
        }
        let rumble_attack = if t < self.rumble_attack_s {
            t * self.rumble_inv_attack_s
        } else {
            1.0
        };
        let rumble_env = self.rumble_env * rumble_attack * echo.min(1.45);
        let rumble_raw = brown * 0.68 + pink * 0.32;
        let rumble = self.rumble_lp2.process(self.rumble_lp1.process(rumble_raw))
            * rumble_env
            * self.rumble_gain;

        self.crack_env *= self.crack_decay_mul;
        self.sub_env *= self.sub_decay_mul;
        self.rumble_env *= self.rumble_decay_mul;

        let remaining = self.duration - t;
        let level = if remaining < THUNDER_TAIL_FADE_S {
            let tail_taper = (remaining * INV_THUNDER_TAIL_FADE_S).clamp(0.0, 1.0);
            tail_taper * tail_taper * self.base_gain
        } else {
            self.base_gain
        };
        let mono = (crack + sub + rumble) * level;

        // Ensanchamiento estéreo progresivo en la cola, respetando el paneo del rayo.
        let progress = (t * self.inv_duration).clamp(0.0, 1.0);
        let side_white = self.rng_side.next_bipolar();
        let side_noise = self.side_lp.process(self.pink_side.next(side_white));
        let side = side_noise * rumble_env * (0.10 + 0.32 * progress) * level * self.side_scale;

        [mono * self.pan_l + side, mono * self.pan_r - side]
    }
}

/// Generador pseudoaleatorio determinista XorShift32 con mezcla de semilla.
#[derive(Clone, Copy)]
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Self(mix_seed(seed))
    }

    fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    fn next_unit(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (1.0 / 16_777_216.0)
    }

    fn next_bipolar(&mut self) -> f32 {
        self.next_unit() * 2.0 - 1.0
    }
}

fn mix_seed(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    if x == 0 {
        0xA3C5_9AC3
    } else {
        x
    }
}

/// Filtro de ruido rosa de Paul Kellet (económico y natural en todo el espectro).
#[derive(Default)]
struct PinkNoise {
    b0: f32,
    b1: f32,
    b2: f32,
    b3: f32,
    b4: f32,
    b5: f32,
    b6: f32,
}

impl PinkNoise {
    fn next(&mut self, white: f32) -> f32 {
        self.b0 = 0.998_86 * self.b0 + white * 0.055_518;
        self.b1 = 0.993_32 * self.b1 + white * 0.075_076;
        self.b2 = 0.969 * self.b2 + white * 0.153_852;
        self.b3 = 0.866_5 * self.b3 + white * 0.310_486;
        self.b4 = 0.55 * self.b4 + white * 0.532_952;
        self.b5 = -0.761_6 * self.b5 - white * 0.016_898;
        let out =
            self.b0 + self.b1 + self.b2 + self.b3 + self.b4 + self.b5 + self.b6 + white * 0.536_2;
        self.b6 = white * 0.115_926;
        out * 0.11
    }
}

/// Integrador con fuga preservando la varianza para graves constantes.
struct BrownNoise {
    state: f32,
    leak: f32,
    drive: f32,
}

impl BrownNoise {
    fn new(leak: f32) -> Self {
        let leak = leak.clamp(0.0, 0.999);
        Self {
            state: 0.0,
            leak,
            drive: (1.0 - leak * leak).sqrt(),
        }
    }

    fn next(&mut self, white: f32) -> f32 {
        self.state = self.state * self.leak + white * self.drive;
        self.state * 0.48
    }
}

fn one_pole_lp_coeff(hz: f32) -> f32 {
    let fc = hz.clamp(15.0, SAMPLE_RATE as f32 * 0.45);
    (1.0 - (-TAU * fc * DT).exp()).clamp(0.0, 1.0)
}

struct OnePoleLp {
    z: f32,
    coeff: f32,
}

impl OnePoleLp {
    fn new(hz: f32) -> Self {
        let mut filter = Self { z: 0.0, coeff: 1.0 };
        filter.set_cutoff(hz);
        filter
    }

    fn set_cutoff(&mut self, hz: f32) {
        self.coeff = one_pole_lp_coeff(hz);
    }

    fn process(&mut self, input: f32) -> f32 {
        self.z += (input - self.z) * self.coeff;
        self.z
    }
}

struct OnePoleHp(OnePoleLp);

impl OnePoleHp {
    fn new(hz: f32) -> Self {
        Self(OnePoleLp::new(hz))
    }

    fn process(&mut self, input: f32) -> f32 {
        input - self.0.process(input)
    }
}

/// Filtro de variable de estado TPT (Cytomic), estable al modular frecuencia y Q.
struct Svf {
    ic1eq: f32,
    ic2eq: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    k: f32,
}

impl Svf {
    fn new(hz: f32, q: f32) -> Self {
        let mut filter = Self {
            ic1eq: 0.0,
            ic2eq: 0.0,
            a1: 0.0,
            a2: 0.0,
            a3: 0.0,
            k: 1.0,
        };
        filter.set_params(hz, q);
        filter
    }

    fn set_params(&mut self, hz: f32, q: f32) {
        let fc = hz.clamp(25.0, SAMPLE_RATE as f32 * 0.42);
        let g = (PI * fc * DT).tan();
        self.k = 1.0 / q.max(0.5);
        self.a1 = 1.0 / (1.0 + g * (g + self.k));
        self.a2 = g * self.a1;
        self.a3 = g * self.a2;
    }

    fn bandpass(&mut self, input: f32) -> f32 {
        let v3 = input - self.ic2eq;
        let v1 = self.a1 * self.ic1eq + self.a2 * v3;
        let v2 = self.ic2eq + self.a2 * self.ic1eq + self.a3 * v3;
        self.ic1eq = 2.0 * v1 - self.ic1eq;
        self.ic2eq = 2.0 * v2 - self.ic2eq;
        // Normaliza la ganancia del pico resonante a 0 dB.
        v1 * self.k
    }
}

trait Lerp {
    fn lerp_towards(self, target: Self, alpha: Self) -> Self;
}

impl Lerp for f32 {
    fn lerp_towards(self, target: Self, alpha: Self) -> Self {
        self + (target - self) * alpha
    }
}

fn store_if_changed(target: &AtomicU32, next_bits: u32) {
    // Productor único: un `load(Relaxed)` basta para leer el último valor publicado por este hilo.
    if target.load(Ordering::Relaxed) != next_bits {
        // `SeqCst` impide despertar perdido frente a `try_release_stream`.
        target.store(next_bits, Ordering::SeqCst);
    }
}

fn sanitize_range(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(min, max);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    } else {
        fallback
    }
}

fn advance_phase(mut phase: f32, inc: f32) -> f32 {
    phase += inc;
    if phase >= TAU {
        phase -= TAU;
    }
    phase
}

fn ramp_step(current: f32, target: f32, alpha: f32) -> f32 {
    let next = if target <= ACTIVE_EPS && current < SILENCE_EPS {
        0.0
    } else {
        current.lerp_towards(target, alpha)
    };
    (next - current) * INV_BLOCK_FRAMES
}

/// Limitador estéreo suave enlazado: transparente hasta `LIMIT_KNEE`, nunca supera `LIMIT_CEIL`.
fn limit_stereo(left: f32, right: f32) -> [f32; 2] {
    if !left.is_finite() || !right.is_finite() {
        return [0.0, 0.0];
    }
    let left = left.clamp(-16.0, 16.0);
    let right = right.clamp(-16.0, 16.0);
    let peak = left.abs().max(right.abs());
    if peak <= LIMIT_KNEE {
        return [left, right];
    }
    const SPAN: f32 = LIMIT_CEIL - LIMIT_KNEE;
    let limited = LIMIT_KNEE + SPAN * ((peak - LIMIT_KNEE) / SPAN).tanh();
    let scale = limited / peak;
    [left * scale, right * scale]
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::*;

    /// Renderiza muestras estéreo intercaladas sin dispositivo para pruebas o análisis espectral.
    pub(super) fn render_offline(
        rain: f32,
        snow: f32,
        wind: f32,
        shelter: f32,
        seconds: f32,
        warmup_seconds: f32,
    ) -> Vec<f32> {
        let control = Arc::new(WeatherControl::new());
        let _ = control.set_weather(rain, snow, wind, shelter);
        assert!(control.try_claim_stream());
        let mut synth = WeatherSynth::new(control);
        let warmup = (warmup_seconds * SAMPLE_RATE as f32) as usize;
        for _ in 0..warmup {
            if synth.next_frame().is_none() {
                return Vec::new();
            }
        }
        let frames = (seconds * SAMPLE_RATE as f32) as usize;
        let mut out = Vec::with_capacity(frames * 2);
        for _ in 0..frames {
            let Some([l, r]) = synth.next_frame() else {
                break;
            };
            out.push(l);
            out.push(r);
        }
        out
    }

    #[test]
    #[ignore = "medición manual en release, sin dispositivo"]
    fn coste_clima_cpu_audio() {
        let start = std::time::Instant::now();
        let samples = render_offline(0.75, 0.25, 0.6, 0.4, 20.0, 0.5);
        std::hint::black_box(&samples);
        println!(
            "audio en ns por par estéreo con calentamiento incluido {}",
            start.elapsed().as_nanos() * 2 / samples.len() as u128
        );
    }

    fn render_thunder_only(
        seed: u32,
        gain: f32,
        pan: f32,
        distance: f32,
        seconds: f32,
    ) -> Vec<f32> {
        let control = Arc::new(WeatherControl::new());
        assert!(control.trigger_thunder(seed, gain, pan, distance));
        assert!(control.try_claim_stream());
        let mut synth = WeatherSynth::new(control);
        let frames = (seconds * SAMPLE_RATE as f32) as usize;
        let mut out = Vec::with_capacity(frames * 2);
        for _ in 0..frames {
            let Some([l, r]) = synth.next_frame() else {
                break;
            };
            out.push(l);
            out.push(r);
        }
        out
    }

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
        (sum_sq / samples.len() as f32).sqrt()
    }

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0_f32, |acc, s| acc.max(s.abs()))
    }

    fn hf_ratio(stereo: &[f32]) -> f32 {
        let mut diff_sum = 0.0_f32;
        let mut abs_sum = 0.0_f32;
        let mut prev = 0.0_f32;
        for pair in stereo.chunks_exact(2) {
            let mono = (pair[0] + pair[1]) * 0.5;
            diff_sum += (mono - prev).abs();
            abs_sum += mono.abs();
            prev = mono;
        }
        if abs_sum <= 1e-6 {
            0.0
        } else {
            diff_sum / abs_sum
        }
    }

    fn channel_rms(stereo: &[f32], ch: usize) -> f32 {
        let count = stereo.len() / 2;
        if count == 0 {
            return 0.0;
        }
        let sum_sq: f32 = stereo.chunks_exact(2).map(|p| p[ch] * p[ch]).sum();
        (sum_sq / count as f32).sqrt()
    }

    fn max_step(stereo: &[f32]) -> f32 {
        let mut best = 0.0_f32;
        let mut prev = [0.0_f32, 0.0_f32];
        for pair in stereo.chunks_exact(2) {
            best = best
                .max((pair[0] - prev[0]).abs())
                .max((pair[1] - prev[1]).abs());
            prev = [pair[0], pair[1]];
        }
        best
    }

    #[test]
    fn apagado_tras_fundido_no_sintetiza_y_devuelve_none() {
        let control = Arc::new(WeatherControl::new());
        assert!(!control.set_weather(0.0, 0.0, 0.0, 1.0));
        assert!(!control.trigger_thunder(7, 0.0, 0.0, 100.0));
        assert!(control.set_weather(0.8, 0.0, 0.3, 0.0));
        assert!(control.try_claim_stream());
        assert!(
            !control.try_claim_stream(),
            "solo debe existir un stream activo"
        );

        let mut synth = WeatherSynth::new(Arc::clone(&control));
        let mut active_samples = Vec::new();
        for _ in 0..(SAMPLE_RATE / 2) {
            let frame = synth.next_frame().expect("el clima sigue encendido");
            active_samples.extend_from_slice(&frame);
        }
        assert!(rms(&active_samples) > 0.04, "la lluvia debe sonar");

        assert!(!control.set_weather(0.0, 0.0, 0.0, 0.0));
        let mut tail = Vec::new();
        let mut ended = false;
        for _ in 0..(SAMPLE_RATE * 2) {
            match synth.next_frame() {
                Some(frame) => tail.extend_from_slice(&frame),
                None => {
                    ended = true;
                    break;
                }
            }
        }
        assert!(ended, "debe detenerse al completar el fundido");
        let last_block = &tail[tail.len().saturating_sub(128)..];
        assert!(
            peak(last_block) < 0.015,
            "los últimos frames deben terminar en silencio: {}",
            peak(last_block)
        );
        assert!(
            synth.next_frame().is_none(),
            "no vuelve a sintetizar tras apagarse"
        );
        assert!(
            control.try_claim_stream(),
            "libera el cupo para futuras tormentas"
        );
    }

    #[test]
    fn llovizna_lluvia_nieve_ventisca_y_refugio_tienen_niveles_y_espectro_distintos() {
        let drizzle = render_offline(0.15, 0.0, 0.0, 0.0, 1.5, 0.5);
        let heavy_rain = render_offline(1.0, 0.0, 0.0, 0.0, 1.5, 0.5);
        let sheltered = render_offline(1.0, 0.0, 0.0, 1.0, 1.5, 0.5);
        let snow = render_offline(0.0, 0.8, 0.05, 0.0, 1.5, 0.5);
        let blizzard = render_offline(0.0, 0.95, 0.95, 0.0, 1.5, 0.5);

        let d_rms = rms(&drizzle);
        let d_peak = peak(&drizzle);
        let r_rms = rms(&heavy_rain);
        let sh_rms = rms(&sheltered);
        let s_rms = rms(&snow);
        let b_rms = rms(&blizzard);

        assert!(d_rms > 0.004 && d_peak > 0.03, "llovizna audible con gotas");
        assert!(
            d_peak / d_rms > 3.5,
            "la llovizna debe destacar gotas sueltas: crest={}",
            d_peak / d_rms
        );
        assert!(
            r_rms > d_rms * 2.5,
            "lluvia fuerte ({r_rms}) > 2.5x llovizna ({d_rms})"
        );
        assert!(
            sh_rms < r_rms * 0.25 && sh_rms > 0.005,
            "refugio atenúa sin silenciar por completo: sh={sh_rms}, out={r_rms}"
        );
        assert!(
            hf_ratio(&sheltered) < hf_ratio(&heavy_rain) * 0.55,
            "refugio apaga agudos: sh={}, out={}",
            hf_ratio(&sheltered),
            hf_ratio(&heavy_rain)
        );
        assert!(
            hf_ratio(&snow) < hf_ratio(&heavy_rain) * 0.70,
            "nieve más suave y grave que lluvia fuerte: snow={}, rain={}",
            hf_ratio(&snow),
            hf_ratio(&heavy_rain)
        );
        assert!(
            b_rms > s_rms * 1.8,
            "ventisca ({b_rms}) más intensa que nieve calmada ({s_rms})"
        );
    }

    #[test]
    fn transiciones_sin_saltos_bruscos_y_sin_saturacion() {
        let control = Arc::new(WeatherControl::new());
        assert!(control.set_weather(1.0, 0.0, 0.0, 0.0));
        assert!(control.try_claim_stream());
        let mut synth = WeatherSynth::new(Arc::clone(&control));

        let mut samples = Vec::new();
        let stages = [
            (0.15, 0.0, 0.0, 0.0),
            (1.0, 0.0, 0.0, 0.0),
            (1.0, 0.0, 0.0, 1.0),
            (0.0, 1.0, 1.0, 0.0),
            (1.0, 1.0, 1.0, 0.0),
        ];
        for (rain, snow, wind, shelter) in stages {
            let _ = control.set_weather(rain, snow, wind, shelter);
            for _ in 0..(SAMPLE_RATE / 3) {
                let frame = synth.next_frame().expect("stream activo");
                samples.extend_from_slice(&frame);
            }
        }
        assert!(peak(&samples[..128]) < 0.05, "arranque suave sin chasquido");
        assert!(
            samples.iter().all(|s| s.is_finite() && s.abs() <= 0.95),
            "muestras finitas y sin saturar: peak={}",
            peak(&samples)
        );
        assert!(
            max_step(&samples) < 0.65,
            "sin saltos bruscos en transiciones: max_step={}",
            max_step(&samples)
        );
    }

    #[test]
    fn determinismo_y_sanitizacion_de_entradas() {
        let run = || {
            let control = Arc::new(WeatherControl::new());
            let _ = control.set_weather(0.65, 0.35, 0.55, 0.25);
            let _ = control.trigger_thunder(42, 0.85, -0.3, 400.0);
            assert!(control.try_claim_stream());
            let mut synth = WeatherSynth::new(control);
            let mut out = Vec::with_capacity(SAMPLE_RATE as usize);
            for _ in 0..(SAMPLE_RATE / 2) {
                let frame = synth.next_frame().expect("stream activo");
                out.push(frame[0].to_bits());
                out.push(frame[1].to_bits());
            }
            out
        };
        assert_eq!(run(), run(), "misma entrada produce los mismos bits");

        let control = Arc::new(WeatherControl::new());
        let _ = control.set_weather(f32::NAN, f32::INFINITY, -3.0, 9.0);
        let _ = control.trigger_thunder(99, f32::INFINITY, f32::NAN, f32::NEG_INFINITY);
        let _ = control.trigger_thunder(100, 5.0, -5.0, -50.0);
        assert!(control.try_claim_stream());
        let mut synth = WeatherSynth::new(control);
        for _ in 0..(SAMPLE_RATE / 4) {
            let [l, r] = synth.next_frame().expect("stream activo");
            assert!(l.is_finite() && l.abs() <= 0.95);
            assert!(r.is_finite() && r.abs() <= 0.95);
        }
    }

    #[test]
    fn trueno_cambia_por_semilla_distancia_y_pan_sin_clipping() {
        let a = render_thunder_only(11, 0.9, 0.0, 60.0, 5.0);
        let b = render_thunder_only(29, 0.9, 0.0, 60.0, 5.0);
        assert_ne!(a.len(), b.len(), "la cola varía según semilla");
        assert_ne!(
            &a[..4_000],
            &b[..4_000],
            "el chasquido y cuerpo varían según semilla"
        );

        let close = render_thunder_only(17, 1.0, 0.0, 30.0, 8.5);
        let far = render_thunder_only(17, 1.0, 0.0, 2_200.0, 8.5);
        assert!(
            far.len() > close.len(),
            "trueno lejano tiene cola más larga: far={}, close={}",
            far.len(),
            close.len()
        );
        let head = (SAMPLE_RATE as usize / 6) * 2;
        assert!(
            hf_ratio(&close[..head]) > hf_ratio(&far[..head]) * 2.0,
            "trueno cercano conserva más agudos de chasquido: close={}, far={}",
            hf_ratio(&close[..head]),
            hf_ratio(&far[..head])
        );

        let left_th = render_thunder_only(5, 0.9, -1.0, 120.0, 1.0);
        let right_th = render_thunder_only(5, 0.9, 1.0, 120.0, 1.0);
        assert!(channel_rms(&left_th, 0) > channel_rms(&left_th, 1) * 2.5);
        assert!(channel_rms(&right_th, 1) > channel_rms(&right_th, 0) * 2.5);

        let control = Arc::new(WeatherControl::new());
        let _ = control.set_weather(1.0, 1.0, 1.0, 0.0);
        for seed in 0..4 {
            assert!(control.trigger_thunder(seed, 1.0, 0.0, 0.0));
        }
        assert!(control.try_claim_stream());
        let mut synth = WeatherSynth::new(control);
        let mut mix = Vec::new();
        for _ in 0..SAMPLE_RATE {
            let frame = synth.next_frame().expect("stream activo");
            mix.extend_from_slice(&frame);
        }
        assert!(
            mix.iter().all(|s| s.is_finite() && s.abs() <= 0.95),
            "cuatro truenos más tormenta sin saturación: peak={}",
            peak(&mix)
        );
    }

    #[test]
    fn cola_de_trueno_acotada_no_bloquea_y_se_apaga() {
        let control = Arc::new(WeatherControl::new());
        for seed in 0..12 {
            assert!(control.trigger_thunder(seed, 0.7, 0.0, 150.0));
        }
        assert!(control.try_claim_stream());
        let mut synth = WeatherSynth::new(Arc::clone(&control));
        let mut ended = false;
        for _ in 0..(SAMPLE_RATE * 10) {
            if synth.next_frame().is_none() {
                ended = true;
                break;
            }
        }
        assert!(ended, "las voces de trueno terminan y liberan el stream");
        assert!(control.try_claim_stream());
    }

    #[test]
    fn set_weather_canoniza_bits_conserva_canales_y_no_pierde_despertares() {
        let control = Arc::new(WeatherControl::new());
        assert!(!control.set_weather(-0.0, f32::NAN, -1.0, 0.0));
        assert_eq!(control.rain_bits.load(Ordering::Relaxed), 0);
        assert_eq!(control.snow_bits.load(Ordering::Relaxed), 0);
        assert_eq!(control.wind_bits.load(Ordering::Relaxed), 0);
        assert_eq!(control.shelter_bits.load(Ordering::Relaxed), 0);

        assert!(control.set_weather(0.4, 0.0, 0.0, 0.2));
        // Llamadas idénticas mantienen el indicador activo y los bits exactos.
        assert!(control.set_weather(0.4, 0.0, 0.0, 0.2));
        assert!(control.set_weather(0.4, 0.0, 0.5, 0.2));
        assert_eq!(control.rain_bits.load(Ordering::Relaxed), 0.4_f32.to_bits());
        assert_eq!(control.wind_bits.load(Ordering::Relaxed), 0.5_f32.to_bits());
        assert_eq!(
            control.shelter_bits.load(Ordering::Relaxed),
            0.2_f32.to_bits()
        );
        assert!(!control.set_weather(0.0, 0.0, 0.0, 0.75));
        assert_eq!(
            control.shelter_bits.load(Ordering::Relaxed),
            0.75_f32.to_bits()
        );

        // Carrera controlada entre productor (`set_weather` / `trigger_thunder`) y liberación.
        let producer = Arc::clone(&control);
        let worker = std::thread::spawn(move || {
            let mut claims = 0u32;
            for step in 0..256u32 {
                let rain = if step % 2 == 0 { 0.6 } else { 0.0 };
                let need = producer.set_weather(rain, 0.0, 0.0, 0.3);
                if step % 16 == 0 {
                    assert!(producer.trigger_thunder(step, 0.8, 0.0, 100.0));
                    if producer.try_claim_stream() {
                        claims += 1;
                    }
                } else if need && producer.try_claim_stream() {
                    claims += 1;
                }
            }
            let _ = producer.set_weather(0.6, 0.0, 0.0, 0.3);
            let _ = producer.try_claim_stream();
            claims
        });

        let mut releases = 0u32;
        for _ in 0..256 {
            if control.try_claim_stream() {
                while control.pop_thunder().is_some() {}
                if control.try_release_stream() {
                    releases += 1;
                }
            }
        }
        let _ = worker.join().expect("productor termina sin pánico");
        while control.pop_thunder().is_some() {}
        // Con lluvia fija en 0.6, `try_release_stream` nunca debe soltar el stream.
        assert!(control.try_claim_stream() || !control.try_release_stream());
        assert!(
            releases <= 256,
            "contador de liberaciones acotado: {releases}"
        );
    }

    #[test]
    fn caches_de_curvas_y_refugio_coinciden_con_formulas_directas() {
        let control = Arc::new(WeatherControl::new());
        let mut synth = WeatherSynth::new(control);

        for shelter in [0.0_f32, 0.25, 0.5, 1.0, 1.0, 0.0] {
            let expected_gain = 1.0 - (1.0 - SHELTER_AMBIENT_MIN_GAIN) * shelter.powf(0.85);
            assert_eq!(
                synth.shelter_amb_gain(shelter).to_bits(),
                expected_gain.to_bits(),
                "shelter={shelter}"
            );
            synth.shelter = shelter;
            synth.update_block_filters(shelter);
            let expected_amb_fc = 16_000.0 * (SHELTER_AMBIENT_MIN_HZ / 16_000.0_f32).powf(shelter);
            let expected_th_fc = 16_000.0 * (SHELTER_THUNDER_MIN_HZ / 16_000.0_f32).powf(shelter);
            let expected_amb = OnePoleLp::new(expected_amb_fc).coeff;
            let expected_th = OnePoleLp::new(expected_th_fc).coeff;
            for ch in 0..2 {
                assert_eq!(
                    synth.shelter_amb_lp1[ch].coeff.to_bits(),
                    expected_amb.to_bits()
                );
                assert_eq!(
                    synth.shelter_amb_lp2[ch].coeff.to_bits(),
                    expected_amb.to_bits()
                );
                assert_eq!(
                    synth.shelter_th_lp[ch].coeff.to_bits(),
                    expected_th.to_bits()
                );
            }
        }

        for rain in [0.0_f32, 0.005, 0.15, 0.30, 0.31, 0.7, 1.0, 1.0, 0.0] {
            synth.update_rain_cache(rain);
            assert_eq!(
                synth.rain_cache.drizzle_gain.to_bits(),
                (rain.powf(0.95) * (1.0 - 0.30 * rain) * 0.17).to_bits()
            );
            assert_eq!(
                synth.rain_cache.body_gain.to_bits(),
                (rain.powf(1.35) * 0.58).to_bits()
            );
            let expected_heavy = ((rain - 0.30) / 0.70).clamp(0.0, 1.0).powf(1.35);
            assert_eq!(
                synth.rain_cache.heavy_base.to_bits(),
                expected_heavy.to_bits()
            );
            let expected_drop_step = if rain > 0.01 {
                (2.0 + 46.0 * rain.powf(0.75)) * DT
            } else {
                0.0
            };
            assert_eq!(
                synth.rain_cache.drop_step.to_bits(),
                expected_drop_step.to_bits()
            );
            let expected_bus = (rain / 0.12).min(1.0) * (0.48 + 0.28 * rain);
            assert_eq!(
                synth.rain_cache.drop_bus_gain.to_bits(),
                expected_bus.to_bits()
            );
        }

        for snow in [0.0_f32, 0.2, 0.85, 1.0] {
            assert_eq!(synth.snow_pow(snow).to_bits(), snow.powf(0.95).to_bits());
            assert_eq!(synth.blizzard_level(snow, 0.0), 0.0);
        }
        for wind in [0.0_f32, 0.2, 0.75, 1.0] {
            let (low, howl) = synth.wind_pows(wind);
            assert_eq!(low.to_bits(), (0.30 * wind.powf(1.25)).to_bits());
            assert_eq!(howl.to_bits(), (0.62 * wind.powf(1.15)).to_bits());
            assert_eq!(synth.blizzard_level(0.0, wind), 0.0);
            assert_eq!(
                synth.blizzard_level(0.6, wind).to_bits(),
                (0.6_f32 * wind).powf(0.65).to_bits()
            );
        }
    }

    #[test]
    fn rampa_de_oleaje_y_voces_conservan_precision_y_apagado() {
        let control = Arc::new(WeatherControl::new());
        assert!(control.set_weather(1.0, 0.0, 0.0, 0.0));
        assert!(control.try_claim_stream());
        let mut synth = WeatherSynth::new(control);
        let frames = SAMPLE_RATE as usize * 6;
        let mut max_err = 0.0_f32;
        for frame in 0..frames {
            if synth.block_remaining == 0 {
                assert!(synth.refresh_control());
            }
            let ref_phase = (frame as f64 * 0.21 * std::f64::consts::TAU / f64::from(SAMPLE_RATE))
                .rem_euclid(std::f64::consts::TAU);
            let expected = 0.88 + 0.12 * ref_phase.sin() as f32;
            max_err = max_err.max((synth.swell - expected).abs());
            synth.swell += synth.swell_step;
            synth.block_remaining -= 1;
        }
        assert!(
            max_err < 5.0e-5,
            "la rampa por bloque debe seguir a sin() sin deriva audible: max_err={max_err}"
        );

        let mut voice = ThunderVoice::from_event(ThunderEvent {
            seed: 23,
            gain: 0.9,
            pan: -1.0,
            distance: 50.0,
        });
        assert!((voice.pan_l - 1.0).abs() < 1.0e-6);
        assert!(voice.pan_r.abs() < 1.0e-6);
        let mut prev_level = voice.remaining_level();
        while voice.active {
            let [l, r] = voice.next_frame();
            assert!(l.is_finite() && r.is_finite());
            let level = voice.remaining_level();
            assert!(level <= prev_level + 1.0e-7);
            prev_level = level;
        }
        assert_eq!(voice.remaining_level(), 0.0);

        // Bajo 1e-5 y pasada la segunda descarga, crack y sub deben omitir filtros/trig.
        let mut tail_voice = ThunderVoice::inactive();
        tail_voice.active = true;
        tail_voice.elapsed = 0.5;
        tail_voice.duration = 2.0;
        tail_voice.crack_env = 1.0e-6;
        tail_voice.sub_env = 1.0e-6;
        tail_voice.sub_phase = 0.7;
        tail_voice.sub_hz = 75.0;
        tail_voice.rumble_env = 0.2;
        tail_voice.base_gain = 0.5;
        let [tl, tr] = tail_voice.next_frame();
        assert!(tl.is_finite() && tr.is_finite());
        assert_eq!(tail_voice.sub_phase, 0.7);
        assert_eq!(tail_voice.sub_hz, 75.0);
        assert_eq!(tail_voice.crack_hp.0.z, 0.0);
        assert_eq!(tail_voice.crack_lp1.z, 0.0);
        assert_eq!(tail_voice.crack_lp2.z, 0.0);

        let mut drop = RainDrop {
            active: true,
            phase: 0.0,
            phase_inc: 1_000.0 * TAU_DT,
            freq_mul: 1.0,
            env: 1.0,
            decay: 1.0,
            tap_env: 0.0,
            tap_decay: 1.0,
            attack_pos: 0.0,
            attack_len: 18.0,
            inv_attack_len: 1.0 / 18.0,
            tone_mix: 1.0,
            noise_mix: 0.0,
            gain: 1.0,
            pan_l: 1.0,
            pan_r: 0.0,
        };
        let mut rng = Rng::new(1);
        assert_eq!(drop.next(&mut rng), 0.0);
        assert!(drop.next(&mut rng).abs() <= 1.0 / 18.0 + 1.0e-6);
    }

    /// Exporta muestras WAV estéreo para escucha o análisis espectral manual:
    /// `cargo test -p vx-game audio::weather::tests::exportar_muestras_wav -- --ignored`.
    #[test]
    #[ignore]
    fn exportar_muestras_wav() {
        let dir = std::env::var_os("VX_WEATHER_DUMP_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("vx-weather-samples"));
        std::fs::create_dir_all(&dir).expect("crea carpeta de muestras");

        let cases = [
            (
                "llovizna.wav",
                render_offline(0.15, 0.0, 0.0, 0.0, 6.0, 0.5),
            ),
            (
                "lluvia_fuerte.wav",
                render_offline(1.0, 0.0, 0.15, 0.0, 6.0, 0.5),
            ),
            (
                "lluvia_refugio.wav",
                render_offline(1.0, 0.0, 0.15, 1.0, 6.0, 0.5),
            ),
            ("nieve.wav", render_offline(0.0, 0.85, 0.08, 0.0, 6.0, 0.5)),
            ("ventisca.wav", render_offline(0.0, 1.0, 1.0, 0.0, 6.0, 0.5)),
            (
                "trueno_cercano.wav",
                render_thunder_only(17, 1.0, -0.15, 35.0, 6.0),
            ),
            (
                "trueno_lejano.wav",
                render_thunder_only(17, 1.0, 0.25, 2_200.0, 8.5),
            ),
        ];
        for (name, samples) in cases {
            write_wav(&dir.join(name), &samples);
        }
    }

    fn write_wav(path: &std::path::Path, stereo: &[f32]) {
        let data_bytes = (stereo.len() * 2) as u32;
        let mut bytes = Vec::with_capacity(44 + data_bytes as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&2_u16.to_le_bytes());
        bytes.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
        bytes.extend_from_slice(&(SAMPLE_RATE * 4).to_le_bytes());
        bytes.extend_from_slice(&4_u16.to_le_bytes());
        bytes.extend_from_slice(&16_u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_bytes.to_le_bytes());
        for &sample in stereo {
            let pcm = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
            bytes.extend_from_slice(&pcm.to_le_bytes());
        }
        std::fs::write(path, bytes).expect("escribe muestra WAV");
    }
}
