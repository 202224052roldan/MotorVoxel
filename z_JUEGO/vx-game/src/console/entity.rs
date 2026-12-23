//! Controles de los cuerpos de prueba y del conejo visible.
use super::{parse_tp_coord, TpCoord};
use crate::stream::{BodyCommand, ProfileName};
use crate::App;
use vx_core::sim::body::{Body, State, MICRO};
use vx_core::sim::FIXED_ONE;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Request {
    Help,
    Wildlife,
    Spawn(u64, u8, [TpCoord; 3]),
    Rabbit(u64, Option<u8>, Option<[TpCoord; 3]>),
    Inspect(u64),
    Profile(u64, ProfileName),
    Send(BodyCommand),
}

const USAGE: &str = "Escribe entidad para ver las órdenes de física";
const SCALE: f64 = FIXED_ONE as f64;

pub(super) fn parse<'a>(mut args: impl Iterator<Item = &'a str>) -> Result<Request, String> {
    let Some(action) = args.next() else {
        return Ok(Request::Help);
    };
    let rest: Vec<_> = args.collect();
    let id = || rest.first().and_then(|v| v.parse().ok()).ok_or(USAGE);
    let speed = |s: &str| {
        super::parse_finite_f64(s, -60., 60.)
            .map(|v| (v * SCALE).round() as i32)
            .ok_or(USAGE)
    };
    let cmd = match (action.to_lowercase().as_str(), rest.as_slice()) {
        ("fauna", []) => return Ok(Request::Wildlife),
        ("atacar", [_]) => BodyCommand::Strike(id()?),
        ("conejo", [_, options @ ..]) => {
            let (coat, coords) = match options {
                [] => (None, &[][..]),
                ["auto", tail @ ..] => (None, tail),
                ["canela", tail @ ..] => (Some(0), tail),
                ["gris", tail @ ..] => (Some(1), tail),
                ["crema", tail @ ..] => (Some(2), tail),
                _ => return Err(USAGE.into()),
            };
            let pos = match coords {
                [] => None,
                [x, y, z] => Some([
                    parse_tp_coord(x).ok_or(USAGE)?,
                    parse_tp_coord(y).ok_or(USAGE)?,
                    parse_tp_coord(z).ok_or(USAGE)?,
                ]),
                _ => return Err(USAGE.into()),
            };
            return Ok(Request::Rabbit(id()?, coat, pos));
        }
        ("crear", [_, side, coords @ ..]) => {
            let side = side
                .parse()
                .ok()
                .filter(|n| (1..=128).contains(n))
                .ok_or(USAGE)?;
            let pos = match coords {
                [] => [
                    TpCoord::Relative(0.),
                    TpCoord::Relative(2.),
                    TpCoord::Relative(0.),
                ],
                [x, y, z] => [
                    parse_tp_coord(x).ok_or(USAGE)?,
                    parse_tp_coord(y).ok_or(USAGE)?,
                    parse_tp_coord(z).ok_or(USAGE)?,
                ],
                _ => return Err(USAGE.into()),
            };
            return Ok(Request::Spawn(id()?, side, pos));
        }
        ("perfil", [_, name]) => {
            return Ok(Request::Profile(
                id()?,
                ProfileName::new(name).ok_or(USAGE)?,
            ))
        }
        ("hambre", [_, n]) => BodyCommand::Hunger(
            id()?,
            n.parse::<u8>().ok().filter(|v| *v <= 100).ok_or(USAGE)?,
        ),
        ("ver", [_]) => return Ok(Request::Inspect(id()?)),
        ("quitar", [_]) => BodyCommand::Remove(id()?),
        ("mover", [_, x, z]) => BodyCommand::Walk(id()?, [speed(x)?, speed(z)?]),
        ("saltar", [_, h]) => {
            let height = super::parse_finite_f64(h, 1. / SCALE, 56.).ok_or(USAGE)?;
            BodyCommand::Jump(id()?, (height * SCALE).round() as u16)
        }
        ("gravedad", [g]) => BodyCommand::Gravity(g.parse().map_err(|_| USAGE)?),
        _ => return Err(USAGE.into()),
    };
    Ok(Request::Send(cmd))
}

impl App {
    pub(super) fn run_entity(&mut self, request: Request) {
        if request == Request::Help {
            for line in [
                "entidad conejo ID [auto|canela|gris|crema] [x y z] · centro de los pies",
                "Por defecto aparece delante de ti. Auto elige por semilla e ID.",
                "entidad perfil ID nombre · rabbit, companion, manual o un perfil propio",
                "entidad hambre ID 0..100 · el herbívoro busca pasto desde 30",
                "entidad fauna · población cercana y sus ID",
                "entidad atacar ID · ver el gesto defensivo del conejo, sin daño",
                "entidad crear ID lado [x y z] · lado en octavos (1..128), esquina mínima",
                "Posición opcional como tp. Por defecto ~ ~2 ~. El mismo ID reemplaza el cuerpo.",
                "entidad mover ID vx vz · control manual (-60..60 bloques/s) · 0 0 para parar",
                "entidad saltar ID altura · bloques (hasta 56) · requiere apoyo",
                "entidad ver ID | entidad quitar ID · crear es invisible, conejo es visible",
                "entidad gravedad 0..255 · bloques/s² · solo entidades del mundo",
            ] {
                self.console.print(line);
            }
            return;
        }
        let message = self.entity_result(request).unwrap_or_else(|error| error);
        self.console.print(message);
    }

