//! Consola de comandos del juego: edición de línea, historial y análisis sintáctico.
//!
//! La edición de línea, el historial, el registro de salida y el análisis de comandos se
//! resuelven aquí como lógica pura. El análisis convierte una línea de texto en un [`Command`] tipado y validado.
//! El submódulo `exec` aplica esas órdenes a la sesión del juego.

mod entity;
mod exec;

use std::collections::VecDeque;

use vx_core::gen::biome::{ScenicBiome, WorldBiome};
use vx_core::gen::WorldKind;
use vx_core::sim::daytime::{parse_clock, DAY_LENGTH_RANGE};
use vx_render::atmosphere::{MAX_FOG_MARGIN, MAX_FOG_SCALE};
use vx_render::clouds::CloudMode;

use crate::graphics::{parse_choice, GraphicsChoice, GraphicsPreset};
use crate::inventory::Item;

/// Longitud máxima de la línea de entrada, en caracteres Unicode (`char`).
pub const MAX_INPUT: usize = 200;
/// Número máximo de órdenes recordadas en el historial.
pub const HISTORY: usize = 50;
/// Número máximo de líneas conservadas en el registro de salida.
pub const LOG_LINES: usize = 100;
/// Radio mínimo de streaming admitido por `radius`, en columnas.
pub const MIN_RADIUS: i32 = 2;
/// Radio máximo de streaming admitido por `radius`, en columnas.
pub const MAX_RADIUS: i32 = 16;
/// Multiplicador máximo de velocidad del reloj admitido por `time speed`.
pub const MAX_TIME_SPEED: f64 = 100.0;
/// Radio horizontal de búsqueda por defecto que ofrece `locate`, en bloques.
pub const LOCATE_RADIUS: i32 = 4096;
/// Radio horizontal máximo admitido por `locate rio`, en bloques.
pub const MAX_LOCATE_RADIUS: i32 = 16_384;
/// Radio máximo permitido para el anillo LOD `×2`, en columnas.
pub const MAX_LOD_X2: i32 = 48;
/// Radio máximo permitido para el anillo LOD `×4`, en columnas.
pub const MAX_LOD_X4: i32 = 64;
/// Radio mínimo del horizonte configurable desde consola, en bloques.
pub const MIN_HORIZON_RADIUS: u32 = 1024;
/// Radio máximo del horizonte configurable desde consola, en bloques.
pub const MAX_HORIZON_RADIUS: u32 = 8192;
/// Radio mínimo de visión configurable desde consola (`lod vista`), en bloques.
pub const MIN_VIEW_RADIUS: u32 = 96;
/// Radio máximo de visión configurable desde consola (`lod vista`), en bloques.
pub const MAX_VIEW_RADIUS: u32 = 16_384;

/// Líneas de ayuda en español, una por comando con su sintaxis mínima.
pub const HELP: &[&str] = &[
    "time set <hh:mm|tick|amanecer|mediodia|atardecer|noche> | freeze <on|off|toggle> | speed <0..100> | day_length <1..240> - reloj",
    "preset [bajo|medio|alto|ultra] - muestra o cambia el preset gráfico",
    "clouds <off|2d|volumetric> | coverage <auto|0..1> · clima - ver estados en Clásico",
    "fog <on|off|biome <on|off>|margin <0..512>|scale <0..4>> - niebla",
    "hud <on|off|f3> - muestra, oculta o alterna el panel F3",
    "fly <on|off> - activa o desactiva el modo vuelo",
    "tp <x> <y> <z> - teletransporta al jugador (admite ~ relativo)",
    "pos | biome - muestra posición, rumbo y bioma actual",
    "locate <bioma> - busca el interior del bioma más cercano",
    "locate rio [radio] [ancho mínimo] - busca un tramo del río",
    "give <material> [cantidad] - añade bloques a la barra (p. ej. give arcilla 5)",
    "radius <2..16> - radio de detalle ×1 en columnas (reinicia)",
    "entidad - física y gravedad del mundo | maq ayuda - máquinas, carros y trenes",
    "lod [x2|x4 <n|auto|off>] - muestra o ajusta anillos LOD",
    "lod horizonte <1024..8192|off|recargar> - horizonte en caliente",
    "lod vista <96..16384|auto> | recargar | auto - vista y recarga",
    "help | ? - muestra esta ayuda",
];

