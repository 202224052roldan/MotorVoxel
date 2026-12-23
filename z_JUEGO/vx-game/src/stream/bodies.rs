//! F10.1. La simulación es dueña de los cuerpos y de las máscaras derivadas del terreno.
use std::collections::BTreeMap;
use std::path::Path;
use vx_core::boxels;
use vx_core::sim::body::navigation::Navigation;
use vx_core::sim::body::{Body, Cell, Occupancy, State, Terrain, DEFAULT_GRAVITY};
use vx_jobs::Coord3;

use super::behavior::{Controller, Status};
use super::blocks::{BlockAuthority, BlockCommand};
use super::profiles::Profile;
use super::rabbits::Rabbit;
use super::sim::SimWorld;
use super::simulation::SimulationCommand;
use super::Streamer;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BodyCommand {
    Spawn(u64, Body),
    Rabbit(u64, Body, u8, [i32; 2]),
    Remove(u64),
    Walk(u64, [i32; 2]),
    Jump(u64, u16),
    Hunger(u64, u8),
    Strike(u64),
    Gravity(u8),
}

type Masks = BTreeMap<Coord3, BTreeMap<[i32; 3], Occupancy>>;

#[derive(Default)]
pub(super) struct Bodies {
    pub(super) active: BTreeMap<u64, Body>,
    pub(super) controllers: BTreeMap<u64, Controller>,
    pub(super) player: Option<[i32; 3]>,
    pub(super) rabbits: BTreeMap<u64, Rabbit>,
    strikes: std::collections::BTreeSet<u64>,
    gravity: Option<u8>,
    masks: Masks,
    pub(super) navigation: Navigation,
}

impl Bodies {
    pub(super) fn assign(&mut self, id: u64, profile: Arc<Profile>) {
        if let Some(body) = self.active.get_mut(&id) {
            body.walk([0; 2]);
            self.controllers.insert(id, Controller::new(id, profile));
        }
    }

    pub(super) fn reports(&self) -> Vec<Status> {
        self.controllers
            .values()
            .map(|c| c.status.clone())
            .collect()
    }

    pub(super) fn apply(&mut self, command: BodyCommand) {
        match command {
            BodyCommand::Strike(id) => {
                if self.rabbits.contains_key(&id) {
                    self.strikes.insert(id);
                }
            }
            BodyCommand::Hunger(id, level) => {
                if let Some(c) = self.controllers.get_mut(&id) {
                    c.status.hunger = level;
                }
            }
            BodyCommand::Gravity(g) => {
                self.navigation.clear();
                self.gravity = Some(g);
            }
            BodyCommand::Spawn(id, body) => {
                self.controllers.remove(&id);
                self.rabbits.remove(&id);
                self.active.insert(id, body);
            }
            BodyCommand::Rabbit(id, body, coat, direction) => {
                self.controllers.remove(&id);
                self.rabbits
                    .insert(id, Rabbit::new(id, body, coat, direction));
                self.active.insert(id, body);
            }
            BodyCommand::Remove(id) => {
                self.strikes.remove(&id);
                self.controllers.remove(&id);
                self.active.remove(&id);
                self.rabbits.remove(&id);
                if self.active.is_empty() {
                    self.masks.clear();
                    self.navigation.clear();
                }
            }
            BodyCommand::Walk(id, velocity) => {
                // Una orden horizontal explícita devuelve el control al jugador.
                self.controllers.remove(&id);
                if let Some(body) = self.active.get_mut(&id) {
                    body.walk(velocity);
                }
            }
            BodyCommand::Jump(id, height) => {
                if let Some(body) = self.active.get_mut(&id) {
                    body.jump(height);
                }
            }
        }
    }

    pub(super) fn blocks_changed(&mut self, command: &BlockCommand, changed: &[[i32; 3]]) {
        match command {
            BlockCommand::Load { coord, .. } | BlockCommand::Unload(coord) => {
                self.navigation.section_changed(*coord);
                self.masks.remove(coord);
            }
            BlockCommand::Bootstrap { .. } | BlockCommand::Import { .. } => {
                self.navigation.clear();
                self.masks.clear();
            }
            BlockCommand::Edit { .. } => self.invalidate(changed),
            BlockCommand::Acknowledge(_) => {}
        }
    }

