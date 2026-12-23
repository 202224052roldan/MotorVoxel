//! vx-game — el juego de vóxeles de Voxelcraft.
//!
//! Arranca en primera persona sobre el mundo vertical de paisaje con 20 biomas
//! (`WorldKind::VerticalScenic`), con streaming multihilo, iluminación, atmósfera, agua,
//! herramientas de construcción, interfaz superpuesta (mira, panel F3) y consola de comandos.
//!
//! Uso:
//!   cargo run --release -p vx-game -- --water --graphics alto
//!   cargo run --release -p vx-game -- --graphics medio --radius 6
#![forbid(unsafe_code)]

mod atomic_write;
mod audio;
mod avatar;
mod biome_fog;
mod building;
mod catalog;
mod console;
mod day_clock;
mod emissive;
mod first_person;
mod graphics;
#[cfg(test)]
mod horizon_options_tests;
mod hud;
mod inventory;
mod locate;
#[cfg(test)]
mod lod_preset_tests;
mod machines;
mod perspective;
mod player;
mod player_save;
mod quality;
mod report_output;
mod scene_lights;
mod settings;
mod stream;
mod ui;
mod weather;
mod worlds;

use std::sync::Arc;
use std::time::Instant;

use glam::{Mat4, Vec3};
use vx_core::block_light::EmissionTable;
use vx_core::gen::biome::{surface_biome_at, WorldBiome};
use vx_core::gen::WorldKind;
use vx_core::sim::Phase;
use vx_render::atmosphere::AtmosphereConfig;
use vx_render::{Camera, FrameStats, RenderBackend, RenderError, StatsWindow};
use vx_render_wgpu::texture_source::TextureSource;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{
    DeviceEvent, DeviceId, ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowId};

use crate::scene_lights::MAX_STRESS_LIGHTS;
use crate::stream::Streamer;
#[cfg(test)]
use crate::ui::screens::{fit_field_value, fraction_of, next_cloud, next_preset};
use crate::ui::screens::{Draft, Field, Screen};

const TITLE: &str = "Voxelcraft";

/// F5: multiplicador del cupo del pool (trabajos encolados o en ejecución por worker). Con
/// el hueco liberado al terminar, 3 por worker da cola para un frame sin que el pool compita
/// con el render.
const DEFAULT_INFLIGHT: u64 = 3;
/// F5: resultados que pueden esperar sin recoger, por hueco del cupo (memoria acotada).
const RESULT_SLACK_PER_SLOT: u64 = 2;
/// F5: presupuesto por frame del trabajo de streaming en el hilo principal (despachar y
/// aplicar resultados).
const DEFAULT_STREAM_BUDGET_MS: f32 = 2.0;

/// F5: huecos del cupo reservados para mallas: un tercio (al menos uno).
fn mesh_reserve(max_inflight: u64) -> u64 {
    (max_inflight / 3).max(1)
}

/// F5: activa el pool con el hueco liberado al terminar, la reserva de mallas y el
/// presupuesto de streaming por frame.
fn configure_pool(streamer: &mut Streamer, stream_budget_ms: f32) {
    let max = streamer.max_inflight();
    streamer.set_result_slack(max * RESULT_SLACK_PER_SLOT);
    streamer.set_mesh_reserve(mesh_reserve(max));
    streamer.set_stream_budget(
        (stream_budget_ms > 0.0)
            .then(|| std::time::Duration::from_secs_f32(stream_budget_ms / 1000.0)),
    );
}

struct Args {
    save_dir: Option<std::path::PathBuf>,
    max_frames: Option<u64>,
    /// F8-P7: `--sim-ticks N`: se para tras N ticks de simulación, no tras N frames. Es la
    /// única forma de que dos corridas (1 y N workers) tengan el mismo número de ticks.
    max_ticks: Option<u64>,
    width: u32,
    height: u32,
    radius: i32,
    /// PR 2 (LOD): radio visual en bloques (`--view-radius B`, opcional). Desacopla el plano
    /// lejano (`max(3000, B·1.5)`) y la niebla horizontal respecto a `radius`.
    view_radius: Option<u32>,
    kind: WorldKind,
    /// F13-P3: ancho de la ventana vertical de malla, en secciones (impar, 1..=15);
    /// 0 = automático: `2·radio + 1` con tope de 15.
    vertical_window: i32,
    /// Se acepta en CLI (`--vertical-speed`); la cámara automática del arnés se podó.
    #[allow(dead_code)]
    vertical_speed: f32,
    /// Se acepta en CLI (`--altitude`); la cámara automática del arnés se podó.
    #[allow(dead_code)]
    altitude: Option<f32>,
    /// Ángulo vertical inicial de la mirada del jugador en grados (`--pitch`, ±85).
    pitch: Option<f32>,
    /// Fase C: hora de arranque en minutos del día (`--time HH:MM`); `None` = las 07:00.
    time_of_day: Option<u32>,
    /// Fase C: duración del ciclo en minutos reales (`--day-length`); `None` = 25.
    day_length: Option<u64>,
    /// Fase C: la hora no avanza (`--freeze-time`).
    freeze_time: bool,
    /// Multiplicador inicial del reloj (`--time-speed`).
    time_speed: Option<f64>,
    /// Fase C: `--day-night`. Desde C6 el ciclo va por defecto con la atmósfera; el flag se
    /// conserva para los scripts y comandos que ya lo usan.
    day_night: bool,
    /// Fase C (C6): `--no-day-night` apaga el ciclo: mediodía fijo, la imagen de antes de la
    /// fase C.
    no_day_night: bool,
    seed: u32,
    workers: usize,
    dispatch: usize,
    results: usize,
    inflight: u64,
    /// F5: tiempo máximo por frame del trabajo de streaming (ms; 0 = sin límite).
    stream_budget_ms: f32,
    /// F7-P4: ruta iluminada opt-in (cielo + AO por vértice, vértice de 12 B).
    skylight: bool,
    /// F7-P5: emisores estáticos opt-in (canal block). Implica `--skylight`.
    blocklight: bool,
    /// F7-P6: antorcha en la mano (implica ruta iluminada y camino de luces).
    hand_light: bool,
    /// F7-P6: luces de estrés (0..=32). None = sin camino de luces (P5 intacta).
    lights: Option<u32>,
    /// F7-P6: tier de luces por sección (1..=32; 4/8/16/32 medidos).
    lights_per_section: u8,
    /// ADR-007 (O2): las luces móviles se ocluyen contra la rejilla; implica la antorcha si
    /// no hay otras luces.
    light_occlusion: bool,
    /// F7-P7: cielo procedural + niebla direccional; implica --skylight.
    atmosphere: bool,
    /// F7-P7: k de niebla en unidades de mundo^-2; None deriva el valor del radio.
    fog_density: Option<f32>,
    /// F7-P8: ancho del margen de niebla en unidades de mundo; None = apagado (P7 exacta).
    fog_margin: Option<f32>,
    /// Bloques sin niebla alrededor de la cámara; None = la niebla empieza en el ojo.
    fog_start: Option<f32>,
    /// Multiplicador de la densidad de niebla (0..=4); None = 1.
    fog_scale: Option<f32>,
    /// Apaga la bruma (densidad 0); los márgenes que tapan el borde se conservan.
    fog_off: bool,
    /// Apaga la perspectiva aérea de los mundos verticales (`--no-aerial`).
    no_aerial: bool,
    /// Apaga el brillo propio de las texturas emisivas (`--no-emissive`).
    no_emissive: bool,
    /// Apaga la niebla por bioma (`--no-biome-fog`): el horizonte y la densidad son los
    /// de siempre en todo el mundo.
    no_biome_fog: bool,
    /// ADR-010 fase A: nubes (`--clouds off|2d|volumetric`); `None` = sin elegir (los presets
    /// las encienden en los mundos de biomas).
    clouds: Option<vx_render::clouds::CloudMode>,
    /// Cobertura fija 0..=1 (`--cloud-coverage`); `None` = la del clima, que cambia sola.
    cloud_coverage: Option<f32>,
    /// Segunda lectura y sombreado hacia el sol (Medio y superiores); Bajo usa una lectura.
    cloud_detail: bool,
    /// Lado del ruido 3D de las volumétricas: 128 en Ultra, 64 en el resto.
    cloud_volume_size: u32,
    /// `D_max` del raymarch en bloques (`--cloud-dmax`, calibración); `None` = el de serie.
    cloud_d_max: Option<f32>,
    /// Ordena la cola de malla solo por distancia, como antes (`--no-view-priority`): sin
    /// esto lo que la cámara tiene delante se malla antes.
    no_view_priority: bool,
    /// PR 1 (LOD): radio en columnas con AO completo (`--far-no-ao-radius N`, opt-in en la
    /// ruta iluminada); más allá de `N + 1` se malla sin partición por AO.
    far_no_ao_radius: Option<u32>,
    /// AO completo en todo el radio (`--full-ao`): anula el anillo sin AO que fijan los
    /// presets Alto y Ultra y cualquier `--far-no-ao-radius`.
    full_ao: bool,
    /// PR 4 (LOD): anillo intermedio volumétrico (`×2` hasta `2R`, `×4` hasta `3R`), opt-in.
    lod_volumetric: bool,
    /// Preset de calidad gráfica (`--graphics`); None = las opciones de siempre.
    graphics: Option<graphics::GraphicsChoice>,
    /// Preset que quedó aplicado (también el que eligió `auto`), para la interfaz.
    graphics_preset: Option<graphics::GraphicsPreset>,
    /// z_JUEGO: `--at x y z rumbo mirada` (grados) hace aparecer al jugador ahí. Lo usa la
    /// consola al reiniciar con otro preset o radio.
    spawn_at: Option<[f64; 5]>,
    /// Arranca en vuelo, incluso al aplicar una posición explícita con `--at`.
    fly: bool,
    /// Campo de visión vertical en grados (`--fov`, 60..=110); `None` = el de serie (80).
    fov: Option<f32>,
    /// Sensibilidad del ratón como multiplicador de la de serie (`--sensitivity`, 0.2..=3.0).
    sensitivity: Option<f32>,
    /// HUD visible (`--hud on|off`); `None` = sí.
    hud: Option<bool>,
    /// F7-P8: preset opt-in que activa la pila acordada (skylight+blocklight+luces+atmósfera).
    lighting_preset: Option<String>,
    /// F7-P8: degradación automática por calidad (opt-in; apagada por defecto).
    auto_quality: bool,
    /// F7-P8: umbral de frame p95 en ms; obligatorio con --auto-quality (es una propuesta
    /// pendiente del dueño, no una decisión, así que no hay valor por defecto).
    quality_target_ms: Option<f32>,
    /// F7-P9: preset de calidad visual opt-in sobre la ruta de P7. Implica --atmosphere.
    lighting_quality: Option<String>,
    /// F7-P9: máscara de mejoras concretas; None = todas las del preset.
    lighting_quality_features: Option<u32>,
    /// F9: agua transparente con simulación local; implica --atmosphere.
    water: bool,
    /// Red de ríos activa para esta sesión. Su identidad forma parte de la clave del mundo.
    rivers: bool,
    /// F15: modo creativo de la sesión (bloques ilimitados). Pertenece al mundo.
    creative: bool,
    /// RD-3: carpeta explícita de caché para la red de ríos (si falta, usa `<save_dir>/cache`).
    rivers_cache: Option<std::path::PathBuf>,
    /// F8-P5.2/D7: `--sim-blocks`: arena y grava caen dentro de `Phase::Blocks` con el motor
    /// de cascada de P5.2. Apagado por defecto (la imagen es byte a byte la de siempre).
    sim_blocks: bool,
    textures: TextureSource,
}

#[derive(Clone, Copy, Debug)]
struct HorizonArgs {
    radius: u32,
    use_default_view: bool,
}

impl HorizonArgs {
    /// El backend con Z estándar limita el horizonte. La vista explícita se conserva.
    fn limit_for_standard_depth(&mut self, args: &mut Args) {
        self.radius = self.radius.min(2048);
        if self.use_default_view {
            args.view_radius = Some(self.radius);
        }
    }
}

fn parse_horizon_radius(value: &str) -> Option<u32> {
    value
        .parse::<u32>()
        .ok()
        .filter(|r| (1024..=8192).contains(r))
}

fn resolve_horizon_args(args: &mut Args, radius: Option<u32>) -> Option<HorizonArgs> {
    let radius = radius?;
    if !args.skylight || !args.kind.is_biomes() {
        eprintln!("[lod] aviso: --lod-horizon requiere la ruta iluminada y un mundo de biomas verticales, se ignora");
        return None;
    }
    args.lod_volumetric = true;
    args.atmosphere = true;
    let use_default_view = args.view_radius.is_none();
    if use_default_view {
        args.view_radius = Some(radius);
    }
    Some(HorizonArgs {
        radius,
        use_default_view,
    })
}

#[cfg(test)]
fn parse_args(argv: Vec<String>) -> (Args, Option<HorizonArgs>) {
    parse_args_with(argv, &settings::Settings::default())
}

/// Igual que [`parse_args`], pero aplicando los ajustes guardados en `ajustes.txt`.
///
/// Los flags de esta sesión mandan siempre sobre el archivo: `--graphics`, `--radius`,
/// `--clouds`, `--fog-off`/`--fog-scale`, `--fov`, `--sensitivity` y `--hud` se respetan
/// tal cual. El archivo manda sobre lo que fije un preset, porque el jugador lo eligió a mano.
fn parse_args_with(argv: Vec<String>, file: &settings::Settings) -> (Args, Option<HorizonArgs>) {
    let hw = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let mut a = Args {
        save_dir: None,
        max_frames: None,
        max_ticks: None,
        width: 1280,
        height: 720,
        radius: 6,
        view_radius: None,
        kind: WorldKind::VerticalScenic,
        vertical_window: 0,
        vertical_speed: 60.0,
        altitude: None,
        pitch: None,
        time_of_day: None,
        day_length: None,
        freeze_time: false,
        time_speed: None,
        day_night: false,
        no_day_night: false,
        seed: 20261027,
        // Un hilo menos que nucleos logicos: el hilo de render nunca compite por CPU.
        workers: hw.saturating_sub(1).max(1),
        dispatch: 12,
        results: 48,
        inflight: DEFAULT_INFLIGHT,
        stream_budget_ms: DEFAULT_STREAM_BUDGET_MS,
        skylight: false,
        blocklight: false,
        hand_light: false,
        lights: None,
        lights_per_section: 8,
        light_occlusion: false,
        atmosphere: false,
        fog_density: None,
        fog_margin: None,
        fog_start: None,
        fog_scale: None,
        fog_off: false,
        no_aerial: false,
        no_emissive: false,
        no_biome_fog: false,
        clouds: None,
        cloud_coverage: None,
        cloud_detail: true,
        cloud_volume_size: 64,
        cloud_d_max: None,
        no_view_priority: false,
        full_ao: false,
        far_no_ao_radius: None,
        lod_volumetric: false,
        graphics: None,
        graphics_preset: None,
        spawn_at: None,
        fly: false,
        fov: None,
        sensitivity: None,
        hud: None,
        lighting_preset: None,
        auto_quality: false,
        quality_target_ms: None,
        lighting_quality: None,
        lighting_quality_features: None,
        water: false,
        rivers: false,
        creative: false,
        rivers_cache: None,
        sim_blocks: false,
        textures: TextureSource::Classic,
    };
    let mut horizon_radius = None;
    let mut rivers_override = None;
    let mut creative_override = false;
    let mut i = 1;
    while i < argv.len() {
        let val = |i: usize| argv.get(i + 1).and_then(|s| s.parse::<f64>().ok());
        match argv[i].as_str() {
            "--save-dir" => {
                let Some(path) = argv
                    .get(i + 1)
                    .filter(|s| !s.is_empty() && !s.starts_with("--"))
                else {
                    eprintln!("--save-dir requiere un directorio");
                    std::process::exit(2);
                };
                a.save_dir = Some(path.into());
                i += 2;
            }
            "--texture-style" => {
                a.textures = match argv.get(i + 1).map(String::as_str) {
                    Some("classic") => TextureSource::Classic,
                    Some("minefast") => TextureSource::Minefast,
                    _ => {
                        eprintln!("--texture-style requiere classic o minefast");
                        std::process::exit(2);
                    }
                };
                i += 2;
            }
            "--texture-pack" => {
                let Some(path) = argv.get(i + 1).filter(|s| !s.starts_with("--")) else {
                    eprintln!("--texture-pack requiere un directorio");
                    std::process::exit(2);
                };
                a.textures = TextureSource::Directory(path.into());
                i += 2;
            }
            "--tercera-persona" | "--personajes" | "--taller" => i += 1,
            "--maquinas" => i += 2,
            "--bench-personajes"
            | "--estatura"
            | "--rejilla-personaje"
            | "--modelo"
            | "--skin"
            | "--prenda" => {
                let v = argv.get(i + 1).filter(|s| !s.starts_with("--"));
                let valid = match argv[i].as_str() {
                    "--bench-personajes" => matches!(
                        v.and_then(|s| s.parse::<usize>().ok()),
                        Some(30 | 100 | 256)
                    ),
                    "--estatura" => val(i).is_some_and(|h| (0.25..=7.).contains(&h)),
                    "--rejilla-personaje" => {
                        matches!(v.and_then(|s| s.parse::<u16>().ok()), Some(24 | 48 | 96))
                    }
                    _ => v.is_some(),
                };
                if !valid {
                    eprintln!("valor inválido para {}", argv[i]);
                    std::process::exit(2);
                }
                i += 2;
            }
            "--bench-fauna" => {
                let Some(200 | 256 | 512 | 1024) =
                    argv.get(i + 1).and_then(|v| v.parse::<usize>().ok())
                else {
                    eprintln!("--bench-fauna requiere 200, 256, 512 o 1024");
                    std::process::exit(2);
                };
                i += 2;
            }
            "--frames" => {
                if let Some(v) = val(i) {
                    a.max_frames = Some(v as u64);
                }
                i += 2;
            }
            "--sim-ticks" => {
                let Some(ticks) = argv.get(i + 1).and_then(|s| s.parse::<u64>().ok()) else {
                    eprintln!("--sim-ticks requiere un entero positivo (ticks de simulación)");
                    std::process::exit(2);
                };
                if ticks == 0 {
                    eprintln!("--sim-ticks requiere un entero positivo (ticks de simulación)");
                    std::process::exit(2);
                }
                a.max_ticks = Some(ticks);
                i += 2;
            }
            "--width" => {
                if let Some(v) = val(i) {
                    a.width = v as u32;
                }
                i += 2;
            }
            "--height" => {
                if let Some(v) = val(i) {
                    a.height = v as u32;
                }
                i += 2;
            }
            "--radius" => {
                if let Some(v) = val(i) {
                    a.radius = v as i32;
                }
                i += 2;
            }
            "--view-radius" => {
                let Some(blocks) = argv.get(i + 1).and_then(|value| parse_view_radius(value))
                else {
                    eprintln!(
                        "--view-radius requiere un entero >= 1 en bloques (máximo {MAX_VIEW_RADIUS_BLOCKS})"
                    );
                    std::process::exit(2);
                };
                a.view_radius = Some(blocks);
                i += 2;
            }
            "--workers" => {
                if let Some(v) = val(i) {
                    a.workers = v as usize;
                }
                i += 2;
            }
            "--dispatch" => {
                if let Some(v) = val(i) {
                    a.dispatch = v as usize;
                }
                i += 2;
            }
            "--inflight" => {
                if let Some(v) = val(i) {
                    a.inflight = v as u64;
                }
                i += 2;
            }
            "--stream-budget-ms" => {
                a.stream_budget_ms = match argv.get(i + 1).and_then(|s| s.parse::<f32>().ok()) {
                    Some(v) if v.is_finite() && v >= 0.0 => v,
                    _ => {
                        eprintln!(
                            "--stream-budget-ms requiere un número >= 0 (ms; 0 = sin límite)"
                        );
                        std::process::exit(2);
                    }
                };
                i += 2;
            }
            "--skylight" => {
                a.skylight = true;
                i += 1;
            }
            "--atmosphere" => {
                a.atmosphere = true;
                i += 1;
            }
            "--water" => {
                a.water = true;
                i += 1;
            }
            "--rivers" | "--no-rivers" => {
                rivers_override = Some(argv[i] == "--rivers");
                i += 1;
            }
            "--creativo" => {
                creative_override = true;
                i += 1;
            }
            "--rivers-cache" => {
                let Some(path) = argv
                    .get(i + 1)
                    .filter(|s| !s.is_empty() && !s.starts_with("--"))
                else {
                    eprintln!("--rivers-cache requiere un directorio");
                    std::process::exit(2);
                };
                a.rivers_cache = Some(path.into());
                i += 2;
            }
            "--sim-blocks" => {
                a.sim_blocks = true;
                i += 1;
            }
            "--fog-density" => {
                let Some(value) = argv
                    .get(i + 1)
                    .and_then(|value| value.parse::<f64>().ok())
                    .filter(|value| value.is_finite())
                    .map(|value| value as f32)
                    .filter(|value| (0.0..=vx_render::atmosphere::MAX_FOG_DENSITY).contains(value))
                else {
                    eprintln!(
                        "--fog-density requiere un k finito en unidades de mundo^-2 entre 0 y {}",
                        vx_render::atmosphere::MAX_FOG_DENSITY
                    );
                    std::process::exit(2);
                };
                a.fog_density = Some(value);
                i += 2;
            }
            "--fog-margin" => {
                let Some(value) = argv
                    .get(i + 1)
                    .and_then(|value| value.parse::<f64>().ok())
                    .filter(|value| value.is_finite())
                    .map(|value| value as f32)
                    .filter(|value| (0.0..=vx_render::atmosphere::MAX_FOG_MARGIN).contains(value))
                else {
                    eprintln!(
                        "--fog-margin requiere un ancho finito en unidades de mundo entre 0 y {}",
                        vx_render::atmosphere::MAX_FOG_MARGIN
                    );
                    std::process::exit(2);
                };
                a.fog_margin = Some(value);
                i += 2;
            }
            "--fog-start" => {
                let Some(value) = argv
                    .get(i + 1)
                    .and_then(|value| value.parse::<f32>().ok())
                    .filter(|value| value.is_finite() && *value >= 0.0)
                else {
                    eprintln!("--fog-start requiere una distancia en bloques >= 0");
                    std::process::exit(2);
                };
                a.fog_start = Some(value);
                i += 2;
            }
            "--fog-scale" => {
                let Some(value) = argv
                    .get(i + 1)
                    .and_then(|value| value.parse::<f32>().ok())
                    .filter(|value| (0.0..=vx_render::atmosphere::MAX_FOG_SCALE).contains(value))
                else {
                    eprintln!(
                        "--fog-scale requiere un multiplicador entre 0 y {}",
                        vx_render::atmosphere::MAX_FOG_SCALE
                    );
                    std::process::exit(2);
                };
                a.fog_scale = Some(value);
                i += 2;
            }
            "--fog-off" => {
                a.fog_off = true;
                i += 1;
            }
            "--no-aerial" => {
                a.no_aerial = true;
                i += 1;
            }
            "--no-emissive" => {
                a.no_emissive = true;
                i += 1;
            }
            "--no-biome-fog" => {
                a.no_biome_fog = true;
                i += 1;
            }
            "--clima" => {
                let value = argv.get(i + 1).map(String::as_str);
                if value.is_none() || weather::Request::parse(value).is_err() {
                    eprintln!("--{}", weather::USAGE);
                    std::process::exit(2);
                }
                i += 2;
            }
            "--clouds" => {
                let Some(mode) = argv
                    .get(i + 1)
                    .and_then(|value| vx_render::clouds::CloudMode::parse(value))
                else {
                    eprintln!("--clouds requiere off, 2d o volumetric");
                    std::process::exit(2);
                };
                a.clouds = Some(mode);
                i += 2;
            }
            "--cloud-dmax" => {
                let (lo, hi) = vx_render::clouds::volumetric::CLOUD_D_MAX_RANGE;
                let Some(value) = argv
                    .get(i + 1)
                    .and_then(|value| value.parse::<f32>().ok())
                    .filter(|value| value.is_finite() && (lo..=hi).contains(value))
                else {
                    eprintln!("--cloud-dmax requiere bloques entre {lo} y {hi}");
                    std::process::exit(2);
                };
                a.cloud_d_max = Some(value);
                i += 2;
            }
            "--cloud-coverage" => {
                let Some(value) = argv
                    .get(i + 1)
                    .and_then(|value| value.parse::<f32>().ok())
                    .filter(|value| (0.0..=1.0).contains(value))
                else {
                    eprintln!(
                        "--cloud-coverage requiere un valor entre 0 (despejado) y 1 (cubierto)"
                    );
                    std::process::exit(2);
                };
                a.cloud_coverage = Some(value);
                i += 2;
            }
            "--full-ao" => {
                a.full_ao = true;
                i += 1;
            }
            "--no-view-priority" => {
                a.no_view_priority = true;
                i += 1;
            }
            "--far-no-ao-radius" => {
                let Some(radius) = argv
                    .get(i + 1)
                    .and_then(|value| parse_far_no_ao_radius(value))
                else {
                    eprintln!("--far-no-ao-radius requiere un entero >= 1 (columnas)");
                    std::process::exit(2);
                };
                a.far_no_ao_radius = Some(radius);
                i += 2;
            }
            "--lod-horizon" => {
                let Some(radius) = argv.get(i + 1).and_then(|s| parse_horizon_radius(s)) else {
                    eprintln!("--lod-horizon requiere un radio entero entre 1024 y 8192 bloques");
                    std::process::exit(2);
                };
                horizon_radius = Some(radius);
                i += 2;
            }
            "--no-lod" => i += 1,
            "--lod-volumetric" => {
                a.lod_volumetric = true;
                i += 1;
            }
            "--graphics" => {
                let Some(choice) = argv
                    .get(i + 1)
                    .and_then(|name| graphics::parse_choice(name))
                else {
                    eprintln!("--graphics requiere uno de: {}", graphics::GRAPHICS_NAMES);
                    std::process::exit(2);
                };
                a.graphics = Some(choice);
                i += 2;
            }
            "--lighting-preset" => {
                let Some(name) = argv.get(i + 1).map(String::as_str) else {
                    eprintln!("--lighting-preset requiere un nombre (full)");
                    std::process::exit(2);
                };
                if name != "full" {
                    eprintln!("--lighting-preset: preset desconocido {name}; válido: full");
                    std::process::exit(2);
                }
                a.lighting_preset = Some(name.to_owned());
                i += 2;
            }
            "--lighting-quality" => {
                let Some(name) = argv.get(i + 1).map(String::as_str) else {
                    eprintln!("--lighting-quality requiere un nombre (off|high)");
                    std::process::exit(2);
                };
                if name != "off" && name != "high" {
                    eprintln!("--lighting-quality: valor desconocido {name}; válidos: off|high");
                    std::process::exit(2);
                }
                a.lighting_quality = Some(name.to_owned());
                i += 2;
            }
            "--lighting-quality-features" => {
                let Some(list) = argv.get(i + 1).map(String::as_str) else {
                    eprintln!(
                        "--lighting-quality-features requiere una lista separada por comas (vacía = ninguna)"
                    );
                    std::process::exit(2);
                };
                match vx_render::atmosphere::quality_flags_from_list(list) {
                    Ok(flags) => a.lighting_quality_features = Some(flags),
                    Err(message) => {
                        eprintln!("--lighting-quality-features: {message}");
                        std::process::exit(2);
                    }
                }
                i += 2;
            }
            "--auto-quality" => {
                a.auto_quality = true;
                i += 1;
            }
            "--quality-target-ms" => {
                let Some(value) = argv
                    .get(i + 1)
                    .and_then(|value| value.parse::<f64>().ok())
                    .filter(|value| value.is_finite())
                    .map(|value| value as f32)
                else {
                    eprintln!("--quality-target-ms requiere un umbral finito en ms");
                    std::process::exit(2);
                };
                a.quality_target_ms = Some(value);
                i += 2;
            }
            "--blocklight" => {
                a.blocklight = true;
                i += 1;
            }
            "--hand-light" => {
                a.hand_light = true;
                i += 1;
            }
            "--lights" => {
                let Some(value) = argv.get(i + 1).and_then(|s| parse_light_count(s)) else {
                    eprintln!(
                        "--lights requiere un entero entre 0 y {MAX_STRESS_LIGHTS} (8/16/32 son los valores de estrés)"
                    );
                    std::process::exit(2);
                };
                a.lights = Some(value);
                i += 2;
            }
            "--lights-per-section" => {
                let Some(value) = argv.get(i + 1).and_then(|s| parse_per_section(s)) else {
                    eprintln!(
                        "--lights-per-section requiere un entero entre 1 y 32 (tiers 4/8/16/32)"
                    );
                    std::process::exit(2);
                };
                a.lights_per_section = value;
                i += 2;
            }
            "--light-occlusion" => {
                a.light_occlusion = true;
                i += 1;
            }
            // Compatibilidad con los comandos de los README: `VerticalScenic` ya es el mundo de serie.
            "--vertical" => i += 1,
            "--vertical-classic" => {
                a.kind = WorldKind::VerticalBiomes;
                i += 1;
            }
            "--vertical-window" => {
                a.vertical_window = match argv.get(i + 1).and_then(|s| s.parse::<i32>().ok()) {
                    Some(v) if (1..=15).contains(&v) && v % 2 == 1 => v,
                    _ => {
                        eprintln!("--vertical-window requiere un entero impar entre 1 y 15");
                        std::process::exit(2);
                    }
                };
                i += 2;
            }
            "--vertical-speed" => {
                a.vertical_speed = match argv.get(i + 1).and_then(|s| s.parse::<f32>().ok()) {
                    Some(v) if v.is_finite() && v > 0.0 => v,
                    _ => {
                        eprintln!("--vertical-speed requiere un número positivo (bloques/s)");
                        std::process::exit(2);
                    }
                };
                i += 2;
            }
            "--time" => {
                let Some(minute) = argv
                    .get(i + 1)
                    .and_then(|value| vx_core::sim::daytime::parse_clock(value))
                else {
                    eprintln!("--time requiere la hora como HH:MM (00:00 a 23:59)");
                    std::process::exit(2);
                };
                a.time_of_day = Some(minute);
                i += 2;
            }
            "--day-length" => {
                let (lo, hi) = vx_core::sim::daytime::DAY_LENGTH_RANGE;
                let Some(minutes) = argv
                    .get(i + 1)
                    .and_then(|value| value.parse::<u64>().ok())
                    .filter(|minutes| (lo..=hi).contains(minutes))
                else {
                    eprintln!("--day-length requiere minutos reales enteros entre {lo} y {hi}");
                    std::process::exit(2);
                };
                a.day_length = Some(minutes);
                i += 2;
            }
            "--freeze-time" => {
                a.freeze_time = true;
                i += 1;
            }
            "--time-speed" => {
                let max = day_clock::MAX_SPEED;
                let Some(speed) = argv
                    .get(i + 1)
                    .and_then(|value| value.parse::<f64>().ok())
                    .filter(|speed| (0.0..=max).contains(speed))
                else {
                    eprintln!("--time-speed requiere un multiplicador de 0 a {max}");
                    std::process::exit(2);
                };
                a.time_speed = Some(speed);
                i += 2;
            }
            "--at" => {
                let values: Vec<f64> = argv
                    .get(i + 1..i + 6)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|value| value.parse::<f64>().ok())
                    .filter(|value| value.is_finite())
                    .collect();
                let Ok(at) = <[f64; 5]>::try_from(values) else {
                    eprintln!("--at requiere x y z rumbo mirada (números; ángulos en grados)");
                    std::process::exit(2);
                };
                a.spawn_at = Some(at);
                i += 6;
            }
            "--fly" => {
                a.fly = true;
                i += 1;
            }
            "--day-night" => {
                a.day_night = true;
                i += 1;
            }
            "--no-day-night" => {
                a.no_day_night = true;
                i += 1;
            }
            "--pitch" => {
                let Some(value) = argv.get(i + 1).and_then(|value| parse_pitch(value)) else {
                    eprintln!(
                        "--pitch requiere grados entre -{MAX_PITCH_DEG} y {MAX_PITCH_DEG} (positivo = mirar hacia arriba)"
                    );
                    std::process::exit(2);
                };
                a.pitch = Some(value);
                i += 2;
            }
            "--fov" => {
                let Some(value) = argv.get(i + 1).and_then(|value| parse_fov(value)) else {
                    let (lo, hi) = settings::FOV_RANGE;
                    eprintln!("--fov requiere grados entre {lo} y {hi}");
                    std::process::exit(2);
                };
                a.fov = Some(value);
                i += 2;
            }
            "--sensitivity" => {
                let Some(value) = argv.get(i + 1).and_then(|value| parse_sensitivity(value)) else {
                    let (lo, hi) = settings::SENSITIVITY_RANGE;
                    eprintln!("--sensitivity requiere un multiplicador entre {lo} y {hi}");
                    std::process::exit(2);
                };
                a.sensitivity = Some(value);
                i += 2;
            }
            "--hud" => {
                let Some(value) = argv
                    .get(i + 1)
                    .and_then(|value| settings::parse_switch(value))
                else {
                    eprintln!("--hud requiere on u off");
                    std::process::exit(2);
                };
                a.hud = Some(value);
                i += 2;
            }
            "--altitude" => {
                a.altitude = match argv.get(i + 1).and_then(|s| s.parse::<f32>().ok()) {
                    Some(v) if v.is_finite() => Some(v),
                    _ => {
                        eprintln!("--altitude requiere un número (bloques)");
                        std::process::exit(2);
                    }
                };
                i += 2;
            }
            "--seed" => {
                a.seed = match argv.get(i + 1).and_then(|s| s.parse::<u32>().ok()) {
                    Some(seed) => seed,
                    None => {
                        eprintln!("--seed requiere un entero entre 0 y 4294967295");
                        std::process::exit(2);
                    }
                };
                i += 2;
            }
            // Modo de arranque: `main` los mira antes de interpretar los flags (deciden si
            // hay pantalla de inicio). Aquí solo se aceptan para no darlos por desconocidos.
            "--no-menu" | "--from-menu" | "--conejos" | "--conejos-ia" | "--sin-fauna" => i += 1,
            // Aviso de error con el que se reabre la pantalla de inicio (lo lee `main`).
            "--menu-error" => i += 2,
            "-h" | "--help" => {
                println!(
                    "Voxelcraft (vx-game) — mundo vertical de paisaje con 20 biomas en primera persona\n\
Controles: clic captura el ratón (Esc abre el menú de pausa), WASD andar, mantener X para paso lento, Espacio saltar/subir, Mayús correr, F volar, Ctrl/C agacharse o bajar, F5 cámara, F6 personaje,\n\
  F3 panel de diagnóstico, T o / consola de comandos, N niebla, U agua (con --water), R usa el mecanismo,\n\
  construcción: 1-9/0 y rueda barra rápida, clic izq. quitar bloque entero, der. colocar, central copiar. Con Cincel (0), izq. cincelar 2×2×2, der. pieza fina, G forma, X/Y/Z tamaño, R rotar, M material.\n\
\n\
Opciones:\n\
  (sin argumentos) abre la pantalla de inicio: Jugar, Crear mundo, Ajustes y Salir\n\
  --no-menu (arranca directo al mundo sin pantalla de inicio, como antes)\n\
  --creativo (entra directo a creativo, I abre el inventario, conserva el modo de mundos existentes)\n\
  --from-menu (interno: la pausa ofrece «Guardar y volver al inicio»; lo pone el menú)\n\
  --graphics bajo|medio|alto|ultra|auto (preset de calidad gráfica; lo que pases a mano manda)\n\
  --vertical (aceptado por compatibilidad: el paisaje vertical con biomas ya es el mundo de serie)\n\
  --vertical-classic (mundo vertical de 14 biomas)\n\
  --seed N (semilla del mundo; por defecto 20261027)\n\
  --save-dir RUTA (guardado de partida en disco; checkpoint cada 30 s y al salir)\n\
  --at X Y Z RUMBO MIRADA (posición y mirada iniciales del jugador en grados; lo usa la consola al reiniciar)\n\
  --conejos (crea tres conejos de prueba frente al jugador, IDs 1, 2 y 3)\n\
  --conejos-ia (perfiles 1 rabbit, 2 companion, 3 manual)\n\
  --sin-fauna (desactiva la población silvestre de Clásico en esta sesión)\n\
  --personajes (cinco visitantes, E saluda)\n\
  --taller (molino de prueba sin --save-dir, R usa una pieza sin el Cincel y /maq ayuda muestra los controles)\n\
  --maquinas DIRECTORIO (perfiles TOML, por defecto assets/maquinas)\n\
  --bench-maquinas (medir 1 000, 10 000 y 100 000 fábricas sin abrir la ventana)\n\
  --estatura 0.25..7 --tercera-persona --rejilla-personaje 24|48|96 --modelo ARCHIVO --skin PNG --prenda ARCHIVO\n\
  --bench-personajes 30|100|256 (escena de carga visual)\n\
  --bench-fauna N (prueba de carga en Clásico sin guardado, N = 200, 256, 512 o 1024)\n\
  --fly (arranca en modo vuelo)\n\
  --pitch G (inclinación inicial de la mirada del jugador en grados, -85..=85)\n\
  --fov G (campo de visión vertical en grados, 60..=110; por defecto 80)\n\
  --sensitivity X (sensibilidad del ratón, multiplicador 0.2..=3.0)\n\
  --hud on|off (HUD visible al arrancar)\n\
  --altitude Y (aceptado por compatibilidad)\n\
  --width W --height H (tamaño de ventana; por defecto 1280x720)\n\
  --frames N (termina tras N frames presentados, para pruebas automáticas)\n\
  --sim-ticks N (termina tras N ticks de simulación; requiere --water, --save-dir o --sim-blocks)\n\
  --radius N (radio de streaming en columnas; por defecto 6)\n\
  --view-radius B (radio visual en bloques, entre (radio+1)*32 y {MAX_VIEW_RADIUS_BLOCKS})\n\
  --workers N --dispatch N --inflight N --stream-budget-ms X (ajustes del pool y streaming)\n\
  --vertical-window N (ventana vertical de malla, impar 1..=15; por defecto automática: 2*radio+1 con tope 15)\n\
  --vertical-speed B/s (aceptado por compatibilidad)\n\
  --lod-volumetric (anillo intermedio volumétrico x2 hasta 2R y x4 hasta 3R)\n\
  --lod-horizon B (horizonte lejano de 1024..=8192 bloques; implica --lod-volumetric)\n\
  --no-lod (desactiva los anillos intermedio y horizonte del preset; conserva los flags explícitos)\n\
  --far-no-ao-radius N (malla sin AO más allá de N+1 columnas en la ruta iluminada)\n\
  --full-ao (AO completo en todo el radio; anula el anillo sin AO del preset)\n\
  --no-view-priority (ordena la cola de malla solo por distancia, sin prioridad por vista)\n\
  --water (agua transparente con flujo a 20 Hz y reflejo del cielo; implica --atmosphere; tecla U vierte una fuente)\n\
  --rivers / --no-rivers (activa o desactiva los ríos; en mundos nuevos de Clásico y Paisaje se activan por defecto e implican --water)\n\
  --rivers-cache RUTA (RD-3: carpeta explícita de caché `.vxrn` para la red de ríos; con --save-dir se usa `<carpeta>/cache`)\n\\
  --sim-blocks (arena y grava caen en Phase::Blocks)\n\
  --texture-style classic|minefast, o --texture-pack DIRECTORIO_TGA\n\
  --skylight (por defecto: luz de cielo y AO por vértice, LitVertex 12 B)\n\
  --blocklight (añade GOLD_ORE=15 a la tabla de emisión)\n\
  --hand-light (fuerza la antorcha en la mano; sin flag la enciende seleccionarla)\n\
  --lights N (0..={MAX_STRESS_LIGHTS} luces dinámicas adicionales)\n\
  --lights-per-section N (1..=32 luces dinámicas por sección; por defecto 8)\n\
  --light-occlusion (oclusión de luces dinámicas contra el terreno)\n\
  --lighting-preset full (activa skylight + blocklight + atmosphere + antorcha + --lights 8)\n\
  --lighting-quality off|high --lighting-quality-features LISTA (mejoras visuales: ambient,tonemap,dither,sundisc,fogheight,inscatter,torch)\n\
  --auto-quality --quality-target-ms X (degrada el tier de luces si p95 supera X ms)\n\
  --atmosphere (cielo procedural + niebla; implica --skylight)\n\
  --fog-density K (0..={}) --fog-margin N (0..={}) --fog-start N --fog-scale X (0..=4) --fog-off\n\
  --no-aerial (sin perspectiva aérea) --no-emissive (sin brillo propio) --no-biome-fog (sin niebla por bioma)\n\
  --clouds off|2d|volumetric --cloud-coverage 0..1 --cloud-dmax B\n\
  --clima auto|despejado|cirros|altoestratos|cumulos|nublado|cubierto|lluvia[:1-5]|nieve[:1-5]|tormenta (Clásico)\n\
  --time HH:MM --day-length MIN (1..=240) --freeze-time --time-speed X (0..=100) --day-night --no-day-night",
                    vx_render::atmosphere::MAX_FOG_DENSITY,
                    vx_render::atmosphere::MAX_FOG_MARGIN,
                );
                std::process::exit(0);
            }
            other => {
                eprintln!("argumento desconocido: {other}");
                i += 1;
            }
        }
    }
    let given = |flag: &str| argv.iter().any(|arg| arg == flag);
    // Preset: el de `--graphics` o, si no hay flag, el que el jugador guardó en los ajustes.
    let preset_horizon = if a.graphics.is_some() {
        apply_graphics(&mut a, &argv)
    } else if let Some(preset) = file.graphics {
        a.graphics = Some(graphics::GraphicsChoice::Fixed(preset));
        a.graphics_preset = Some(preset);
        println!("[ajustes] preset {} (ajustes.txt)", preset.name());
        apply_preset(&mut a, preset, given)
    } else if from_menu(&argv) {
        // Un mundo abierto desde el menú nunca arranca sin preset (sin LOD ni horizonte): si el
        // jugador aún no eligió calidad, se elige según la GPU, como `--graphics auto`.
        a.graphics = Some(graphics::GraphicsChoice::Auto);
        println!(
            "[ajustes] preset automático (mundo abierto desde el menú, sin calidad en ajustes.txt)"
        );
        apply_graphics(&mut a, &argv)
    } else {
        None
    };
    resolve_settings(&mut a, file, given);
    resolve_river_args(&mut a, rivers_override);
    resolve_creative_args(&mut a, creative_override);
    if let Err(message) = resolve_light_args(&mut a) {
        eprintln!("{message}");
        std::process::exit(2);
    }
    resolve_far_no_ao_args(&mut a);
    let horizon = resolve_horizon_args(&mut a, horizon_radius.or(preset_horizon));
    resolve_lod_volumetric_args(&mut a);
    if let Err(message) = validate_view_radius_args(&a) {
        eprintln!("{message}");
        std::process::exit(2);
    }
    if argv.iter().any(|v| v == "--bench-fauna")
        && (a.kind != WorldKind::VerticalBiomes || a.save_dir.is_some())
    {
        eprintln!("--bench-fauna requiere --vertical-classic sin --save-dir");
        std::process::exit(2);
    }
    if let Err(message) = validate_sim_args(&a) {
        eprintln!("{message}");
        std::process::exit(2);
    }
    (a, horizon)
}

