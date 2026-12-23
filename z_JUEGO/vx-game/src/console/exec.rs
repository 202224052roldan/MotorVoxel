//! Despacho de órdenes de la consola sobre la sesión del juego.

use vx_core::gen::biome::{surface_biome_at, WorldBiome};

use crate::{App, Relaunch};

use super::{Command, HudCommand, Switch, TimeOfDay, HELP};

impl App {
    pub(crate) fn run_command(&mut self, command: Command) {
        match command {
            Command::Machine(request) => self.machine_command(request),
            Command::Entity(request) => self.run_entity(request),
            Command::Help => {
                for line in HELP {
                    self.console.print(*line);
                }
            }
            Command::Pos => {
                if let Some(play) = &self.play {
                    let p = play.player.pos;
                    let line = format!(
                        "{} | columna {} {} | rumbo {:.0} mirada {:.0} grados",
                        play.status(),
                        (p[0].floor() as i64).div_euclid(32),
                        (p[2].floor() as i64).div_euclid(32),
                        play.yaw.to_degrees(),
                        play.pitch.to_degrees()
                    );
                    self.console.print(line);
                }
            }
            Command::Biome => {
                if let Some(play) = self.play.as_ref() {
                    let biome = surface_biome_at(self.args.kind, self.args.seed, play.block_xz());
                    let name = biome.map_or("sin datos", WorldBiome::name);
                    self.console.print(format!("bioma · {name}"));
                }
            }
            Command::Locate(target) => self.locate_biome(target),
            Command::LocateRiver { radius, min_width } => self.locate_river(radius, min_width),
            Command::Lod(lod) => self.run_lod(lod),
            Command::Fly(on) => {
                if let Some(play) = self.play.as_mut() {
                    play.player.set_flying(on);
                }
                self.console.print(if on {
                    "vuelo activado"
                } else {
                    "vuelo desactivado"
                });
            }
            Command::Tp(coords) => {
                if let Some(play) = self.play.as_mut() {
                    let pos = play.player.pos;
                    let target = [0, 1, 2].map(|k| coords[k].resolve(pos[k]));
                    play.player.teleport(target);
                    self.console.print(format!(
                        "teletransporte a {:.1} {:.1} {:.1}",
                        target[0], target[1], target[2]
                    ));
                }
            }
            Command::Hud(HudCommand::On) => self.hud.visible = true,
            Command::Hud(HudCommand::Off) => self.hud.visible = false,
            Command::Hud(HudCommand::ToggleDebug) => self.hud.debug = !self.hud.debug,
            Command::TimeSet(TimeOfDay::Clock(minute)) => {
                self.clock.set_clock(minute);
                self.print_time();
            }
            Command::TimeSet(TimeOfDay::Tick(tick)) => {
                self.clock.set_tick(tick);
                self.print_time();
            }
            Command::TimeFreeze(switch) => {
                let frozen = match switch {
                    Switch::On => true,
                    Switch::Off => false,
                    Switch::Toggle => !self.clock.frozen(),
                };
                self.clock.set_frozen(frozen);
                self.print_time();
            }
            Command::TimeSpeed(speed) => match self.clock.set_speed(speed) {
                Ok(()) => self.print_time(),
                Err(error) => self.console.print(error),
            },
            Command::TimeDayLength(minutes) => match self.clock.set_day_minutes(minutes) {
                Ok(()) => {
                    self.args.day_length = Some(minutes);
                    self.local_weather.change_day_length(minutes);
                    self.print_time();
                }
                Err(error) => self.console.print(error),
            },
            Command::Fog(fog) => self.run_fog(fog),
            Command::CloudsCoverage(coverage) => {
                self.args.cloud_coverage = coverage;
                self.console.print(match coverage {
                    Some(value) => format!("cobertura de nubes fija en {value:.2}"),
                    None => "cobertura de nubes del clima".to_owned(),
                });
                if self.weather.is_none() {
                    self.console
                        .print("(no hay nubes: clouds 2d o volumetric las activa)");
                }
            }
            Command::Clouds(mode) => self.run_clouds(mode),
            Command::Weather(request) => self.run_weather(request),
            Command::Preset(None) => {
                let line = format!(
                    "preset {} | radio {} | nubes {} | luces por sección {} | perspectiva aérea {}",
                    self.args
                        .graphics_preset
                        .map_or("sin preset", |preset| preset.name()),
                    self.args.radius,
                    self.args.clouds.map_or("off", |mode| mode.name()),
                    self.args.lights_per_section,
                    if self.args.kind.is_vertical() && !self.args.no_aerial {
                        "sí"
                    } else {
                        "no"
                    }
                );
                self.console.print(line);
                self.console
                    .print("preset <bajo|medio|alto|ultra> reinicia en el mismo sitio y hora");
            }
            Command::Preset(Some(preset)) => {
                if self.args.graphics_preset == Some(preset) {
                    self.console
                        .print(format!("ya está el preset {}", preset.name()));
                } else {
                    // El radio y las nubes vuelven a los del preset nuevo.
                    self.request_relaunch_change(Relaunch::Preset(preset));
                }
            }
            Command::Give { item, count } => self.give_item(item, count),
            Command::Radius(radius) => {
                if radius == self.args.radius {
                    self.console.print(format!("el radio ya es {radius}"));
                } else {
                    self.request_relaunch_change(Relaunch::Radius(radius));
                }
            }
        }
    }
}