    pub(super) fn invalidate(&mut self, changed: &[[i32; 3]]) {
        self.navigation.invalidate(changed);
        if self.masks.is_empty() {
            return;
        }
        for &cell in changed {
            if let Some(section) = self.masks.get_mut(&cell.map(|v| v.div_euclid(32))) {
                section.remove(&cell);
            }
        }
    }

    pub(super) fn contact(
        &mut self,
        pasture: &super::wildlife::Pasture<'_>,
        mut from: [i32; 3],
        mut to: [i32; 3],
    ) -> bool {
        // Un barrido corto a la altura del cuerpo evita capturas a través de muros y del cincel.
        for p in [&mut from, &mut to] {
            p[1] = p[1].saturating_add(vx_core::sim::FIXED_ONE / 5);
        }
        let mut terrain = View {
            section: None,
            blocks: pasture.blocks,
            water: pasture.water,
            masks: &mut self.masks,
            gravity: 0,
        };
        vx_core::sim::body::clear_contact(&mut terrain, from, to)
    }

    pub(super) fn fits(&mut self, pasture: &super::wildlife::Pasture<'_>, body: Body) -> bool {
        self.placed(pasture, body).is_some()
    }

    pub(super) fn placed(
        &mut self,
        pasture: &super::wildlife::Pasture<'_>,
        mut body: Body,
    ) -> Option<Body> {
        // La misma colisión exacta que al caminar. La prueba no desplaza al individuo.
        let mut terrain = View {
            section: None,
            blocks: pasture.blocks,
            water: pasture.water,
            masks: &mut self.masks,
            gravity: 0,
        };
        body.step(&mut terrain);
        (!matches!(body.state(), State::Waiting | State::Embedded)).then_some(body)
    }

    pub(super) fn step(&mut self, pasture: &mut super::wildlife::Pasture<'_>, tick: u64) {
        self.navigation.begin(tick);
        if self.active.is_empty() {
            return;
        }
        let mut terrain = View {
            section: None,
            blocks: pasture.blocks,
            water: pasture.water,
            masks: &mut self.masks,
            gravity: self.gravity.unwrap_or(DEFAULT_GRAVITY),
        };
        // Los dos mapas auxiliares son subconjuntos de active y comparten su
        // orden por ID. También hay cuerpos de consola sin IA o sin modelo.
        let mut controls = self.controllers.iter_mut().peekable();
        let mut models = self.rabbits.iter_mut().peekable();
        for (id, body) in &mut self.active {
            let mut control = controls.next_if(|(key, _)| *key == id).map(|(_, c)| c);
            if let Some(controller) = control.as_deref_mut() {
                controller.step(
                    body,
                    &mut terrain,
                    pasture,
                    self.player,
                    tick,
                    &mut self.navigation,
                );
            } else {
                body.step(&mut terrain);
            }
            if let Some((_, rabbit)) = models.next_if(|(key, _)| *key == id) {
                let control = control.as_deref();
                let action = control.map(|c| c.status.action).unwrap_or_default();
                rabbit.alert = action.stalk;
                rabbit.sniffing = control.is_some_and(|c| c.roam.sniffing);
                rabbit.set_activity(
                    control.is_some_and(|c| c.eating > 0) || action.feeding,
                    self.strikes.remove(id) || action.strike,
                );
                rabbit.advance(body);
            }
        }
        self.navigation.resolve(&mut terrain, tick, |id, route| {
            if let Some(controller) = self.controllers.get_mut(&id) {
                controller.accept(route);
            }
        });
    }

    pub(super) fn rabbits(&self) -> Vec<Rabbit> {
        let mut poses = Vec::with_capacity(self.rabbits.len());
        poses.extend(self.rabbits.values().copied().filter(Rabbit::visible));
        poses
    }

    pub(super) fn snapshot(&self) -> Vec<(u64, Body)> {
        self.active.iter().map(|(&id, &body)| (id, body)).collect()
    }
}

// La vista vive solo durante el paso actual. El terreno y el agua son
// inmutables durante ese paso, incluso si el barrido cruza una sección.
struct LocalSection<'a> {
    coord: Coord3,
    base: &'a vx_core::Section,
    shapes: Option<Arc<boxels::ShapeSection>>,
    water: Option<&'a [u8]>,
}

