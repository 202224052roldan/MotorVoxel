//! Máquinas de la partida. Un registro por conjunto, independiente de sus instancias visibles.
pub(crate) mod benchmark;
mod catalog;
mod commands;
mod industry;
#[cfg(test)]
mod industry_tests;
mod persistence;
#[cfg(test)]
mod tests;
mod tools;
mod vehicle;
mod visual;

use crate::{
    first_person::FirstPerson,
    player::{Cell as TerrainCell, Terrain},
    stream::Streamer,
};
pub use commands::Request;
use glam::Vec3;
use std::collections::BTreeMap;
use tools::Tool;
use visual::Visuals;
use vx_core::sim::{
    machines::{
        calendar::Calendar,
        factory::{Factory, Recipe, MAX_PARTS},
        transit::{Axis, Shuttle, CAPACITY},
        Behavior, Cell, Kind,
    },
    schedule::{Anchor, AnchorKind},
    FIXED_ONE,
};
use vx_render::{Camera, CharacterBatch};

const LIMIT: usize = 131_072;
// Presupuesto total independiente del límite por red. También acota el guardado.
const CELL_LIMIT: usize = 2_097_152;
const MAX_RANGE: i32 = 8_000_000;
const NEAR: f64 = 128.;
const MAX_ANCHORS: usize = 4;

#[derive(Clone, Debug)]
enum System {
    Plant(Factory),
    Zone(u8),
    Anchor(u32),
    Tool(Tool),
    Cart(u8),
    Train(Shuttle),
}

#[derive(Clone, Debug)]
struct Unit {
    at: Cell,
    axis: Axis,
    system: System,
}

fn above(mut cell: Cell) -> Cell {
    cell[1] += 1;
    cell
}
fn distance(p: [f64; 3], cell: Cell) -> f64 {
    (0..3)
        .map(|i| (p[i] - f64::from(cell[i]) - 0.5).powi(2))
        .sum()
}
fn position(p: Cell) -> Vec3 {
    Vec3::from_array(p.map(|v| v as f32))
}
fn valid(p: Cell) -> bool {
    p.into_iter().all(|v| (-MAX_RANGE..=MAX_RANGE).contains(&v))
}

impl Unit {
    fn cells(&self, mut visit: impl FnMut(Cell, Kind)) {
        let point = |n| self.axis.step(self.at, n);
        match &self.system {
            System::Plant(f) => {
                for (&p, &k) in f.parts() {
                    visit(p, k)
                }
            }
            System::Zone(_) => visit(self.at, Kind::Core),
            System::Anchor(_) => visit(self.at, Kind::Anchor),
            System::Tool(t) => visit(self.at, t.kind),
            System::Cart(len) => {
                for n in 0..i32::from(*len) {
                    visit(point(n), Kind::Wheel);
                    visit(above(point(n)), Kind::Platform);
                }
                visit(above(above(point(0))), Kind::Cab);
            }
            System::Train(line) => {
                let end = i32::from(line.length());
                for n in 0..=end {
                    visit(
                        point(n),
                        if n == 0 || n == end {
                            Kind::Station
                        } else {
                            Kind::Rail
                        },
                    );
                }
            }
        }
    }
    fn anchor(&self, id: u32) -> Option<Anchor> {
        if let System::Anchor(radius) = self.system {
            Some(Anchor::new(
                u64::from(id),
                AnchorKind::Machine,
                self.at.map(|v| v * FIXED_ONE),
                radius,
            ))
        } else {
            None
        }
    }
    fn paint_train(&self, out: &mut Visuals, yaw: f32, elapsed: u64) {
        if let System::Train(line) = &self.system {
            let mut line = line.clone();
            line.advance(elapsed);
            let d = position(self.axis.step([0; 3], 1));
            // Ajustar el recorrido útil al largo de los dos coches entre los andenes.
            let length = f32::from(line.length());
            let fraction = (line.quarters() as f32 * 0.25 - 1.) / (length - 2.);
            let front = position(self.at) + d * (2. + fraction * (length - 3.)) + Vec3::Y * 0.12;
            out.piece(
                Kind::Engine,
                front,
                yaw,
                (line.quarters() % 16) as f32 / 16.,
            );
            out.piece(
                Kind::Wagon,
                front - d,
                yaw,
                (line.quarters() % 16) as f32 / 16.,
            );
        }
    }
}