/// Orden interpretada desde la consola del juego.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Weather(crate::weather::Request),
    Machine(crate::machines::Request),
    /// Controla los cuerpos de prueba de F10.1.
    Entity(entity::Request),
    /// Fija la hora del día o el tick del reloj.
    TimeSet(TimeOfDay),
    /// Pausa, reanuda o alterna el avance del tiempo.
    TimeFreeze(Switch),
    /// Ajusta el multiplicador de velocidad del ciclo día/noche (`0.0..=100.0`).
    TimeSpeed(f64),
    /// Cambia la duración de un día completo, en minutos reales (`DAY_LENGTH_RANGE`).
    TimeDayLength(u64),
    /// Muestra el preset actual (`None`) o aplica uno concreto (`Some`).
    Preset(Option<GraphicsPreset>),
    /// Cambia el modo de dibujo de las nubes.
    Clouds(CloudMode),
    /// Fija la cobertura de nubes (`Some(0..=1)`) o vuelve al valor automático (`None`).
    CloudsCoverage(Option<f32>),
    /// Controla la niebla y sus parámetros.
    Fog(FogCommand),
    /// Controla la visibilidad del HUD y del panel de depuración.
    Hud(HudCommand),
    /// Activa o desactiva el modo vuelo.
    Fly(bool),
    /// Teletransporta a unas coordenadas absolutas o relativas.
    Tp([TpCoord; 3]),
    /// Imprime la posición actual.
    Pos,
    /// Imprime el bioma de superficie de la posición actual.
    Biome,
    /// Busca un bioma de superficie alrededor de la posición actual.
    Locate(WorldBiome),
    /// Busca el río vivo más cercano dentro del radio indicado (`None` = [`LOCATE_RADIUS`]).
    LocateRiver {
        radius: Option<i32>,
        min_width: Option<i32>,
    },
    /// Controla en caliente los anillos LOD (`×2`/`×4`), el horizonte y el radio de vista.
    Lod(LodCommand),
    /// Añade `count` unidades de un objeto a la barra rápida.
    Give {
        item: Item,
        count: u16,
    },
    /// Cambia el radio de streaming en columnas (`2..=16`).
    Radius(i32),
    /// Solicita mostrar la ayuda de comandos.
    Help,
}

/// Objetivo para ajustar un anillo LOD macro (`×2` o `×4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingTarget {
    /// Vuelve al múltiplo automático respecto a `radius` (`2R` o `3R`).
    Auto,
    /// Apaga el anillo.
    Off,
    /// Fija el radio explícito del anillo en columnas de 32 bloques.
    Radius(i32),
}

/// Subcomando para ajustar o recargar el horizonte en caliente.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HorizonCommand {
    /// Apaga el horizonte en caliente.
    Off,
    /// Fuerza la reconstrucción del horizonte manteniendo su radio.
    Reload,
    /// Activa o ajusta el radio exterior del horizonte en bloques.
    Radius(u32),
}

/// Subcomando de control independiente de anillos LOD y horizonte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LodCommand {
    /// Muestra el estado actual de `×1`, `×2`, `×4`, horizonte y vista.
    Status,
    /// Restaura los anillos `×2`/`×4` a sus múltiplos automáticos de `radius`.
    Auto,
    /// Fuerza la recarga de `×2`/`×4` y del horizonte activo.
    Reload,
    /// Configura el anillo `×2` sin mover `radius`.
    X2(RingTarget),
    /// Configura el anillo `×4` sin mover `radius`.
    X4(RingTarget),
    /// Configura o recarga el horizonte sin mover `radius`.
    Horizon(HorizonCommand),
    /// Ajusta el radio de visión (plano lejano y niebla), o `None` para modo automático.
    View(Option<u32>),
}

