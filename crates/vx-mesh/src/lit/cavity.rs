//! La luz del mundo sigue almacenada por bloque. Al mallar, los huecos de
//! celdas opacas pueden compartir luz si sus microcubos de aire comparten cara.
//! La caché solo vive durante el mallado fino de una sección.

use super::{ao, BlockId, LightCell, LightHalo, AIR, SEC};
use std::collections::BTreeMap;

const COUNT: usize = 8 * 8 * 8;
type Cell = [i32; 3];
type Micro = [u8; 3];

// Los valores 0..=255 son niveles definitivos de ambos canales empaquetados.
const SOLID: u16 = 256;
const UNSEEN: u16 = 257;
const PENDING: u16 = 258;

fn index([x, y, z]: Micro) -> usize {
    (usize::from(y) * 8 + usize::from(z)) * 8 + usize::from(x)
}

enum Exit {
    Light(LightCell),
    Passage(Cell),
}

struct Cavity<'a> {
    exits: [Option<(ao::AoCell<'a>, Exit)>; 6],
    levels: [u16; COUNT],
}

impl<'a> Cavity<'a> {
    fn new(
        cell: Cell,
        values: &[BlockId; COUNT],
        volume: &'a ao::AoVolume<'_, '_>,
        lights: &LightHalo<'_>,
    ) -> Self {
        let exits = std::array::from_fn(|dir| {
            let (dx, dy, dz) = crate::dir_offset(dir as u8);
            let next = [cell[0] + dx, cell[1] + dy, cell[2] + dz];
            let inside = next.iter().all(|v| (-1..=SEC as i32).contains(v));
            let neighbor = if inside {
                volume.cell(next)
            } else {
                // En la frontera se conserva la muestra de luz inmediata de la
                // sección vecina. No se indexa Padded fuera de su única capa.
                // Un bloque macizo o una sección sin luz ya aportan cero.
                volume
                    .parts_at(next)
                    .map_or(ao::AoCell::Full(AIR), ao::AoCell::Parts)
            };
            let exit = if !neighbor.is_light_opaque() {
                Exit::Light(lights.cell_at(next))
            } else if inside && neighbor.uniform_material().is_none() {
                Exit::Passage(next)
            } else {
                return None;
            };
            Some((neighbor, exit))
        });
        Self {
            exits,
            levels: values.map(|v| if v == AIR { UNSEEN } else { SOLID }),
        }
    }

    // Se conserva la posición tangencial exacta al cruzar la frontera del bloque.
    fn exit(&self, dir: usize, mut pos: Micro) -> Option<(&Exit, Micro)> {
        let (neighbor, exit) = self.exits[dir].as_ref()?;
        pos[dir / 2] = if dir.is_multiple_of(2) { 0 } else { 7 };
        (!neighbor.solid_micro(pos)).then_some((exit, pos))
    }

    fn direct(&self, mut pos: Micro, dir: u8) -> Option<LightCell> {
        // Las losas conservan la muestra inmediata, incluido el filtro del agua.
        let axis = usize::from(dir / 2);
        let step = if dir.is_multiple_of(2) { 1 } else { u8::MAX };
        while pos[axis] < 8 && self.levels[index(pos)] != SOLID {
            pos[axis] = pos[axis].wrapping_add(step);
        }
        if pos[axis] >= 8 {
            if let Some((Exit::Light(light), _)) = self.exit(usize::from(dir), pos) {
                return Some(*light);
            }
        }
        None
    }

    fn flood(&mut self, start: Micro, passages: &mut Vec<(Cell, Micro)>, light: &mut LightCell) {
        let mut queue = [[0u8; 3]; COUNT];
        queue[0] = start;
        self.levels[index(start)] = PENDING;
        let (mut head, mut tail) = (0, 1);
        while head < tail {
            let pos = queue[head];
            head += 1;
            for dir in 0..6 {
                let axis = dir / 2;
                let mut next = pos;
                next[axis] = pos[axis].wrapping_add(if dir % 2 == 0 { 1 } else { u8::MAX });
                if next[axis] >= 8 {
                    match self.exit(dir, pos) {
                        Some((Exit::Light(l), _)) => {
                            let sky = light.sky().max(l.sky());
                            let block = light.block().max(l.block());
                            *light = LightCell::unpack(sky | (block << 4));
                        }
                        Some((Exit::Passage(cell), micro)) => passages.push((*cell, micro)),
                        None => {}
                    }
                } else if self.levels[index(next)] == UNSEEN {
                    self.levels[index(next)] = PENDING;
                    queue[tail] = next;
                    tail += 1;
                }
            }
        }
    }
}

/// Solo se crean entradas para celdas parciales opacas que exponen un hueco.
/// La cola local de 8³ se reutiliza al cruzar de celda, sin recursión.
pub(super) struct CavityLight<'a> {
    volume: &'a ao::AoVolume<'a, 'a>,
    lights: &'a LightHalo<'a>,
    cells: BTreeMap<Cell, Box<Cavity<'a>>>,
    passages: Vec<(Cell, Micro)>,
    touched: Vec<Cell>,
}

impl<'a> CavityLight<'a> {
    pub(super) fn new(volume: &'a ao::AoVolume<'a, 'a>, lights: &'a LightHalo<'a>) -> Self {
        Self {
            volume,
            lights,
            cells: BTreeMap::new(),
            passages: Vec::new(),
            touched: Vec::new(),
        }
    }

    pub(super) fn sample(&mut self, cell: Cell, start: Micro, dir: u8) -> LightCell {
        let load = |key| {
            Box::new(Cavity::new(
                key,
                &self.volume.cell(key).raster(),
                self.volume,
                self.lights,
            ))
        };
        let cavity = self.cells.entry(cell).or_insert_with(|| load(cell));
        if let Some(light) = cavity.direct(start, dir) {
            return light;
        }
        let level = cavity.levels[index(start)];
        if level != UNSEEN {
            return LightCell::unpack(level as u8);
        }
        let mut light = LightCell::DARK;
        cavity.flood(start, &mut self.passages, &mut light);
        self.touched.push(cell);
        while let Some((next, micro)) = self.passages.pop() {
            let other = self.cells.entry(next).or_insert_with(|| load(next));
            if other.levels[index(micro)] == UNSEEN {
                other.flood(micro, &mut self.passages, &mut light);
                self.touched.push(next);
            }
        }
        // No fijar el nivel hasta conocer todas las bocas de la componente.
        for key in self.touched.drain(..) {
            if let Some(cavity) = self.cells.get_mut(&key) {
                for level in &mut cavity.levels {
                    if *level == PENDING {
                        *level = u16::from(light.pack());
                    }
                }
            }
        }
        light
    }
}