    fn entity_result(&mut self, request: Request) -> Result<String, String> {
        let streamer = self.streamer.as_mut().ok_or("Falta cargar el mundo")?;
        let command = match request {
            Request::Wildlife => return Ok(streamer.wildlife_summary()),
            Request::Spawn(id, ..)
            | Request::Rabbit(id, ..)
            | Request::Profile(id, ..)
            | Request::Send(BodyCommand::Walk(id, _))
                if id >= crate::stream::WILD && streamer.wildlife_enabled() =>
            {
                return Err("ID reservado para población silvestre".into());
            }
            Request::Profile(id, name) => {
                streamer.body(id).ok_or("ID ausente o aún sin publicar")?;
                streamer.assign_profile(id, name.as_str())?;
                return Ok(format!("Perfil {} solicitado para #{id}", name.as_str()));
            }
            Request::Rabbit(id, coat, coords) => {
                let play = self.play.as_ref().ok_or("Se necesita un jugador")?;
                let feet = coords.map_or_else(
                    || play.rabbit_position(0.),
                    |p| std::array::from_fn(|i| p[i].resolve(play.player.pos[i])),
                );
                streamer.spawn_rabbit(id, coat, feet, play.yaw + std::f64::consts::PI)?;
                return Ok(format!(
                    "Conejo #{id} solicitado. Consulta su estado con entidad ver {id}"
                ));
            }
            Request::Inspect(id) => {
                let body = streamer.body(id).ok_or("ID ausente o aún sin publicar")?;
                let [x, y, z] = body.position().map(|v| f64::from(v) / SCALE);
                let state = match body.state() {
                    State::Waiting => "esperando terreno",
                    State::Embedded => "dentro de un sólido",
                    State::Grounded => "con apoyo",
                    State::Airborne if body.swimming() => "nadando",
                    State::Airborne => "sin apoyo",
                };
                let water = if body.touched_water() { " · agua" } else { "" };
                if let Some(line) = streamer.describe_behavior(id) {
                    self.console.print(line);
                }
                return Ok(format!("#{id} · {x:.4} {y:.4} {z:.4} · {state}{water}"));
            }
            Request::Spawn(id, side, coords) => {
                let origin = self
                    .play
                    .as_ref()
                    .ok_or("Se necesita un jugador")?
                    .player
                    .pos;
                let mut min = [0; 3];
                for i in 0..3 {
                    let v = (coords[i].resolve(origin[i]) * SCALE).round();
                    if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&v) {
                        return Err("Posición fuera del mundo".into());
                    }
                    min[i] = v as i32;
                }
                let body = Body::new(min, [i32::from(side) * MICRO; 3]).ok_or("Tamaño inválido")?;
                BodyCommand::Spawn(id, body)
            }
            Request::Send(BodyCommand::Gravity(value)) => {
                streamer.set_entity_gravity(self.args.save_dir.as_deref(), value)?;
                return Ok(format!("Gravedad de entidades · {value} bloques/s²"));
            }
            Request::Send(BodyCommand::Hunger(id, _))
                if streamer.describe_behavior(id).is_none() =>
            {
                return Err("Primero asigna un perfil con entidad perfil ID nombre".into());
            }
            Request::Send(command) => command,
            Request::Help => return Err(USAGE.into()),
        };
        streamer.send_body(command)?;
        Ok(String::from(
            "Orden enviada. Consulta el resultado con entidad ver ID",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console::{parse, Command};

    #[test]
    fn ordenes_de_comportamiento() {
        assert!(parse("entidad perfil 1 mod_orejas").is_ok());
        assert!(parse("/entidad hambre 1 100").is_ok());
        for args in [
            "perfil 2",
            "perfil 2 ../otro",
            "perfil 2 x y",
            "hambre 1 101",
            "hambre 1 -1",
        ] {
            assert!(parse(&format!("entidad {args}")).is_err());
        }
    }

    #[test]
    fn conejo_y_pelajes_se_validan_antes_del_tick() {
        assert_eq!(
            parse("entidad conejo 3"),
            Ok(Some(Command::Entity(Request::Rabbit(3, None, None))))
        );
        for coat in ["canela", "gris", "crema", "auto"] {
            assert!(parse(&format!("/entidad conejo 5 {coat} ~ ~2 1.5")).is_ok());
        }
        for args in [
            "",
            "2 azul",
            "2 auto 1 2",
            "2 crema 0 NaN 2",
            "2 gris 0 1 2 3",
        ] {
            assert!(parse(&format!("entidad conejo {args}")).is_err());
        }
    }

    #[test]
    fn entrada_valida_y_limites_de_la_consola() {
        assert_eq!(
            parse("/entidad mover 5 -1.5 0"),
            Ok(Some(Command::Entity(Request::Send(BodyCommand::Walk(
                5,
                [-384, 0]
            )))))
        );
        assert!(parse("entidad crear 8 1 ~ ~2 0.125").is_ok());
        assert!(parse("entidad gravedad 0").is_ok());
        for invalid in [
            "crear 1 0",
            "crear 1 129",
            "crear 9 1 5 6",
            "crear 1 1 0 inf 0",
            "saltar 7 -1",
            "gravedad 256",
            "mover 1 NaN 2",
            "mover 1 61 0",
            "ver 1 2",
        ] {
            assert!(parse(&format!("entidad {invalid}")).is_err(), "{invalid}");
        }
    }
}