/// Instante de destino para `time set`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeOfDay {
    /// Minuto del día en `0..1440`.
    Clock(u32),
    /// Tick absoluto de simulación.
    Tick(u64),
}

/// Interruptor con tres estados para órdenes con alternancia.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    /// Encender.
    On,
    /// Apagar.
    Off,
    /// Invertir el estado actual.
    Toggle,
}

/// Subcomando de control de la niebla.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FogCommand {
    /// Activa la niebla.
    On,
    /// Desactiva la niebla.
    Off,
    /// Activa o desactiva la niebla adaptada al bioma.
    Biome(bool),
    /// Fija el ancho del margen de niebla (`0..=MAX_FOG_MARGIN`).
    Margin(f32),
    /// Fija el multiplicador de densidad de la niebla (`0..=MAX_FOG_SCALE`).
    Scale(f32),
}

/// Subcomando de control del HUD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudCommand {
    /// Muestra el HUD.
    On,
    /// Oculta el HUD.
    Off,
    /// Alterna la información de depuración (`f3`).
    ToggleDebug,
}

/// Coordenada de un eje en el comando `tp`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TpCoord {
    /// Posición absoluta en el mundo.
    Absolute(f64),
    /// Desplazamiento relativo respecto a la posición actual (`~`, `~5`, `~-2.5`).
    Relative(f64),
}

impl TpCoord {
    /// Resuelve la coordenada final a partir de la posición actual `current`.
    pub fn resolve(self, current: f64) -> f64 {
        match self {
            Self::Absolute(value) => value,
            Self::Relative(delta) => current + delta,
        }
    }
}

/// Analiza una línea de texto de la consola y la traduce a un [`Command`].
///
/// Las palabras clave no distinguen mayúsculas de minúsculas, se admite un `/` inicial
/// opcional y una línea vacía o de solo espacios devuelve `Ok(None)`. Los argumentos
/// sobrantes o fuera de rango devuelven un mensaje corto en español con la sintaxis.
pub fn parse(line: &str) -> Result<Option<Command>, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let body = trimmed.strip_prefix('/').unwrap_or(trimmed);
    let mut parts = body.split_whitespace();
    let Some(head) = parts.next() else {
        return Ok(None);
    };

    let command = match head.to_lowercase().as_str() {
        "entidad" => Command::Entity(entity::parse(parts)?),
        "maq" => Command::Machine(crate::machines::Request::parse(parts)?),
        "time" => parse_time(&mut parts)?,
        "clima" => {
            let mut request = crate::weather::Request::parse(parts.next())?;
            if let Some(level) = parts.next() {
                request = request.with_level(level)?;
            }
            ensure_end(&mut parts, crate::weather::USAGE)?;
            Command::Weather(request)
        }
        "preset" => parse_preset(&mut parts)?,
        "clouds" => parse_clouds(&mut parts)?,
        "fog" => parse_fog(&mut parts)?,
        "hud" => parse_hud(&mut parts)?,
        "fly" => parse_fly(&mut parts)?,
        "tp" => parse_tp(&mut parts)?,
        "pos" => {
            ensure_end(&mut parts, "uso: pos")?;
            Command::Pos
        }
        "biome" => {
            ensure_end(&mut parts, "uso: biome")?;
            Command::Biome
        }
        "locate" => parse_locate(&mut parts)?,
        "lod" => Command::Lod(parse_lod(&mut parts)?),
        "give" => parse_give(&mut parts)?,
        "radius" => parse_radius(&mut parts)?,
        "help" | "?" => {
            ensure_end(&mut parts, "uso: help")?;
            Command::Help
        }
        _ => return Err(format!("comando desconocido: {head} (escribe help)")),
    };
    Ok(Some(command))
}

fn ensure_end<'a>(parts: &mut impl Iterator<Item = &'a str>, usage: &str) -> Result<(), String> {
    if parts.next().is_some() {
        return Err(usage.to_string());
    }
    Ok(())
}