/// Aplica los ajustes del archivo que la línea de órdenes no fijó (el flag siempre manda).
///
/// Va después del preset para que lo elegido a mano en la pantalla de ajustes gane sobre los
/// valores por defecto del preset, y antes de resolver la ruta iluminada para que unas nubes
/// guardadas sigan implicando atmósfera.
fn resolve_settings(a: &mut Args, file: &settings::Settings, given: impl Fn(&str) -> bool) {
    if !given("--radius") {
        if let Some(radius) = file.radius {
            a.radius = radius.clamp(settings::RADIUS_RANGE.0, settings::RADIUS_RANGE.1);
            // El anillo sin AO del preset solo vale si el radio elegido deja secciones
            // más allá de N + 1 (misma regla que `apply_preset`).
            if !given("--far-no-ao-radius") {
                a.far_no_ao_radius = a
                    .far_no_ao_radius
                    .filter(|&n| i64::from(n) + 1 < i64::from(a.radius));
            }
        }
    }
    if !given("--clouds") {
        if let Some(mode) = file.clouds {
            a.clouds = Some(mode);
        }
    }
    // `--fog-off` y `--fog-scale` describen la niebla de esta sesión: el archivo no los pisa.
    if !file.fog && !given("--fog-off") && !given("--fog-scale") {
        a.fog_off = true;
    }
    if !given("--fov") {
        a.fov = Some(file.fov);
    }
    if !given("--sensitivity") {
        a.sensitivity = Some(file.sensitivity);
    }
    if !given("--hud") {
        a.hud = Some(file.hud);
    }
}

/// `--save-dir` de la línea de órdenes, con la misma regla que [`parse_args_with`]: el valor
/// siguiente, que no puede ser otro flag.
///
/// Se mira antes de interpretar los flags porque la ruta de `ajustes.txt` depende de ella:
/// el archivo vive junto a la partida y, si no hay partida, en el directorio actual.
fn save_dir_from_argv(argv: &[String]) -> Option<std::path::PathBuf> {
    let index = argv.iter().position(|arg| arg == "--save-dir")?;
    let value = argv.get(index + 1)?;
    if value.is_empty() || value.starts_with("--") {
        return None;
    }
    Some(value.into())
}

/// ¿El arranque abre la pantalla de inicio?
///
/// Sí cuando no se eligió mundo (`--save-dir`) y no se pidió saltarse el menú con
/// `--no-menu` ni entrar directo a creativo efímero con `--creativo`. Los flags de pruebas
/// (`--frames`, `--at`, `--graphics`…) no cambian la respuesta: con `--no-menu`, `--creativo`
/// o `--save-dir` el juego arranca directo al mundo.
fn start_menu(argv: &[String]) -> bool {
    !argv
        .iter()
        .any(|arg| arg == "--no-menu" || arg == "--creativo")
        && save_dir_from_argv(argv).is_none()
}

/// ¿La línea de órdenes pidió explícitamente el modo creativo con `--creativo`?
fn creative_flag(argv: &[String]) -> bool {
    argv.iter().any(|arg| arg == "--creativo")
}

/// ¿La sesión abrió su mundo desde la pantalla de inicio? Lo pone `worlds::enter_argv`, así
/// que la pausa sabe que «Guardar y salir» debe volver al inicio.
fn from_menu(argv: &[String]) -> bool {
    argv.iter().any(|arg| arg == "--from-menu")
}

/// Mensaje de error con el que el menú se vuelve a abrir tras un mundo que no abrió
/// (`--menu-error <texto>`): lo pone `main` cuando falla la partida de un mundo elegido en el
/// menú, y la pantalla de inicio lo enseña como aviso.
fn menu_error_from_argv(argv: &[String]) -> Option<String> {
    let index = argv.iter().position(|arg| arg == "--menu-error")?;
    argv.get(index + 1).filter(|text| !text.is_empty()).cloned()
}

/// Argumentos para volver a la pantalla de inicio con un aviso de error.
fn menu_error_argv(message: &str) -> Vec<String> {
    vec![String::from("--menu-error"), message.to_owned()]
}

/// Interpreta `--fov`: grados finitos dentro de [`settings::FOV_RANGE`].
fn parse_fov(value: &str) -> Option<f32> {
    let (lo, hi) = settings::FOV_RANGE;
    value
        .parse::<f32>()
        .ok()
        .filter(|fov| fov.is_finite() && (lo..=hi).contains(fov))
}

/// Interpreta `--sensitivity`: multiplicador finito dentro de [`settings::SENSITIVITY_RANGE`].
fn parse_sensitivity(value: &str) -> Option<f32> {
    let (lo, hi) = settings::SENSITIVITY_RANGE;
    value
        .parse::<f32>()
        .ok()
        .filter(|sensitivity| sensitivity.is_finite() && (lo..=hi).contains(sensitivity))
}

/// Aplica `--graphics`: elige el preset (Auto consulta el adaptador) y fija sus valores
/// en las opciones que el jugador no pasó a mano.
/// ¿Sigue la niebla al bioma de la cámara en esta corrida?
fn biome_fog_enabled(args: &Args) -> bool {
    args.atmosphere && !args.no_biome_fog && biome_fog::supported(args.kind)
}