#[derive(Clone, Debug)]
struct Style {
    id: String,
    model: Kind,
    speed: u16,
}

#[derive(Default)]
pub(crate) struct Machines {
    units: BTreeMap<u32, Unit>,
    next_id: u32,
    catalog: catalog::Catalog,
    styles: BTreeMap<u32, Style>,
    industry: industry::Industry,
    occupied: BTreeMap<Cell, (u32, Kind)>,
    last_tick: Option<u64>,
    mounted: Option<u32>,
    last_move: u64,
    demo: bool,
    visuals: Visuals,
}

impl Machines {
    pub(crate) fn load_catalog(&mut self, args: &[String]) {
        let dir = args
            .windows(2)
            .find(|a| a[0] == "--maquinas")
            .map_or("assets/maquinas", |a| a[1].as_str());
        self.catalog = match catalog::Catalog::load(std::path::Path::new(dir)) {
            Ok(catalog) => catalog,
            Err(error) => {
                eprintln!("[F11] {error}. Se conservan las recetas de las máquinas guardadas.");
                catalog::Catalog::default()
            }
        };
    }

    fn room(&self, unit: &Unit, except: Option<u32>, world: &Streamer, play: &FirstPerson) -> bool {
        let mut clear = true;
        let mut added = 0;
        unit.cells(|cell, kind| {
            if !clear
                || except
                    .is_some_and(|id| self.occupied.get(&cell).is_some_and(|entry| entry.0 == id))
            {
                return;
            }
            added += 1;
            clear = valid(cell)
                && !self.occupied.contains_key(&cell)
                && world.machine_block(cell) == Some(vx_core::AIR)
                && world.crop_at(cell).is_none()
                && !tools::overlaps(play, cell);
            if kind == Kind::Rail {
                clear &= world.machine_block(above(cell)) == Some(vx_core::AIR)
                    && world.crop_at(above(cell)).is_none()
                    && !self.occupied.contains_key(&above(cell));
            }
        });
        clear && self.occupied.len() + added <= CELL_LIMIT
    }
    fn free_id(&mut self) -> Option<u32> {
        let mut id = self.next_id.max(1);
        while self.units.contains_key(&id) {
            id = id.checked_add(1)?;
        }
        self.next_id = id;
        (self.units.len() < LIMIT).then_some(id)
    }
    fn register(&mut self, id: u32, unit: Unit, world: &mut Streamer) {
        self.unregister(id, world);
        if let Some(anchor) = unit.anchor(id) {
            world.add_anchor(anchor);
        }
        unit.cells(|cell, kind| {
            self.occupied.insert(cell, (id, kind));
            self.industry.add_cell(id, cell, kind);
            if kind == Kind::Rail {
                world.machine_tracks.extend([cell, above(cell)]);
            } else {
                world.machine_solids.insert(cell);
            }
        });
        self.units.insert(id, unit);
        self.attach_schedule(id);
    }
    fn unregister(&mut self, id: u32, world: &mut Streamer) {
        if let Some(old) = self.units.remove(&id) {
            self.next_id = self.next_id.min(id);
            self.industry.detach(id, &old);
            if let System::Zone(r) = old.system {
                self.refresh_zone(old.at, r);
            }
            if matches!(old.system, System::Anchor(_)) {
                world.remove_anchor(u64::from(id));
            }
            old.cells(|cell, kind| {
                self.occupied.remove(&cell);
                self.industry.drop_cell(id, cell);
                if kind == Kind::Rail {
                    world.machine_tracks.remove(&cell);
                    world.machine_tracks.remove(&above(cell));
                } else {
                    world.machine_solids.remove(&cell);
                }
            });
        }
    }
    pub(crate) fn tick(&mut self, world: &mut Streamer, play: &FirstPerson) {
        self.advance(world.game_tick(), world, play);
    }
}