fn biome_key(name: &str) -> String {
    name.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !c.is_whitespace() && !matches!(c, '_' | '-'))
        .map(|c| match c {
            'á' => 'a',
            'é' => 'e',
            'í' => 'i',
            'ó' => 'o',
            'ú' => 'u',
            'ñ' => 'n',
            _ => c,
        })
        .collect()
}

fn parse_locate<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let Some(first) = parts.next() else {
        return Err("uso: locate <bioma>".into());
    };
    if matches!(biome_key(first).as_str(), "rio" | "river") {
        let max_width = 2 * vx_core::gen::hydro::network::MAX_HALF_WIDTH + 1;
        let usage =
            format!("uso: locate rio [radio 1..{MAX_LOCATE_RADIUS}] [ancho 1..{max_width}]");
        let mut next_in_range = |max| {
            parts
                .next()
                .map(|arg| {
                    arg.parse::<i32>()
                        .ok()
                        .filter(|n| (1..=max).contains(n))
                        .ok_or_else(|| usage.clone())
                })
                .transpose()
        };
        let radius = next_in_range(MAX_LOCATE_RADIUS)?;
        let min_width = next_in_range(max_width)?;
        ensure_end(parts, &usage)?;
        return Ok(Command::LocateRiver { radius, min_width });
    }
    let mut query = String::from(first);
    for token in parts {
        query.push(' ');
        query.push_str(token);
    }
    Ok(Command::Locate(parse_biome_name(&query)?))
}

fn parse_ring_target<'a>(
    parts: &mut impl Iterator<Item = &'a str>,
    max: i32,
    usage: &str,
) -> Result<RingTarget, String> {
    let arg = take_one(parts, usage)?;
    match arg.to_lowercase().as_str() {
        "auto" => Ok(RingTarget::Auto),
        "off" => Ok(RingTarget::Off),
        _ => {
            let value: i32 = arg.parse().map_err(|_| usage.to_string())?;
            if !(1..=max).contains(&value) {
                return Err(usage.to_string());
            }
            Ok(RingTarget::Radius(value))
        }
    }
}

fn parse_lod<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<LodCommand, String> {
    const USAGE: &str = "uso: lod [x2|x4|horizonte|vista|recargar|auto] ...";

    let Some(sub) = parts.next() else {
        return Ok(LodCommand::Status);
    };
    match sub.to_lowercase().as_str() {
        "auto" => {
            ensure_end(parts, USAGE)?;
            Ok(LodCommand::Auto)
        }
        "reload" | "recargar" => {
            ensure_end(parts, USAGE)?;
            Ok(LodCommand::Reload)
        }
        "x2" => {
            let usage = format!("uso: lod x2 <1..{MAX_LOD_X2}|auto|off>");
            Ok(LodCommand::X2(parse_ring_target(
                parts, MAX_LOD_X2, &usage,
            )?))
        }
        "x4" => {
            let usage = format!("uso: lod x4 <1..{MAX_LOD_X4}|auto|off>");
            Ok(LodCommand::X4(parse_ring_target(
                parts, MAX_LOD_X4, &usage,
            )?))
        }
        "horizonte" | "horizon" => {
            let usage = format!(
                "uso: lod horizonte <{MIN_HORIZON_RADIUS}..{MAX_HORIZON_RADIUS}|off|recargar>"
            );
            let arg = take_one(parts, &usage)?;
            match arg.to_lowercase().as_str() {
                "off" => Ok(LodCommand::Horizon(HorizonCommand::Off)),
                "reload" | "recargar" => Ok(LodCommand::Horizon(HorizonCommand::Reload)),
                _ => {
                    let value: u32 = arg.parse().map_err(|_| usage.clone())?;
                    if !(MIN_HORIZON_RADIUS..=MAX_HORIZON_RADIUS).contains(&value) {
                        return Err(usage);
                    }
                    Ok(LodCommand::Horizon(HorizonCommand::Radius(value)))
                }
            }
        }
        "vista" | "view" => {
            let usage = format!("uso: lod vista <{MIN_VIEW_RADIUS}..{MAX_VIEW_RADIUS}|auto>");
            let arg = take_one(parts, &usage)?;
            if arg.eq_ignore_ascii_case("auto") {
                return Ok(LodCommand::View(None));
            }
            let value: u32 = arg.parse().map_err(|_| usage.clone())?;
            if !(MIN_VIEW_RADIUS..=MAX_VIEW_RADIUS).contains(&value) {
                return Err(usage);
            }
            Ok(LodCommand::View(Some(value)))
        }
        _ => Err(USAGE.to_string()),
    }
}