/// Aplica el perfil del bioma (si lo hay) a la niebla que piden las opciones.
fn with_biome_fog(
    args: &Args,
    config: AtmosphereConfig,
    state: Option<&biome_fog::BiomeFogState>,
) -> AtmosphereConfig {
    match state {
        Some(state) => biome_fog::apply(config, state.current(), args.fog_density.is_some()),
        None => config,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct AtmosphereKey {
    cycle: bool,
    sky: Option<vx_render::atmosphere::daylight::SkyState>,
    weather: Option<weather::LightKey>,
}

#[derive(Clone, Copy, Debug)]
struct AtmosphereCache {
    key: AtmosphereKey,
    cloud_light: [f32; 3],
    rain_light: [f32; 3],
}

struct AtmosphereFrame {
    enabled: bool,
    cycle: bool,
    sky: Option<vx_render::atmosphere::daylight::SkyState>,
    fog_changed: bool,
    forecast: Option<weather::View>,
    eye_y: f32,
}

impl AtmosphereFrame {
    /// Compone y sube la atmósfera una sola vez por cambio efectivo de hora, clima, niebla o
    /// ajustes manuales. Devuelve `(cloud_light, rain_light)` también cuando omite el envío.
    fn sync(
        self,
        cache: &mut Option<AtmosphereCache>,
        build: impl FnOnce() -> Result<AtmosphereConfig, String>,
        upload: impl FnOnce(AtmosphereConfig) -> Result<(), RenderError>,
    ) -> ([f32; 3], [f32; 3]) {
        if self.fog_changed {
            // Si la subida falla, no se conserva el estado previo y el siguiente frame reintenta.
            *cache = None;
        }
        let weather = self.forecast.and_then(|view| view.light_key(self.eye_y));
        let key = AtmosphereKey {
            cycle: self.cycle,
            sky: self.sky,
            weather,
        };
        if let Some(cached) = *cache {
            if cached.key == key {
                return (cached.cloud_light, cached.rain_light);
            }
        } else if !self.enabled && weather.is_none() {
            return (vx_render::atmosphere::SUN_DIRECTION, [1.0; 3]);
        }
        let fallback = cache.map_or((vx_render::atmosphere::SUN_DIRECTION, [1.0; 3]), |cached| {
            (cached.cloud_light, cached.rain_light)
        });
        let tag = if self.cycle || weather.is_some() || cache.is_some() {
            "[time]"
        } else {
            "[fog] bioma:"
        };
        let config = match build() {
            Ok(config) => config,
            Err(error) => {
                eprintln!("{tag} {error}");
                return fallback;
            }
        };
        let mut config = self.sky.map_or(config, |sky| sky.apply(config));
        if let Some(view) = self.forecast {
            view.apply_light(&mut config, self.eye_y);
        }
        let lights = (config.light_direction, config.sky_light);
        match upload(config) {
            Ok(()) => {
                *cache = Some(AtmosphereCache {
                    key,
                    cloud_light: lights.0,
                    rain_light: lights.1,
                });
            }
            Err(error) => eprintln!("{tag} {error}"),
        }
        lights
    }
}

/// Texturas emisivas: el cristal y, con `--blocklight`, las vetas de oro conservan su
/// color a oscuras. Se suma a la luz de bloque y a las luces móviles; no las toca.
fn apply_emissive(backend: &mut dyn RenderBackend, args: &Args) {
    if args.no_emissive {
        println!("[emissive] apagado (--no-emissive)");
        return;
    }
    let (table, names) = match emissive::table(args.blocklight) {
        Ok(result) => result,
        Err(error) => {
            eprintln!("[emissive] {error}");
            return;
        }
    };
    match backend.set_emissive(&table) {
        Ok(true) => println!(
            "[emissive] brillo propio: {} ({} capas); se suma a las luces, no las sustituye",
            names.join(", "),
            table.len()
        ),
        Ok(false) => println!("[emissive] sin efecto: el brillo propio requiere --atmosphere"),
        Err(error) => eprintln!("[emissive] {error}"),
    }
}

fn apply_graphics(a: &mut Args, argv: &[String]) -> Option<u32> {
    let (preset, origin) = match a.graphics? {
        graphics::GraphicsChoice::Fixed(preset) => (preset, "elegido".to_owned()),
        graphics::GraphicsChoice::Auto => match vx_render_wgpu::probe_adapter() {
            Some(info) => (
                graphics::GraphicsPreset::auto_for(&info.device_type, &info.backend),
                format!(
                    "auto: {} | {} | {}",
                    info.name, info.backend, info.device_type
                ),
            ),
            None => (
                graphics::GraphicsPreset::Low,
                "auto: no se encontró adaptador".to_owned(),
            ),
        },
    };
    let horizon = apply_preset(a, preset, |flag| argv.iter().any(|arg| arg == flag));
    a.graphics_preset = Some(preset);
    println!(
        "[graphics] preset {} ({origin}) | radio {} | mejoras de luz {} | perspectiva aérea {} | luces por sección {} | oclusión de luces {}",
        preset.name(),
        a.radius,
        applied_quality_names(a),
        if a.kind.is_vertical() && !a.no_aerial {
            "sí"
        } else {
            "no"
        },
        a.lights_per_section,
        if a.light_occlusion { "sí" } else { "no" },
    );
    horizon
}

/// Mejoras de F7-P9 que llegarán al shader: las de la lista, todas con `high` sin lista, o
/// ninguna sin la ruta de calidad (misma regla que `resolve_light_args`).
fn applied_quality_names(a: &Args) -> String {
    if a.lighting_quality.as_deref() != Some("high") {
        return "apagadas".to_owned();
    }
    let flags = a
        .lighting_quality_features
        .unwrap_or(vx_render::atmosphere::QUALITY_ALL);
    let names = vx_render::atmosphere::quality_flag_names(flags);
    if names.is_empty() {
        "ninguna".to_owned()
    } else {
        names.join(",")
    }
}

/// Fija los valores del preset salvo en las opciones que `given` dice que pasó el jugador.
///
/// Todos los presets usan la ruta iluminada con cielo y niebla. Las luces por sección y la
/// oclusión de luces solo se tocan si hay luces dinámicas: sin ellas no significan nada.
fn apply_preset(
    a: &mut Args,
    preset: graphics::GraphicsPreset,
    given: impl Fn(&str) -> bool,
) -> Option<u32> {
    let settings = preset.settings();
    let preset_lod = a.kind.is_biomes() && !given("--no-lod");
    if !given("--radius") {
        a.radius = if preset_lod {
            settings.radius
        } else {
            settings.radius_without_lod.unwrap_or(settings.radius)
        };
    }
    a.lod_volumetric |= preset_lod;
    a.skylight = true;
    a.atmosphere = true;
    if !given("--stream-budget-ms") {
        a.stream_budget_ms = f32::from(settings.stream_budget_ms);
    }
    if !given("--lighting-quality") {
        if given("--lighting-quality-features") {
            // La lista del jugador manda sobre las mejoras del preset, pero necesita la
            // ruta de calidad, que el preset ya implicaba.
            a.lighting_quality = Some("high".to_owned());
        } else if let Some(flags) = settings.quality_features {
            a.lighting_quality = Some("high".to_owned());
            a.lighting_quality_features = Some(flags);
        }
    }
    if !settings.aerial {
        a.no_aerial = true;
    }
    // Las luces dinámicas también llegan por implicaciones que se resuelven después
    // (`--lighting-preset full` y `--light-occlusion`): se cuentan ya aquí.
    let dynamic = a.lights.is_some()
        || a.hand_light
        || a.light_occlusion
        || a.lighting_preset.as_deref() == Some("full");
    if dynamic && !given("--lights-per-section") {
        a.lights_per_section = settings.lights_per_section;
    }
    if dynamic && settings.light_occlusion {
        a.light_occlusion = true;
    }
    // El anillo sin AO solo tiene sentido si el radio deja secciones más allá de `N + 1`
    // (si el jugador bajó el radio a mano, el preset no lo activa ni avisa).
    if !given("--far-no-ao-radius") {
        a.far_no_ao_radius = settings
            .far_no_ao_radius
            .filter(|&n| i64::from(n) + 1 < i64::from(a.radius));
    }
    // ADR-010: todos los presets llevan nubes en los mundos de biomas. Bajo y Medio, la capa 2D
    // (Bajo lee el mapa una vez; Medio, tres). Alto y Ultra, volumétricas (paso B6); en GL el
    // backend las sustituye por la capa 2D con detalle.
    if !given("--clouds") && a.kind.is_biomes() {
        a.clouds = Some(match preset {
            graphics::GraphicsPreset::High | graphics::GraphicsPreset::Ultra => {
                vx_render::clouds::CloudMode::Volumetric
            }
            _ => vx_render::clouds::CloudMode::Layer,
        });
    }
    a.cloud_detail = preset != graphics::GraphicsPreset::Low;
    a.cloud_volume_size = if preset == graphics::GraphicsPreset::Ultra {
        vx_render::clouds::volume::SHAPE_SIZE_ULTRA
    } else {
        vx_render::clouds::volume::SHAPE_SIZE_HIGH
    };
    settings.horizon_radius.filter(|_| preset_lod)
}

/// Plano lejano por defecto de las cámaras del mundo (en bloques).
const DEFAULT_CAMERA_FAR: f32 = 3000.0;

/// Tope máximo de `--view-radius` (en bloques).
const MAX_VIEW_RADIUS_BLOCKS: u32 = 16_384;

/// Distancia (bloques) a la que la perspectiva aérea lleva la mitad de su tinte: tres
/// cuartos del radio de streaming.
fn aerial_half_distance(radius: i32) -> f32 {
    (radius.max(1) * 24) as f32
}

/// Distancia (bloques) a la que la perspectiva aérea lleva la mitad de su tinte cuando
/// `--view-radius B` desacopla la vista del radio de detalle: tres cuartos de `B`.
fn aerial_half_distance_for_view(view_blocks: u32) -> f32 {
    (view_blocks as f32 * 0.75).min(vx_render::atmosphere::MAX_AERIAL_HALF_DISTANCE)
}

/// Plano lejano efectivo de la cámara: `3000.0` sin `--view-radius`; con `--view-radius B`,
/// `max(3000.0, B * 1.5)` para no recortar geometría ni diagonales antes de que cierre la niebla.
fn camera_far(view_radius: Option<u32>) -> f32 {
    match view_radius {
        None => DEFAULT_CAMERA_FAR,
        Some(blocks) => (blocks as f32 * 1.5).max(DEFAULT_CAMERA_FAR),
    }
}

/// Argumentos sin los flags de `skip` (cada uno con su número de valores). Lo usa el
/// reinicio de la consola para cambiar `--graphics`, `--radius`, `--at`, `--time`...
fn without_flags(argv: &[String], skip: &[(&str, usize)]) -> Vec<String> {
    let mut kept = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        match skip.iter().find(|(flag, _)| *flag == argv[i]) {
            Some((_, values)) => i += 1 + values,
            None => {
                kept.push(argv[i].clone());
                i += 1;
            }
        }
    }
    kept
}

/// Identidad del mundo de esta sesión (`WorldSpec::key`): la capa de hidrografía entra en
/// `gen_version`, así que un mundo con ríos nunca reabre en silencio la partida de uno sin
/// ellos (y al revés). Sin capa la clave es la de siempre.
fn world_key(
    args: &Args,
    hydro: Option<&dyn vx_core::gen::HydroLayer>,
) -> vx_core::world::WorldKey {
    vx_core::world::WorldSpec::with_hydro(args.kind, args.seed, hydro).key()
}

/// Clave de mundo derivada de `Args` sin haber horneado todavía `RiverNetwork`: permite
/// validar el guardado en disco (`IoWorker::open`) antes de esperar al horneado de los ríos.
fn world_key_for_args(args: &Args) -> vx_core::world::WorldKey {
    vx_core::world::WorldSpec::with_hydro_id(
        args.kind,
        args.seed,
        args.rivers
            .then_some(vx_core::gen::hydro::network::terrain_id(args.kind)),
    )
    .key()
}

/// Prepara al jugador a partir de su partida y de los argumentos de arranque.
///
/// La barra y el reloj guardados se leen también con `--at`: el relanzamiento del mismo
/// mundo pasa la posición y el reloj por argumentos, pero el inventario solo vive en
/// `jugador.txt`.
fn initial_player(args: &Args) -> player_save::SavedPlayer {
    let saved = args
        .save_dir
        .as_ref()
        .and_then(|dir| match player_save::load(dir) {
            Ok(saved) => saved,
            Err(error) => {
                eprintln!("[jugador] no se pudo leer jugador.txt: {error}");
                None
            }
        });
    let (saved_play, hotbar, clock) = saved.map_or((None, None, None), |saved| {
        (Some(saved.play), saved.hotbar, saved.clock)
    });
    let mut play = match (args.spawn_at, saved_play) {
        (Some([x, y, z, yaw, pitch]), _) => {
            println!("[jugador] vuelve a {x:.1} {y:.1} {z:.1} (--at)");
            first_person::FirstPerson::new([x, y, z], yaw.to_radians(), pitch.to_radians())
        }
        (None, Some(play)) => {
            let [x, y, z] = play.player.pos;
            println!("[jugador] recuperada la posición guardada: {x:.1} {y:.1} {z:.1}");
            play
        }
        (None, None) => {
            let ([x, z], ground) = first_person::spawn_point(args.kind, args.seed, [0, 0]);
            let feet = [
                f64::from(x) + 0.5,
                f64::from(ground) + 1.0,
                f64::from(z) + 0.5,
            ];
            let pitch = args.pitch.map_or(-0.2, |deg| f64::from(deg).to_radians());
            let yaw = first_person::spawn_yaw(args.kind, args.seed, [x, z]);
            println!(
                "[jugador] aparece en {:.1} {:.1} {:.1}; clic para capturar el ratón, Esc abre el menú de pausa",
                feet[0], feet[1], feet[2]
            );
            first_person::FirstPerson::new(feet, yaw, pitch)
        }
    };
    if args.fly {
        play.player.set_flying(true);
    }
    player_save::SavedPlayer {
        play,
        hotbar,
        clock,
    }
}

/// Carpeta de caché `.vxrn` para la red de ríos: `--rivers-cache` si se pasó a mano o
/// `<save_dir>/cache` cuando hay mundo guardado.
fn resolve_rivers_cache_dir(args: &Args) -> Option<std::path::PathBuf> {
    if let Some(dir) = &args.rivers_cache {
        return Some(dir.clone());
    }
    args.save_dir.as_ref().map(|dir| dir.join("cache"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RiverPoll {
    Pending,
    Ready,
    Aborted,
}

/// Tarea en segundo plano que carga o hornea `RiverNetwork` mientras la pantalla muestra progreso.
struct RiverBakeTask {
    handle: vx_core::gen::hydro::RiverBakeHandle,
    started: Instant,
    last_progress: vx_core::gen::hydro::BakeProgress,
    last_logged_bucket: u8,
    last_logged_stage: Option<vx_core::gen::hydro::BakeStage>,
}

impl RiverBakeTask {
    fn start(cache_dir: Option<std::path::PathBuf>, kind: WorldKind, seed: u32) -> Self {
        let params = vx_core::gen::hydro::network::NetworkParams::default();
        let handle = vx_core::gen::RiverNetwork::load_or_bake_async(cache_dir, kind, seed, params);
        let initial = handle.progress();
        Self {
            handle,
            started: Instant::now(),
            last_progress: initial,
            last_logged_bucket: 255,
            last_logged_stage: None,
        }
    }
}

/// Argumentos del reinicio de la consola: los de esta sesión sin `drop` (flag y cuántos
/// valores lleva) ni los que se vuelven a escribir con el estado actual del jugador y
/// del reloj, más `add`. Todo lo demás se conserva tal cual, `--rivers` incluido:
/// un mundo con ríos no puede volver sin ellos al cambiar el preset o el radio.
fn relaunch_argv(original: &[String], drop: &[(&str, usize)], add: &[&str]) -> Vec<String> {
    let mut skip: Vec<(&str, usize)> = drop.to_vec();
    skip.extend([
        ("--at", 5),
        ("--fly", 0),
        ("--time", 1),
        ("--day-length", 1),
        ("--freeze-time", 0),
        ("--time-speed", 1),
    ]);
    let mut argv = without_flags(original, &skip);
    argv.extend(add.iter().map(|arg| (*arg).to_owned()));
    argv
}

/// Líneas del panel F3: rendimiento y preset, posición, bioma, hora, nubes y teclas.
fn hud_lines(
    play: &first_person::FirstPerson,
    args: &Args,
    clock: &day_clock::GameClock,
    fps: f32,
    biome: Option<WorldBiome>,
) -> Vec<String> {
    let preset = args
        .graphics_preset
        .map_or("sin preset", |preset| preset.name());
    let time = if day_night_enabled(args) {
        let tick = clock.tick();
        let speed = clock.speed();
        format!(
            "{} ({}){}{}",
            vx_core::sim::daytime::format_clock(clock.clock_minutes()),
            if clock.daytime().is_night(tick) {
                "noche"
            } else {
                "día"
            },
            if clock.frozen() { ", congelada" } else { "" },
            if speed == 1.0 {
                String::new()
            } else {
                format!(", x{speed}")
            }
        )
    } else {
        "mediodía fijo".to_owned()
    };
    let clouds = args.clouds.map_or("off", |mode| mode.name());
    vec![
        format!("Voxelcraft · {fps:.0} fps · preset {preset}"),
        play.status(),
        format!("bioma · {}", biome.map_or("sin datos", WorldBiome::name)),
        format!("hora {time} · nubes {clouds}"),
        "T consola · F3 panel · F volar · Esc menú".to_owned(),
    ]
}

fn terrain_hud_lines(stats: &FrameStats) -> impl Iterator<Item = String> {
    let bands = ["×1", "×2", "×4", "otras"]
        .into_iter()
        .zip(stats.terrain_bands)
        .filter(|(_, band)| band.resident != 0)
        .map(|(name, band)| {
            format!(
                "{name} {}/{} draws · {} tris · {} res",
                band.draws, band.ready, band.triangles, band.resident
            )
        });
    let horizon = stats.horizon_draw;
    bands.chain((horizon.draws != 0).then(|| {
        format!(
            "Horizonte {} draw · {} tris · {} teselas",
            horizon.draws, horizon.triangles, horizon.tiles
        )
    }))
}

/// Reloj de día y noche de la sesión (fase C): `--day-length` y `--time` sobre el de serie
/// (25 minutos, arranque a las 07:00). Los rangos ya se validaron al leer los flags.
fn daytime_from_args(args: &Args) -> vx_core::sim::daytime::Daytime {
    let mut time = vx_core::sim::daytime::Daytime::new();
    if let Some(minutes) = args.day_length {
        time = time.with_day_minutes(minutes).unwrap_or(time);
    }
    if let Some(minute) = args.time_of_day {
        time = time.starting_at(minute);
    }
    time
}

/// Reloj de la sesión a partir de los argumentos (`--time`, `--day-length`, `--freeze-time`
/// y `--time-speed`). Es el mismo al arrancar y al cambiar de sesión en proceso.
fn clock_from_args(args: &Args) -> Result<day_clock::GameClock, String> {
    let mut clock = day_clock::GameClock::new(daytime_from_args(args), args.freeze_time);
    if let Some(speed) = args.time_speed {
        clock.set_speed(speed)?;
    }
    Ok(clock)
}

/// Escena de luces dinámicas de la sesión (antorcha de mano y estrés opt-in).
fn scene_lights_for(
    args: &Args,
) -> Result<scene_lights::SceneLights, scene_lights::SceneLightError> {
    scene_lights::SceneLights::new(scene_lights::SceneLightConfig {
        hand: args.hand_light,
        stress: args.lights.unwrap_or(0),
        seed: args.seed,
    })
}

/// Aplica el reloj guardado sin pisar las opciones explícitas de la línea de órdenes.
///
/// Es el reloj de juego (`GameClock`), no el tick autoritativo de la simulación ni los
/// eventos de agua: esos siguen en la autoridad y en sus guardados.
fn apply_saved_clock(
    clock: &mut day_clock::GameClock,
    args: &Args,
    saved: player_save::SavedClock,
) {
    if args.time_of_day.is_none() {
        if let Some(minute) = saved.minute {
            clock.set_clock(minute);
        }
    }
    if args.time_speed.is_none() {
        if let Some(speed) = saved.speed {
            if let Err(error) = clock.set_speed(speed) {
                eprintln!("[jugador] velocidad guardada: {error}");
            }
        }
    }
    if !args.freeze_time {
        if let Some(frozen) = saved.frozen {
            clock.set_frozen(frozen);
        }
    }
}

/// Algún flag pide el ciclo de día y noche de forma explícita.
fn day_night_requested(args: &Args) -> bool {
    args.day_night || args.time_of_day.is_some() || args.day_length.is_some() || args.freeze_time
}

/// El ciclo de día y noche cambia la imagen. Desde C6 va por defecto con la atmósfera;
/// `--no-day-night` lo apaga (mediodía fijo).
fn day_night_enabled(args: &Args) -> bool {
    args.atmosphere && !args.no_day_night
}

// Referencia de `day_clock::GameClock` (el juego ya usa el reloj): sus tests comprueban que da
// el mismo cielo y la misma línea `[time]` que estas funciones.
#[cfg(test)]
/// Cielo de este instante: la fracción del ciclo (con la interpolación entre ticks) y la
/// fase de la luna.
fn daylight_sky(
    time: &vx_core::sim::daytime::Daytime,
    elapsed: std::time::Duration,
    frozen: bool,
) -> vx_render::atmosphere::daylight::SkyState {
    let tick = daytime_tick(elapsed, frozen);
    let alpha = if frozen {
        0.0
    } else {
        let micros = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        (micros % vx_core::sim::TICK_US) as f64 / vx_core::sim::TICK_US as f64
    };
    let fraction = (time.phase(tick) as f64 + alpha) / time.day_ticks() as f64;
    vx_render::atmosphere::daylight::sky_state(fraction, time.moon_phase(tick))
}

// Solo en tests, como `daylight_sky`.
#[cfg(test)]
/// Tick de la hora del día: el del reloj de pared en microsegundos enteros, o 0 con
/// `--freeze-time`. Cuando exista un servidor, será su tick.
fn daytime_tick(elapsed: std::time::Duration, frozen: bool) -> u64 {
    if frozen {
        return 0;
    }
    u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX) / vx_core::sim::TICK_US
}

// Solo en tests, como `daylight_sky`.
#[cfg(test)]
/// Línea `[time]` del informe: hora, día o noche, luz del día y fase de la luna.
fn daytime_report(time: &vx_core::sim::daytime::Daytime, tick: u64, frozen: bool) -> String {
    format!(
        "[time] {} | {} | luz {}/255 | luna {}/8 | día {}{}",
        vx_core::sim::daytime::format_clock(time.clock_minutes(tick)),
        if time.is_night(tick) { "noche" } else { "día" },
        time.daylight_u8(tick),
        time.moon_phase(tick),
        time.day_index(tick),
        if frozen { " | congelada" } else { "" }
    )
}

/// Nubes del frame (ADR-010). El tick sale del reloj de pared en microsegundos enteros, sin
/// `f32` acumulado; cuando exista un servidor, el tick será el suyo y el resultado el mismo
/// para todos los jugadores.
fn cloud_frame(
    weather: &vx_core::sim::weather::Weather,
    elapsed: std::time::Duration,
    far: f32,
    eye: [f32; 3],
    coverage: Option<f32>,
    light: [f32; 3],
) -> vx_render::clouds::CloudFrame {
    use vx_core::sim::TICK_US;
    let micros = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
    let tick = micros / TICK_US;
    let alpha = (micros % TICK_US) as f32 / TICK_US as f32;
    vx_render::clouds::CloudFrame {
        light_direction: light,
        offsets: weather.layer_offsets_uv(tick, alpha),
        coverage: coverage.unwrap_or_else(|| f32::from(weather.coverage(tick)) / 255.0),
        radius: vx_render::clouds::CloudFrame::radius_for(
            far,
            eye[1],
            vx_render::clouds::CLOUD_ALTITUDE,
        ),
    }
}

/// Formatea una ventana de timestamps de GPU para el log `[stats]`.
fn format_gpu_window(stats: &StatsWindow) -> String {
    if stats.is_empty() {
        "sin muestras".to_owned()
    } else {
        format!("p50 {:.3} ms (n={})", stats.percentile(0.5), stats.len())
    }
}

/// Segmento `GPU nubes` de `[stats]`: vacío cuando las nubes están apagadas.
fn format_gpu_clouds_field(
    clouds: Option<vx_render::clouds::CloudMode>,
    stats: &StatsWindow,
) -> String {
    if clouds.is_some_and(vx_render::clouds::CloudMode::enabled) {
        format!(" | GPU nubes {}", format_gpu_window(stats))
    } else {
        String::new()
    }
}

/// Igual que [`format_gpu_clouds_field`], añadiendo detrás el desglose p50 por pase
/// `(raymarch / reproy / comp)` cuando las nubes volumétricas tienen muestras de los tres tramos.
/// En modo 2D (un único tramo) no se muestra desglose.
fn format_gpu_clouds_field_with_passes(
    clouds: Option<vx_render::clouds::CloudMode>,
    stats: &StatsWindow,
    passes: Option<&[StatsWindow; 3]>,
) -> String {
    let base = format_gpu_clouds_field(clouds, stats);
    if base.is_empty() || stats.is_empty() {
        return base;
    }
    let Some(passes) = passes else {
        return base;
    };
    if clouds != Some(vx_render::clouds::CloudMode::Volumetric)
        || passes.iter().any(StatsWindow::is_empty)
    {
        return base;
    }
    format!(
        "{base} (raymarch {:.3} / reproy {:.3} / comp {:.3})",
        passes[0].percentile(0.5),
        passes[1].percentile(0.5),
        passes[2].percentile(0.5),
    )
}

/// Interpreta `--view-radius B` como un entero positivo en bloques.
fn parse_view_radius(value: &str) -> Option<u32> {
    value.parse::<u32>().ok().filter(|&blocks| blocks >= 1)
}

/// Borde del radio de detalle en bloques: `(radio + 1) * 32`.
fn detail_edge_blocks(radius: i32) -> u64 {
    u64::try_from(radius.max(1))
        .unwrap_or(1)
        .saturating_add(1)
        .saturating_mul(32)
}

/// Valida `--view-radius B` tras resolver `--graphics`: exige `(radio + 1) * 32 <= B <= 16 384`.
fn validate_view_radius_args(a: &Args) -> Result<(), String> {
    let Some(blocks) = a.view_radius else {
        return Ok(());
    };
    let min_blocks = detail_edge_blocks(a.radius);
    if u64::from(blocks) < min_blocks {
        return Err(format!(
            "--view-radius {blocks} debe ser >= {min_blocks} bloques (borde del detalle (radio+1)*32 para --radius {})",
            a.radius
        ));
    }
    if blocks > MAX_VIEW_RADIUS_BLOCKS {
        return Err(format!(
            "--view-radius {blocks} supera el máximo permitido ({MAX_VIEW_RADIUS_BLOCKS} bloques)"
        ));
    }
    Ok(())
}

/// Pasos de la tecla N: multiplicador sobre la niebla configurada y su nombre en el log.
const FOG_STEPS: [(f32, &str); 3] = [
    (1.0, "niebla normal"),
    (0.35, "poca niebla"),
    (0.0, "sin niebla"),
];

impl App {
    /// Tecla N: normal → poca → sin niebla → normal. Solo cambia la bruma; los márgenes que
    /// funden el borde del streaming con el cielo siguen puestos, así el corte no se ve.
    fn cycle_fog(&mut self) {
        let next = (self.fog_step + 1) % FOG_STEPS.len();
        let name = FOG_STEPS[next].1;
        let config = atmosphere_config_for_step(&self.args, next)
            .map(|config| with_biome_fog(&self.args, config, self.biome_fog.as_ref()));
        let Some(backend) = self.backend.as_mut() else {
            return;
        };
        match config.map(|config| backend.set_atmosphere(config)) {
            Ok(Ok(())) => {
                self.fog_step = next;
                self.atmosphere_cache = None;
                println!("[fog] tecla N: {name}");
            }
            Ok(Err(error)) => eprintln!("[fog] tecla N: {error}"),
            Err(error) => eprintln!("[fog] tecla N: {error}"),
        }
    }
}

/// Valida las banderas de simulación que dependen de otras.
///
/// Va separada de [parse_args] para poder probarla sin tocar los argumentos del proceso.
fn validate_sim_args(a: &Args) -> Result<(), String> {
    // F8-P7: sin hilo de simulación no hay ticks que contar y la parada no llegaría nunca.
    if a.max_ticks.is_some() && !a.water && a.save_dir.is_none() && !a.sim_blocks {
        return Err(String::from(
            "--sim-ticks requiere un hilo de simulación: --water, --save-dir o --sim-blocks",
        ));
    }
    Ok(())
}

/// Interpreta y acota el valor de --lights (0..=32). Separado para poder probarlo.
fn parse_light_count(value: &str) -> Option<u32> {
    value
        .parse::<u32>()
        .ok()
        .filter(|count| *count <= MAX_STRESS_LIGHTS)
}

/// Interpreta y acota el valor de --lights-per-section (1..=32).
fn parse_per_section(value: &str) -> Option<u8> {
    value
        .parse::<u8>()
        .ok()
        .filter(|count| (1..=32).contains(count))
}

/// Interpreta el radio de `--far-no-ao-radius N` (entero >= 1, en columnas).
fn parse_far_no_ao_radius(value: &str) -> Option<u32> {
    value.parse::<u32>().ok().filter(|&radius| radius >= 1)
}

/// Valida `--far-no-ao-radius N` tras resolver la ruta iluminada.
///
/// Solo tiene efecto con `--skylight` (o las banderas/presets que lo activan). Si se pide
/// en la ruta legacy, avisa y lo ignora sin abortar.
fn resolve_far_no_ao_args(a: &mut Args) {
    if a.full_ao {
        a.far_no_ao_radius = None;
        return;
    }
    let Some(radius) = a.far_no_ao_radius else {
        return;
    };
    if radius == 0 {
        eprintln!("[lod] aviso: --far-no-ao-radius requiere N >= 1; se ignora");
        a.far_no_ao_radius = None;
        return;
    }
    if !a.skylight {
        eprintln!(
            "[lod] aviso: --far-no-ao-radius {radius} requiere la ruta iluminada (--skylight, --atmosphere o --graphics); se ignora en la ruta legacy"
        );
        a.far_no_ao_radius = None;
        return;
    }
    if i64::from(radius) >= i64::from(a.radius) {
        eprintln!(
            "[lod] aviso: --far-no-ao-radius {radius} >= --radius {}; con histéresis de 1 columna (d > {}), pocas o ninguna sección entrará en modo Flat",
            a.radius,
            radius.saturating_add(1)
        );
    }
}

/// Radio de vista automático para `--lod-volumetric` cuando el usuario no pasó `--view-radius`:
/// cubre el anillo `×4` completo (`3R` columnas) más 1 columna de margen de niebla (`3R·32 + 32`).
fn lod_volumetric_default_view_radius(radius: i32) -> u32 {
    let r = radius.max(1) as u32;
    r.saturating_mul(3)
        .saturating_mul(32)
        .saturating_add(32)
        .min(MAX_VIEW_RADIUS_BLOCKS)
}

/// Borde horizontal del anillo de detalle `×1` en bloques, para el fundido del agua de F9
/// hacia la representación lejana (opaca) de las macro-secciones `×2`/`×4`.
///
/// Solo se activa cuando hay agua y anillo `×2` fuera (`--lod-volumetric`, que los presets
/// alto y ultra encienden con su horizonte): sin ese anillo no existe agua lejana con la que
/// fundirse y el fundido dejaría una franja más opaca en el borde del mundo cargado, sin nada
/// al otro lado. En los presets bajo y medio el valor queda en 0 y la imagen del agua es la
/// de siempre.
fn water_detail_edge(args: &Args) -> f32 {
    if args.water && args.lod_volumetric {
        (args.radius.max(1) * 32) as f32
    } else {
        0.0
    }
}

/// Resuelve el modo creativo de la sesión a partir de `mundo.txt` y `--creativo`.
///
/// El modo pertenece al mundo: una partida guardada conserva su modo si no se pasa
/// `--creativo`, y un mundo clásico antiguo (sin `modo` o con archivos de guardado sin
/// `mundo.txt`) sigue siendo clásico. El conflicto de pedir `--creativo` sobre un mundo
/// clásico existente se rechaza en `worlds::validate_save_dir_creative` antes de abrir.
fn resolve_creative_args(a: &mut Args, creative_override: bool) {
    let saved_mode = a
        .save_dir
        .as_deref()
        .and_then(|dir| worlds::read_meta(dir).ok())
        .map(|meta| meta.mode);
    a.creative = match saved_mode {
        Some(worlds::WorldMode::Creative) => true,
        Some(worlds::WorldMode::Classic) => false,
        None => {
            let existing_save = a.save_dir.as_deref().is_some_and(worlds::has_existing_save);
            creative_override && !existing_save
        }
    };
}

/// Barra rápida inicial de la sesión según el modo del mundo.
///
/// En creativo una partida nueva usa [`inventory::Hotbar::creative`]; si ya había barra
/// guardada, se llama a `make_unlimited` para convertir in place toda ranura no vacía en
/// ilimitada conservando cambios y huecos. En clásico se conserva el comportamiento previo.
fn initial_hotbar(creative: bool, saved: Option<inventory::Hotbar>) -> inventory::Hotbar {
    match (creative, saved) {
        (true, Some(mut bar)) => {
            bar.make_unlimited();
            bar
        }
        (true, None) => inventory::Hotbar::creative(),
        (false, Some(bar)) => bar,
        (false, None) => inventory::Hotbar::starter(),
    }
}

/// Activa los ríos en mundos nuevos de Clásico y Paisaje. Para partidas abiertas por CLI
/// sin un flag de ríos, conserva el modo de la clave guardada o de `mundo.txt`.
/// El abridor del guardado comprueba y explica cualquier error de lectura o de versión.
fn resolve_river_args(a: &mut Args, rivers_override: Option<bool>) {
    if !a.kind.is_biomes() {
        if rivers_override == Some(true) {
            eprintln!(
                "[rios] aviso: --rivers solo es compatible con --vertical o --vertical-classic; se ignora en {:?}",
                a.kind
            );
        }
        a.rivers = false;
        return;
    }
    a.rivers = rivers_override.unwrap_or_else(|| {
        let Some(dir) = &a.save_dir else {
            return true;
        };
        if let Ok(Some(saved)) = vx_core::save::store::read_world_key(dir) {
            return saved.gen_version() >= vx_core::world::GEN_VERSION_HYDRO_MIN;
        }
        worlds::read_meta(dir).map_or(true, |meta| meta.rivers)
    });
    a.water |= a.rivers;
}

/// Valida `--lod-volumetric` tras resolver la ruta iluminada y los presets gráficos.
///
/// Requiere la ruta iluminada (`--skylight` o equivalentes) y un mundo de biomas verticales
/// (`VerticalBiomes` / `VerticalScenic`). Si falta alguno, avisa y desactiva el flag sin abortar.
/// Sin `--view-radius` explícito, ajusta `view_radius` para que el plano lejano y la niebla
/// cubran el anillo `×4` completo (`3R·32 + 32` bloques).
fn resolve_lod_volumetric_args(a: &mut Args) {
    if !a.lod_volumetric {
        return;
    }
    if !a.skylight {
        eprintln!(
            "[lod] aviso: --lod-volumetric requiere la ruta iluminada (--skylight, --atmosphere o --graphics); se ignora en la ruta legacy"
        );
        a.lod_volumetric = false;
        return;
    }
    if !a.kind.is_biomes() {
        eprintln!(
            "[lod] aviso: --lod-volumetric requiere --vertical o --vertical-classic (mundos de biomas verticales); se ignora en {:?}",
            a.kind
        );
        a.lod_volumetric = false;
        return;
    }
    if a.view_radius.is_none() {
        a.view_radius = Some(lod_volumetric_default_view_radius(a.radius));
    }
}

/// Aplica las implicaciones y valida la combinación de flags de luces dinámicas.
fn resolve_light_args(a: &mut Args) -> Result<(), String> {
    // JG-11: la antorcha puede entrar en la barra en cualquier partida, así que la ruta
    // iluminada (vértice de 12 B y canal de bloque) es la de serie. --blocklight sigue
    // añadiendo el oro experimental y no enciende las luces de estrés.
    a.skylight = true;
    // F7-P8: el preset opt-in activa la pila acordada de F7 (P4+P5+P6+P7) sin cambiar
    // el default de v1: sin el flag, el camino legacy de 8 B sigue byte a byte igual.
    if a.lighting_preset.as_deref() == Some("full") {
        a.skylight = true;
        a.blocklight = true;
        a.atmosphere = true;
        a.hand_light = true;
        if a.lights.is_none() {
            a.lights = Some(8);
        }
    }
    // F7-P9: el preset de calidad visual vive sobre la ruta de P7 (necesita la paleta del
    // cielo, la niebla y el color lineal), así que implica --atmosphere igual que
    // --atmosphere implica --skylight. Sin ninguna lista se encienden todas las mejoras;
    // la lista permite encender un subconjunto para medir o aislar cada una.
    // F9: el agua necesita el cielo y la niebla de P7 (reflejo y color de fondo coherentes).
    if a.water {
        a.atmosphere = true;
    }
    // Las opciones de niebla del jugador no tienen sentido sin cielo ni niebla: la piden.
    if a.fog_off && a.fog_scale.is_some() {
        return Err("--fog-off y --fog-scale se excluyen: elige una de las dos".into());
    }
    if a.fog_off || a.fog_start.is_some() || a.fog_scale.is_some() {
        a.atmosphere = true;
    }
    // ADR-010: las nubes usan el color del cielo y el pase de la atmósfera.
    if a.cloud_coverage.is_some() && a.clouds.is_none() {
        a.clouds = Some(vx_render::clouds::CloudMode::Layer);
    }
    // `--cloud-dmax` solo tiene sentido con volumétricas: las pide si no se eligió otra cosa.
    if a.cloud_d_max.is_some() && a.clouds.is_none() {
        a.clouds = Some(vx_render::clouds::CloudMode::Volumetric);
    }
    if a.clouds.is_some_and(vx_render::clouds::CloudMode::enabled) {
        a.atmosphere = true;
    }
    if a.lighting_quality.as_deref() == Some("high") {
        a.atmosphere = true;
        if a.lighting_quality_features.is_none() {
            a.lighting_quality_features = Some(vx_render::atmosphere::QUALITY_ALL);
        }
    } else if a.lighting_quality_features.is_some() {
        return Err(
            "--lighting-quality-features requiere --lighting-quality high (no hay mejoras que configurar con el preset apagado)"
                .into(),
        );
    }
    if a.light_occlusion && a.lights.is_none() && !a.hand_light {
        // ADR-007: sin luces móviles no hay nada que ocluir; la antorcha es la luz canónica.
        a.hand_light = true;
    }
    if a.lights.is_some() || a.hand_light {
        a.skylight = true;
    }
    if a.lights_per_section != 8 && a.lights.is_none() && !a.hand_light {
        return Err("--lights-per-section requiere --lights o --hand-light".into());
    }
    if a.fog_density.is_some() && !a.atmosphere {
        return Err("--fog-density requiere --atmosphere".into());
    }
    if a.fog_margin.is_some() && !a.atmosphere {
        return Err("--fog-margin requiere --atmosphere".into());
    }
    if a.no_day_night && day_night_requested(a) {
        return Err(
            "--no-day-night no se combina con --day-night, --time, --day-length ni --freeze-time"
                .into(),
        );
    }
    if a.quality_target_ms.is_some() && !a.auto_quality {
        return Err("--quality-target-ms requiere --auto-quality".into());
    }
    if a.auto_quality {
        if a.lights.is_none() && !a.hand_light {
            return Err(
                "--auto-quality degrada el tier de luces dinámicas: requiere --lights, --hand-light o --lighting-preset full".into(),
            );
        }
        let Some(target) = a.quality_target_ms else {
            return Err(
                "--auto-quality exige un umbral explícito --quality-target-ms: ningún umbral está decidido, los del documento de P8 son una propuesta".into(),
            );
        };
        let config = quality::QualityConfig {
            target_p95_ms: target,
            ..quality::QualityConfig::default()
        };
        if let Err(error) = quality::QualityController::new(config) {
            return Err(format!("--auto-quality: {error}"));
        }
    }
    if a.atmosphere {
        a.skylight = true;
        let _ = atmosphere_config(a)?;
    }
    Ok(())
}

/// Secciones de la ventana vertical de malla (impar 1..=15). El streamer y la niebla
/// vertical tienen que usar **el mismo valor**: si divergen, el corte que se quiere
/// fundir no coincide con el de la geometría.
///
/// F13-P8c (D13-5): por defecto la ventana cubre en vertical **la misma distancia que la
/// niebla en horizontal** (`2·radio+1`, media ventana `radio·32`), con tope 15. Con el
/// antiguo tope de 7 el suelo a más de ~96 bloques bajo el ojo no se mallaba y desde un
/// pico solo se veía niebla. Hasta radio 7 el corte queda fuera de la distancia de niebla
/// (la rampa del margen P8 ya es 3D); desde radio 8 el tope deja el corte a 224 bloques y
/// lo funde la niebla vertical.
pub(crate) fn vertical_window_sections(args: &Args) -> i32 {
    match args.vertical_window {
        0 => (2 * args.radius + 1).clamp(1, 15),
        // Mismo rango que [crate::stream::Streamer::with_vertical_window].
        n => n.clamp(1, 15),
    }
}

/// Deriva la configuración reproducible de P7/P8 y aplica los overrides explícitos.
///
/// F13-P8c (D13-5): en los mundos verticales la niebla lleva **por defecto** el margen
/// horizontal de P8 (una columna) y la **niebla vertical** de una sección, que funde con
/// el cielo el corte de la ventana de malla (`M/2 · 32`). Sin esos márgenes el borde de la
/// ventana vertical se vería como un corte. `--fog-margin 0` apaga el margen horizontal;
/// la niebla vertical es parte de la imagen de los mundos verticales y los mundos
/// clásicos no la encienden.
fn atmosphere_config(args: &Args) -> Result<AtmosphereConfig, String> {
    atmosphere_config_for_step(args, initial_fog_step(args))
}

/// Paso inicial de la tecla N: con `--fog-off` se arranca en «sin niebla», así N puede
/// devolver la niebla en vez de multiplicar una densidad que ya es 0.
fn initial_fog_step(args: &Args) -> usize {
    if args.fog_off {
        FOG_STEPS.len() - 1
    } else {
        0
    }
}

/// Atmósfera con el paso `step` de la tecla N aplicado sobre el multiplicador del jugador
/// (`--fog-scale`, 1 por defecto).
fn atmosphere_config_for_step(args: &Args, step: usize) -> Result<AtmosphereConfig, String> {
    let step_scale = FOG_STEPS[step.min(FOG_STEPS.len() - 1)].0;
    let mut config = match (args.view_radius, args.fog_start) {
        (None, None) => AtmosphereConfig::for_stream_radius(args.radius)
            .map_err(|error| format!("--atmosphere: {error}"))?,
        (None, Some(start)) => AtmosphereConfig::for_stream_radius_from(args.radius, start)
            .map_err(|error| {
                if (1..=1_000_000).contains(&args.radius) {
                    format!(
                        "--fog-start: {error}; con --radius {} el máximo es {} bloques",
                        args.radius,
                        (args.radius - 1) * 32
                    )
                } else {
                    format!("--fog-start: {error}")
                }
            })?,
        (Some(view_blocks), None) => AtmosphereConfig::for_view_distance(view_blocks as f32)
            .map_err(|error| format!("--view-radius: {error}"))?,
        (Some(view_blocks), Some(start)) => {
            AtmosphereConfig::for_view_distance_from(view_blocks as f32, start).map_err(
                |error| {
                    format!(
                "--fog-start: {error}; con --view-radius {view_blocks} el máximo es {} bloques",
                view_blocks.saturating_sub(32)
            )
                },
            )?
        }
    };
    if let Some(density) = args.fog_density {
        config = config
            .with_fog_density(density)
            .map_err(|error| format!("--fog-density: {error}"))?;
    }
    // F9: el agua cercana se funde con la lejana en el borde del detalle ×1 (solo con anillo
    // ×2/×4 fuera). Se deriva del radio de streaming, no de la niebla: con --view-radius la
    // niebla cierra mucho más lejos que el anillo de detalle.
    config.water_detail_edge = water_detail_edge(args);
    // Perspectiva aérea: en los mundos verticales la lejanía se aclara hacia un tono pastel
    // del cielo; a medio radio de streaming (o de vista con --view-radius) lleva la mitad de su tinte.
    if args.kind.is_vertical() && !args.no_aerial {
        let half = match args.view_radius {
            None => aerial_half_distance(args.radius),
            Some(view_blocks) => aerial_half_distance_for_view(view_blocks),
        };
        config = config
            .with_aerial(half)
            .map_err(|error| format!("--atmosphere: {error}"))?;
    }
    let scale = args.fog_scale.unwrap_or(1.0) * step_scale;
    if scale != 1.0 {
        config = config.with_fog_scale(scale).map_err(|error| {
            format!("--fog-scale: {error} (la densidad multiplicada pasa del máximo)")
        })?;
    }
    config = match args.fog_margin {
        Some(width) => config
            .with_fog_margin(width)
            .map_err(|error| format!("--fog-margin: {error}"))?,
        // F13-P8c: margen horizontal por defecto en los mundos verticales (P8 lo dejaba
        // opt-in; F13 absorbe el margen como requisito, spec §6.2). Con `--view-radius B`,
        // el ancho escala suavemente (10 % de B, acotado a 32..=MAX_FOG_MARGIN) para fundir
        // el horizonte lejano en B sin banda brusca.
        None if args.kind.is_vertical() => {
            let width = match args.view_radius {
                None => 32.0,
                Some(view_blocks) => {
                    (view_blocks as f32 * 0.1).clamp(32.0, vx_render::atmosphere::MAX_FOG_MARGIN)
                }
            };
            config
                .with_fog_margin(width)
                .map_err(|error| format!("--atmosphere: {error}"))?
        }
        None => config,
    };
    if args.kind.is_vertical() {
        let half = (vertical_window_sections(args) - 1) / 2;
        let start = (half * 32) as f32;
        // Con una ventana de una sección el corte está a menos de una sección del ojo:
        // no hay franja que fundir sin ahogar la vista, así que no se activa.
        if start >= 32.0 {
            config = config
                .with_vertical_fog(start, 32.0)
                .map_err(|error| format!("--atmosphere: {error}"))?;
        }
    }
    // F7-P9: la máscara de calidad de la ruta de P7. El tonemap necesita su punto blanco
    // (con 0 sería una mejora inerte); las demás no necesitan parámetros extra.
    let Some(flags) = args.lighting_quality_features else {
        return Ok(config);
    };
    config = config
        .with_quality(flags)
        .map_err(|error| format!("--lighting-quality: {error}"))?;
    if flags & vx_render::atmosphere::QUALITY_TONEMAP != 0 {
        return config
            .with_quality_white_point(vx_render::atmosphere::DEFAULT_QUALITY_WHITE_POINT)
            .map_err(|error| format!("--lighting-quality: {error}"));
    }
    Ok(config)
}

pub(crate) fn perspective_rh(fovy_rad: f32, aspect: f32, znear: f32, zfar: f32) -> Mat4 {
    let f = 1.0 / (fovy_rad * 0.5).tan();
    let m22 = zfar / (znear - zfar);
    let m32 = (znear * zfar) / (znear - zfar);
    Mat4::from_cols_array(&[
        f / aspect,
        0.0,
        0.0,
        0.0,
        0.0,
        f,
        0.0,
        0.0,
        0.0,
        0.0,
        m22,
        -1.0,
        0.0,
        0.0,
        m32,
        0.0,
    ])
}

pub(crate) fn look_at_rh(eye: Vec3, center: Vec3, up: Vec3) -> Mat4 {
    look_to_rh(eye, center - eye, up)
}

fn look_to_rh(eye: Vec3, direction: Vec3, up: Vec3) -> Mat4 {
    let f = direction.normalize();
    let s = f.cross(up).normalize();
    let u = s.cross(f);
    Mat4::from_cols_array(&[
        s.x,
        u.x,
        -f.x,
        0.0,
        s.y,
        u.y,
        -f.y,
        0.0,
        s.z,
        u.z,
        -f.z,
        0.0,
        -s.dot(eye),
        -u.dot(eye),
        f.dot(eye),
        1.0,
    ])
}

/// Tope de `--pitch` en grados: lejos de la vertical, `look_at_rh` nunca degenera.
pub(crate) const MAX_PITCH_DEG: f32 = 85.0;

/// Interpreta `--pitch` como grados finitos dentro de ±[`MAX_PITCH_DEG`].
fn parse_pitch(value: &str) -> Option<f32> {
    value
        .parse::<f32>()
        .ok()
        .filter(|deg| deg.is_finite() && deg.abs() <= MAX_PITCH_DEG)
}

/// `--pitch`: conserva el ojo y el rumbo horizontal de la mirada y fija su ángulo vertical
/// (positivo = hacia arriba). Si la mirada era vertical, toma +X como rumbo.
#[cfg(test)]
pub(crate) fn pitch_look(eye: Vec3, look: Vec3, pitch_deg: f32) -> Vec3 {
    let flat = Vec3::new(look.x - eye.x, 0.0, look.z - eye.z);
    let heading = if flat.length_squared() > 1.0e-6 {
        flat.normalize()
    } else {
        Vec3::X
    };
    let angle = pitch_deg.clamp(-MAX_PITCH_DEG, MAX_PITCH_DEG).to_radians();
    eye + (heading * angle.cos() + Vec3::Y * angle.sin()) * 100.0
}

/// Plano cercano de la cámara del juego según el modo de profundidad del backend.
///
/// El límite lo pone la esquina del plano cercano: con 80° de campo vertical su radio desde
/// el ojo es `near · sqrt(1 + tan(40°)² · (1 + aspect²))`, y debe quedar por debajo del hueco
/// libre más pequeño al que puede llegar la cámara (0,18 bloques contra un techo y 0,30 contra
/// una pared; véanse `HEIGHT`, `EYE_HEIGHT` y `HALF_WIDTH` en `player.rs`).
///
/// - `Depth::Reverse`: el paso resoluble del Z es `Δd ≈ 2⁻²³ · d · (1 − d/far)` y **no depende
///   de `near`** (los valores pequeños de `z_ndc` escalan su exponente), así que `0,05` no
///   cuesta precisión en el horizonte y deja la esquina en 0,099 bloques (16:9) y 0,118 (21:9).
/// - `Depth::Standard`: el error crece como `Δd ≈ 2⁻²⁴ · d² / near`; `0,08` sería el valor
///   deseado por precisión, pero en 21:9 su esquina mide 0,188 y supera el margen de techo de
///   0,18, así que se usa `0,075`: 0,149 (16:9) y 0,176 (21:9), por debajo de 0,18 y muy por
///   debajo de los 0,30 de pared. El test `el_plano_cercano_no_atraviesa_paredes_ni_techos`
///   fija estos márgenes.
fn camera_near(depth: vx_render::horizon::Depth) -> f32 {
    match depth {
        vx_render::horizon::Depth::Reverse => 0.05,
        vx_render::horizon::Depth::Standard => 0.075,
    }
}

/// Cámara del juego con el campo vertical de serie (80°, plano cercano de [`camera_near`])
/// mirando de `eye` a `look`. Es la referencia de las pruebas de campo de visión.
#[cfg(test)]
fn camera_looking(
    eye: Vec3,
    look: Vec3,
    aspect: f32,
    far: f32,
    depth: vx_render::horizon::Depth,
) -> Camera {
    camera_looking_fov(eye, look, aspect, far, depth, settings::DEFAULT_FOV)
}

/// Cámara del juego con el campo de visión vertical de la sesión, recortado a
/// [`settings::FOV_RANGE`]. El plano cercano sale de [`camera_near`], que está calculado para
/// los 80° de serie.
///
/// Con más campo la esquina del plano cercano crece: hasta 100° sigue por debajo del hueco
/// contra un techo (0,18 bloques) y del de una pared (0,30). A 110° la esquina de un plano
/// cercano de 0,05 mide 0,19: solo se nota mirando hacia abajo con la cabeza pegada a un
/// bloque, y es el precio de que el campo sea configurable.
fn camera_looking_fov(
    eye: Vec3,
    look: Vec3,
    aspect: f32,
    far: f32,
    depth: vx_render::horizon::Depth,
    fov_deg: f32,
) -> Camera {
    project_camera(
        eye,
        look_at_rh(eye, look, Vec3::Y),
        aspect,
        far,
        depth,
        fov_deg,
    )
}

fn project_camera(
    eye: Vec3,
    view: Mat4,
    aspect: f32,
    far: f32,
    depth: vx_render::horizon::Depth,
    fov_deg: f32,
) -> Camera {
    let (lo, hi) = settings::FOV_RANGE;
    let fovy = fov_deg.clamp(lo, hi).to_radians();
    let proj = perspective_rh(fovy, aspect.max(0.2), camera_near(depth), far);
    Camera {
        view_proj: (proj * view).to_cols_array_2d(),
        eye: eye.to_array(),
    }
}

fn player_camera(
    play: &first_person::FirstPerson,
    aspect: f32,
    far: f32,
    depth: vx_render::horizon::Depth,
    fov_deg: f32,
) -> (Camera, Vec3) {
    let (eye, direction) = play.view_ray();
    let (eye, direction) = (Vec3::from_array(eye), Vec3::from_array(direction));
    let shifted = eye + play.perspective.offset;
    let target = eye + direction * play.aim_distance;
    let forward = (direction * play.aim_distance - play.perspective.offset).normalize_or_zero();
    let view = look_to_rh(shifted, forward, Vec3::Y);

    let proj = perspective_rh(
        fov_deg.to_radians(),
        aspect.max(0.2),
        play.perspective.near.min(camera_near(depth)),
        far,
    );
    (
        Camera {
            view_proj: (proj * view).to_cols_array_2d(),
            eye: shifted.to_array(),
        },
        target,
    )
}

/// En la perspectiva del juego, la fila de W contiene el avance de la cámara.
/// Es el mismo rayo que se dibuja, tanto con profundidad normal como inversa.
/// Las cámaras sin perspectiva solo tienen el punto de referencia.
fn camera_forward(camera: &Camera, look: Vec3) -> Vec3 {
    let m = &camera.view_proj;
    let forward = Vec3::new(m[0][3], m[1][3], m[2][3]);
    if forward == Vec3::ZERO {
        (look - Vec3::from_array(camera.eye)).normalize_or_zero()
    } else {
        forward
    }
}

/// Línea corta de estado LOD para el panel F3 cuando hay anillos macro o horizonte activos.
fn lod_hud_line(
    radius: i32,
    rings: Option<(Option<i32>, Option<i32>)>,
    horizon: Option<u32>,
    view_radius: Option<u32>,
) -> Option<String> {
    if rings.is_none() && horizon.is_none() && view_radius.is_none() {
        return None;
    }
    let rings_text = match rings {
        Some((Some(x2), Some(x4))) => format!("×2 {x2}c · ×4 {x4}c"),
        Some((Some(x2), None)) => format!("×2 {x2}c · ×4 off"),
        Some((None, _)) | None => "×2/×4 off".to_owned(),
    };
    let horizon_text = horizon.map_or_else(|| "off".to_owned(), |r| format!("{r} b"));
    let view_text = view_radius.map_or_else(|| "auto".to_owned(), |r| format!("{r} b"));
    Some(format!(
        "lod ×1 {radius}c · {rings_text} · horiz {horizon_text} · vista {view_text}"
    ))
}

/// Cambio de la sesión que reinicia el proceso: lo usan los comandos `preset`, `radius` y
/// activación inicial de `lod horizonte` de la consola y la pantalla de ajustes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Relaunch {
    /// Preset gráfico: se quitan también el radio y las nubes para que mande el preset nuevo.
    Preset(graphics::GraphicsPreset),
    /// Radio de detalle en columnas.
    Radius(i32),
    /// Activación inicial del horizonte cuando el backend arrancó sin pipeline de horizonte.
    Horizon(u32),
}

impl Relaunch {
    /// Flags que se quitan (con su número de valores) y argumentos que se añaden.
    fn argv(self) -> (Vec<(&'static str, usize)>, Vec<String>) {
        match self {
            Self::Preset(preset) => (
                vec![("--graphics", 1), ("--radius", 1), ("--clouds", 1)],
                vec!["--graphics".to_owned(), preset.name().to_owned()],
            ),
            Self::Radius(radius) => (
                vec![("--radius", 1)],
                vec!["--radius".to_owned(), radius.to_string()],
            ),
            Self::Horizon(radius) => (
                vec![("--lod-horizon", 1), ("--no-lod", 0)],
                vec!["--lod-horizon".to_owned(), radius.to_string()],
            ),
        }
    }
}

struct App {
    horizon: Option<HorizonArgs>,
    lod_mode: stream::MacroRingsMode,
    depth: vx_render::horizon::Depth,
    save_io: Option<vx_core::save::io::IoWorker>,
    /// Red de ríos de la sesión, disponible al terminar de preparar el mundo.
    /// Se comparte con el `Streamer` (generación, malla del agua con corriente y clave del
    /// mundo), igual que en el arnés.
    hydro: Option<Arc<dyn vx_core::gen::HydroLayer>>,
    /// Referencia tipada a [`RiverNetwork`] para consultas de consola (`locate rio`).
    rivers: Option<Arc<vx_core::gen::RiverNetwork>>,
    /// Tarea en segundo plano de `RiverNetwork` mientras se prepara un mundo con ríos.
    river_bake: Option<RiverBakeTask>,
    hotbar: inventory::Hotbar,
    creative: ui::creative::Creative,
    /// Efectos de sonido del bucle jugable y su stream único, si hay dispositivo.
    audio: audio::Audio,
    /// Cambios de la barra pendientes de que la autoridad confirme la edición.
    pending_edits: inventory::PendingEdits,
    /// Último mensaje breve del bucle jugable y cuándo se mostró (HUD).
    hotbar_notice: Option<(String, Instant)>,
    build_tool: building::BuildTool,
    initialization_failed: bool,
    args: Args,
    window: Option<Arc<Window>>,
    avatar: Option<avatar::Avatar>,
    machines: machines::Machines,
    /// Control y posición física del jugador.
    play: Option<first_person::FirstPerson>,
    /// Instante del frame anterior, para avanzar la física con el tiempo real.
    last_frame: Option<Instant>,
    /// Interfaz en pantalla: mira, panel F3 y consola.
    hud: hud::Hud,
    /// Último bloque horizontal consultado por F3 y su bioma de superficie.
    hud_biome: Option<([i32; 2], WorldBiome)>,
    console: console::Console,
    /// Pantalla modal abierta (inicio, pausa o ajustes); `None` = jugando.
    screen: Option<Screen>,
    /// Pantalla con la que se construyeron las filas del menú: al cambiar de pantalla el foco
    /// vuelve a la primera fila (dos pantallas pueden repetir un identificador, como `crear`).
    menu_screen: Option<Screen>,
    /// Menú de la pantalla abierta; sus filas se rehacen al cambiar de pantalla o un valor.
    menu: ui::Menu,
    /// Esta sesión es la pantalla de inicio: no hay mundo, ni jugador, ni streamer.
    menu_session: bool,
    /// El mundo se abrió desde la pantalla de inicio (`--from-menu`): la pausa guarda y
    /// vuelve al inicio en vez de cerrar el juego.
    from_menu: bool,
    /// Carpeta de los mundos, `mundos/` en el directorio de trabajo (portable).
    worlds_root: std::path::PathBuf,
    /// Mundos leídos de `mundos/*/mundo.txt`, en el orden de la lista.
    worlds: Vec<worlds::Entry>,
    /// Mundo elegido en la lista, por índice dentro de `worlds`.
    selected_world: Option<usize>,
    /// Borrador de «Crear mundo».
    draft: Draft,
    /// Campo de texto en edición, si hay alguno.
    editing: Option<Field>,
    /// Línea en edición del campo de texto: el mismo editor de la consola.
    editor: console::Console,
    /// Aviso de la pantalla abierta (un error de creación o de borrado).
    notice: Option<String>,
    /// Aviso con el que arranca la pantalla de inicio (`--menu-error`): el mundo que se
    /// intentó abrir desde el menú no abrió.
    startup_notice: Option<String>,
    /// El backend de la pantalla de inicio dibuja el cielo procedural.
    menu_sky: bool,
    /// Ajustes del jugador: lo que se escribe en `ajustes.txt`.
    settings: settings::Settings,
    /// Ruta del archivo de ajustes (junto a `--save-dir` o en el directorio actual).
    settings_path: std::path::PathBuf,
    /// Campo de visión vertical en grados, aplicado en caliente.
    fov_deg: f32,
    /// Sensibilidad del ratón como multiplicador de la de serie, aplicada en caliente.
    sensitivity: f32,
    /// Última posición del cursor en píxeles físicos, para el ratón de los menús.
    pointer: Option<[f32; 2]>,
    /// Modificadores del teclado (Mayús+Tabulador es la fila anterior).
    modifiers: ModifiersState,
    /// Último tamaño de la superficie; es el mismo sistema que el overlay y lo usan los
    /// menús para el *hit-testing*.
    viewport: (u32, u32),
    /// Fotogramas por segundo suavizados para el panel.
    fps: f32,
    /// Hora del día con estado (consola: `time`). Avanza con el reloj de pared de la sesión.
    clock: day_clock::GameClock,
    /// Microsegundos de sesión ya contados en `clock`.
    clock_elapsed_us: u64,
    /// Argumentos con los que se abrió la sesión activa (sin el nombre del ejecutable).
    /// Los usa la consola para rehacer la sesión sin perder `--save-dir`, semilla, tipo ni
    /// `--from-menu`; se actualiza en cada transición aceptada y al cambiar el radio.
    session_argv: Vec<String>,
    /// Transición pendiente de aplicar en el mismo proceso (consola, ajustes o menú).
    relaunch: Option<Vec<String>>,
    /// El cierre del guardado falló de forma terminal: no se desmonta el mundo.
    world_close_failed: bool,
    /// El terreno ya se guardó y falta reintentar el archivo del jugador.
    player_save_pending: bool,
    /// Ediciones de la sesión anterior que hay que reinyectar al reabrir el mismo mundo
    /// sin carpeta de guardado (no hay partida en disco donde conservarlas).
    carried_edits: Option<(Vec<u8>, vx_core::world::WorldKey)>,
    backend: Option<Box<dyn RenderBackend>>,
    streamer: Option<Streamer>,
    start: Instant,
    frames: u64,
    frame_stats: StatsWindow,
    /// Paso de [FOG_STEPS] elegido con la tecla N (0 = la niebla configurada).
    fog_step: usize,
    /// Niebla por bioma: transición del perfil de la cámara (None = apagada o sin empezar).
    biome_fog: Option<biome_fog::BiomeFogState>,
    /// Instante del último paso de la transición de la niebla por bioma.
    biome_fog_tick: Option<Instant>,
    /// Última atmósfera enviada por el bucle normal junto con la luz de nubes y lluvia.
    atmosphere_cache: Option<AtmosphereCache>,
    /// ADR-010: clima de las nubes (viento y cobertura); `None` sin nubes.
    weather: Option<vx_core::sim::weather::Weather>,
    local_weather: weather::LocalWeather,
    stream_stats: StatsWindow,
    render_stats: StatsWindow,
    encode_stats: StatsWindow,
    terrain_culling_stats: StatsWindow,
    gpu_stats: StatsWindow,
    gpu_clouds_stats: StatsWindow,
    gpu_clouds_pass_stats: [StatsWindow; 3],
    last_presented: Option<Instant>,
    last_report: Instant,
    report_output: Option<report_output::ReportOutput>,
    /// Último `FrameStats` presentado: de ahí salen draws, triángulos y bytes del log.
    last: FrameStats,
    /// Resumen de rendimiento del F3, actualizado con el informe de un segundo.
    render_hud_lines: Vec<String>,
    busy_last: u64,
    /// Cámara del último frame: construcción y vertido de agua lanzan el rayo desde aquí.
    last_camera: Camera,
    /// Punto al que mira la cámara (dirección del rayo de selección).
    look: Vec3,
    /// F7-P6: fixtures de luces móviles (antorcha, proyectil, mob y estrés). None en las
    /// rutas sin camino de luces: no se calcula ni se sube nada.
    scene_lights: Option<scene_lights::SceneLights>,
    /// F7-P8: controlador de degradación opt-in. None = apagado (por defecto).
    quality: Option<quality::QualityController>,
    /// F7-P8: tier vivo de luces por sección (cambia solo con --auto-quality).
    live_tier: u8,
    /// F13-P8c: pico de memoria lógica visto en los reportes. El último frame no basta:
    /// si la cámara acaba en el cielo no hay geometría residente y VB/IB valen 0.
    mem_peak: Option<LogicalMemory>,
    /// Máximo de columnas del anillo sin cobertura visto en los reportes `[lod]`.
    max_lod_uncovered: usize,
}

/// F13-P8c: memoria lógica del mundo según la definición de la spec §0 (D13-8): datos +
/// geometría CPU + VB/IB + luz + textura. Datos y geometría CPU salen del **modelo**
/// declarado en §4.4 (5,3 y 3,0 KB por sección cargada, valores medidos de referencia; contar la
/// geometría CPU en todas las cargadas sobrestima). Luz, VB/IB y textura salen de
/// contadores reales.
#[derive(Clone, Copy, Debug)]
struct LogicalMemory {
    sections: u64,
    data: f64,
    cpu_geometry: f64,
    light: f64,
    vb: f64,
    ib: f64,
    tex: f64,
    resident: (i32, i32),
}

impl LogicalMemory {
    /// KB del modelo de datos por sección cargada (spec §4.4).
    const DATA_KB: f64 = 5.3;
    /// KB del modelo de geometría CPU por sección cargada (spec §4.4).
    const CPU_GEOMETRY_KB: f64 = 3.0;

    fn sample(streamer: &Streamer, frame: &FrameStats) -> Self {
        let sections = streamer.stats().sections as u64;
        Self {
            sections,
            data: sections as f64 * Self::DATA_KB * 1024.0,
            cpu_geometry: sections as f64 * Self::CPU_GEOMETRY_KB * 1024.0,
            light: streamer.light_bytes() as f64,
            vb: frame.vb_bytes as f64,
            ib: frame.ib_bytes as f64,
            tex: frame.tex_bytes as f64,
            resident: streamer.resident_range().unwrap_or((0, -1)),
        }
    }

    fn total(&self) -> f64 {
        self.data + self.cpu_geometry + self.light + self.vb + self.ib + self.tex
    }

    fn print(&self, label: &str) {
        const MIB: f64 = 1_048_576.0;
        let (lo, hi) = self.resident;
        println!(
            "[mem] {label} mundo lógico {:.2} MiB = datos {:.2} + geom CPU {:.2} ({} secc × 5,3+3,0 KB, modelo) + luz {:.2} + VB {:.2} + IB {:.2} + textura {:.2} | residente sy {}..={} ({} secc)",
            self.total() / MIB,
            self.data / MIB,
            self.cpu_geometry / MIB,
            self.sections,
            self.light / MIB,
            self.vb / MIB,
            self.ib / MIB,
            self.tex / MIB,
            lo,
            hi,
            (hi - lo + 1).max(0)
        );
    }
}

impl App {
    /// Abre la consola y suelta el ratón (el jugador deja de andar). Con `/` la línea empieza
    /// con la barra, como en otros juegos.
    fn open_console(&mut self, slash: bool) {
        self.set_capture(false);
        self.console.open();
        if slash {
            self.console.type_text("/");
        }
    }

    /// Tecla con la consola abierta: Esc la cierra, Intro ejecuta, las flechas recorren el
    /// historial y el resto escribe.
    fn console_key(&mut self, event: &KeyEvent) {
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                // Lo escrito sin enviar se descarta.
                self.console.clear_input();
                self.console.close();
            }
            Key::Named(NamedKey::Enter) => {
                if let Some(Ok(command)) = self.console.submit() {
                    self.run_command(command);
                }
            }
            Key::Named(NamedKey::Backspace) => self.console.backspace(),
            Key::Named(NamedKey::ArrowUp) => self.console.history_prev(),
            Key::Named(NamedKey::ArrowDown) => self.console.history_next(),
            _ => {
                if let Some(text) = &event.text {
                    self.console.type_text(text);
                }
            }
        }
    }

    /// `locate`: busca desde el jugador el interior de un parche grande (o el más cercano como
    /// respaldo) y muestra un destino listo para usar con `tp`.
    fn locate_biome(&mut self, target: WorldBiome) {
        let Some(play) = self.play.as_ref() else {
            self.console.print("no hay jugador activo");
            return;
        };
        let kind = self.args.kind;
        let seed = self.args.seed;
        let name = target.name();
        if matches!(target, WorldBiome::Scenic(_)) && kind != WorldKind::VerticalScenic {
            self.console
                .print(format!("{name} solo aparece en el mundo Paisaje"));
            return;
        }
        let radius = console::LOCATE_RADIUS;
        let Some(hit) = locate::find_biome_interior(kind, seed, target, play.block_xz(), radius)
        else {
            self.console
                .print(format!("sin muestras de {name} en {radius} bloques"));
            return;
        };
        let [x, z] = hit.column;

        let cell = vx_core::SEC as i32;
        let (sx, sz) = (x.div_euclid(cell), z.div_euclid(cell));
        let plan = if kind == WorldKind::VerticalScenic {
            vx_core::gen::biomes::ColumnPlan::build_scenic(sx, sz, seed, self.hydro.as_deref())
        } else {
            vx_core::gen::biomes::ColumnPlan::build_with(sx, sz, seed, self.hydro.as_deref())
        };
        let (lx, lz) = (x.rem_euclid(cell), z.rem_euclid(cell));
        let y = plan.ground_at(lx, lz).max(plan.water_at(lx, lz)) + 2;
        let (x, z) = (f64::from(x) + 0.5, f64::from(z) + 0.5);
        let [from_x, _, from_z] = play.player.pos;
        let distance = (x - from_x).hypot(z - from_z);
        self.console
            .print(format!("{name} · {distance:.0} bloques"));
        self.console.print(format!("tp {x:.1} {y} {z:.1}"));
        let detail = match hit.kind {
            locate::BiomeMatchKind::WideInterior => "interior de un parche amplio (≥ 65×65)",
            locate::BiomeMatchKind::MediumInterior => "interior de un parche medio (≥ 33×33)",
            locate::BiomeMatchKind::NearestFallback => {
                "borde o parche pequeño (respaldo al más cercano)"
            }
        };
        self.console.print(detail);
    }

    /// Busca un tramo vivo de río, con radio y ancho mínimo opcionales.
    fn locate_river(&mut self, radius: Option<i32>, min_width: Option<i32>) {
        if self.river_bake.is_some() {
            self.console.print("los ríos aún se están preparando");
            return;
        }
        let Some(play) = self.play.as_ref() else {
            self.console.print("no hay jugador activo");
            return;
        };
        if !self.args.rivers {
            self.console.print("sin ríos en esta sesión");
            return;
        }
        let Some(rivers) = self.rivers.as_ref() else {
            self.console.print("sin red de ríos disponible");
            return;
        };
        let max_radius = radius.unwrap_or(console::LOCATE_RADIUS);
        let Some(hit) = locate::find_nearest_river(
            rivers.live_points(),
            self.hydro.as_deref(),
            play.block_xz(),
            max_radius,
            min_width,
        ) else {
            if let Some(width) = min_width {
                self.console.print(format!(
                    "sin tramos de {width} bloques de ancho o más en {max_radius} bloques"
                ));
            } else {
                self.console
                    .print(format!("sin ríos vivos en {max_radius} bloques"));
            }
            return;
        };
        let (x, z) = (f64::from(hit.x) + 0.5, f64::from(hit.z) + 0.5);
        let [from_x, _, from_z] = play.player.pos;
        let distance = (x - from_x).hypot(z - from_z);
        let y = hit.water_y + 2;
        let outlet = if hit.is_outlet {
            " · desembocadura"
        } else {
            ""
        };
        self.console.print(format!(
            "río #{} · {distance:.0} bloques · agua y={} · ancho {} b · flujo {}{outlet}",
            hit.river_id,
            hit.water_y,
            hit.width,
            locate::flow_direction_name(hit.flow)
        ));
        self.console.print(format!("tp {x:.1} {y} {z:.1}"));
    }

    fn effective_lod_radii(&self) -> (Option<i32>, Option<i32>) {
        if let Some(streamer) = &self.streamer {
            return streamer.lod_rings_radii().unwrap_or((None, None));
        }
        if self.args.lod_volumetric || self.lod_mode != stream::MacroRingsMode::Auto {
            self.lod_mode.resolve_radii(self.args.radius)
        } else {
            (None, None)
        }
    }

    fn sync_auto_view_radius(&mut self) {
        let min_view = ((self.args.radius.max(1) + 1) * 32) as u32;
        let ring_view = match self.effective_lod_radii() {
            (Some(_), Some(r3)) => Some(((r3.max(1) * 32) + 32) as u32),
            (Some(r2), None) => Some(((r2.max(1) * 32) + 32) as u32),
            _ => None,
        };
        let horizon_view = self
            .horizon
            .filter(|h| h.use_default_view)
            .map(|h| h.radius);
        let target = horizon_view
            .into_iter()
            .chain(ring_view)
            .max()
            .map(|v| v.max(min_view).min(MAX_VIEW_RADIUS_BLOCKS));
        if let Some(view) = target {
            self.args.view_radius = Some(view);
        }
        self.atmosphere_cache = None;
    }

    fn apply_lod_mode(&mut self, mode: stream::MacroRingsMode) -> Result<(), String> {
        if !self.args.kind.is_biomes() || !self.args.skylight {
            return Err(
                "los anillos LOD requieren mundo de biomas e iluminación (--skylight)".into(),
            );
        }
        let resolved = mode.resolve_radii(self.args.radius);
        if self
            .streamer
            .as_mut()
            .is_some_and(|s| !s.set_lod_rings_mode(mode))
        {
            return Err("no se pudieron ajustar los anillos LOD en el streamer".into());
        }
        self.lod_mode = mode;
        self.args.lod_volumetric = resolved.0.is_some();
        self.sync_auto_view_radius();
        if self.args.atmosphere {
            let _ = self.refresh_atmosphere();
        }
        Ok(())
    }

    fn print_lod_status(&mut self) {
        let r1 = self.args.radius.max(1);
        let (x2, x4) = self.effective_lod_radii();
        let x2_txt = x2.map_or_else(|| "off".to_owned(), |c| format!("{c} cols ({} b)", c * 32));
        let x4_txt = x4.map_or_else(|| "off".to_owned(), |c| format!("{c} cols ({} b)", c * 32));
        let horizon_cfg = self.streamer.as_ref().and_then(Streamer::horizon_config);
        let horizon_txt = match (self.horizon, horizon_cfg) {
            (_, Some(cfg)) => format!("{}..{} b", cfg.inner, cfg.outer),
            (Some(h), None) => format!("{} b", h.radius),
            (None, None) => "off".to_owned(),
        };
        let view_txt = self
            .args
            .view_radius
            .map_or_else(|| "auto".to_owned(), |v| format!("{v} b"));
        self.console.print(format!(
            "lod: ×1 {r1} cols ({} b) | ×2 {x2_txt} | ×4 {x4_txt}",
            r1 * 32
        ));
        self.console.print(format!(
            "lod: horizonte {horizon_txt} | vista {view_txt} (far {:.0} b)",
            camera_far(self.args.view_radius)
        ));
        if let Some(streamer) = &self.streamer {
            let m = streamer.lod_macro_stats();
            if m.enabled {
                self.console.print(format!(
                    "lod macro: ×2={} ×4={} | pendientes {} | en vuelo {} | época {}",
                    m.resident_x2, m.resident_x4, m.pending, m.in_flight, m.epoch
                ));
            }
        }
    }

    /// `lod ...`: consulta o ajusta en caliente los anillos `×2`/`×4`, el horizonte y la vista.
    fn run_lod(&mut self, command: console::LodCommand) {
        use console::{HorizonCommand, LodCommand, RingTarget};
        use stream::MacroRingsMode;

        match command {
            LodCommand::Status => self.print_lod_status(),
            LodCommand::Auto => match self.apply_lod_mode(MacroRingsMode::Auto) {
                Ok(()) => {
                    self.console
                        .print("lod: anillos ×2/×4 en modo automático (2R/3R)");
                    self.print_lod_status();
                }
                Err(error) => self.console.print(error),
            },
            LodCommand::Reload => {
                let mut parts = Vec::new();
                if let Some(streamer) = &mut self.streamer {
                    if streamer.reload_lod_rings() {
                        parts.push("×2/×4");
                    }
                    if streamer.reload_horizon() {
                        parts.push("horizonte");
                    }
                }
                if parts.is_empty() {
                    self.console
                        .print("lod recargar: no hay anillos LOD ni horizonte activos");
                } else {
                    self.console
                        .print(format!("lod: recarga solicitada ({})", parts.join(" + ")));
                }
            }
            LodCommand::X2(target) => {
                let r1 = self.args.radius.max(1);
                let (_, cur_x4) = self.effective_lod_radii();
                let next_mode = match target {
                    RingTarget::Off => MacroRingsMode::Custom { x2: None, x4: None },
                    RingTarget::Auto => {
                        let def_x2 = r1.saturating_mul(2);
                        let next_x4 = cur_x4.map(|v| v.max(def_x2.saturating_add(1)));
                        MacroRingsMode::Custom {
                            x2: Some(def_x2),
                            x4: next_x4,
                        }
                    }
                    RingTarget::Radius(n) => {
                        if n <= r1 {
                            self.console
                                .print(format!("lod x2 debe ser mayor que radius ×1 ({r1} cols)"));
                            return;
                        }
                        if cur_x4.is_some() && n >= console::MAX_LOD_X4 {
                            self.console.print(format!(
                                "lod x2={n} no deja margen para ×4 (máx {} cols); apaga ×4 antes con `lod x4 off`",
                                console::MAX_LOD_X4
                            ));
                            return;
                        }
                        let next_x4 = cur_x4.map(|v| v.max(n.saturating_add(1)));
                        MacroRingsMode::Custom {
                            x2: Some(n),
                            x4: next_x4,
                        }
                    }
                };
                match self.apply_lod_mode(next_mode) {
                    Ok(()) => {
                        if matches!(target, RingTarget::Off) && cur_x4.is_some() {
                            self.console
                                .print("lod: ×2 apagado (×4 también se apagó para evitar grietas)");
                        }
                        self.print_lod_status();
                    }
                    Err(error) => self.console.print(error),
                }
            }
            LodCommand::X4(target) => {
                let r1 = self.args.radius.max(1);
                let (cur_x2, _) = self.effective_lod_radii();
                let next_mode = match target {
                    RingTarget::Off => match cur_x2 {
                        Some(x2) => MacroRingsMode::Custom {
                            x2: Some(x2),
                            x4: None,
                        },
                        None => MacroRingsMode::Custom { x2: None, x4: None },
                    },
                    RingTarget::Auto => {
                        let x2 = cur_x2.unwrap_or_else(|| r1.saturating_mul(2));
                        let x4 = r1.saturating_mul(3).max(x2.saturating_add(1));
                        MacroRingsMode::Custom {
                            x2: Some(x2),
                            x4: Some(x4),
                        }
                    }
                    RingTarget::Radius(n) => {
                        let Some(x2) = cur_x2 else {
                            self.console.print(
                                "no se puede activar ×4 sin ×2: fija primero `lod x2 <n>` o `lod auto`",
                            );
                            return;
                        };
                        if n <= x2 {
                            self.console
                                .print(format!("lod x4 debe ser mayor que ×2 ({x2} cols)"));
                            return;
                        }
                        MacroRingsMode::Custom {
                            x2: Some(x2),
                            x4: Some(n),
                        }
                    }
                };
                match self.apply_lod_mode(next_mode) {
                    Ok(()) => self.print_lod_status(),
                    Err(error) => self.console.print(error),
                }
            }
            LodCommand::Horizon(HorizonCommand::Off) => {
                if let (Some(streamer), Some(backend)) = (&mut self.streamer, &mut self.backend) {
                    streamer.disable_horizon(backend.as_mut());
                }
                if self.horizon.take().is_some() {
                    self.sync_auto_view_radius();
                    if self.args.atmosphere {
                        let _ = self.refresh_atmosphere();
                    }
                    self.console.print("lod: horizonte desactivado en caliente");
                } else {
                    self.console.print("el horizonte ya estaba apagado");
                }
            }
            LodCommand::Horizon(HorizonCommand::Reload) => {
                if self.streamer.as_mut().is_some_and(Streamer::reload_horizon) {
                    self.console.print("lod: horizonte reencolado para recarga");
                } else {
                    self.console
                        .print("lod horizonte recargar: el horizonte está apagado");
                }
            }
            LodCommand::Horizon(HorizonCommand::Radius(requested)) => {
                if !self.args.kind.is_biomes() || !self.args.skylight || !self.args.atmosphere {
                    self.console
                        .print("el horizonte requiere mundo de biomas, --skylight y --atmosphere");
                    return;
                }
                if self
                    .backend
                    .as_ref()
                    .is_some_and(|backend| backend.horizon_stats().is_none())
                {
                    self.console
                        .print("el horizonte no estaba activo en el backend; reiniciando…");
                    self.request_relaunch_change(Relaunch::Horizon(requested));
                    return;
                }
                let effective = if self.backend.is_some()
                    && self.depth == vx_render::horizon::Depth::Standard
                    && requested > 2048
                {
                    self.console
                        .print("aviso GL (Z estándar): horizonte limitado a 2048 bloques");
                    2048
                } else {
                    requested
                };
                let use_default_view = self
                    .horizon
                    .map_or_else(|| self.args.view_radius.is_none(), |h| h.use_default_view);
                self.horizon = Some(HorizonArgs {
                    radius: effective,
                    use_default_view,
                });
                if let Some(warning) = self.streamer.as_mut().and_then(|s| {
                    s.set_horizon_radius(effective, self.depth, self.args.kind.sea_level())
                }) {
                    self.console.print(format!("aviso: {warning}"));
                }
                self.sync_auto_view_radius();
                if self.args.atmosphere {
                    let _ = self.refresh_atmosphere();
                }
                self.console.print(format!(
                    "lod: horizonte en {effective} bloques (far {:.0} b)",
                    camera_far(self.args.view_radius)
                ));
            }
            LodCommand::View(Some(view)) => {
                let min_view = ((self.args.radius.max(1) + 1) * 32) as u32;
                if view < min_view {
                    self.console.print(format!(
                        "lod vista debe ser al menos {min_view} bloques ((radius+1)×32)"
                    ));
                    return;
                }
                let prev = self.args.view_radius;
                self.args.view_radius = Some(view);
                if let Some(h) = &mut self.horizon {
                    h.use_default_view = false;
                }
                let refreshed = if self.args.atmosphere {
                    self.refresh_atmosphere()
                } else {
                    Ok(())
                };
                if let Err(error) = refreshed {
                    self.args.view_radius = prev;
                    self.console.print(format!("lod vista: {error}"));
                    return;
                }
                self.console.print(format!(
                    "lod: vista en {view} bloques (far {:.0} b)",
                    camera_far(self.args.view_radius)
                ));
            }
            LodCommand::View(None) => {
                if let Some(h) = &mut self.horizon {
                    h.use_default_view = true;
                }
                self.args.view_radius = None;
                self.sync_auto_view_radius();
                if self.args.atmosphere {
                    let _ = self.refresh_atmosphere();
                }
                self.console.print(match self.args.view_radius {
                    Some(v) => format!("lod: vista automática en {v} bloques"),
                    None => "lod: vista automática por defecto".to_owned(),
                });
            }
        }
    }

    /// Línea de la hora en la consola, con aviso si el ciclo está apagado.
    fn print_time(&mut self) {
        let line = self.clock.report();
        self.console
            .print(line.trim_start_matches("[time] ").to_owned());
        if !day_night_enabled(&self.args) {
            self.console
                .print("(el ciclo de día y noche está apagado: quita --no-day-night)");
        }
    }

    /// `fog ...`: cambia las opciones de niebla y la vuelve a aplicar. Si el valor no cabe
    /// (p. ej. un margen mayor que la vista), se deja como estaba.
    fn run_fog(&mut self, fog: console::FogCommand) {
        use console::FogCommand;
        let saved = (
            self.args.fog_scale,
            self.args.fog_margin,
            self.args.no_biome_fog,
            self.fog_step,
        );
        let label = match fog {
            FogCommand::On => {
                self.fog_step = 0;
                "niebla normal".to_owned()
            }
            FogCommand::Off => {
                self.fog_step = FOG_STEPS.len() - 1;
                "sin niebla".to_owned()
            }
            FogCommand::Scale(scale) => {
                self.args.fog_scale = Some(scale);
                self.fog_step = 0;
                format!("densidad x{scale}")
            }
            FogCommand::Margin(margin) => {
                self.args.fog_margin = Some(margin);
                format!("margen {margin} bloques")
            }
            FogCommand::Biome(on) => {
                self.args.no_biome_fog = !on;
                if !on {
                    self.biome_fog = None;
                }
                format!(
                    "niebla por bioma {}",
                    if on { "encendida" } else { "apagada" }
                )
            }
        };
        match self.refresh_atmosphere() {
            Ok(()) => self.console.print(label),
            Err(error) => {
                (
                    self.args.fog_scale,
                    self.args.fog_margin,
                    self.args.no_biome_fog,
                    self.fog_step,
                ) = saved;
                self.console.print(format!("fog: {error}"));
            }
        }
    }

    /// Vuelve a mandar la atmósfera con las opciones actuales (con el ciclo de día y noche el
    /// frame siguiente la rehace con la hora; sin él, esta es la que queda).
    fn refresh_atmosphere(&mut self) -> Result<(), String> {
        if !self.args.atmosphere {
            return Err("no hay atmósfera en esta sesión".to_owned());
        }
        let config = atmosphere_config_for_step(&self.args, self.fog_step)
            .map(|config| with_biome_fog(&self.args, config, self.biome_fog.as_ref()))?;
        match self.backend.as_mut() {
            Some(backend) => {
                backend
                    .set_atmosphere(config)
                    .map_err(|error| error.to_string())?;
                self.atmosphere_cache = None;
                Ok(())
            }
            None => {
                self.atmosphere_cache = None;
                Ok(())
            }
        }
    }

    /// `clouds off|2d|volumetric`: en caliente si el backend puede; si no (p. ej. la sesión
    /// arrancó sin nubes), reinicia con `--clouds`.
    fn run_clouds(&mut self, mode: vx_render::clouds::CloudMode) {
        let applied = match self.backend.as_mut() {
            Some(backend) if self.weather.is_some() => backend.set_cloud_mode(mode).ok(),
            _ => None,
        };
        match applied {
            Some(applied) => {
                self.args.clouds = Some(applied);
                if applied == mode {
                    self.console.print(format!("nubes {}", applied.name()));
                } else {
                    self.console.print(format!(
                        "nubes {} (este backend no tiene {})",
                        applied.name(),
                        mode.name()
                    ));
                }
            }
            None if !mode.enabled() && self.weather.is_none() => {
                self.console.print("ya no hay nubes");
            }
            None => {
                let name = mode.name();
                self.request_relaunch(&[("--clouds", 1)], &["--clouds", name]);
            }
        }
    }

    /// Prepara el reinicio: los argumentos de esta sesión sin `drop` (flag y cuántos valores
    /// lleva), más `add`, más el estado actual del jugador y del reloj. La consola sale al
    /// terminar de procesar la tecla y `main` relanza cuando ya se guardó todo.
    fn request_relaunch(&mut self, drop: &[(&str, usize)], add: &[&str]) {
        let Some(play) = self.play.as_ref() else {
            self.console.print("solo se puede reiniciar con el jugador");
            return;
        };
        let mut argv = relaunch_argv(&self.session_argv, drop, add);
        let p = play.player.pos;
        argv.push("--at".to_owned());
        argv.extend(
            [
                p[0],
                p[1] + 0.01,
                p[2],
                play.yaw.to_degrees(),
                play.pitch.to_degrees(),
            ]
            .map(|value| format!("{value:.3}")),
        );
        if play.player.flying {
            argv.push("--fly".to_owned());
        }
        let speed = self.clock.speed();
        if speed != 1.0 {
            argv.push("--time-speed".to_owned());
            argv.push(speed.to_string());
        }
        if day_night_enabled(&self.args) {
            argv.push("--time".to_owned());
            argv.push(vx_core::sim::daytime::format_clock(
                self.clock.clock_minutes(),
            ));
            let day_ticks = self.clock.daytime().day_ticks();
            if day_ticks != vx_core::sim::daytime::DAY_TICKS {
                argv.push("--day-length".to_owned());
                argv.push((day_ticks / vx_core::sim::daytime::TICKS_PER_REAL_MINUTE).to_string());
            }
            if self.clock.frozen() {
                argv.push("--freeze-time".to_owned());
            }
        }
        self.console.print("reiniciando en el mismo sitio...");
        self.relaunch = Some(argv);
    }

    /// Aplica un radio nuevo sin recrear el mundo ni la GPU.
    ///
    /// El streamer recalcula su objetivo y su ventana vertical en el siguiente frame; el
    /// jugador, la barra, el reloj y las ediciones ya cargadas no se tocan.
    fn apply_radius(&mut self, radius: i32) {
        if radius == self.args.radius {
            self.console.print(format!("el radio ya es {radius}"));
            return;
        }
        let previous = self.args.radius;
        self.args.radius = radius;
        // La sesión efectiva también cambia: un preset posterior no puede volver al radio
        // viejo que quedó en el argv original.
        if !self.session_argv.is_empty() {
            let mut argv = without_flags(&self.session_argv, &[("--radius", 1)]);
            argv.push(String::from("--radius"));
            argv.push(radius.to_string());
            self.session_argv = argv;
        }
        if let Some(streamer) = self.streamer.as_mut() {
            streamer.set_radius(radius, vertical_window_sections(&self.args));
        }
        self.sync_auto_view_radius();
        let atmosphere = if self.args.atmosphere {
            atmosphere_config(&self.args).ok()
        } else {
            None
        };
        if let (Some(backend), Some(config)) = (self.backend.as_mut(), atmosphere) {
            if let Err(error) = backend.set_atmosphere(config) {
                eprintln!("[app] atmósfera tras cambiar el radio: {error}");
            }
        }
        self.rebuild_menu();
        self.console.print(format!(
            "radio {previous} -> {radius} columnas (sin reiniciar)"
        ));
        println!("[app] radio {previous} -> {radius} columnas sin reiniciar");
    }

    /// Aplica un cambio de sesión: el radio va en caliente; preset y horizonte siguen
    /// pidiendo el reinicio mientras no tengan una transición en proceso.
    fn request_relaunch_change(&mut self, change: Relaunch) {
        if let Relaunch::Radius(radius) = change {
            self.apply_radius(radius);
            return;
        }
        if let Relaunch::Preset(preset) = change {
            // El preset puede cambiar atmósfera, luces, horizonte o texturas: la sesión se
            // rehace en el mismo proceso y, si las capacidades cambian, también su backend.
            println!(
                "[app] preset {}: se rehace la sesión en el mismo proceso",
                preset.name()
            );
        }
        let (drop, add) = change.argv();
        let add: Vec<&str> = add.iter().map(String::as_str).collect();
        self.request_relaunch(&drop, &add);
    }

    /// Captura o suelta el cursor del jugador (bloqueado o, si el sistema no deja, confinado).
    fn set_capture(&mut self, captured: bool) {
        let (Some(play), Some(window)) = (self.play.as_mut(), self.window.as_ref()) else {
            return;
        };
        if captured {
            let grabbed = window
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined));
            if let Err(error) = grabbed {
                eprintln!("[jugador] no se pudo capturar el ratón: {error}");
                return;
            }
        } else {
            let _ = window.set_cursor_grab(CursorGrabMode::None);
        }
        window.set_cursor_visible(!captured);
        play.set_captured(captured);
        self.building_title();
    }

    fn new(args: Args) -> Self {
        let fog_step = initial_fog_step(&args);
        let clock = match clock_from_args(&args) {
            Ok(clock) => clock,
            Err(error) => {
                eprintln!("--time-speed: {error}");
                std::process::exit(2);
            }
        };
        // La escena existe siempre: la antorcha de mano se enciende por selección en
        // cualquier partida y las luces de estrés siguen siendo opt-in (--lights).
        let scene_lights = match scene_lights_for(&args) {
            Ok(scene) => Some(scene),
            Err(error) => {
                eprintln!("[lights] configuración: {error}");
                std::process::exit(2);
            }
        };
        // F7-P8: el controlador solo existe con --auto-quality (opt-in, apagado por
        // defecto) y el CLI ya validó el umbral explícito y el camino de luces.
        let quality = if args.auto_quality {
            let config = quality::QualityConfig {
                target_p95_ms: args
                    .quality_target_ms
                    .expect("validado en resolve_light_args"),
                ..quality::QualityConfig::default()
            };
            match quality::QualityController::new(config) {
                Ok(controller) => Some(controller),
                Err(error) => {
                    eprintln!("[quality] configuración: {error}");
                    std::process::exit(2);
                }
            }
        } else {
            None
        };
        let live_tier = quality
            .as_ref()
            .map_or(args.lights_per_section, quality::QualityController::tier);
        // Valores de la sesión que salen de los ajustes (flags > archivo > serie) y que no
        // viven en `Args` porque se aplican en caliente.
        let fov_deg = args.fov.unwrap_or(settings::DEFAULT_FOV);
        let sensitivity = args.sensitivity.unwrap_or(settings::DEFAULT_SENSITIVITY);
        let hud_visible = args.hud.unwrap_or(true);
        let settings_path = settings::Settings::path_for(args.save_dir.as_deref());
        let viewport = (args.width, args.height);
        Self {
            horizon: None,
            lod_mode: stream::MacroRingsMode::Auto,
            depth: vx_render::horizon::Depth::Standard,
            save_io: None,
            hydro: None,
            rivers: None,
            river_bake: None,
            hotbar: initial_hotbar(args.creative, None),
            creative: ui::creative::Creative::default(),
            audio: audio::Audio::new(),
            pending_edits: inventory::PendingEdits::default(),
            hotbar_notice: None,
            build_tool: building::BuildTool::default(),
            initialization_failed: false,
            args,
            window: None,
            play: None,
            avatar: None,
            machines: machines::Machines::default(),
            last_frame: None,
            hud: {
                let mut hud = hud::Hud::default();
                hud.visible = hud_visible;
                hud
            },
            hud_biome: None,
            console: console::Console::new(),
            screen: None,
            menu_screen: None,
            menu: ui::Menu::new(Vec::new()),
            menu_session: false,
            from_menu: false,
            worlds_root: std::path::PathBuf::from(worlds::DIR_NAME),
            worlds: Vec::new(),
            selected_world: None,
            draft: Draft::default(),
            editing: None,
            editor: console::Console::new(),
            notice: None,
            startup_notice: None,
            menu_sky: false,
            settings: settings::Settings::default(),
            settings_path,
            fov_deg,
            sensitivity,
            pointer: None,
            modifiers: ModifiersState::default(),
            viewport,
            fps: 0.0,
            clock,
            clock_elapsed_us: 0,
            session_argv: Vec::new(),
            relaunch: None,
            world_close_failed: false,
            player_save_pending: false,
            carried_edits: None,
            backend: None,
            streamer: None,
            start: Instant::now(),
            frames: 0,
            frame_stats: StatsWindow::new(600),
            fog_step,
            biome_fog: None,
            biome_fog_tick: None,
            atmosphere_cache: None,
            weather: None,
            local_weather: weather::LocalWeather::default(),
            stream_stats: StatsWindow::new(600),
            render_stats: StatsWindow::new(600),
            encode_stats: StatsWindow::new(600),
            terrain_culling_stats: StatsWindow::new(600),
            gpu_stats: StatsWindow::new(600),
            gpu_clouds_stats: StatsWindow::new(600),
            gpu_clouds_pass_stats: std::array::from_fn(|_| StatsWindow::new(600)),
            last_presented: None,
            last_report: Instant::now(),
            report_output: None,
            last: FrameStats::default(),
            render_hud_lines: Vec::new(),
            busy_last: 0,
            last_camera: Camera::default(),
            look: Vec3::new(0.0, 0.0, -1.0),
            scene_lights,
            quality,
            live_tier,
            mem_peak: None,
            max_lod_uncovered: 0,
        }
    }

    /// Muestra de memoria lógica actual (None antes de tener streamer y backend).
    fn logical_memory(&self) -> Option<LogicalMemory> {
        self.backend.as_ref()?;
        Some(LogicalMemory::sample(self.streamer.as_ref()?, &self.last))
    }

    /// Actualiza F3 y el controlador de calidad aunque se sature la salida de estadísticas.
    fn report(&mut self) -> String {
        use std::fmt::Write as _;
        let mut output = String::new();
        macro_rules! report_line {
            ($($args:tt)*) => {
                // Escribir en un String no falla.
                let _ = writeln!(output, $($args)*);
            };
        }

        if let Some(sample) = self.logical_memory() {
            if self
                .mem_peak
                .is_none_or(|peak| sample.total() > peak.total())
            {
                self.mem_peak = Some(sample);
            }
        }
        let now = Instant::now();
        let secs = now.duration_since(self.start).as_secs_f32();
        let report_secs = now.duration_since(self.last_report).as_secs_f32();
        self.last_report = now;
        let workers = self.streamer.as_ref().map(|s| s.workers()).unwrap_or(1);
        let busy = self.streamer.as_ref().map(|s| s.busy_us()).unwrap_or(0);
        let busy_delta = busy.saturating_sub(self.busy_last) as f32 / 1_000_000.0;
        self.busy_last = busy;
        let util = if report_secs > 0.0 {
            busy_delta / (workers as f32 * report_secs) * 100.0
        } else {
            0.0
        };
        let gpu = format_gpu_window(&self.gpu_stats);
        let gpu_clouds = format_gpu_clouds_field_with_passes(
            self.args.clouds,
            &self.gpu_clouds_stats,
            Some(&self.gpu_clouds_pass_stats),
        );
        if let Some(s) = &self.streamer {
            let st = s.stats();
            // P0-3: trabajo despachado y desperdiciado por familia. `desc` = resultados
            // completos que no llegaron al mapa ni a la GPU (identidad vieja, columna
            // descargada, sección fuera de ventana); `ms` = CPU de worker que costaron.
            {
                let mut line = String::from("[jobs]");
                let (mut stale_total, mut stale_us_total) = (0u64, 0u64);
                for kind in vx_jobs::JobKind::ALL {
                    let t = s.job_tally(kind);
                    stale_total += t.stale;
                    stale_us_total += t.stale_us;
                    line.push_str(&format!(
                        " | {} desp {} apl {} desc {} ({:.1} ms) fallo {} vuelo {}",
                        kind.name(),
                        t.submitted,
                        t.applied,
                        t.stale,
                        t.stale_us as f64 / 1000.0,
                        t.failed,
                        t.in_flight()
                    ));
                }
                line.push_str(&format!(
                    " | desperdicio total {stale_total} resultados, {:.1} ms de worker",
                    stale_us_total as f64 / 1000.0
                ));
                report_line!("{line}");
            }
            if self.args.water {
                let w = s.water_stats();
                report_line!(
                    "[water] draws agua {} | tris agua {} | mallas residentes {} | mallas subidas {} (vacías {}) | pasos de flujo {} | simulación {} | hash {:016x}",
                    self.last.water_draws,
                    self.last.water_tris,
                    w.resident_meshes,
                    w.meshes,
                    w.empty_meshes,
                    w.steps,
                    if s.water_active() { "activa" } else { "dormida (0 ms)" },
                    s.water_hash().unwrap_or(0)
                );
            }
            let (active, visible) = s.rabbit_counts();
            let [wolves, lynxes] = s.predators_visible();
            if wolves + lynxes > 0 {
                report_line!("[depredadores] lobos={wolves} linces={lynxes} en cámara");
            }
            if active > 0 {
                report_line!("[conejos] {active} poses · {visible} en cámara · {} B de instancias · draws={}",
                    visible * size_of::<vx_render::RabbitInstance>(), u8::from(visible>0));
            }
            if self.session_argv.iter().any(|arg| arg == "--conejos-ia") {
                for id in 1..=3 {
                    if let Some(line) = s.describe_behavior(id) {
                        report_line!("[perfiles] #{id} · {line}");
                    }
                }
            }
            // F8-P2: el reloj del hilo de simulación.
            if let Some(sim) = s.sim_report() {
                let water_part = if s.water_enabled() {
                    format!(
                        " | agua: programados {:.3}/{:.3} | publicación {:.3}/{:.3} | total {:.3}/{:.3} ms (media/p95)",
                        sim.water_phase_ms,
                        sim.water_phase_p95_ms,
                        sim.publish_ms,
                        sim.publish_p95_ms,
                        sim.water_total_ms,
                        sim.water_total_p95_ms
                    )
                } else {
                    String::new()
                };
                let (pending, updates) = sim.block_updates;
                report_line!(
                    "[sim] tick {} | tick_ms p50 {:.3} p95 {:.3} p99 {:.3} máx {:.3}{} | arranque p50 {} p95 {} máx {} µs | atrasados {} | re-anclajes {} | fusionados {} | desvío {:+.4} % | alpha {:.3} | muestras {} | cola de bloques: pendientes {} drenados {} arrastrados {} | emitidos {} deduplicados {} diferidos {} rechazados {} pico {}",
                    sim.tick,
                    sim.p50_ms,
                    sim.p95_ms,
                    sim.p99_ms,
                    sim.max_ms,
                    water_part,
                    sim.delay_p50_us,
                    sim.delay_p95_us,
                    sim.delay_max_us,
                    sim.late_ticks,
                    sim.reanchors,
                    sim.merged_ticks,
                    sim.deviation_pct,
                    sim.alpha,
                    sim.samples,
                    pending,
                    updates.drained,
                    updates.carried,
                    updates.pushed,
                    updates.deduped,
                    updates.deferred_depth,
                    updates.rejected,
                    updates.max_len
                );
                // F8-P5.2: contadores **acumulados de la sesión** del motor de cascada (cambios
                // aplicados en Blocks y recortes por los topes de cambios y de secciones).
                report_line!(
                    "[sim] cascada: cambios {} | recortes por cambios {} | recortes por secciones {} | diferidos por profundidad {} | evaluadas {} | sin cargar {}",
                    sim.cascade.changes,
                    sim.cascade.cut_changes,
                    sim.cascade.cut_sections,
                    sim.cascade.deferred_depth,
                    sim.cascade.evaluated,
                    sim.cascade.skipped_unloaded
                );
                // F8-P7: desglose de las ocho fases (media/p95 del anillo) y coste del drenado
                // sim→render (A5). Va en su propia línea para no alargar más la de `[sim]` y
                // para que cada medida siga viviendo en una línea.
                let phases: Vec<String> = Phase::ALL
                    .iter()
                    .zip(sim.phases)
                    .map(|(phase, cost)| {
                        format!("{} {:.3}/{:.3}", phase.name(), cost.mean_ms, cost.p95_ms)
                    })
                    .collect();
                report_line!(
                    "[sim] fases (media/p95 ms): {} | drenado sim→render: {} llamadas, {} frames (máx {} por llamada), {:.1} µs de media, {:.3} ms la máxima",
                    phases.join(" | "),
                    sim.drain.calls,
                    sim.drain.frames,
                    sim.drain.max_frames,
                    sim.drain.mean_us(),
                    sim.drain.max_ms()
                );
            }
            let (blocks, divergences, pending) = s.block_stats();
            if blocks.tick > 0 || pending > 0 {
                // D1b (F8): `desalojos known` es el contador del tope del índice de secciones
                // recordadas; sin él, acotar el índice sería invisible en el log.
                report_line!("[blocks] tick {} | secuencia {} | pendientes {} | divergencias {} | rechazadas {} | hash {:016x} | payload registro {} B | base compartida {} secciones/{} B | índices lógicos {} B | raster propio {} B | desalojos known {}",
                    blocks.tick,blocks.sequence,pending,divergences,blocks.rejected,blocks.hash,blocks.registry_payload_bytes,blocks.base_sections,blocks.shared_base_bytes,blocks.index_bytes,blocks.raster_bytes,blocks.known_evictions);
            }
            let mesh = s.mesh_stats();
            report_line!(
                "[mesh] presupuesto {} secciones/frame | despachadas {} (edición+luz {}, cerca {}, agua {}, resto {}) | triviales sin cupo {} | máx/frame {} | totales {:?} | pendientes {} | edición→subida n={} p50/p95 {}/{} frames {:.2}/{:.2} ms | dobles {}",
                mesh.budget, mesh.dispatched, mesh.sources[0], mesh.sources[1],
                mesh.sources[2], mesh.sources[3], mesh.trivial, mesh.max_dispatched, mesh.totals, mesh.pending, mesh.latency_samples,
                mesh.frames_p50, mesh.frames_p95, mesh.ms_p50, mesh.ms_p95, mesh.duplicates
            );
            if !self.args.no_view_priority {
                let stats = s.stats();
                report_line!(
                    "[vista] cola de malla por vista | reordenaciones {} | máx {} µs",
                    stats.view_reorders,
                    stats.view_reorder_us_max
                );
            }
            let frame_p50 = self.frame_stats.percentile(0.50);
            let frame_p95 = self.frame_stats.percentile(0.95);
            let stream_p50 = self.stream_stats.percentile(0.50);
            let encode_p50 = self.encode_stats.percentile(0.50);
            self.render_hud_lines.clear();
            if self.hud.visible && self.hud.debug && self.last.presented {
                self.render_hud_lines
                    .push(format!("Frame {frame_p50:.1}/{frame_p95:.1} ms p50/p95"));
                self.render_hud_lines.push(format!(
                    "Encode {encode_p50:.2} ms · streaming {stream_p50:.2} ms"
                ));
                self.render_hud_lines.push(format!("GPU {gpu}"));
                self.render_hud_lines.extend(terrain_hud_lines(&self.last));
            }
            if self.args.atmosphere {
                report_line!(
                    "[stats] fps medio {:.1} | frame p50 {:.2} p95 {:.2} p99 {:.2} | streaming p50 {:.2} | render p50 {:.2} | encode+submit p50 {:.2} | GPU cielo+mundo {}{} | draws mundo {}/{} + cielo {} | tris mundo {} + cielo {} | VB vis/res {}/{} B | IB vis/res {}/{} B | tex res/util {}/{} B | cols {} | secc {} | meshed {} | triviales {} (macizas {}) | cargadas {} descargadas {} | workers {} {:.0}% ocupacion aprox | cola {}",
                    if secs > 0.0 { self.frames as f32 / secs } else { 0.0 },
                    frame_p50,
                    frame_p95,
                    self.frame_stats.percentile(0.99),
                    stream_p50,
                    self.render_stats.percentile(0.50),
                    encode_p50,
                    gpu,
                    gpu_clouds,
                    self.last.draws_visible,
                    self.last.draws_total,
                    self.last.atmosphere_draws,
                    self.last.tris,
                    self.last.atmosphere_tris,
                    self.last.vb_bytes_visible,
                    self.last.vb_bytes,
                    self.last.ib_bytes_visible,
                    self.last.ib_bytes,
                    self.last.tex_bytes,
                    self.last.tex_useful_bytes,
                    st.columns,
                    st.sections,
                    st.sections_meshed,
                    st.sections_trivial,
                    st.sections_trivial_solid,
                    st.columns_loaded,
                    st.columns_unloaded,
                    workers,
                    util.min(100.0),
                    st.pending
                );
            } else {
                report_line!(
                    "[stats] fps medio {:.1} | frame p50 {:.2} p95 {:.2} p99 {:.2} | streaming p50 {:.2} | render p50 {:.2} | encode+submit p50 {:.2} | GPU pase {} | draws {}/{} | tris {} | VB vis/res {}/{} B | IB vis/res {}/{} B | tex res/util {}/{} B | cols {} | secc {} | meshed {} | triviales {} (macizas {}) | cargadas {} descargadas {} | workers {} {:.0}% ocupacion aprox | cola {}",
                    if secs > 0.0 { self.frames as f32 / secs } else { 0.0 },
                    frame_p50,
                    frame_p95,
                    self.frame_stats.percentile(0.99),
                    stream_p50,
                    self.render_stats.percentile(0.50),
                    encode_p50,
                    gpu,
                    self.last.draws_visible,
                    self.last.draws_total,
                    self.last.tris,
                    self.last.vb_bytes_visible,
                    self.last.vb_bytes,
                    self.last.ib_bytes_visible,
                    self.last.ib_bytes,
                    self.last.tex_bytes,
                    self.last.tex_useful_bytes,
                    st.columns,
                    st.sections,
                    st.sections_meshed,
                    st.sections_trivial,
                    st.sections_trivial_solid,
                    st.columns_loaded,
                    st.columns_unloaded,
                    workers,
                    util.min(100.0),
                    st.pending
                );
            }
            if let Some(play) = &self.play {
                report_line!("[jugador] {}", play.status());
                // El título lleva la posición y el estado del jugador.
                self.building_title();
            }
            if day_night_enabled(&self.args) {
                report_line!("{}", self.clock.report());
            }
            report_line!(
                "[culling] secciones de terreno dibujadas {} | cajas probadas {} | CPU p50 {:.2} us",
                self.last.terrain_sections_drawn,
                self.last.terrain_aabb_tests,
                self.terrain_culling_stats.percentile(0.50),
            );
            report_line!("[lod-render] {}", self.last.terrain_band_report());
            if let Some((lo, hi)) = s.resident_range().filter(|_| self.args.kind.is_vertical()) {
                report_line!(
                    "[vertical] ventana de malla sy {lo}..={hi} ({} secciones, y {}..={}) | altura de la cámara {:.0} | streaming p95 {:.2} ms",
                    hi - lo + 1,
                    lo * 32,
                    (hi + 1) * 32 - 1,
                    self.last_camera.eye[1],
                    self.stream_stats.percentile(0.95)
                );
                // F13-P8c (D13-5): los márgenes con los que se funde el corte del
                // streaming (una línea por periodo de reporte, para la evidencia). Sin
                // --atmosphere no hay niebla: se dice explícitamente para que una corrida
                // sin niebla no se confunda con una medición de D13-5.
                if self.args.atmosphere {
                    let step = FOG_STEPS[self.fog_step].1;
                    if let Some(state) = self.biome_fog.as_ref() {
                        let profile = state.current();
                        let biome = biome_fog::biome_under(
                            self.args.kind,
                            self.args.seed,
                            self.last_camera.eye,
                        );
                        report_line!(
                            "[fog] bioma: {} | densidad x{:.2} | horizonte [{:.2}, {:.2}, {:.2}]{}",
                            biome_fog::biome_name(biome),
                            profile.density,
                            profile.horizon[0],
                            profile.horizon[1],
                            profile.horizon[2],
                            if self.args.fog_density.is_some() {
                                " (--fog-density manda: el bioma solo tiñe)"
                            } else {
                                ""
                            }
                        );
                    } else if self.args.atmosphere && biome_fog::supported(self.args.kind) {
                        report_line!("[fog] bioma: apagada (--no-biome-fog)");
                    }
                    if let Ok(fog) = atmosphere_config_for_step(&self.args, self.fog_step)
                        .map(|config| with_biome_fog(&self.args, config, self.biome_fog.as_ref()))
                    {
                        report_line!(
                            "[fog] tecla N: {step} | densidad {:.3e}{} | perspectiva aérea a {:.0} bloques | bruma despejada hasta {:.0} bloques (el borde sigue fundido) | margen horizontal {:.0} bloques (borde {:.0}) | niebla vertical inicio {:.0} ancho {:.0} bloques (D13-5)",
                            fog.fog_density,
                            if fog.fog_density == 0.0 { " (sin bruma)" } else { "" },
                            fog.aerial_half_distance,
                            fog.fog_start,
                            fog.fog_margin,
                            fog.fog_margin_start,
                            fog.vertical_fog_start,
                            fog.vertical_fog_width
                        );
                    }
                } else {
                    report_line!("[fog] apagada: sin --atmosphere no hay niebla (D13-5 no aplica)");
                }
            }
            if s.is_lit() {
                report_line!(
                    "[sky] luz secc {} ({:.2} MiB lógicos, {:.2} MiB físicos) | con bloque {} | pendientes {} | columnas propagadas {} (volumen {} secc) | secciones insertadas {} | bloque acum: celdas {} emisores {}",
                    s.light_sections(),
                    s.light_bytes() as f64 / (1024.0 * 1024.0),
                    s.light_physical_bytes() as f64 / (1024.0 * 1024.0),
                    s.light_sections_with_block(),
                    s.light_pending_columns(),
                    st.light_columns,
                    st.light_volume_sections,
                    st.light_sections,
                    st.block_lit_cells,
                    st.block_emitters
                );
                let relight = s.relight_stats();
                let (sky_cells, block_cells) = s.relight_pending();
                report_line!(
                    "[relight] ediciones con luz {} | trabajos {} (aceptados {}, descartados {}) | secciones cambiadas {} | recálculo de columnas {} ({} celdas) | pendientes cielo {} bloque {} | worker {:.1} ms",
                    relight.cells,
                    relight.jobs,
                    relight.applied,
                    relight.stale,
                    relight.sections_changed,
                    relight.fallbacks,
                    relight.fallback_cells,
                    sky_cells,
                    block_cells,
                    relight.worker_us as f64 / 1000.0
                );
                if self.args.far_no_ao_radius.is_some() {
                    let lod = s.lod_ao_stats();
                    if let Some(radius) = lod.radius {
                        report_line!(
                            "[lod] anillo sin AO radio {radius} (flat d>{}, full d<={radius}) | residentes full {} flat {} | remallados modo {}",
                            radius.saturating_add(1),
                            lod.sections_full,
                            lod.sections_flat,
                            lod.mode_remeshes
                        );
                    }
                }
                if let (Some(horizon), Some((epoch, pending, displayed))) = (
                    self.backend
                        .as_ref()
                        .and_then(|backend| backend.horizon_stats()),
                    s.horizon_progress(),
                ) {
                    let published = displayed.map_or_else(
                        || "-".to_string(),
                        |(epoch, pass)| {
                            let pass = match pass {
                                vx_mesh::horizon::Pass::Coarse => "gruesa",
                                vx_mesh::horizon::Pass::Fine => "fina",
                            };
                            format!("{epoch}/{pass}")
                        },
                    );
                    report_line!(
                        "[lod] horizonte hojas {} | tris {} | GPU {} B | draws {} | subida {:.3} ms | pico por frame {:.3} ms | reverse-Z {} | epoca {epoch} | pend {pending} | publicada {published}",
                        horizon.leaves, horizon.triangles, horizon.bytes, horizon.draws,
                        horizon.upload_ms, horizon.upload_peak_ms, horizon.depth == vx_render::horizon::Depth::Reverse,
                    );
                }
                if self.args.lod_volumetric {
                    let m = s.lod_macro_stats();
                    if let Some(backend) = self.backend.as_deref().filter(|_| m.enabled) {
                        // Columnas del disco ×4 sin contenido resuelto a ninguna escala: el
                        // hueco visible al moverse. Se calcula solo aquí, al imprimir.
                        let uncovered = s.lod_uncovered_columns(backend);
                        self.max_lod_uncovered = self.max_lod_uncovered.max(uncovered);
                        report_line!(
                            "[lod] anillo macro ×2={} ×4={} | pend {} vuelo {} | desc_epoca {} | tris {} | mem {:.1} MiB | epoca {} | sin_cobertura {} | max_sin_cobertura {}",
                            m.resident_x2,
                            m.resident_x4,
                            m.pending,
                            m.in_flight,
                            m.discarded_epoch,
                            m.tris,
                            m.mesh_bytes as f64 / (1024.0 * 1024.0),
                            m.epoch,
                            uncovered,
                            self.max_lod_uncovered,
                        );
                    }
                }
            }
            // F8-P4.4: materialización de columnas. Medida pasiva: no cambia qué se
            // despacha ni cuándo. `sin_importar` tiene que quedarse en 0.
            let mat = s.mat_report();
            report_line!(
                "[mat] guardadas {} | nuevas {} | activas {} (esperando {}) | subidas {} (editadas {}, sin_importar {}) | columnas_avanzadas {} dormant_avanzado_ticks {} dormant_recortado_ticks {} dormant_eventos {}",
                mat.saved,
                mat.fresh,
                mat.active,
                mat.waiting,
                mat.uploads,
                mat.saved_uploads,
                mat.old_world_uploads,
                mat.advanced_columns,
                mat.dormant_advanced_ticks,
                mat.dormant_clipped_ticks,
                mat.dormant_events_fired
            );
        }
        if let Some(scene) = &self.scene_lights {
            let config = scene.config();
            report_line!(
                "[lights] estrés {} + antorcha {} | tier {}/sección | activas {} | refs sección {} | upload {} B | selección {:.1} us | escena {} | descartadas {}",
                config.stress,
                if config.hand { "sí" } else { "no" },
                self.live_tier,
                self.last.active_lights,
                self.last.light_section_refs,
                self.last.light_upload_bytes,
                self.last.light_selection_us,
                scene.len(),
                scene.dropped()
            );
        }
        if self.args.light_occlusion {
            if let Some(streamer) = &self.streamer {
                let occ = streamer.occlusion_stats();
                report_line!(
                    "[occlusion] secciones escritas {} | CPU acumulada {:.2} ms | subido {} B",
                    occ.sections_written,
                    occ.cpu_us as f64 / 1000.0,
                    occ.uploaded_bytes
                );
            }
        }
        // F7-P8: una ventana de reporte (≈1 s) alimenta el controlador opt-in. Si cambia
        // el tier se sube al backend en caliente: mismo shader, mismo camino, sin re-mesh.
        if self.quality.is_some() {
            let p95 = self.frame_stats.percentile(0.95);
            let change = self.quality.as_mut().and_then(|controller| {
                controller.on_window(p95).map(|tier| {
                    (
                        tier,
                        controller.changes(),
                        controller.config().target_p95_ms,
                    )
                })
            });
            if let Some((tier, changes, target)) = change {
                let applied = self
                    .backend
                    .as_mut()
                    .map(|backend| backend.set_lights_per_section(tier));
                match applied {
                    Some(Ok(())) => {
                        self.live_tier = tier;
                        report_line!(
                            "[quality] frame p95 {p95:.2} ms sobre el umbral {target:.2} ms -> tier {tier}/sección (cambio #{changes}; sin re-mesh)"
                        );
                    }
                    Some(Err(error)) => {
                        eprintln!("[quality] no se pudo cambiar el tier: {error}");
                    }
                    None => {}
                }
            }
        }
        output
    }

    /// Vierte una fuente de agua en el aire pegado a la cara del bloque bajo el centro de
    /// pantalla (F9). Misma selección que las ediciones; el agua nunca la intercepta.
    fn pour_selected(&mut self, trigger: &str) {
        if !self.can_edit_terrain() {
            return;
        }
        let (origin, forward) = self.interaction_ray();
        let Some(streamer) = self.streamer.as_mut() else {
            return;
        };
        let Some(hit) = streamer.select_block(origin, forward) else {
            println!("[water] {trigger}: sin bloque bajo el centro de pantalla");
            return;
        };
        // Normales del mesher: 0 +x, 1 -x, 2 +y, 3 -y, 4 +z, 5 -z.
        let (dx, dy, dz) = match hit.normal {
            0 => (1, 0, 0),
            1 => (-1, 0, 0),
            2 => (0, 1, 0),
            3 => (0, -1, 0),
            4 => (0, 0, 1),
            _ => (0, 0, -1),
        };
        let cell = [hit.voxel[0] + dx, hit.voxel[1] + dy, hit.voxel[2] + dz];
        if streamer.pour_water(cell) {
            self.animate_action(vx_character::motion::Action::Interact, None);
            println!(
                "[water] {trigger} (frame {}): fuente en {cell:?}",
                self.frames
            );
        } else {
            println!("[water] {trigger}: celda {cell:?} no admite agua");
        }
    }

    /// Arranca la pantalla de inicio: ventana y backend **sin mundo**.
    ///
    /// El fondo es el cielo procedural del backend, el mismo pase que dibuja el juego: sin
    /// streamer no hay terreno ni agua, así que el cielo cubre toda la ventana y cuesta un
    /// triángulo. Si este backend no puede montar la atmósfera (por ejemplo, porque las
    /// opciones de esta sesión no dan una configuración válida para el radio), se usa el
    /// backend normal y el fondo queda en el azul de cielo del *clear*, que ya es un color
    /// sólido razonable. En los dos casos no se carga ninguna columna del mundo.
    fn resume_menu(&mut self, event_loop: &ActiveEventLoop, window: Arc<Window>, size: (u32, u32)) {
        let mut sky = false;
        let flat = |this: &Self| {
            vx_render_wgpu::WgpuBackend::new_with_textures(
                window.clone(),
                size.0,
                size.1,
                &this.args.textures,
            )
            .map(|backend| Box::new(backend) as Box<dyn RenderBackend>)
        };
        let backend = match atmosphere_config(&self.args) {
            Ok(atmosphere) => match vx_render_wgpu::WgpuBackend::new_with_textures_lit_atmosphere(
                window.clone(),
                size.0,
                size.1,
                &self.args.textures,
                atmosphere,
            ) {
                Ok(backend) => {
                    sky = true;
                    Ok(Box::new(backend) as Box<dyn RenderBackend>)
                }
                Err(error) => {
                    eprintln!("[menu] cielo no disponible ({error}); fondo liso");
                    flat(self)
                }
            },
            Err(error) => {
                eprintln!("[menu] sin atmósfera para el fondo ({error}); fondo liso");
                flat(self)
            }
        };
        let mut backend = match backend {
            Ok(backend) => backend,
            Err(error) => {
                eprintln!("[app] backend: {error}");
                self.initialization_failed = true;
                event_loop.exit();
                return;
            }
        };
        backend.resize(size.0, size.1);
        self.menu_sky = sky;
        self.world_close_failed = false;
        self.carried_edits = None;
        self.window = Some(window.clone());
        self.backend = Some(backend);
        self.atmosphere_cache = None;
        self.viewport = size;
        self.start = Instant::now();
        self.last_report = Instant::now();
        self.refresh_worlds();
        self.screen = Some(Screen::Home);
        self.notice = self.startup_notice.take();
        self.rebuild_menu();
        window.set_title(
            "Voxelcraft · pantalla de inicio · flechas elegir, Intro aceptar, Esc volver",
        );
        println!(
            "[menu] pantalla de inicio: Jugar, Crear mundo, Ajustes y Salir | {} mundo(s) en {}",
            self.worlds.len(),
            self.worlds_root.display()
        );
        println!(
            "[menu] fondo: {} | --no-menu arranca directo al mundo, como antes",
            if sky {
                "cielo procedural"
            } else {
                "color de cielo del backend"
            }
        );
    }

    /// Dibuja un frame de la pantalla de inicio: cielo (si lo hay) y el menú encima.
    fn draw_menu_frame(
        &mut self,
        event_loop: &ActiveEventLoop,
        w: u32,
        h: u32,
        aspect: f32,
        t: f32,
    ) {
        self.render_modal_frame(event_loop, w, h, aspect, t, true);
    }

    /// Dibuja la pantalla de progreso mientras se prepara `RiverNetwork` en segundo plano.
    fn draw_loading_frame(
        &mut self,
        event_loop: &ActiveEventLoop,
        w: u32,
        h: u32,
        aspect: f32,
        t: f32,
    ) {
        self.render_modal_frame(event_loop, w, h, aspect, t, false);
    }

    fn render_modal_frame(
        &mut self,
        event_loop: &ActiveEventLoop,
        w: u32,
        h: u32,
        aspect: f32,
        t: f32,
        count_frames: bool,
    ) {
        let Some(backend) = self.backend.as_mut() else {
            return;
        };
        // Cámara fija mirando al horizonte: el cielo procedural se sombrea con su dirección.
        let eye = Vec3::new(0.0, 420.0, 0.0);
        let look = eye + Vec3::new(0.0, 30.0, -120.0);
        let cam = camera_looking_fov(
            eye,
            look,
            aspect,
            DEFAULT_CAMERA_FAR,
            self.depth,
            self.fov_deg,
        );
        self.last_camera = cam;
        self.look = look;
        backend.set_camera(self.depth.perspective(
            cam,
            camera_near(self.depth),
            DEFAULT_CAMERA_FAR,
        ));
        if self.menu_sky {
            self.atmosphere_cache = None;
            let sky = self.clock.sky_state();
            match atmosphere_config_for_step(&self.args, self.fog_step) {
                Ok(config) => {
                    if let Err(error) = backend.set_atmosphere(sky.apply(config)) {
                        eprintln!("[menu] cielo: {error}");
                    }
                }
                Err(error) => eprintln!("[menu] cielo: {error}"),
            }
        }
        let vertices = self.hud.build_with(
            (w, h),
            false,
            &[],
            None,
            Some(&self.menu),
            hud::HudExtras::default(),
        );
        if let Err(error) = backend.set_overlay(vertices) {
            eprintln!("[hud] {error}");
        }
        match backend.render(t) {
            Ok(stats) => {
                if count_frames && stats.presented {
                    self.frames += 1;
                    self.last = stats;
                }
            }
            Err(RenderError::SurfaceOutdated) => {}
            Err(error) => {
                eprintln!("[render] {error}");
                event_loop.exit();
            }
        }
    }

    /// Cancela el horneado en curso si el usuario pulsa Cancelar o Esc en la carga.
    fn cancel_river_bake(&mut self) {
        if let Some(task) = self.river_bake.take() {
            task.handle.cancel();
            println!("[rios] horneado cancelado por el usuario");
        }
        // La transición vuelve a la pantalla de inicio en el mismo proceso.
        self.relaunch = Some(vec![
            String::from("--width"),
            self.args.width.to_string(),
            String::from("--height"),
            self.args.height.to_string(),
        ]);
    }

    /// Consulta sin bloquear el progreso y el resultado del hilo de ríos (`RD-3`).
    fn poll_river_bake(&mut self, event_loop: &ActiveEventLoop) -> RiverPoll {
        let Some(task) = self.river_bake.as_mut() else {
            return RiverPoll::Ready;
        };
        let progress = task.handle.progress();
        let pct = progress.percent();
        let prev_pct = task.last_progress.percent();
        let changed = progress.stage != task.last_progress.stage || pct != prev_pct;
        if changed {
            task.last_progress = progress;
            let bucket = pct / 10;
            if task.last_logged_stage != Some(progress.stage)
                || bucket != task.last_logged_bucket
                || pct == 100
            {
                task.last_logged_stage = Some(progress.stage);
                task.last_logged_bucket = bucket;
                println!("[rios] {:>3}% - {}", pct, progress.stage.label_es());
            }
        }

        let Some(result) = task.handle.try_take() else {
            if changed && self.screen == Some(Screen::LoadingRivers) {
                self.rebuild_menu();
            }
            return RiverPoll::Pending;
        };
        let elapsed_ms = task.started.elapsed().as_secs_f64() * 1000.0;
        self.river_bake = None;

        match result {
            Ok(outcome) => {
                let stats = outcome.network.stats();
                let km = stats.live_length as f64 / 1000.0;
                let source = match outcome.source {
                    vx_core::gen::hydro::CacheSource::CacheHit => "desde caché",
                    vx_core::gen::hydro::CacheSource::BakedFresh { cache_saved: true } => {
                        "horneado + caché guardada"
                    }
                    vx_core::gen::hydro::CacheSource::BakedFresh { cache_saved: false } => {
                        "horneado"
                    }
                };
                println!(
                    "[rios] {} ríos, {km:.1} km, {source} en {elapsed_ms:.1} ms (hash 0x{:016x})",
                    stats.live_rivers,
                    outcome.network.hash()
                );
                let net = Arc::new(outcome.network);
                self.rivers = Some(Arc::clone(&net));
                self.hydro = Some(net.terrain_layer());
                if self.screen == Some(Screen::LoadingRivers) {
                    self.screen = None;
                    self.rebuild_menu();
                }
                RiverPoll::Ready
            }
            Err(vx_core::gen::hydro::BakeError::Cancelled) => {
                self.return_to_menu(event_loop, None);
                RiverPoll::Aborted
            }
            Err(vx_core::gen::hydro::BakeError::WorkerPanicked) => {
                eprintln!("[rios] el hilo de horneado de ríos falló");
                self.return_to_menu(
                    event_loop,
                    Some(String::from("No se pudieron preparar los ríos del mundo.")),
                );
                RiverPoll::Aborted
            }
        }
    }

    /// Monta el streamer, el jugador y las capas del mundo una vez lista `self.hydro`.
    fn finish_world_setup(&mut self, event_loop: &ActiveEventLoop) {
        let Some(window) = self.window.clone() else {
            return;
        };
        let sz = window.inner_size();
        let atmosphere_config = self
            .args
            .atmosphere
            .then(|| atmosphere_config(&self.args).ok())
            .flatten();

        // La antorcha es la fuente de luz de serie (mano por selección y bloque colocado);
        // el oro experimental sigue disponible con --blocklight. No se encienden las
        // luces de estrés de --lights.
        let mut emitters = vec![(vx_core::TORCH, 14)];
        if self.args.blocklight {
            emitters.push((vx_core::GOLD_ORE, 15));
        }
        let emissions = EmissionTable::new(emitters).expect("tabla de emisión válida");
        let streamer = Streamer::new_lit_with_emissions_and_hydro(
            self.args.workers,
            self.args.kind,
            self.args.seed,
            self.args.radius,
            emissions,
            self.hydro.clone(),
        );
        let window_sections = vertical_window_sections(&self.args);
        if window_sections == 1 && self.args.kind.is_vertical() {
            println!(
                "[app] aviso: --vertical-window 1 no deja franja que fundir; la niebla vertical de D13-5 queda apagada y el corte del streaming puede verse"
            );
        }
        let mut streamer = streamer.with_vertical_window(window_sections);
        // Mundo sin partida en disco: las ediciones viajaron en memoria desde la sesión
        // anterior y se reinyectan antes de que carguen las columnas.
        if let Some((bytes, world)) = self.carried_edits.take() {
            match streamer.import_edit_log(&bytes, &world) {
                Ok(cells) => println!("[app] sesión anterior conservada: {cells} celdas editadas"),
                Err(error) => {
                    eprintln!("[app] no se pudieron conservar las ediciones de la sesión: {error}");
                }
            }
        }
        if let Some(io) = self.save_io.take() {
            let world = world_key(&self.args, self.hydro.as_deref());
            if let Err(error) = streamer.attach_save_worker(io, world) {
                eprintln!("[save] {error}");
                self.initialization_failed = true;
                event_loop.exit();
                return;
            }
            // F8-P4.4: con guardado, el reloj de juego es el del hilo `vx-sim` (D-8). Se
            // lanza aunque no haya agua: el `last_tick` de las columnas no puede salir de un
            // reloj de pared del hilo principal.
            if let Err(error) = streamer.enable_game_clock() {
                eprintln!("[save] {error}");
                self.initialization_failed = true;
                event_loop.exit();
                return;
            }
        }
        if let Some(dir) = &self.args.save_dir {
            if let Err(error) = streamer.restore_entity_gravity(dir) {
                eprintln!("[entidades] {error}. Se mantiene la gravedad de referencia");
            }
        }
        streamer.set_inflight_mult(self.args.inflight);
        // F8-P7: la parada por ticks se aplica al drenado, no al bucle de frames.
        streamer.set_tick_limit(self.args.max_ticks);
        if let Some(radius) = self.args.far_no_ao_radius {
            streamer.set_far_no_ao_radius(Some(radius));
            println!(
                "[app] LOD anillo sin AO opt-in: radio {radius} columnas (flat d>{}, full d<={radius})",
                radius.saturating_add(1)
            );
        }
        if self.args.lod_volumetric && streamer.enable_lod_volumetric() {
            if self.lod_mode != stream::MacroRingsMode::Auto {
                streamer.set_lod_rings_mode(self.lod_mode);
            }
            println!(
                "[lod] anillo intermedio volumétrico: ×1 detalle R={} cols, ×2 hasta {} b, ×4 hasta {} b",
                self.args.radius,
                self.args.radius * 2 * 32,
                self.args.radius * 3 * 32,
            );
            if self.args.rivers {
                println!(
                    "[lod] los ríos salen en el anillo ×1, en las macro-secciones ×2/×4 y en el horizonte"
                );
            }
        }
        if let Some(horizon) = self.horizon {
            streamer.enable_horizon(horizon.radius, self.depth, self.args.kind.sea_level());
        }
        if let Some(view_radius) = self.args.view_radius {
            println!(
                "[app] LOD radio de vista opt-in: {view_radius} bloques (far {:.0} b)",
                camera_far(Some(view_radius))
            );
        }
        configure_pool(&mut streamer, self.args.stream_budget_ms);
        if self.args.light_occlusion {
            streamer.enable_light_occlusion();
            println!(
                "[app] ADR-007: oclusión de luces móviles opt-in (el volumen sigue a la cámara)"
            );
        }
        if self.args.water {
            let Some(backend) = self.backend.as_mut() else {
                return;
            };
            match streamer.enable_water(backend.as_mut()) {
                Ok(()) => println!(
                    "[app] F9: agua opt-in | simulación local 20 Hz (paso de flujo cada 5 ticks) | malla aparte y pase transparente tras el cielo | tecla U vierte una fuente"
                ),
                Err(error) => {
                    eprintln!("[app] agua: {error}");
                    self.initialization_failed = true;
                    event_loop.exit();
                    return;
                }
            }
        }
        if let Some(mode) = self.args.clouds.filter(|mode| mode.enabled()) {
            let seed = u64::from(self.args.seed);
            let config = if mode == vx_render::clouds::CloudMode::Volumetric {
                let config =
                    vx_render::clouds::CloudConfig::volumetric(seed, self.args.cloud_volume_size);
                // El rango ya se validó al leer el flag.
                match self.args.cloud_d_max.map(|d_max| config.with_d_max(d_max)) {
                    Some(Ok(config)) => config,
                    Some(Err(error)) => {
                        eprintln!("[clouds] {error}");
                        config
                    }
                    None => config,
                }
            } else {
                vx_render::clouds::CloudConfig::new(seed, self.args.cloud_detail)
            };
            let cloud_res = self
                .backend
                .as_mut()
                .map(|backend| (backend.enable_clouds(config), backend));
            match cloud_res {
                Some((Ok(()), backend)) => {
                    self.weather = Some(vx_core::sim::weather::Weather::new(seed));
                    self.local_weather = weather::LocalWeather::from_args(&self.session_argv);
                    // En GL no hay volumétricas y el backend dibuja la capa 2D: el panel F3,
                    // la consola y el log deben decir la que se ve, no la pedida.
                    let mode = backend.set_cloud_mode(mode).unwrap_or(mode);
                    self.args.clouds = Some(mode);
                    println!(
                        "[app] ADR-010: nubes {} | capa 2D a y={} | cobertura {}{}",
                        mode.name(),
                        config.altitude,
                        self.args
                            .cloud_coverage
                            .map_or("del clima".to_owned(), |value| format!("fija {value:.2}")),
                        if mode == vx_render::clouds::CloudMode::Volumetric {
                            format!(" | D_max {:.0} bloques", config.volume_d_max)
                        } else {
                            String::new()
                        }
                    );
                }
                // Sin nubes el juego sigue: es solo render.
                Some((Err(error), _)) => eprintln!("[clouds] {error}"),
                None => {}
            }
        }
        // F8-P5.2/D7: bloques reactivos opt-in (--sim-blocks). Apagado por defecto: sin el
        // flag la tabla de reglas está vacía, el motor es inerte y la imagen es byte a byte la
        // de siempre.
        if self.args.sim_blocks {
            match streamer.enable_sim_blocks() {
                Ok(()) => println!(
                    "[app] F8-P5.2: bloques reactivos opt-in (--sim-blocks): regla [gravity] en Phase::Blocks"
                ),
                Err(error) => {
                    eprintln!("[app] bloques reactivos: {error}");
                    self.initialization_failed = true;
                    event_loop.exit();
                    return;
                }
            }
        }
        println!(
            "[app] mundo {:?}, semilla {}",
            self.args.kind, self.args.seed
        );
        println!(
            "[app] streaming: radio {} columnas, {} secciones/columna, {} workers, {} despachos/frame, inflight x{}",
            self.args.radius,
            self.args.kind.sections_high(),
            streamer.workers(),
            self.args.dispatch,
            self.args.inflight
        );
        let max = streamer.max_inflight();
        println!(
            "[app] pool: cupo {} (encolados o en ejecución) | resultados en espera hasta {} | reserva de mallas {} | presupuesto de streaming {}",
            max,
            max * RESULT_SLACK_PER_SLOT,
            mesh_reserve(max),
            if self.args.stream_budget_ms > 0.0 {
                format!("{:.1} ms/frame", self.args.stream_budget_ms)
            } else {
                String::from("sin límite")
            }
        );
        if self.args.blocklight {
            println!(
                "[app] F7-P5: emisor estático opt-in GOLD_ORE=15; {} material(es) en la tabla; propagación de cielo+bloque en workers",
                self.streamer
                    .as_ref()
                    .and_then(|streamer| streamer.emission_table().map(EmissionTable::len))
                    .unwrap_or(0)
            );
        }
        if self.args.skylight {
            println!(
                "[app] F7-P4: ruta iluminada opt-in (cielo + AO por vértice, LitVertex 12 B); propagación de cielo en workers"
            );
        } else {
            println!("[app] ruta legacy (MeshVertex 8 B); F7-P4 se activa con --skylight");
        }
        if let Some(config) = atmosphere_config {
            println!(
                "[app] F7-P7: cielo procedural + niebla opt-in | k {:.8} mundo^-2 | columna 32 bloques + margen 1 | halo solar compartido con P4-P6",
                config.fog_density
            );
        }
        if let Some(scene) = &self.scene_lights {
            let config = scene.config();
            println!(
                "[app] F7-P6: luces dinámicas | tier {}/sección | estrés {} | antorcha forzada {} | {} luces al arrancar",
                self.args.lights_per_section,
                config.stress,
                if config.hand { "sí" } else { "no" },
                config.stress as usize + usize::from(config.hand)
            );
            println!(
                "[app] F7-P6: --lights no incluye la antorcha; ids persistentes (antorcha 1, estrés 1000+i); órbitas con paso fijo 1/60 s y semilla {}",
                config.seed
            );
        }
        if let Some(controller) = &self.quality {
            let config = controller.config();
            println!(
                "[app] F7-P8: degradación automática opt-in | umbral p95 {:.2} ms | {} ventanas para bajar y {} para subir | tiers {:?} | la atmósfera no tiene dial de coste medido y no se degrada",
                config.target_p95_ms, config.degrade_windows, config.recover_windows, config.tiers
            );
        }
        if let Some(width) = self.args.fog_margin {
            println!(
                "[app] F7-P8: margen de niebla opt-in {:.0} unidades: funde con el cielo la última franja antes del borde geométrico del streaming (solo render)",
                width
            );
        }
        if let Some(flags) = self.args.lighting_quality_features {
            // F7-P9: se publican los NOMBRES de lo que quedó encendido, no solo un número,
            // para que la corrida quede autodescrita en el log.
            let names = vx_render::atmosphere::quality_flag_names(flags);
            println!(
                "[app] F7-P9: calidad visual opt-in [{}] sobre la ruta de P7 | punto blanco {} | escala de niebla por altura {} | sin flags la imagen es P7 exacta",
                if names.is_empty() {
                    "ninguna".to_owned()
                } else {
                    names.join(",")
                },
                vx_render::atmosphere::DEFAULT_QUALITY_WHITE_POINT,
                atmosphere_config.map_or(0.0, |config| config.fog_height_scale)
            );
        }

        let player_save::SavedPlayer {
            mut play,
            hotbar,
            clock,
        } = initial_player(&self.args);
        // La sensibilidad del archivo o de `--sensitivity` se aplica desde el primer frame.
        play.set_sensitivity(first_person::MOUSE_SENSITIVITY * f64::from(self.sensitivity));
        // La demostración pertenece a esta sesión y no altera los ajustes del mundo.
        let with_behavior = self.session_argv.iter().any(|arg| arg == "--conejos-ia");
        let trial = self
            .session_argv
            .windows(2)
            .find(|pair| pair[0] == "--bench-fauna")
            .and_then(|pair| pair[1].parse().ok());
        if let Some(count) = trial {
            if let Err(error) = streamer.benchmark_wildlife(count) {
                eprintln!("[bench-fauna] {error}");
                event_loop.exit();
                return;
            }
        } else if with_behavior || self.session_argv.iter().any(|arg| arg == "--conejos") {
            for layer in 0..3 {
                let feet = play.rabbit_position(f64::from(layer) - 1.);
                if let Err(error) = streamer.spawn_rabbit(
                    u64::from(layer) + 1,
                    Some(layer),
                    feet,
                    play.yaw + std::f64::consts::PI,
                ) {
                    eprintln!("[conejos] {error}");
                } else if with_behavior {
                    let profile = ["rabbit", "companion", "manual"][usize::from(layer)];
                    if let Err(error) = streamer.assign_profile(u64::from(layer) + 1, profile) {
                        eprintln!("[perfiles] {error}");
                    }
                }
            }
        } else if self.args.kind == WorldKind::VerticalBiomes
            && !self.session_argv.iter().any(|arg| arg == "--sin-fauna")
        {
            if let Err(error) = streamer.enable_wildlife(self.args.save_dir.as_deref()) {
                eprintln!(
                    "[fauna] Se desactiva la fauna para conservar los datos del mundo. {error}"
                );
            }
        }
        self.machines.load_catalog(&self.session_argv);
        if let Err(error) = self
            .machines
            .open(self.args.save_dir.as_deref(), &mut streamer)
        {
            eprintln!("[F11] No se pudo abrir el taller. Se conserva el guardado. {error}");
            self.initialization_failed = true;
            event_loop.exit();
            return;
        }
        if self.args.save_dir.is_none() && self.session_argv.iter().any(|a| a == "--taller") {
            self.machines.enable_demo(&mut play);
            self.hud.debug = false;
        }
        self.avatar = match avatar::Avatar::load(
            &self.session_argv,
            self.args.save_dir.as_deref(),
            &mut play,
        ) {
            Ok(avatar) => Some(avatar),
            Err(e) => {
                eprintln!("[F12] recurso rechazado. {e}");
                self.initialization_failed = true;
                event_loop.exit();
                return;
            }
        };
        self.hud.wardrobe.clear();
        self.play = Some(play);
        self.viewport = (sz.width, sz.height);
        // La partida guardada manda sobre la barra de serie; en creativo toda ranura no vacía
        // vuelve a ser ilimitada conservando cambios y huecos. Las reservas pendientes no se
        // conservan porque pertenecen a las predicciones del mundo anterior.
        self.hotbar = initial_hotbar(self.args.creative, hotbar);
        if let Some(saved) = clock {
            apply_saved_clock(&mut self.clock, &self.args, saved);
        }
        self.build_tool.sync_from_hotbar(&self.hotbar);
        self.pending_edits.clear();
        self.hotbar_notice = None;
        self.streamer = Some(streamer);
        self.menu_sky = false;
        self.atmosphere_cache = None;
        self.start = Instant::now();
        self.last_report = Instant::now();
        self.last_frame = None;
        self.clock_elapsed_us = 0;
        println!("[app] ventana {}x{} lista", sz.width, sz.height);
        self.world_close_failed = false;
        self.building_title();
    }

    /// Cierre común de un frame: informe periódico y topes de la corrida. Lo comparten el
    /// juego y la pantalla de inicio, para que `--frames` y `--sim-ticks` funcionen igual.
    fn end_frame(&mut self, event_loop: &ActiveEventLoop) {
        if self.last_report.elapsed().as_secs_f32() >= 1.0 {
            let report = self.report();
            if let Some(output) = &self.report_output {
                if !report.is_empty() {
                    output.submit(report);
                }
            }
        }
        if let Some(max) = self.args.max_frames {
            if self.frames >= max {
                event_loop.exit();
            }
        }
        if let Some(max) = self.args.max_ticks {
            let ticks = self
                .streamer
                .as_ref()
                .and_then(|streamer| streamer.sim_report())
                .map_or(0, |report| report.tick + 1);
            if ticks >= max {
                event_loop.exit();
            }
        }
    }
}