struct View<'a> {
    section: Option<LocalSection<'a>>,
    blocks: &'a BlockAuthority,
    water: Option<&'a SimWorld>,
    masks: &'a mut Masks,
    gravity: u8,
}

impl Terrain for View<'_> {
    fn gravity_at(&self, _: [i32; 3]) -> u8 {
        self.gravity
    }

    fn water_height(&mut self, pos: [i32; 3]) -> i32 {
        use vx_core::sim::FIXED_ONE;
        use vx_core::water::{FALLING, LEVEL_MASK, MAX_LEVEL};
        if !matches!(self.cell(pos), Some(Cell::Water)) {
            return 0;
        }
        let byte = self
            .section
            .as_ref()
            .and_then(|s| s.water)
            .map(|layer| {
                let [x, y, z] = pos.map(|v| v.rem_euclid(32) as usize);
                layer[vx_core::idx(x, y, z)]
            })
            .filter(|&v| v != 0)
            .unwrap_or(MAX_LEVEL);
        if byte & FALLING != 0 {
            FIXED_ONE
        } else {
            i32::from((byte & LEVEL_MASK).max(1)) * FIXED_ONE / 8
        }
    }

    fn cell(&mut self, pos: [i32; 3]) -> Option<Cell<'_>> {
        let coord = pos.map(|v| v.div_euclid(32));
        // Una edición guardada puede sobrevivir a la descarga de su sección.
        if self.section.as_ref().is_none_or(|s| s.coord != coord) {
            self.section = Some(LocalSection {
                coord,
                base: self.blocks.base_section(coord)?,
                shapes: self.blocks.edits.snapshot(coord),
                water: self.water.and_then(|w| w.layer(coord)),
            });
        }
        let section = self.section.as_ref()?;
        let local = pos.map(|v| v.rem_euclid(32) as u8);
        let pieces = section.shapes.as_ref().and_then(|s| s.get(local));
        if let Some(parts) = pieces {
            match parts.pieces() {
                [] => {} // El aire explícito elimina también el agua del terreno base.
                boxes if boxes.len() <= 4 => return Some(Cell::Pieces(boxes)),
                boxes => {
                    let mask = self
                        .masks
                        .entry(coord)
                        .or_default()
                        .entry(pos)
                        .or_insert_with(|| Occupancy::from_pieces(boxes));
                    return Some(Cell::Mask(mask));
                }
            }
        } else {
            let [x, y, z] = local.map(usize::from);
            let block = section.base.get(x, y, z);
            if boxels::is_solid(block) {
                return Some(Cell::Solid);
            }
            if vx_core::same_material(block, vx_core::WATER) {
                return Some(Cell::Water);
            }
        }
        Some(
            if section
                .water
                .is_some_and(|layer| SimWorld::layer_has_water(layer, pos))
            {
                Cell::Water
            } else {
                Cell::Air
            },
        )
    }
}

impl Streamer {
    pub(crate) fn restore_entity_gravity(&mut self, dir: &Path) -> Result<(), String> {
        let text = match std::fs::read_to_string(dir.join("gravedad-entidades.txt")) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("No se pudo leer la gravedad del mundo: {e}")),
        };
        let gravity = text
            .trim()
            .parse()
            .map_err(|_| "Gravedad inválida en gravedad-entidades.txt")?;
        self.send_body(BodyCommand::Gravity(gravity))
    }

    pub(crate) fn set_entity_gravity(
        &mut self,
        dir: Option<&Path>,
        gravity: u8,
    ) -> Result<(), String> {
        if let Some(dir) = dir {
            crate::atomic_write::write(
                &dir.join("gravedad-entidades.txt"),
                format!("{gravity}\n").as_bytes(),
            )
            .map_err(|e| format!("No se pudo guardar la gravedad: {e}"))?;
        }
        self.send_body(BodyCommand::Gravity(gravity))
    }

    pub(crate) fn send_body(&mut self, cmd: BodyCommand) -> Result<(), String> {
        if !self.ensure_sim()?.send(SimulationCommand::Body(cmd)) {
            return Err(String::from("Simulación no disponible"));
        }
        Ok(())
    }

    pub(crate) fn body(&self, id: u64) -> Option<&Body> {
        let bodies = &self.sim.as_ref()?.bodies;
        let index = bodies.binary_search_by_key(&id, |entry| entry.0).ok()?;
        Some(&bodies[index].1)
    }
}