fn parse_biome_name(name: &str) -> Result<WorldBiome, String> {
    if name.is_empty() {
        return Err("uso: locate <bioma>".into());
    }
    let key = biome_key(name);
    let short = match key.as_str() {
        "arcos" => Some(ScenicBiome::ArchCoast),
        "mesetas" => Some(ScenicBiome::TerracedPlateaus),
        "agujas" => Some(ScenicBiome::SpireFields),
        "farallones" => Some(ScenicBiome::SeaStackCoast),
        "cuencas" => Some(ScenicBiome::LakeBasins),
        "pilares" => Some(ScenicBiome::FloatingPillars),
        _ => None,
    };
    if let Some(biome) = short {
        return Ok(WorldBiome::Scenic(biome));
    }
    let target = WorldBiome::catalog(WorldKind::VerticalScenic)
        .find(|&biome| {
            let id = match biome {
                WorldBiome::Classic(id) => format!("{id:?}"),
                WorldBiome::Scenic(id) => format!("{id:?}"),
            };
            biome_key(biome.name()) == key || biome_key(&id) == key
        })
        .ok_or_else(|| format!("bioma desconocido: {name}"))?;
    if matches!(target, WorldBiome::Classic(biome) if biome.is_underground()) {
        return Err("locate busca biomas de superficie".into());
    }
    Ok(target)
}

fn take_one<'a>(parts: &mut impl Iterator<Item = &'a str>, usage: &str) -> Result<&'a str, String> {
    let value = parts.next().ok_or_else(|| usage.to_string())?;
    ensure_end(parts, usage)?;
    Ok(value)
}