impl App {
    /// Monta la sesión (menú o mundo) sobre una ventana ya existente.
    ///
    /// La usan el arranque y las transiciones en proceso (JG-13): no crea ventana.
    fn setup_session(&mut self, event_loop: &ActiveEventLoop, window: Arc<Window>) {
        let sz0 = window.inner_size();
        // Pantalla de inicio: la sesión no tiene mundo, así que no hay streamer, ni jugador,
        // ni partida. Solo se monta la ventana y el backend que dibuja el cielo.
        if self.menu_session {
            self.resume_menu(event_loop, window, (sz0.width, sz0.height));
            return;
        }
        // F7-P4/P6: la ruta iluminada con luces dinámicas es la de serie desde JG-11,
        // porque la antorcha de mano se enciende por selección. Sin antorcha no se sube
        // ninguna luz; --lights sigue añadiendo las de estrés y --hand-light las fuerza.
        let dynamic_path = true;
        let atmosphere_config = if self.args.atmosphere {
            match atmosphere_config(&self.args) {
                Ok(config) => Some(config),
                Err(error) => {
                    eprintln!("[app] atmósfera: {error}");
                    self.initialization_failed = true;
                    event_loop.exit();
                    return;
                }
            }
        } else {
            None
        };
        let backend_result = match (dynamic_path, atmosphere_config) {
            (dynamic, Some(atmosphere)) if self.horizon.is_some() => {
                let lights = dynamic.then_some(vx_render::lights::LightsConfig {
                    per_section: self.args.lights_per_section,
                    hysteresis: 0.20,
                });
                // El horizonte pinta las bandas de roca con la tabla de estratos del
                // mundo: los mismos materiales que el terreno cercano y el anillo x4.
                let strata = vx_core::gen::strata::strata_for(self.args.kind, self.args.seed);
                vx_render_wgpu::WgpuBackend::new_with_horizon_batched(
                    window.clone(),
                    [sz0.width, sz0.height],
                    &self.args.textures,
                    lights,
                    atmosphere,
                    self.args.light_occlusion,
                    strata.as_ref(),
                )
            }
            (true, atmosphere) if self.args.light_occlusion => {
                let config = vx_render::lights::LightsConfig {
                    per_section: self.args.lights_per_section,
                    hysteresis: 0.20,
                };
                vx_render_wgpu::WgpuBackend::new_with_textures_lit_lights_occlusion(
                    window.clone(),
                    sz0.width,
                    sz0.height,
                    &self.args.textures,
                    config,
                    atmosphere,
                )
            }
            (true, Some(atmosphere)) => {
                let config = vx_render::lights::LightsConfig {
                    per_section: self.args.lights_per_section,
                    hysteresis: 0.20,
                };
                vx_render_wgpu::WgpuBackend::new_with_textures_lit_lights_atmosphere(
                    window.clone(),
                    sz0.width,
                    sz0.height,
                    &self.args.textures,
                    config,
                    atmosphere,
                )
            }
            (true, None) => {
                let config = vx_render::lights::LightsConfig {
                    per_section: self.args.lights_per_section,
                    hysteresis: 0.20,
                };
                vx_render_wgpu::WgpuBackend::new_with_textures_lit_lights(
                    window.clone(),
                    sz0.width,
                    sz0.height,
                    &self.args.textures,
                    config,
                )
            }
            (false, Some(atmosphere)) => {
                vx_render_wgpu::WgpuBackend::new_with_textures_lit_atmosphere(
                    window.clone(),
                    sz0.width,
                    sz0.height,
                    &self.args.textures,
                    atmosphere,
                )
            }
            (false, None) if self.args.skylight => {
                vx_render_wgpu::WgpuBackend::new_with_textures_lit(
                    window.clone(),
                    sz0.width,
                    sz0.height,
                    &self.args.textures,
                )
            }
            (false, None) => vx_render_wgpu::WgpuBackend::new_with_textures(
                window.clone(),
                sz0.width,
                sz0.height,
                &self.args.textures,
            ),
        };
        let mut backend: Box<dyn RenderBackend> = match backend_result {
            Ok(b) => Box::new(b),
            Err(e) => {
                eprintln!("[app] backend: {e}");
                self.initialization_failed = true;
                event_loop.exit();
                return;
            }
        };
        let horizon_stats = backend.horizon_stats();
        self.depth = horizon_stats.map_or(vx_render::horizon::Depth::Standard, |stats| stats.depth);
        if let (Some(horizon), Some(stats)) = (self.horizon.as_mut(), horizon_stats) {
            if stats.depth == vx_render::horizon::Depth::Standard {
                horizon.limit_for_standard_depth(&mut self.args);
                eprintln!(
                    "[lod] GL sin glClipControl en wgpu: Z estándar, horizonte hasta {} bloques",
                    horizon.radius
                );
                if horizon.use_default_view {
                    if let Err(error) = atmosphere_config_for_step(&self.args, self.fog_step)
                        .and_then(|config| {
                            backend
                                .set_atmosphere(config)
                                .map_err(|error| error.to_string())
                        })
                    {
                        eprintln!("[lod] niebla del horizonte: {error}");
                        self.initialization_failed = true;
                        event_loop.exit();
                        return;
                    }
                }
            }
        }
        let sz = window.inner_size();
        backend.resize(sz.width, sz.height);
        apply_emissive(backend.as_mut(), &self.args);

        self.viewport = (sz.width, sz.height);
        self.window = Some(window);
        self.backend = Some(backend);
        self.atmosphere_cache = None;
        self.start = Instant::now();
        self.last_report = Instant::now();

        if self.river_bake.is_some() {
            match self.poll_river_bake(event_loop) {
                RiverPoll::Pending => {
                    self.menu_sky = self.args.atmosphere;
                    self.screen = Some(Screen::LoadingRivers);
                    self.rebuild_menu();
                    if let Some(w) = &self.window {
                        w.set_title("Voxelcraft · preparando ríos...");
                    }
                    return;
                }
                RiverPoll::Ready => {}
                RiverPoll::Aborted => return,
            }
        }
        self.finish_world_setup(event_loop);
    }

