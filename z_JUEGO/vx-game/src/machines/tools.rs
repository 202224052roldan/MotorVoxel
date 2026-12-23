//! Los trabajos de terreno comienzan sólo con datos reales y se cobran al confirmar.
use super::*;
use crate::{
    building::{full_block_shape, full_cell_origin, overlaps_body},
    inventory::Item,
};
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc,
};

#[derive(Debug, Clone)]
pub(super) struct Tool {
    pub kind: Kind,
    pub phase: u16,
    pub fuel: u16,
    pub depth: u16,
    pub product: u16,
    pub count: u16,
    pub pending: Option<u64>,
    pub crop: Option<Arc<AtomicU8>>,
}

pub(super) fn overlaps(play: &FirstPerson, at: Cell) -> bool {
    overlaps_body(
        play.player.pos,
        play.player.half_width(),
        play.player.body_height(),
        full_cell_origin(at),
        &full_block_shape(),
    )
}

impl Tool {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            phase: 0,
            fuel: 0,
            depth: 0,
            product: 0,
            count: 0,
            pending: None,
            crop: None,
        }
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some() || self.crop.is_some()
    }
    pub fn confirm(&mut self, seq: u64, ok: bool) {
        if self.pending != Some(seq) {
            return;
        }
        self.pending = None;
        if ok {
            self.fuel -= 1;
            if self.kind == Kind::Drill {
                self.count += 1;
                self.depth += 1;
            }
        }
    }
    pub fn settle(&mut self) {
        if let Some(reply) = &self.crop {
            match reply.load(Ordering::Acquire) {
                0 => return,
                1 => {
                    self.fuel -= 1;
                    self.count += 1;
                }
                _ => {}
            }
            self.crop = None;
        }
    }
    pub fn tick(
        &mut self,
        dt: u64,
        at: Cell,
        axis: Axis,
        world: &mut Streamer,
        play: &FirstPerson,
    ) {
        self.settle();
        if self.fuel == 0 || self.count == CAPACITY || self.busy() || self.depth >= 32 {
            return;
        }
        let target = axis.step(at, 1);
        if world.machine_block(at).is_none() {
            return;
        }
        let time = u64::from(self.phase).saturating_add(dt);
        self.phase = (time % 100) as u16;
        if time < 100 {
            return;
        }
        // Una solicitud por herramienta. El siguiente ciclo necesita la respuesta del mundo.
        match self.kind {
            Kind::Piston => {
                let dest = axis.step(at, 2);
                if !overlaps(play, dest) && !world.machine_solids.contains(&target) {
                    self.pending = world.push_block(target, dest);
                }
            }
            Kind::Drill => {
                let mut cell = at;
                cell[1] -= 1 + i32::from(self.depth);
                let Some(block) = world.machine_block(cell) else {
                    return;
                };
                if world.machine_solids.contains(&cell) || overlaps(play, cell) {
                    return;
                }
                if block == vx_core::AIR {
                    self.depth += 1;
                    return;
                }
                let Some(item) = Item::block(block).and_then(Item::as_block) else {
                    return;
                };
                if self.count > 0 && self.product != item {
                    return;
                }
                if world
                    .erase_shape(full_cell_origin(cell), &full_block_shape())
                    .is_ok()
                {
                    self.pending = world.last_pending_sequence();
                    self.product = item;
                }
            }
            Kind::Harvester => {
                if world.machine_block(target) != Some(vx_core::AIR)
                    || world.machine_solids.contains(&target)
                {
                    return;
                }
                match world.crop_at(target) {
                    Some(crop) if crop.is_mature() => self.crop = world.reap_crop(target),
                    None => {
                        let _ = world.plant_crop(target);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
