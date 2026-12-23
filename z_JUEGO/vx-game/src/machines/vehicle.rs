//! Carro modular de movimiento cardinal. Antes de avanzar se valida el conjunto
//! completo, incluido el espacio que necesita el conductor sobre la cabina.
use super::*;

impl Unit {
    pub(super) fn seat(
        &self,
        play: &FirstPerson,
        world: &Streamer,
    ) -> Result<[f64; 3], &'static str> {
        if !matches!(self.system, System::Cart(_)) {
            return Err("Apunta a un carro");
        }
        let [x, y, z] = self.at.map(f64::from);
        let pos = [x + 0.5, y + 3., z + 0.5];
        let r = play.player.half_width();
        let lo = [pos[0] - r, pos[1], pos[2] - r];
        let hi = [pos[0] + r, pos[1] + play.player.body_height(), pos[2] + r];
        if crate::player::obstructed(world, lo, hi) {
            return Err("Falta espacio sobre la cabina");
        }
        Ok(pos)
    }
}

impl Machines {
    pub(crate) fn drive(&mut self, play: &mut FirstPerson, world: &mut Streamer) -> bool {
        self.drive_at(world.game_tick(), play, world)
    }

    pub(super) fn drive_at(
        &mut self,
        tick: u64,
        play: &mut FirstPerson,
        world: &mut Streamer,
    ) -> bool {
        let Some(id) = self.mounted else {
            return false;
        };
        let Some(cart) = self.units.get(&id) else {
            self.mounted = None;
            return false;
        };
        let commands = play.input();
        // Un teletransporte cancela el viaje.
        if distance(play.player.pos, cart.at) > 16. || commands.jump {
            self.mounted = None;
            return false;
        }
        if tick.saturating_sub(self.last_move) < 5 {
            return true;
        }
        self.last_move = tick;
        let offset = if commands.forward != 0. {
            if commands.forward > 0. {
                0
            } else {
                2
            }
        } else if commands.strafe != 0. {
            if commands.strafe > 0. {
                1
            } else {
                3
            }
        } else {
            return true;
        };
        let direction = Axis::new((cart.axis.index() + offset) % 4).unwrap_or(cart.axis);
        let mut next = cart.clone();
        next.at = direction.step(cart.at, 1);
        let mut supported = true;
        next.cells(|mut cell, kind| {
            if kind == Kind::Wheel {
                cell[1] -= 1;
                supported &=
                    world.cell(cell) == TerrainCell::Solid && !self.occupied.contains_key(&cell);
            }
        });
        if supported && self.room(&next, Some(id), world, play) {
            if let Ok(pos) = next.seat(play, world) {
                self.register(id, next, world);
                play.player.teleport(pos);
            }
        }
        true
    }
}