    /// Desmonta el mundo actual sin cerrar la ventana ni el proceso.
    ///
    /// Guarda el jugador por la ruta de JG-5, finaliza el guardado y los trabajadores del
    /// streamer y, si `keep_hydro`, conserva la red de ríos ya preparada para reabrir el
    /// mismo mundo. La GPU se suelta aquí: el siguiente montaje crea su backend.
    fn leave_world(
        &mut self,
        keep_hydro: bool,
        keep_edits: bool,
    ) -> Result<Option<(Vec<u8>, vx_core::world::WorldKey)>, ()> {
        if self.world_close_failed {
            self.hotbar_message(
                "El cierre del mundo falló antes: reinicia el juego antes de salir.",
            );
            return Err(());
        }
        let close = self.streamer.as_mut().map(Streamer::finish_saving);
        if let Some(Err(error)) = close {
            let retryable = self.streamer.as_ref().is_some_and(Streamer::save_pending);
            if retryable {
                self.hotbar_message(format!(
                    "No se pudo cerrar el guardado del mundo: {error}. Reintenta la salida."
                ));
            } else {
                self.world_close_failed = true;
                self.hotbar_message(format!(
                    "Cierre del mundo incompleto: {error}. El mundo sigue abierto; no se guardarán cambios nuevos."
                ));
            }
            return Err(());
        }
        // El cierre del mundo puede drenar confirmaciones de la autoridad: la barra se
        // resuelve y se guarda DESPUÉS, una sola vez.
        self.flush_pending_edits();
        let player_error = match (self.args.save_dir.clone(), self.play.as_ref()) {
            (Some(dir), Some(play)) => {
                let clock = player_save::SavedClock::from_clock(&self.clock);
                player_save::save_with_machines(&dir, play, &self.hotbar, clock, &self.machines)
                    .err()
            }
            _ => None,
        };
        if let Some(error) = player_error {
            self.player_save_pending = true;
            self.hotbar_message(format!(
                "No se pudo guardar jugador.txt: {error}. Reintenta la salida antes de editar."
            ));
            return Err(());
        }
        self.player_save_pending = false;
        // Mundo sin partida en disco: sus ediciones viajan en memoria al reabrir el mismo
        // mundo. Con guardado no hace falta: ya están en la región.
        let carried = if keep_edits {
            self.streamer.as_ref().map(|streamer| {
                let world = streamer.world_key();
                (
                    streamer.export_confirmed_edit_log(world, streamer.game_tick()),
                    world,
                )
            })
        } else {
            None
        };
        self.streamer = None;
        if !keep_edits {
            self.machines = machines::Machines::default();
        }
        self.save_io = None;
        if let Some(task) = self.river_bake.take() {
            task.handle.cancel();
        }
        if !keep_hydro {
            self.hydro = None;
            self.rivers = None;
        }
        self.backend = None;
        self.atmosphere_cache = None;
        self.play = None;
        self.horizon = None;
        self.pending_edits.clear();
        self.hotbar_notice = None;
        self.biome_fog = None;
        self.biome_fog_tick = None;
        self.weather = None;
        self.audio.weather(0.0, 0.0, 0.0, 0.0);
        self.local_weather = weather::LocalWeather::default();
        self.hud_biome = None;
        self.render_hud_lines.clear();
        self.mem_peak = None;
        self.max_lod_uncovered = 0;
        self.screen = None;
        self.notice = None;
        self.menu_session = false;
        self.from_menu = false;
        self.initialization_failed = false;
        self.last_frame = None;
        self.look = Vec3::new(0.0, 0.0, -1.0);
        self.last_camera = Camera::default();
        self.console.close();
        self.console.clear_input();
        Ok(carried)
    }