fn parse_on_off(token: &str) -> Option<bool> {
    match token.to_lowercase().as_str() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

fn parse_finite_f32(token: &str, lo: f32, hi: f32) -> Option<f32> {
    let value: f32 = token.parse().ok()?;
    (value.is_finite() && (lo..=hi).contains(&value)).then_some(value)
}

fn parse_finite_f64(token: &str, lo: f64, hi: f64) -> Option<f64> {
    let value: f64 = token.parse().ok()?;
    (value.is_finite() && (lo..=hi).contains(&value)).then_some(value)
}

fn parse_time_of_day(token: &str) -> Option<TimeOfDay> {
    match token.to_lowercase().as_str() {
        "amanecer" => Some(TimeOfDay::Clock(6 * 60)),
        "mediodia" | "mediodía" => Some(TimeOfDay::Clock(12 * 60)),
        "atardecer" => Some(TimeOfDay::Clock(18 * 60)),
        "noche" => Some(TimeOfDay::Clock(0)),
        _ if token.contains(':') => parse_clock(token).map(TimeOfDay::Clock),
        _ => token.parse::<u64>().ok().map(TimeOfDay::Tick),
    }
}

fn parse_time<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<Command, String> {
    const USAGE: &str = "uso: time <set|freeze|speed|day_length> ...";

    let sub = parts.next().ok_or_else(|| USAGE.to_string())?;
    match sub.to_lowercase().as_str() {
        "set" => {
            const USAGE_SET: &str = "uso: time set <hh:mm|tick|amanecer|mediodia|atardecer|noche>";
            let arg = take_one(parts, USAGE_SET)?;
            let value = parse_time_of_day(arg).ok_or_else(|| USAGE_SET.to_string())?;
            Ok(Command::TimeSet(value))
        }
        "freeze" => {
            const USAGE_FREEZE: &str = "uso: time freeze <on|off|toggle>";
            let arg = take_one(parts, USAGE_FREEZE)?;
            let switch = match arg.to_lowercase().as_str() {
                "on" => Switch::On,
                "off" => Switch::Off,
                "toggle" => Switch::Toggle,
                _ => return Err(USAGE_FREEZE.to_string()),
            };
            Ok(Command::TimeFreeze(switch))
        }
        "speed" => {
            const USAGE_SPEED: &str = "uso: time speed <0..100>";
            let arg = take_one(parts, USAGE_SPEED)?;
            let value = parse_finite_f64(arg, 0.0, MAX_TIME_SPEED)
                .ok_or_else(|| USAGE_SPEED.to_string())?;
            Ok(Command::TimeSpeed(value))
        }
        "day_length" => {
            let (lo, hi) = DAY_LENGTH_RANGE;
            let usage = format!("uso: time day_length <{lo}..{hi}>");
            let arg = take_one(parts, &usage)?;
            let minutes: u64 = arg.parse().map_err(|_| usage.clone())?;
            if !(lo..=hi).contains(&minutes) {
                return Err(usage);
            }
            Ok(Command::TimeDayLength(minutes))
        }
        _ => Err(USAGE.to_string()),
    }
}

fn parse_preset<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<Command, String> {
    const USAGE: &str = "uso: preset [bajo|medio|alto|ultra]";

    let Some(arg) = parts.next() else {
        return Ok(Command::Preset(None));
    };
    ensure_end(parts, USAGE)?;
    let lower = arg.to_lowercase();
    match parse_choice(&lower) {
        Some(GraphicsChoice::Fixed(preset)) => Ok(Command::Preset(Some(preset))),
        Some(GraphicsChoice::Auto) | None => Err(USAGE.to_string()),
    }
}

fn parse_clouds<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<Command, String> {
    const USAGE: &str = "uso: clouds <off|2d|volumetric> | clouds coverage <auto|0..1>";
    const USAGE_COVERAGE: &str = "uso: clouds coverage <auto|0..1>";

    let sub = parts.next().ok_or_else(|| USAGE.to_string())?;
    let lower = sub.to_lowercase();
    if lower == "coverage" {
        let arg = take_one(parts, USAGE_COVERAGE)?;
        if arg.to_lowercase() == "auto" {
            return Ok(Command::CloudsCoverage(None));
        }
        let value = parse_finite_f32(arg, 0.0, 1.0).ok_or_else(|| USAGE_COVERAGE.to_string())?;
        return Ok(Command::CloudsCoverage(Some(value)));
    }
    ensure_end(parts, USAGE)?;
    let mode = CloudMode::parse(&lower).ok_or_else(|| USAGE.to_string())?;
    Ok(Command::Clouds(mode))
}

fn parse_fog<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<Command, String> {
    const USAGE: &str = "uso: fog <on|off|biome <on|off>|margin <n>|scale <n>>";

    let sub = parts.next().ok_or_else(|| USAGE.to_string())?;
    match sub.to_lowercase().as_str() {
        "on" => {
            ensure_end(parts, USAGE)?;
            Ok(Command::Fog(FogCommand::On))
        }
        "off" => {
            ensure_end(parts, USAGE)?;
            Ok(Command::Fog(FogCommand::Off))
        }
        "biome" => {
            const USAGE_BIOME: &str = "uso: fog biome <on|off>";
            let arg = take_one(parts, USAGE_BIOME)?;
            let enabled = parse_on_off(arg).ok_or_else(|| USAGE_BIOME.to_string())?;
            Ok(Command::Fog(FogCommand::Biome(enabled)))
        }
        "margin" => {
            let usage = format!("uso: fog margin <0..={MAX_FOG_MARGIN}>");
            let arg = take_one(parts, &usage)?;
            let value = parse_finite_f32(arg, 0.0, MAX_FOG_MARGIN).ok_or(usage)?;
            Ok(Command::Fog(FogCommand::Margin(value)))
        }
        "scale" => {
            let usage = format!("uso: fog scale <0..={MAX_FOG_SCALE}>");
            let arg = take_one(parts, &usage)?;
            let value = parse_finite_f32(arg, 0.0, MAX_FOG_SCALE).ok_or(usage)?;
            Ok(Command::Fog(FogCommand::Scale(value)))
        }
        _ => Err(USAGE.to_string()),
    }
}

fn parse_hud<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<Command, String> {
    const USAGE: &str = "uso: hud <on|off|f3>";

    let arg = take_one(parts, USAGE)?;
    let hud = match arg.to_lowercase().as_str() {
        "on" => HudCommand::On,
        "off" => HudCommand::Off,
        "f3" => HudCommand::ToggleDebug,
        _ => return Err(USAGE.to_string()),
    };
    Ok(Command::Hud(hud))
}

fn parse_fly<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<Command, String> {
    const USAGE: &str = "uso: fly <on|off>";

    let arg = take_one(parts, USAGE)?;
    let enabled = parse_on_off(arg).ok_or_else(|| USAGE.to_string())?;
    Ok(Command::Fly(enabled))
}

fn parse_tp<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<Command, String> {
    const USAGE: &str = "uso: tp <x> <y> <z>";

    let x = parts
        .next()
        .and_then(parse_tp_coord)
        .ok_or_else(|| USAGE.to_string())?;
    let y = parts
        .next()
        .and_then(parse_tp_coord)
        .ok_or_else(|| USAGE.to_string())?;
    let z = parts
        .next()
        .and_then(parse_tp_coord)
        .ok_or_else(|| USAGE.to_string())?;
    ensure_end(parts, USAGE)?;
    Ok(Command::Tp([x, y, z]))
}

fn parse_tp_coord(token: &str) -> Option<TpCoord> {
    if let Some(rest) = token.strip_prefix('~') {
        if rest.is_empty() {
            return Some(TpCoord::Relative(0.0));
        }
        let delta: f64 = rest.parse().ok()?;
        return delta.is_finite().then_some(TpCoord::Relative(delta));
    }
    let value: f64 = token.parse().ok()?;
    value.is_finite().then_some(TpCoord::Absolute(value))
}

fn parse_give<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<Command, String> {
    const USAGE: &str = "uso: give <material> [cantidad]";
    let tokens: Vec<&str> = parts.collect();
    if tokens.is_empty() {
        return Err(USAGE.to_string());
    }
    // El último token es la cantidad solo si ya hay un nombre delante: `give 5` es agua.
    let (name_tokens, count) = match tokens.split_last() {
        Some((last, head)) if !head.is_empty() => match last.parse::<u16>() {
            Ok(count) => (head, Some(count)),
            Err(_) => (tokens.as_slice(), None),
        },
        _ => (tokens.as_slice(), None),
    };
    let name = name_tokens.join(" ");
    let item = Item::parse(&name).map_err(|error| {
        format!("give: {error} (materiales: piedra, tierra, arcilla, cincel...)")
    })?;
    let count = count.unwrap_or(1);
    if count == 0 || count > item.max_stack() {
        return Err(format!(
            "uso: give <material> [cantidad 1..{}]",
            item.max_stack()
        ));
    }
    Ok(Command::Give { item, count })
}

fn parse_radius<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<Command, String> {
    const USAGE: &str = "uso: radius <2..16>";

    let arg = take_one(parts, USAGE)?;
    let value: i32 = arg.parse().map_err(|_| USAGE.to_string())?;
    if !(MIN_RADIUS..=MAX_RADIUS).contains(&value) {
        return Err(USAGE.to_string());
    }
    Ok(Command::Radius(value))
}

/// Estado de la consola: visibilidad, línea en edición, historial y registro de salida.
#[derive(Clone, Debug, Default)]
pub struct Console {
    open: bool,
    input: String,
    history: VecDeque<String>,
    /// Índice actual dentro de `history` al navegar con las flechas (`None` = línea nueva).
    history_cursor: Option<usize>,
    log: VecDeque<String>,
}

impl Console {
    /// Crea una consola cerrada y vacía.
    pub fn new() -> Self {
        Self::default()
    }

    /// Indica si la consola está abierta.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Abre la consola.
    pub fn open(&mut self) {
        self.open = true;
    }

    /// Cierra la consola.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Alterna entre abierta y cerrada.
    // El juego abre con T o `/` y cierra con Esc; queda para quien quiera una tecla única.
    #[allow(dead_code)]
    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    /// Devuelve la línea que se está escribiendo actualmente.
    pub fn input(&self) -> &str {
        &self.input
    }

    /// Añade texto escrito a la línea actual, ignorando caracteres de control y respetando
    /// el límite de [`MAX_INPUT`] caracteres Unicode.
    pub fn type_text(&mut self, text: &str) {
        let mut count = self.input.chars().count();
        for ch in text.chars() {
            if count >= MAX_INPUT {
                break;
            }
            if !ch.is_control() {
                self.input.push(ch);
                count += 1;
            }
        }
    }

    /// Borra el último carácter Unicode de la línea actual.
    pub fn backspace(&mut self) {
        self.input.pop();
    }

    /// Vacía la línea en edición y reinicia el cursor del historial.
    pub fn clear_input(&mut self) {
        self.input.clear();
        self.history_cursor = None;
    }

    /// Envía la línea actual: la registra, la guarda en el historial y devuelve su análisis.
    ///
    /// Si la línea está vacía o solo tiene espacios, devuelve `None` sin tocar historial ni
    /// registro. Si el análisis falla, anota también el mensaje de error en el registro.
    pub fn submit(&mut self) -> Option<Result<Command, String>> {
        let raw = std::mem::take(&mut self.input);
        self.history_cursor = None;
        let line = raw.trim();
        if line.is_empty() {
            return None;
        }
        if self.history.back().map(String::as_str) != Some(line) {
            if self.history.len() == HISTORY {
                self.history.pop_front();
            }
            self.history.push_back(line.to_string());
        }
        self.print(format!("> {line}"));
        match parse(line) {
            Ok(Some(command)) => Some(Ok(command)),
            Ok(None) => None,
            Err(err) => {
                self.print(err.clone());
                Some(Err(err))
            }
        }
    }

    /// Retrocede hacia una orden anterior del historial (flecha arriba).
    pub fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next_index = match self.history_cursor {
            None => self.history.len() - 1,
            Some(index) => index.saturating_sub(1),
        };
        self.history_cursor = Some(next_index);
        if let Some(entry) = self.history.get(next_index) {
            self.input.clear();
            self.input.push_str(entry);
        }
    }

    /// Avanza hacia una orden más reciente del historial (flecha abajo).
    ///
    /// Al pasar de la entrada más reciente vuelve a dejar la línea vacía.
    pub fn history_next(&mut self) {
        let Some(index) = self.history_cursor else {
            return;
        };
        if index + 1 < self.history.len() {
            let next_index = index + 1;
            self.history_cursor = Some(next_index);
            if let Some(entry) = self.history.get(next_index) {
                self.input.clear();
                self.input.push_str(entry);
            }
        } else {
            self.history_cursor = None;
            self.input.clear();
        }
    }

    /// Añade una línea de salida al registro, descartando la más antigua si supera
    /// [`LOG_LINES`].
    pub fn print(&mut self, line: impl Into<String>) {
        if self.log.len() == LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(line.into());
    }

    /// Recorre las líneas del registro de la más antigua a la más reciente.
    pub fn log(&self) -> impl Iterator<Item = &str> {
        self.log.iter().map(String::as_str)
    }
}

#[cfg(test)]
mod tests;
