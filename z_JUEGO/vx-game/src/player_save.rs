//! Persistencia del jugador en su partida local: posición, mirada, vuelo, barra rápida y
//! reloj de juego (`JG-5`).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use crate::day_clock::GameClock;
use crate::first_person::FirstPerson;
use crate::inventory::Hotbar;

pub(crate) const FILE_NAME: &str = "jugador.txt";

/// Estado del reloj de juego que acompaña al jugador.
///
/// Cada campo es opcional para leer por separado guardados antiguos o claves nuevas a
/// medias: `None` significa «no había dato» y deja mandar al valor de la línea de órdenes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SavedClock {
    /// Minuto del día en `0..1440`.
    pub minute: Option<u32>,
    /// Multiplicador de velocidad del reloj (`0.0..=100.0`).
    pub speed: Option<f64>,
    /// ¿El reloj estaba en pausa?
    pub frozen: Option<bool>,
}

impl SavedClock {
    /// Instantánea del reloj vivo.
    pub fn from_clock(clock: &GameClock) -> Self {
        Self {
            minute: Some(clock.clock_minutes()),
            speed: Some(clock.speed()),
            frozen: Some(clock.frozen()),
        }
    }
}

/// Estado del jugador al preparar una sesión.
pub struct SavedPlayer {
    /// Posición, mirada y vuelo.
    pub play: FirstPerson,
    /// Barra rápida confirmada; `None` en guardados anteriores a `JG-5`.
    pub hotbar: Option<Hotbar>,
    /// Reloj de juego; `None` en guardados anteriores a `JG-5`.
    pub clock: Option<SavedClock>,
}

/// Lee el jugador del mundo. Un guardado anterior puede no tener este archivo.
pub fn load(world: &Path) -> io::Result<Option<SavedPlayer>> {
    let text = match fs::read_to_string(world.join(FILE_NAME)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let position = value(&text, "posicion")
        .and_then(numbers::<3>)
        .filter(valid_position)
        .ok_or_else(|| invalid("posición inválida"))?;
    let [yaw, pitch] = value(&text, "mirada")
        .and_then(numbers::<2>)
        .ok_or_else(|| invalid("mirada inválida"))?;
    let flying = value(&text, "vuelo")
        .and_then(crate::settings::parse_switch)
        .ok_or_else(|| invalid("vuelo inválido"))?;
    let mut play = FirstPerson::new(position, yaw, pitch);
    play.player.set_flying(flying);
    // Los campos nuevos no pueden tumbar una partida que ya abría: se avisa y se sigue.
    let hotbar = match Hotbar::from_kv_subset(&text) {
        Ok(hotbar) => hotbar,
        Err(error) => {
            eprintln!("[jugador] barra rápida ilegible: {error}");
            None
        }
    };
    let clock = saved_clock(&text);
    Ok(Some(SavedPlayer {
        play,
        hotbar,
        clock,
    }))
}

/// Guarda el estado al cerrar. El temporal se escribe completo antes de publicar el archivo.
#[cfg(test)]
pub fn save(
    world: &Path,
    play: &FirstPerson,
    hotbar: &Hotbar,
    clock: SavedClock,
) -> io::Result<()> {
    save_with_machines(
        world,
        play,
        hotbar,
        clock,
        &crate::machines::Machines::default(),
    )
}

pub(crate) fn save_with_machines(
    world: &Path,
    play: &FirstPerson,
    hotbar: &Hotbar,
    clock: SavedClock,
    machines: &crate::machines::Machines,
) -> io::Result<()> {
    let position = play.player.pos;
    if !valid_position(&position) || !play.yaw.is_finite() || !play.pitch.is_finite() {
        return Err(invalid("posición o mirada inválida"));
    }
    let [x, y, z] = position;
    let mut text = format!(
        "# Posición de los pies y mirada en radianes.\nposicion = {x} {y} {z}\nmirada = {} {}\nvuelo = {}\n",
        play.yaw,
        play.pitch,
        if play.player.flying { "si" } else { "no" }
    );
    if let Some(minute) = clock.minute {
        text.push_str(&format!(
            "reloj_hora = {}\n",
            vx_core::sim::daytime::format_clock(minute % 1440)
        ));
    }
    if let Some(speed) = clock.speed {
        text.push_str(&format!("reloj_velocidad = {speed}\n"));
    }
    if let Some(frozen) = clock.frozen {
        text.push_str(&format!(
            "reloj_congelado = {}\n",
            if frozen { "si" } else { "no" }
        ));
    }
    // Solo el estado confirmado de la barra: las reservas de ediciones en vuelo no se guardan.
    text.push_str(&hotbar.to_text());
    if !text.ends_with('\n') {
        text.push('\n');
    }
    machines.append_save(&mut text)?;
    let temporary = world.join(format!(".jugador-{}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    let saved = written.and_then(|()| fs::rename(&temporary, world.join(FILE_NAME)));
    if saved.is_err() {
        let _ = fs::remove_file(temporary);
    }
    saved
}

/// Primera línea `name = value` del archivo.
fn value<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == name).then_some(value.trim())
    })
}

/// Reloj guardado, con cada campo validado por separado.
fn saved_clock(text: &str) -> Option<SavedClock> {
    let minute = value(text, "reloj_hora").and_then(vx_core::sim::daytime::parse_clock);
    let speed = value(text, "reloj_velocidad")
        .and_then(|raw| raw.parse::<f64>().ok())
        .filter(|speed| speed.is_finite() && (0.0..=100.0).contains(speed));
    let frozen = value(text, "reloj_congelado").and_then(crate::settings::parse_switch);
    (minute.is_some() || speed.is_some() || frozen.is_some()).then_some(SavedClock {
        minute,
        speed,
        frozen,
    })
}

fn valid_position(position: &[f64; 3]) -> bool {
    let block_range = f64::from(i32::MIN)..=f64::from(i32::MAX);
    position.iter().all(|value| block_range.contains(value))
}

fn numbers<const N: usize>(value: &str) -> Option<[f64; N]> {
    let mut fields = value.split_whitespace();
    let mut values = [0.0_f64; N];
    for value in &mut values {
        *value = fields.next()?.parse().ok()?;
        if !value.is_finite() {
            return None;
        }
    }
    fields.next().is_none().then_some(values)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