    /// Prepara la transición: interpreta `argv`, guarda/desmonta lo anterior y deja
    /// `self` con los argumentos y recursos de la sesión destino.
    ///
    /// No toca ventana ni backend; así las pruebas headless pueden comprobar el estado y
    /// la separación de recursos sin GPU ni bucle de eventos.
    fn prepare_transition(&mut self, argv: Vec<String>) -> PreparedTransition {
        let full: Vec<String> = std::iter::once(String::from("vx-game"))
            .chain(argv.iter().cloned())
            .collect();
        let settings_path = settings::Settings::path_for(save_dir_from_argv(&argv).as_deref());
        let mut warn = |message: &str| eprintln!("[ajustes] {message}");
        let settings = settings::Settings::load(&settings_path, &mut warn);
        let requested_creative = creative_flag(&argv);
        let (args, horizon) = parse_args_with(full, &settings);
        let same_world = self.streamer.is_some()
            && self.args.save_dir == args.save_dir
            && self.args.kind == args.kind
            && self.args.seed == args.seed
            && self.args.rivers == args.rivers
            && self.args.creative == args.creative;

        // JG-12: comprueba el destino ANTES de desmontar la sesión actual. Un mundo de otra
        // versión, de otro modo o dañado no puede costar el mundo que ya está abierto.
        if let Some(dir) = &args.save_dir {
            if let Err(compat) = worlds::validate_save_dir_meta(dir)
                .and_then(|()| worlds::validate_save_dir_creative(dir, requested_creative))
            {
                let name = world_display_name(dir);
                let message = compat
                    .message(&name)
                    .unwrap_or_else(|| format!("No se puede abrir «{name}»."));
                eprintln!("[save] {message}");
                if self.streamer.is_some() || self.play.is_some() {
                    self.hotbar_message(message);
                    return PreparedTransition {
                        target: TransitionTarget::Aborted,
                        carried_hotbar: None,
                        carried_edits: None,
                    };
                }
                self.startup_notice = Some(message);
                self.menu_session = true;
                self.from_menu = false;
                self.horizon = None;
                return PreparedTransition {
                    target: TransitionTarget::Menu,
                    carried_hotbar: None,
                    carried_edits: None,
                };
            }
        }

        println!(
            "[app] transición en proceso: {}",
            if same_world {
                "mismo mundo"
            } else if start_menu(&argv) {
                "al inicio"
            } else {
                "otro mundo"
            }
        );

        let carried_edits =
            match self.leave_world(same_world, same_world && self.args.save_dir.is_none()) {
                Ok(edits) => edits,
                Err(()) => {
                    return PreparedTransition {
                        target: TransitionTarget::Aborted,
                        carried_hotbar: None,
                        carried_edits: None,
                    }
                }
            };
        // La barra se toma DESPUÉS del cierre: `finish_saving` pudo drenar
        // confirmaciones y `flush_pending_edits` ya las resolvió.
        let carried_hotbar = same_world.then(|| self.hotbar.clone());
        self.session_argv = argv.clone();
        self.settings = settings;
        self.settings_path = settings_path;
        self.args = args;
        self.horizon = horizon;
        self.menu_session = start_menu(&argv);
        self.from_menu = from_menu(&argv);
        self.startup_notice = menu_error_from_argv(&argv);
        self.fog_step = initial_fog_step(&self.args);
        self.fov_deg = self.args.fov.unwrap_or(settings::DEFAULT_FOV);
        self.sensitivity = self
            .args
            .sensitivity
            .unwrap_or(settings::DEFAULT_SENSITIVITY);
        self.live_tier = self.args.lights_per_section;
        match clock_from_args(&self.args) {
            Ok(clock) => self.clock = clock,
            Err(error) => eprintln!("[app] --time-speed: {error}"),
        }
        self.clock_elapsed_us = 0;
        match scene_lights_for(&self.args) {
            Ok(scene) => self.scene_lights = Some(scene),
            Err(error) => eprintln!("[lights] configuración: {error}"),
        }

        if self.menu_session {
            self.horizon = None;
            return PreparedTransition {
                target: TransitionTarget::Menu,
                carried_hotbar,
                carried_edits,
            };
        }
        match open_world_save(&self.args, requested_creative) {
            Ok(io) => self.save_io = io,
            Err(compat) => {
                let name = self
                    .args
                    .save_dir
                    .as_deref()
                    .map_or_else(|| String::from("mundo"), world_display_name);
                let message = compat
                    .message(&name)
                    .unwrap_or_else(|| format!("No se puede abrir «{name}»."));
                eprintln!("[save] {message}");
                self.startup_notice = Some(message);
                self.menu_session = true;
                self.from_menu = false;
                self.horizon = None;
                return PreparedTransition {
                    target: TransitionTarget::Menu,
                    carried_hotbar,
                    carried_edits: None,
                };
            }
        }
        self.river_bake = if self.args.rivers && self.hydro.is_none() {
            Some(RiverBakeTask::start(
                resolve_rivers_cache_dir(&self.args),
                self.args.kind,
                self.args.seed,
            ))
        } else {
            None
        };
        PreparedTransition {
            target: TransitionTarget::World,
            carried_hotbar,
            carried_edits,
        }
    }

    /// Aplica la transición sobre la ventana actual: sin crear proceso ni ventana.
    fn apply_transition(&mut self, event_loop: &ActiveEventLoop, argv: Vec<String>) {
        let started = Instant::now();
        let prepared = self.prepare_transition(argv);
        let Some(window) = self.window.clone() else {
            return;
        };
        let size = (window.inner_size().width, window.inner_size().height);
        match prepared.target {
            TransitionTarget::Menu => self.resume_menu(event_loop, window, size),
            TransitionTarget::World => {
                self.carried_edits = prepared.carried_edits;
                self.setup_session(event_loop, window);
                if let Some(bar) = prepared.carried_hotbar {
                    self.hotbar = bar;
                    self.build_tool.sync_from_hotbar(&self.hotbar);
                }
            }
            TransitionTarget::Aborted => {}
        }
        println!(
            "[app] transición aplicada en {:.1} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }

    /// Vuelve a la pantalla de inicio en proceso, con un aviso opcional.
    fn return_to_menu(&mut self, event_loop: &ActiveEventLoop, notice: Option<String>) {
        let Some(window) = self.window.clone() else {
            return;
        };
        if self.leave_world(false, false).is_err() {
            return;
        }
        self.menu_session = true;
        self.from_menu = false;
        self.startup_notice = notice;
        self.screen = None;
        self.resume_menu(
            event_loop,
            window.clone(),
            (window.inner_size().width, window.inner_size().height),
        );
    }

    /// Consume un reinicio pendiente como transición en proceso.
    ///
    /// Devuelve `true` si había algo que aplicar; `false` deja al llamante decidir si
    /// cierra el bucle (salir del juego de verdad).
    fn transition_if_requested(&mut self, event_loop: &ActiveEventLoop) -> bool {
        match self.relaunch.take() {
            Some(argv) => {
                self.apply_transition(event_loop, argv);
                true
            }
            None => false,
        }
    }

    /// Despacha una tecla física de juego y devuelve `true` si la consumió.
    ///
    /// Con el Cincel seleccionado, X cambia el tamaño en el eje X y R rota la pieza.
    /// Con cualquier otro objeto o una ranura vacía, X mantenida activa el paso lento y R
    /// usa el mecanismo señalado. Las repeticiones no cambian el tamaño, no rotan y no
    /// activan el paso lento, y soltar X siempre limpia el estado de movimiento.
    fn handle_game_key(&mut self, code: KeyCode, pressed: bool, repeat: bool) -> bool {
        let chisel = self.holding_chisel();
        match code {
            KeyCode::KeyR if pressed && !repeat => {
                if chisel {
                    self.building_key("r");
                } else {
                    self.machine_command(machines::Request::Use);
                }
                true
            }
            KeyCode::KeyR => true,
            KeyCode::KeyX if pressed && repeat => true,
            KeyCode::KeyX if pressed && chisel => {
                self.building_key("x");
                true
            }
            _ => {
                if let Some(play) = self.play.as_mut() {
                    if first_person::FirstPerson::uses(code) {
                        play.key(code, pressed, repeat);
                        return true;
                    }
                }
                false
            }
        }
    }
}

/// A dónde lleva una transición ya preparada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransitionTarget {
    /// Pantalla de inicio, sin mundo.
    Menu,
    /// Mundo cargado o en carga.
    World,
    /// No se pudo cerrar la sesión anterior: se conserva tal cual.
    Aborted,
}

/// Estado que `prepare_transition` deja listo para montar la interfaz.
struct PreparedTransition {
    target: TransitionTarget,
    /// Barra del mundo anterior cuando la transición reabre el mismo mundo.
    carried_hotbar: Option<inventory::Hotbar>,
    /// Ediciones de sesión para un mundo sin guardado en disco.
    carried_edits: Option<(Vec<u8>, vx_core::world::WorldKey)>,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(TITLE)
            .with_inner_size(LogicalSize::new(
                self.args.width as f64,
                self.args.height as f64,
            ));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("[app] ventana: {e}");
                event_loop.exit();
                return;
            }
        };
        self.setup_session(event_loop, window);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            // Con una pantalla abierta el ratón es del menú: ni captura ni edita el mundo.
            WindowEvent::MouseInput { state, button, .. } if self.screen.is_some() => {
                match (state, button) {
                    (ElementState::Pressed, MouseButton::Left) => {
                        if self.ui_press() && !self.transition_if_requested(event_loop) {
                            event_loop.exit();
                        }
                    }
                    (ElementState::Released, MouseButton::Left) => self.ui_release(),
                    _ => {}
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if self.screen.is_some() {
                    self.ui_pointer([position.x as f32, position.y as f32]);
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            // Rueda del ratón sobre una lista abierta: desplaza la ventana del menú.
            WindowEvent::MouseWheel { delta, .. } if self.screen.is_some() => {
                let rows = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y.round() as isize,
                    // Los paneles táctiles dan píxeles: 32 px equivalen a una fila.
                    MouseScrollDelta::PixelDelta(position) => (position.y / 32.0).round() as isize,
                };
                if rows != 0 {
                    if self.screen == Some(Screen::Creative) {
                        self.creative.turn(if rows > 0 { -1 } else { 1 });
                    } else {
                        self.menu.scroll_by(rows, self.viewport);
                    }
                }
            }
            // Rueda del ratón en el mundo: recorre las 10 ranuras de la barra rápida.
            WindowEvent::MouseWheel { delta, .. }
                if !self.console.is_open()
                    && self.play.as_ref().is_some_and(|play| play.captured) =>
            {
                let steps = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -y.round() as i32,
                    MouseScrollDelta::PixelDelta(position) => -(position.y / 32.0).round() as i32,
                };
                if steps != 0 {
                    self.hotbar_scroll(steps);
                }
            }
            // Con la consola abierta el ratón no hace nada (ni captura ni edita).
            WindowEvent::MouseInput { .. } if self.console.is_open() => {}
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } if self.play.as_ref().is_some_and(|play| !play.captured) => {
                self.set_capture(true);
            }
            WindowEvent::Focused(false) => self.set_capture(false),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => self.break_selected("clic izq."),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => self.place_selected("clic der."),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Middle,
                ..
            } => self.pick_selected("clic central"),
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(b) = self.backend.as_mut() {
                    b.resize(size.width, size.height);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                // La consola abierta se queda con todo el teclado.
                if self.console.is_open() {
                    if event.state.is_pressed() {
                        self.console_key(&event);
                    }
                    if self.relaunch.is_some() {
                        self.transition_if_requested(event_loop);
                    }
                    return;
                }
                // Con la pausa o los ajustes abiertos el teclado es del menú y la consola
                // no se abre.
                if self.screen.is_some() {
                    if self.ui_key(&event) && !self.transition_if_requested(event_loop) {
                        event_loop.exit();
                    }
                    return;
                }
                if event.state.is_pressed() && !event.repeat {
                    if event.physical_key == PhysicalKey::Code(KeyCode::F3) {
                        self.hud.debug = !self.hud.debug;
                        return;
                    }
                    if let PhysicalKey::Code(code) = event.physical_key {
                        if code == KeyCode::KeyI && self.args.creative {
                            self.open_creative();
                            return;
                        }
                        if code == KeyCode::KeyE {
                            self.greet();
                            return;
                        }
                        if self.wardrobe_key(code) {
                            return;
                        }
                        if let Some(digit) = building::hotbar_digit_key(code) {
                            self.select_hotbar_key(digit);
                            return;
                        }
                    }
                    if let Key::Character(key) = &event.logical_key {
                        let key = key.as_str();
                        if key.eq_ignore_ascii_case("t") || key == "/" {
                            self.open_console(key == "/");
                            return;
                        }
                    }
                }
                if let PhysicalKey::Code(code) = event.physical_key {
                    if self.handle_game_key(code, event.state.is_pressed(), event.repeat) {
                        return;
                    }
                }
                if event.state.is_pressed() {
                    match event.logical_key {
                        // Esc abre el menú de pausa (que suelta el ratón); el juego se cierra
                        // desde «Guardar y salir» o con la cruz de la ventana.
                        Key::Named(NamedKey::Escape) => self.open_pause(),
                        Key::Character(key)
                            if !event.repeat
                                && key.as_str().eq_ignore_ascii_case("n")
                                && self.args.atmosphere =>
                        {
                            self.cycle_fog();
                        }
                        Key::Character(key)
                            if !event.repeat && key.as_str() == "u" && self.args.water =>
                        {
                            self.pour_selected("tecla U");
                        }
                        Key::Character(key) if !event.repeat => self.building_key(key.as_str()),
                        _ => {}
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                let frame_started = Instant::now();
                let t = self.start.elapsed().as_secs_f32();
                let (w, h) = match self.backend.as_ref() {
                    Some(b) => b.size(),
                    None => return,
                };
                self.viewport = (w, h);
                // Confirmaciones que dejó la autoridad en el frame anterior: la barra
                // aplica o descarta sus cambios pendientes antes de dibujar este frame.
                self.flush_pending_edits();
                // La antorcha de mano depende de la ranura activa; se decide antes de
                // tomar prestados el backend y el streamer del frame.
                let hand = self.hand_light_active();
                let tool = self.holding_chisel();
                let aspect = w as f32 / h.max(1) as f32;
                let far = camera_far(self.args.view_radius);
                let dt = self
                    .last_frame
                    .map_or(0.0, |last| frame_started.duration_since(last).as_secs_f64());
                self.last_frame = Some(frame_started);
                let elapsed_us =
                    u64::try_from(self.start.elapsed().as_micros()).unwrap_or(u64::MAX);
                self.clock.advance(std::time::Duration::from_micros(
                    elapsed_us.saturating_sub(self.clock_elapsed_us),
                ));
                self.clock_elapsed_us = elapsed_us;
                if dt > 0.0 {
                    let fps = (1.0 / dt) as f32;
                    self.fps = if self.fps > 0.0 {
                        self.fps + (fps - self.fps) * 0.05
                    } else {
                        fps
                    };
                }
                // Pantalla de inicio: no hay jugador ni mundo que simular; solo el cielo y
                // el menú. El cierre del frame (`--frames`, informes) es el mismo.
                if self.menu_session {
                    self.draw_menu_frame(event_loop, w, h, aspect, t);
                    self.end_frame(event_loop);
                    return;
                }
                if self.river_bake.is_some() {
                    match self.poll_river_bake(event_loop) {
                        RiverPoll::Pending => {
                            self.draw_loading_frame(event_loop, w, h, aspect, t);
                        }
                        RiverPoll::Ready => {
                            self.finish_world_setup(event_loop);
                        }
                        RiverPoll::Aborted => {}
                    }
                    return;
                }
                let (cam, look) = {
                    let Some(play) = self.play.as_mut() else {
                        return;
                    };
                    // Con una pantalla abierta el mundo sigue simulándose (streaming, agua,
                    // nubes y reloj), pero el jugador no da un paso ni recibe entrada.
                    if self.screen.is_none() {
                        if let Some(streamer) = self.streamer.as_mut() {
                            if let Some(avatar) = &mut self.avatar {
                                avatar.simulate(play, streamer, dt);
                            }
                            self.machines.prepare_demo(streamer, play);
                            if !self.machines.drive(play, streamer) {
                                play.update(dt, streamer);
                            }
                        }
                    }
                    if let Some(terrain) = self.streamer.as_ref() {
                        let ray = play.view_ray();
                        let corner = (1.
                            + (aspect * aspect + 1.)
                                * (self.fov_deg.to_radians() * 0.5).tan().powi(2))
                        .sqrt();
                        play.perspective.follow(
                            terrain,
                            ray,
                            play.player.body_height() as f32,
                            corner,
                            camera_near(self.depth),
                            dt as f32,
                        );
                        play.aim_distance = if play.perspective.offset != Vec3::ZERO {
                            terrain
                                .select_shape_within(ray.0, ray.1, building::REACH_BLOCKS)
                                .map_or(building::REACH_BLOCKS as f32, |hit| hit.distance as f32)
                        } else {
                            1.
                        };
                    }
                    player_camera(play, aspect, far, self.depth, self.fov_deg)
                };
                self.last_camera = cam;
                self.look = look;

                if let (Some(backend), Some(streamer)) =
                    (self.backend.as_mut(), self.streamer.as_mut())
                {
                    let stream_started = Instant::now();
                    // F8-P4.4: el «ahora» del reloj de reserva (solo se usa sin hilo
                    // `vx-sim`; con `--save-dir` el hilo existe y manda su tick).
                    streamer.set_game_elapsed_us(
                        self.start.elapsed().as_micros().min(u128::from(u64::MAX)) as u64,
                    );
                    if self.args.save_dir.is_some() {
                        // D-8: tiempo de juego, no reloj de pared. El tick lo publica el
                        // hilo `vx-sim`; `set_save_elapsed_ticks` lo suma al reloj guardado.
                        streamer.set_save_elapsed_ticks(streamer.game_tick());
                    }
                    if !self.args.no_view_priority {
                        streamer.set_view_direction(camera_forward(&cam, look).to_array());
                    }
                    if let Some(play) = self.play.as_ref() {
                        streamer.behavior_player(play.player.pos);
                    }
                    streamer.update(
                        backend.as_mut(),
                        cam.eye,
                        self.args.dispatch,
                        self.args.results,
                    );
                    if let Err(error) = streamer.sync_light_occlusion(backend.as_mut(), cam.eye) {
                        eprintln!("[occlusion] no se pudo subir el volumen: {error}");
                    }
                    let stream_ms = stream_started.elapsed().as_secs_f32() * 1000.0;
                    let near = self
                        .play
                        .as_ref()
                        .map_or(camera_near(self.depth), |play| play.perspective.near);
                    backend.set_camera(self.depth.perspective(cam, near, far));
                    streamer.sync_rabbits(backend.as_mut(), &cam);
                    if let (Some(avatar), Some(play)) = (&mut self.avatar, &self.play) {
                        if !self.world_close_failed && !self.player_save_pending {
                            self.machines.tick(streamer, play);
                        }
                        avatar.render(
                            backend.as_mut(),
                            streamer,
                            play,
                            avatar::Frame {
                                machines: self.machines.render(&cam),
                                dt: if self.screen.is_none() { dt as f32 } else { 0. },
                                camera: &cam,
                                screen_height: h,
                                tool,
                            },
                        );
                    }
                    let fog_changed = if biome_fog_enabled(&self.args) {
                        let dt = self
                            .biome_fog_tick
                            .map_or(0.0, |tick| frame_started.duration_since(tick).as_secs_f32());
                        self.biome_fog_tick = Some(frame_started);
                        let state = self.biome_fog.get_or_insert_with(|| {
                            biome_fog::BiomeFogState::new(self.args.kind, self.args.seed, cam.eye)
                        });
                        state.update(cam.eye, dt).is_some()
                    } else {
                        false
                    };
                    if streamer.water_enabled() {
                        // Cámara dentro de una celda de agua → preset subacuática.
                        let cell = cam.eye.map(|c| c.floor() as i32);
                        backend.set_underwater(streamer.water_at(cell) != 0);
                    }
                    if let Some(scene) = self.scene_lights.as_mut() {
                        // La lista del frame sustituye a la anterior: sin antorcha, su luz
                        // desaparece del backend en el mismo envío.
                        scene.set_hand(hand);
                        let lights = scene.update(self.frames, &cam, look);
                        if let Err(error) = backend.set_dynamic_lights(lights) {
                            eprintln!("[lights] no se pudieron subir las luces: {error}");
                        }
                    }
                    let forecast = self.weather.as_ref().and_then(|wind| {
                        self.local_weather
                            .update(&self.args, streamer, cam.eye, wind)
                    });
                    if self.args.kind == WorldKind::VerticalBiomes {
                        let bolt = self.local_weather.effects.update(
                            forecast,
                            streamer,
                            cam.eye,
                            camera_forward(&cam, look),
                            &mut self.audio,
                        );
                        backend.set_lightning(bolt);
                    }
                    let cycle = day_night_enabled(&self.args);
                    let sky = cycle.then(|| self.clock.sky_state());
                    let (cloud_light, rain_light) = AtmosphereFrame {
                        enabled: self.args.atmosphere,
                        cycle,
                        sky,
                        fog_changed,
                        forecast,
                        eye_y: cam.eye[1],
                    }
                    .sync(
                        &mut self.atmosphere_cache,
                        || {
                            let fog = self
                                .biome_fog
                                .as_ref()
                                .filter(|_| biome_fog_enabled(&self.args));
                            atmosphere_config_for_step(&self.args, self.fog_step)
                                .map(|config| with_biome_fog(&self.args, config, fog))
                        },
                        |config| backend.set_atmosphere(config),
                    );
                    if let Some(weather) = self.weather.as_ref() {
                        let mut frame = cloud_frame(
                            weather,
                            self.start.elapsed(),
                            far,
                            cam.eye,
                            self.args.cloud_coverage,
                            cloud_light,
                        );
                        if let Some(view) = forecast {
                            frame.coverage = view.coverage();
                            frame.offsets = weather.layer_offsets_uv(view.tick, view.alpha);
                            let rain = view.precipitation(
                                &mut self.local_weather.roofs,
                                streamer,
                                cam.eye,
                                rain_light,
                            );
                            backend.set_weather(view.clouds(), rain);
                        } else if self.args.kind == WorldKind::VerticalBiomes {
                            backend.set_weather(Default::default(), None);
                        }
                        if self.args.kind == WorldKind::VerticalBiomes {
                            let (map, cover) = self
                                .local_weather
                                .layers(&self.args, forecast, streamer, cam.eye, rain_light);
                            backend.set_front_map(map);
                            backend.set_snow_cover(cover);
                        }
                        if let Err(error) = backend.set_clouds(frame) {
                            eprintln!("[clouds] {error}");
                        }
                    }
                    if self.screen == Some(Screen::Creative) {
                        if let Some(vertices) =
                            self.creative
                                .update((w, h), &self.hotbar, streamer.save_error())
                        {
                            if let Err(error) = backend.set_overlay(vertices) {
                                eprintln!("[inventario] {error}");
                            }
                        }
                    } else if let Some(play) = self.play.as_ref() {
                        let lines = if self.hud.visible && self.hud.debug {
                            let column = play.block_xz();
                            let biome = match self.hud_biome {
                                Some((at, biome)) if at == column => Some(biome),
                                _ => {
                                    let biome =
                                        surface_biome_at(self.args.kind, self.args.seed, column);
                                    self.hud_biome = biome.map(|biome| (column, biome));
                                    biome
                                }
                            };
                            let mut lines =
                                hud_lines(play, &self.args, &self.clock, self.fps, biome);
                            if let Some(view) = forecast {
                                lines.insert(lines.len() - 1, view.description());
                            }
                            let rings = streamer.lod_rings_radii().or_else(|| {
                                self.args
                                    .lod_volumetric
                                    .then(|| self.lod_mode.resolve_radii(self.args.radius))
                            });
                            if let Some(lod_line) = lod_hud_line(
                                self.args.radius,
                                rings,
                                self.horizon.map(|h| h.radius),
                                self.args.view_radius,
                            ) {
                                let insert_at = lines.len().saturating_sub(1);
                                lines.insert(insert_at, lod_line);
                            }
                            let insert_at = lines.len().saturating_sub(1);
                            lines.splice(
                                insert_at..insert_at,
                                self.render_hud_lines.iter().cloned(),
                            );
                            lines
                        } else {
                            Vec::new()
                        };
                        // Con una pantalla abierta, el menú se dibuja encima del HUD, sobre
                        // el velo oscuro que trae el propio menú.
                        let menu = self.screen.map(|_| &self.menu);
                        let save_warning = streamer.save_error();
                        let notice = self
                            .hotbar_notice
                            .as_ref()
                            .filter(|(_, at)| at.elapsed() < std::time::Duration::from_secs(4))
                            .map(|(message, _)| message.as_str());
                        let machine_hint =
                            if notice.is_none() && self.hud.visible && self.screen.is_none() {
                                self.machines.hint(play, streamer, tool)
                            } else {
                                None
                            };
                        let vertices = self.hud.build_with(
                            (w, h),
                            play.captured,
                            &lines,
                            Some(&self.console),
                            menu,
                            hud::HudExtras {
                                save_warning,
                                hotbar: Some(&self.hotbar),
                                creative: self.args.creative,
                                notice: notice.or(machine_hint.as_deref()),
                            },
                        );
                        if let Err(error) = backend.set_overlay(vertices) {
                            eprintln!("[hud] {error}");
                        }
                    }
                    match backend.render(t) {
                        Ok(stats) => {
                            if stats.presented {
                                let presented = Instant::now();
                                let previous = self
                                    .last_presented
                                    .replace(presented)
                                    .unwrap_or(frame_started);
                                let frame_ms =
                                    presented.duration_since(previous).as_secs_f32() * 1000.0;
                                self.frame_stats.push(frame_ms);
                                self.stream_stats.push(stream_ms);
                                self.render_stats.push(stats.render_ms);
                                if streamer.benchmark_frame(frame_ms, stats.render_ms) {
                                    event_loop.exit();
                                }
                                self.encode_stats.push(stats.encode_submit_ms);
                                self.terrain_culling_stats.push(stats.terrain_culling_us);
                                self.frames += 1;
                                self.last = stats;
                                // Una sola línea al arrancar: capacidad de textura y memoria
                                // de geometría residente con el streaming aún vacío.
                                if self.frames == 1 {
                                    println!(
                                        "[mem] geometria residente VB {} B + IB {} B = {} B en {} secciones | visibles VB {} B + IB {} B | textura {} B reservados / {} B utiles",
                                        stats.vb_bytes,
                                        stats.ib_bytes,
                                        stats.vb_bytes + stats.ib_bytes,
                                        stats.draws_total,
                                        stats.vb_bytes_visible,
                                        stats.ib_bytes_visible,
                                        stats.tex_bytes,
                                        stats.tex_useful_bytes
                                    );
                                }
                                if let Some(ms) = stats.gpu_ms {
                                    self.gpu_stats.push(ms);
                                }
                                if let Some(ms) = stats.gpu_clouds_ms {
                                    self.gpu_clouds_stats.push(ms);
                                }
                                if let Some(passes) = stats.gpu_clouds_passes_ms {
                                    for (window, ms) in
                                        self.gpu_clouds_pass_stats.iter_mut().zip(passes)
                                    {
                                        window.push(ms);
                                    }
                                }
                            }
                        }
                        Err(RenderError::SurfaceOutdated) => {}
                        Err(e) => {
                            eprintln!("[render] {e}");
                            event_loop.exit();
                            return;
                        }
                    }
                }
                self.end_frame(event_loop);
            }
            _ => {}
        }
    }

    fn device_event(&mut self, _e: &ActiveEventLoop, _id: DeviceId, event: DeviceEvent) {
        if let (Some(play), DeviceEvent::MouseMotion { delta }) = (self.play.as_mut(), event) {
            play.mouse(delta.0, delta.1);
        }
    }

    fn about_to_wait(&mut self, _e: &ActiveEventLoop) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }
}

/// Nombre con el que se habla de un mundo en un error de apertura: el de su carpeta.
fn world_display_name(save_dir: &std::path::Path) -> String {
    save_dir.file_name().map_or_else(
        || save_dir.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Persiste `mundo.txt` con `modo = creativo` cuando una carpeta nueva se abre por CLI con
/// `--creativo`, para que reabrirla solo con `--save-dir` conserve su modo creativo.
fn ensure_creative_meta(path: &std::path::Path, args: &Args) -> Result<(), worlds::Compat> {
    if !args.creative {
        return Ok(());
    }
    let meta_path = path.join(worlds::META_NAME);
    if meta_path.exists() {
        return Ok(());
    }
    let Some(kind) = worlds::WorldType::from_engine_kind(args.kind) else {
        return Ok(());
    };
    let meta = worlds::WorldMeta::new(world_display_name(path), args.seed, kind, args.rivers)
        .with_mode(worlds::WorldMode::Creative);
    atomic_write::write(&meta_path, meta.to_text().as_bytes()).map_err(|error| {
        worlds::Compat::Damaged(format!(
            "no se pudo escribir {}: {error}",
            meta_path.display()
        ))
    })
}

/// Abre el guardado del mundo de `args` (si tiene `--save-dir`), validando antes sus metadatos
/// y evitando que `--creativo` contamine un mundo clásico existente.
///
/// Es la misma puerta que usa el arranque y las transiciones en proceso: un mundo de otra
/// versión, de otro modo o dañado se rechaza antes de crear ventana, streamer o segundo guardador.
fn open_world_save(
    args: &Args,
    requested_creative: bool,
) -> Result<Option<vx_core::save::io::IoWorker>, worlds::Compat> {
    let Some(path) = &args.save_dir else {
        return Ok(None);
    };
    worlds::validate_save_dir_meta(path)?;
    worlds::validate_save_dir_creative(path, requested_creative)?;
    let world = world_key_for_args(args);
    let io = vx_core::save::io::IoWorker::open(path.clone(), world).map_err(|error| {
        eprintln!("[save] detalle: {error}");
        worlds::compat_from_open_error(&error)
    })?;
    ensure_creative_meta(path, args)?;
    Ok(Some(io))
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    if argv.iter().any(|arg| arg == "--bench-maquinas") {
        if let Err(e) = machines::benchmark::run() {
            eprintln!("[F11] {e}");
            std::process::exit(1);
        }
        return;
    }
    // Configuración efectiva de la sesión activa, sin el ejecutable. request_relaunch la
    // reutiliza en vez de volver a leer el argv del proceso.
    let mut session_argv: Vec<String> = argv.iter().skip(1).cloned().collect();
    // Modo de arranque: sin mundo (`--save-dir`) y sin `--no-menu` se abre la pantalla de
    // inicio; `--from-menu` lo pone el menú al abrir un mundo y cambia el cierre de la pausa.
    let mut menu_session = start_menu(&argv);
    let mut opened_from_menu = from_menu(&argv);
    // Los ajustes se leen antes de interpretar los flags: el archivo es la base y los flags de
    // esta sesión mandan sobre él. La ruta depende de `--save-dir`, que se mira aparte porque
    // todavía no hay `Args`.
    let mut settings_path = settings::Settings::path_for(save_dir_from_argv(&argv).as_deref());
    let mut warn = |message: &str| eprintln!("[ajustes] {message}");
    let mut settings = settings::Settings::load(&settings_path, &mut warn);
    println!(
        "[ajustes] {}: {}",
        settings_path.display(),
        settings.summary()
    );
    let requested_creative = creative_flag(&argv);
    let (mut args, mut horizon) = parse_args_with(argv, &settings);
    // Se rechaza otra partida antes de crear la ventana o lanzar el horneado de ríos: la
    // identidad de la capa de terreno depende solo del tipo de mundo.
    let mut open_failure: Option<Vec<String>> = None;
    let save_io = match open_world_save(&args, requested_creative) {
        Ok(io) => io,
        Err(compat) => {
            let name = args
                .save_dir
                .as_deref()
                .map_or_else(|| String::from("mundo"), world_display_name);
            let message = compat
                .message(&name)
                .unwrap_or_else(|| format!("No se puede abrir «{name}»."));
            eprintln!("[save] {message}");
            if opened_from_menu {
                // Elegido en el menú: se vuelve al inicio con el motivo en pantalla.
                open_failure = Some(menu_error_argv(&message));
                None
            } else {
                std::process::exit(1);
            }
        }
    };
    if let Some(failure_argv) = open_failure {
        // El mundo elegido no abre: se monta la pantalla de inicio en este mismo proceso,
        // con el motivo como aviso, en vez de lanzar otro proceso.
        let mut menu_argv = vec![
            String::from("vx-game"),
            String::from("--width"),
            args.width.to_string(),
            String::from("--height"),
            args.height.to_string(),
        ];
        menu_argv.extend(failure_argv);
        if let Some(frames) = args.max_frames {
            menu_argv.extend([String::from("--frames"), frames.to_string()]);
        }
        settings_path = settings::Settings::path_for(None);
        settings = settings::Settings::load(&settings_path, &mut warn);
        session_argv = menu_argv.iter().skip(1).cloned().collect();
        (args, horizon) = parse_args_with(menu_argv, &settings);
        menu_session = true;
        opened_from_menu = false;
    }
    // Con ríos y mundo activo se lanza la carga desde caché o el
    // horneado en segundo plano sin bloquear la ventana ni la interfaz de progreso.
    let river_bake = if args.rivers && !menu_session {
        Some(RiverBakeTask::start(
            resolve_rivers_cache_dir(&args),
            args.kind,
            args.seed,
        ))
    } else {
        None
    };
    println!("=== Voxelcraft ===");
    let event_loop = match EventLoop::new() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("[app] event loop: {e}");
            std::process::exit(1);
        }
    };
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = App::new(args);
    app.session_argv = session_argv;
    app.horizon = horizon;
    app.save_io = save_io;
    app.settings = settings;
    app.settings_path = settings_path;
    app.river_bake = river_bake;
    app.menu_session = menu_session;
    app.startup_notice = menu_error_from_argv(&app.session_argv);
    app.from_menu = opened_from_menu;
    if menu_session {
        // La pantalla de inicio se abre en `resumed`, cuando ya hay ventana y backend (ahí
        // se lee `mundos/` y se montan las filas).
        app.horizon = None;
    } else if opened_from_menu {
        println!("[menu] mundo abierto desde la pantalla de inicio: la pausa vuelve al inicio");
    }
    match report_output::ReportOutput::start() {
        Ok(output) => app.report_output = Some(output),
        Err(error) => eprintln!("[stats] sin salida periódica: {error}"),
    }
    let run_result = event_loop.run_app(&mut app);
    // El cierre puede esperar; ningún frame espera a la E/S.
    if let Some(streamer) = &mut app.streamer {
        if let Err(error) = streamer.finish_saving() {
            eprintln!("[save] cierre fallido: {error}");
            app.initialization_failed = true;
        }
    }
    if let Err(e) = run_result {
        eprintln!("[app] {e}");
        std::process::exit(1);
    }
    if !app.initialization_failed {
        if let Some(dir) = app.args.save_dir.clone() {
            // Con una edición en vuelo solo se guarda lo que la autoridad ya confirmó: se
            // resuelven las confirmaciones disponibles y las reservas restantes no se escriben.
            app.flush_pending_edits();
            if let Some(play) = app.play.as_ref() {
                let clock = player_save::SavedClock::from_clock(&app.clock);
                if let Err(error) =
                    player_save::save_with_machines(&dir, play, &app.hotbar, clock, &app.machines)
                {
                    eprintln!("[save] no se pudo guardar jugador.txt: {error}");
                    app.initialization_failed = true;
                }
            }
        }
    }
    if app.world_close_failed {
        eprintln!("[save] cierre del mundo incompleto: puede haber cambios sin guardar");
        app.initialization_failed = true;
    }
    // Las transiciones de consola, ajustes y menú se aplican dentro del bucle (JG-13). Si
    // el bucle termina con una pendiente es un fallo de la ruta que la pidió: se avisa en
    // vez de lanzar otro proceso.
    if let Some(argv) = app.relaunch.take() {
        eprintln!(
            "[app] transición pendiente al cerrar; no se aplica: {}",
            argv.join(" ")
        );
    }
    if app.initialization_failed {
        std::process::exit(1);
    }
    let final_report = app.report();
    if let Some(output) = app.report_output.take() {
        output.finish();
    }
    print!("{final_report}");
    // F13-P8c: memoria lógica del mundo (spec §0, D13-8). El criterio de < 300 MB se juzga
    // con el **pico** de la corrida; el final se imprime solo como referencia.
    if let Some(last) = app.logical_memory() {
        last.print("final");
    }
    if let Some(peak) = app.mem_peak {
        peak.print("pico");
    }
    // F8-P7: los ticks ejecutados son la referencia comparable entre corridas; los frames no.
    let ticks = app
        .streamer
        .as_ref()
        .and_then(|streamer| streamer.sim_report())
        .map_or(0, |report| report.tick + 1);
    let mut measure_ok = true;
    if let Some(max) = app.args.max_ticks {
        if ticks != max {
            eprintln!(
                "[app] --sim-ticks {max}: el tick final es {ticks}; la corrida no es comparable (un frame fusionado puede saltar por encima de N)"
            );
            measure_ok = false;
        }
    }
    println!("[app] fin. frames={} ticks={ticks}", app.frames);
    if !measure_ok {
        std::process::exit(1);
    }
}

#[cfg(test)]
#[path = "tests/p6_cli_tests.rs"]
mod p6_cli_tests;

#[cfg(test)]
#[path = "tests/p8_cli_tests.rs"]
mod p8_cli_tests;

#[cfg(test)]
#[path = "tests/p9_cli_tests.rs"]
mod p9_cli_tests;

#[cfg(test)]
#[path = "tests/biome_command_tests.rs"]
mod biome_command_tests;

#[cfg(test)]
#[path = "tests/relaunch_tests.rs"]
mod relaunch_tests;

#[cfg(test)]
#[path = "tests/menu_tests.rs"]
mod menu_tests;

#[cfg(test)]
#[path = "tests/rivers_cli_tests.rs"]
mod rivers_cli_tests;

#[cfg(test)]
#[path = "tests/menu_inicio_tests.rs"]
mod menu_inicio_tests;

#[cfg(test)]
#[path = "tests/console_v2_tests.rs"]
mod console_v2_tests;

#[cfg(test)]
mod creative_tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        let mut argv = vec![String::from("vx-game")];
        argv.extend(line.split_whitespace().map(str::to_owned));
        argv
    }

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vx-game-main-creative-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("carpeta temporal");
        dir
    }

    fn world_args(path: &std::path::Path, flags: &str) -> Vec<String> {
        let mut argv = args(flags);
        argv.extend([
            String::from("--save-dir"),
            path.to_string_lossy().into_owned(),
        ]);
        argv
    }

    #[test]
    fn flag_creativo_arranca_efimero_sin_menu_y_se_conserva_en_relaunch() {
        assert!(start_menu(&args("")));
        assert!(!start_menu(&args("--creativo")));

        let (parsed, _) = parse_args(args("--creativo"));
        assert!(parsed.creative);
        assert!(parsed.save_dir.is_none());

        let (classic, _) = parse_args(args("--no-menu"));
        assert!(!classic.creative);

        let rolled = relaunch_argv(
            &[
                "--creativo".to_owned(),
                "--graphics".to_owned(),
                "bajo".to_owned(),
            ],
            &[("--graphics", 1)],
            &["--graphics", "medio"],
        );
        assert!(rolled.iter().any(|arg| arg == "--creativo"), "{rolled:?}");
        let mut full = vec![String::from("vx-game")];
        full.extend(rolled);
        let (reparsed, _) = parse_args(full);
        assert!(reparsed.creative);
    }

    #[test]
    fn modo_del_mundo_se_lee_de_mundo_txt_y_no_contamina_clasico() {
        let root = temp_root("persiste-modo");
        let creative_meta =
            worlds::WorldMeta::new("Taller", 11, worlds::WorldType::Landscape, false)
                .with_mode(worlds::WorldMode::Creative);
        let creative_dir = worlds::create(&root, &creative_meta).expect("mundo creativo");
        let classic_meta = worlds::WorldMeta::new("Aldea", 12, worlds::WorldType::Classic, false);
        let classic_dir = worlds::create(&root, &classic_meta).expect("mundo clásico");

        // Reabrir solo con --save-dir hereda el modo creativo del mundo.
        let (reopened_creative, _) = parse_args(world_args(&creative_dir, ""));
        assert!(reopened_creative.creative);

        // Pedir --creativo sobre un mundo clásico guardado no lo convierte y falla al abrir.
        let player = first_person::FirstPerson::new([1.0, 20.0, 2.0], 0.0, 0.0);
        let classic_bar = inventory::Hotbar::starter();
        player_save::save(
            &classic_dir,
            &player,
            &classic_bar,
            player_save::SavedClock::default(),
        )
        .expect("jugador clásico");
        let before = std::fs::read_to_string(classic_dir.join(player_save::FILE_NAME))
            .expect("leer jugador clásico");

        let (conflict, _) = parse_args(world_args(&classic_dir, "--creativo"));
        assert!(!conflict.creative, "un mundo clásico sigue siendo clásico");
        assert_eq!(
            open_world_save(&conflict, true).err(),
            Some(worlds::Compat::ModeMismatch)
        );
        let after = std::fs::read_to_string(classic_dir.join(player_save::FILE_NAME))
            .expect("releer jugador clásico");
        assert_eq!(after, before, "la partida clásica no se modifica");
    }

    #[test]
    fn nueva_carpeta_cli_creativa_persiste_mundo_txt_y_clasica_no() {
        let root = temp_root("cli-nueva");
        let creative_dir = root.join("taller creativo");
        let (creative_args, _) = parse_args(world_args(&creative_dir, "--creativo --no-rivers"));
        assert!(creative_args.creative);
        drop(open_world_save(&creative_args, true).expect("abre creativo nuevo"));
        let meta = worlds::read_meta(&creative_dir).expect("crea mundo.txt creativo");
        assert_eq!(meta.mode, worlds::WorldMode::Creative);
        let (reopened, _) = parse_args(world_args(&creative_dir, ""));
        assert!(reopened.creative);

        let classic_dir = root.join("cli-clasico");
        let (classic_args, _) = parse_args(world_args(&classic_dir, "--no-rivers"));
        assert!(!classic_args.creative);
        drop(open_world_save(&classic_args, false).expect("abre clásico nuevo"));
        assert!(!classic_dir.join(worlds::META_NAME).exists());
    }

    #[test]
    fn initial_hotbar_usa_creative_y_make_unlimited_preservando_huecos() {
        let fresh_creative = initial_hotbar(true, None);
        assert_eq!(fresh_creative, inventory::Hotbar::creative());
        assert_eq!(initial_hotbar(false, None), inventory::Hotbar::starter());

        let mut custom = inventory::Hotbar::empty();
        custom.set_slot(
            0,
            inventory::Slot::finite(inventory::Item::Block(vx_core::CLAY), 5),
        );
        custom.set_slot(
            4,
            inventory::Slot::finite(inventory::Item::Block(vx_core::ICE), 12),
        );
        custom.select(4);

        let restored_classic = initial_hotbar(false, Some(custom.clone()));
        assert_eq!(restored_classic, custom);

        let restored_creative = initial_hotbar(true, Some(custom));
        assert_eq!(restored_creative.selected_index(), 4);
        assert_eq!(
            restored_creative.slot(0),
            Some(inventory::Slot::unlimited(inventory::Item::Block(
                vx_core::CLAY
            )))
        );
        assert_eq!(
            restored_creative.slot(4),
            Some(inventory::Slot::unlimited(inventory::Item::Block(
                vx_core::ICE
            )))
        );
        assert_eq!(restored_creative.slot(1), None, "hueco preservado");
        assert_eq!(restored_creative.slot(9), None, "hueco preservado");
    }

    #[test]
    fn prepare_transition_separa_modos_y_conserva_barra_en_mismo_creativo() {
        let root = temp_root("transicion");
        let classic_meta = worlds::WorldMeta::new("Clasico", 7, worlds::WorldType::Classic, false);
        let classic_dir = worlds::create(&root, &classic_meta).expect("mundo clásico");

        // Relanzar el mismo mundo creativo efímero conserva la barra modificada y los huecos.
        let (ephemeral_args, _) = parse_args(args("--creativo --no-rivers"));
        let mut app = App::new(ephemeral_args);
        assert!(app.args.creative);
        app.streamer = Some(Streamer::new(1, WorldKind::VerticalScenic, 20261027, 1));
        app.play = Some(first_person::FirstPerson::new([1.0, 20.0, 2.0], 0.0, 0.0));
        let mut edited = inventory::Hotbar::creative();
        edited.clear_slot(2);
        app.hotbar = edited.clone();

        let same_relaunch = vec![
            String::from("--creativo"),
            String::from("--no-rivers"),
            String::from("--graphics"),
            String::from("alto"),
        ];
        let prepared = app.prepare_transition(same_relaunch);
        assert_eq!(prepared.target, TransitionTarget::World);
        assert!(app.args.creative);
        assert_eq!(prepared.carried_hotbar, Some(edited));

        // Intentar abrir un mundo clásico existente con --creativo se aborta sin cerrar la sesión.
        app.streamer = Some(Streamer::new(1, WorldKind::VerticalScenic, 20261027, 1));
        app.play = Some(first_person::FirstPerson::new([1.0, 20.0, 2.0], 0.0, 0.0));
        let bad = app.prepare_transition(vec![
            String::from("--save-dir"),
            classic_dir.to_string_lossy().into_owned(),
            String::from("--creativo"),
        ]);
        assert_eq!(bad.target, TransitionTarget::Aborted);
        assert!(app.args.creative);
        assert!(app.streamer.is_some());

        // Volver al inicio limpia el modo creativo de la sesión.
        let to_menu = app.prepare_transition(vec![
            String::from("--width"),
            String::from("1280"),
            String::from("--height"),
            String::from("720"),
        ]);
        assert_eq!(to_menu.target, TransitionTarget::Menu);
        assert!(app.menu_session);
        assert!(!app.args.creative);
    }
}

#[cfg(test)]
mod atmosphere_cache_tests {
    use super::*;

    struct SyncHarness {
        base: AtmosphereConfig,
        cache: Option<AtmosphereCache>,
        builds: usize,
        uploads: usize,
    }

    impl SyncHarness {
        fn new(base: AtmosphereConfig) -> Self {
            Self {
                base,
                cache: None,
                builds: 0,
                uploads: 0,
            }
        }

        fn run(&mut self, frame: AtmosphereFrame, fail_upload: bool) -> ([f32; 3], [f32; 3]) {
            let base = self.base;
            let builds = &mut self.builds;
            let uploads = &mut self.uploads;
            frame.sync(
                &mut self.cache,
                || {
                    *builds += 1;
                    Ok(base)
                },
                |_| {
                    *uploads += 1;
                    if fail_upload {
                        Err(RenderError::Other("fallo".into()))
                    } else {
                        Ok(())
                    }
                },
            )
        }
    }

    fn storm_front() -> vx_core::sim::weather::front::Front {
        let mut front = vx_core::sim::weather::front::sample(
            1,
            0,
            0,
            0,
            384,
            Some(vx_core::sim::weather::front::WeatherKind::Storm),
        );
        front.flash = 0.0;
        front
    }

    #[test]
    fn atmosphere_frame_evita_envios_estacionarios_y_conserva_luces() {
        let base = AtmosphereConfig::for_stream_radius(3).expect("radio válido");
        let storm = storm_front();
        let night = vx_render::atmosphere::daylight::sky_state(0.75, 0);
        let noon = vx_render::atmosphere::daylight::sky_state(0.25, 0);
        let mut expected_night = night.apply(base);
        let storm_view = weather::View::for_test(storm, 0, 0.0, true);
        storm_view.apply_light(&mut expected_night, 400.0);

        let mut harness = SyncHarness::new(base);
        let frame = |cycle, sky, fog_changed, forecast, eye_y| AtmosphereFrame {
            enabled: true,
            cycle,
            sky,
            fog_changed,
            forecast,
            eye_y,
        };

        // Primer frame: una sola composición y subida aunque coincidan niebla, ciclo y clima.
        let first = harness.run(
            frame(true, Some(night), true, Some(storm_view), 400.0),
            false,
        );
        assert_eq!((harness.builds, harness.uploads), (1, 1));
        assert_eq!(
            first,
            (expected_night.light_direction, expected_night.sky_light)
        );

        // Estado estacionario con tick y altura bajo base distintos: sin rebuild ni upload.
        let later = weather::View::for_test(storm, 9999, 0.5, true);
        let steady = harness.run(
            frame(true, Some(night), false, Some(later), storm.base_y),
            false,
        );
        assert_eq!((harness.builds, harness.uploads), (1, 1));
        assert_eq!(steady, first);

        // Cambio manual de hora aunque el reloj no avance.
        let mut expected_noon = noon.apply(base);
        later.apply_light(&mut expected_noon, storm.base_y);
        let day_lights = harness.run(
            frame(true, Some(noon), false, Some(later), storm.base_y),
            false,
        );
        assert_eq!((harness.builds, harness.uploads), (2, 2));
        assert_eq!(
            day_lights,
            (expected_noon.light_direction, expected_noon.sky_light)
        );

        // Destello sube al empezar y al terminar, sin subir de nuevo en reposo.
        let mut flash = storm;
        flash.flash = 0.7;
        let flash_view = weather::View::for_test(flash, 10_000, 0.0, true);
        let flash_lights = harness.run(
            frame(true, Some(noon), false, Some(flash_view), 400.0),
            false,
        );
        assert_eq!((harness.builds, harness.uploads), (3, 3));
        assert_ne!(flash_lights.1, day_lights.1);
        let after_flash = harness.run(frame(true, Some(noon), false, Some(later), 400.0), false);
        assert_eq!((harness.builds, harness.uploads), (4, 4));
        assert_eq!(after_flash, day_lights);

        // Transición por altura dentro de la nube y restauración única por encima.
        let mid_y = (storm.base_y + storm.top_y) * 0.5;
        let mid_lights = harness.run(frame(true, Some(noon), false, Some(later), mid_y), false);
        assert_eq!((harness.builds, harness.uploads), (5, 5));
        assert_ne!(mid_lights.1, day_lights.1);
        let above_lights = harness.run(
            frame(true, Some(noon), false, Some(later), storm.top_y + 10.0),
            false,
        );
        assert_eq!((harness.builds, harness.uploads), (6, 6));
        assert_eq!(above_lights, (noon.light_direction, noon.sky_light));
        let above_flash = harness.run(
            frame(
                true,
                Some(noon),
                false,
                Some(flash_view),
                storm.top_y + 50.0,
            ),
            false,
        );
        assert_eq!((harness.builds, harness.uploads), (6, 6));
        assert_eq!(above_flash, above_lights);

        // Invalidación manual fuerza exactamente una subida y vuelve a quedar quieto.
        harness.cache = None;
        let refreshed = harness.run(
            frame(true, Some(noon), false, Some(later), storm.base_y),
            false,
        );
        assert_eq!((harness.builds, harness.uploads), (7, 7));
        assert_eq!(refreshed, day_lights);
        let _ = harness.run(
            frame(true, Some(noon), false, Some(later), storm.base_y),
            false,
        );
        assert_eq!((harness.builds, harness.uploads), (7, 7));
    }

    #[test]
    fn atmosphere_frame_restaura_una_vez_reintenta_errores_y_respeta_niebla() {
        let base = AtmosphereConfig::for_stream_radius(3).expect("radio válido");
        let storm = storm_front();
        let storm_view = weather::View::for_test(storm, 0, 0.0, true);
        let mut expected_storm = base;
        storm_view.apply_light(&mut expected_storm, 400.0);

        let mut harness = SyncHarness::new(base);
        let frame = |enabled, fog_changed, forecast| AtmosphereFrame {
            enabled,
            cycle: false,
            sky: None,
            fog_changed,
            forecast,
            eye_y: 400.0,
        };

        // Mediodía fijo: tormenta activa una sola vez y un fallo al apagar fuerza reintento.
        let active = harness.run(frame(true, false, Some(storm_view)), false);
        assert_eq!((harness.builds, harness.uploads), (1, 1));
        assert_eq!(
            active,
            (expected_storm.light_direction, expected_storm.sky_light)
        );

        let restored_err = harness.run(frame(true, false, None), true);
        assert_eq!((harness.builds, harness.uploads), (2, 2));
        assert_eq!(restored_err, (base.light_direction, base.sky_light));
        let restored_ok = harness.run(frame(true, false, None), false);
        assert_eq!((harness.builds, harness.uploads), (3, 3));
        assert_eq!(restored_ok, (base.light_direction, base.sky_light));
        let _ = harness.run(frame(true, false, None), false);
        assert_eq!((harness.builds, harness.uploads), (3, 3));

        // Cambio de niebla con error invalida la caché para reintentar en el frame siguiente.
        let _ = harness.run(frame(true, true, None), true);
        assert_eq!((harness.builds, harness.uploads), (4, 4));
        assert!(harness.cache.is_none());
        let _ = harness.run(frame(true, false, None), false);
        assert_eq!((harness.builds, harness.uploads), (5, 5));
        let _ = harness.run(frame(true, false, None), false);
        assert_eq!((harness.builds, harness.uploads), (5, 5));

        // Sin atmósfera ni clima no construye ni sube; con clima sí aplica y restaura una vez.
        harness.cache = None;
        let disabled = harness.run(frame(false, false, None), false);
        assert_eq!((harness.builds, harness.uploads), (5, 5));
        assert_eq!(disabled, (vx_render::atmosphere::SUN_DIRECTION, [1.0; 3]));
        let _ = harness.run(frame(false, false, Some(storm_view)), false);
        assert_eq!((harness.builds, harness.uploads), (6, 6));
        let _ = harness.run(frame(false, false, None), false);
        assert_eq!((harness.builds, harness.uploads), (7, 7));
        let _ = harness.run(frame(false, false, None), false);
        assert_eq!((harness.builds, harness.uploads), (7, 7));
    }

    #[test]
    fn ajustes_manuales_y_cierre_invalidan_cache_de_atmosfera() {
        let (args, _) = parse_args(
            ["vx-game", "--atmosphere", "--no-rivers"]
                .map(str::to_owned)
                .to_vec(),
        );
        let mut app = App::new(args);
        let seed_cache = |app: &mut App| {
            app.atmosphere_cache = Some(AtmosphereCache {
                key: AtmosphereKey {
                    cycle: false,
                    sky: None,
                    weather: None,
                },
                cloud_light: vx_render::atmosphere::SUN_DIRECTION,
                rain_light: [1.0; 3],
            });
        };

        seed_cache(&mut app);
        app.sync_auto_view_radius();
        assert!(app.atmosphere_cache.is_none());

        seed_cache(&mut app);
        app.refresh_atmosphere().expect("sin backend");
        assert!(app.atmosphere_cache.is_none());

        seed_cache(&mut app);
        app.apply_radius(app.args.radius + 1);
        assert!(app.atmosphere_cache.is_none());

        seed_cache(&mut app);
        app.leave_world(false, false).expect("cierra sin errores");
        assert!(app.atmosphere_cache.is_none());
    }
}
