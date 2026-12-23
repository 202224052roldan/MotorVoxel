//! Cada superficie da una ración. Solo se almacenan las ya consumidas.
use super::{BlockAuthority, Farm, SimWorld, B};
use std::collections::{BTreeMap, BTreeSet};
use vx_core::sim::TICK_HZ;

pub(super) const REGROW: u64 = 90 * TICK_HZ as u64;
pub(super) type Cell = [i32; 3];

#[derive(Clone, Default)]
pub(in crate::stream) struct Reserve {
    pub(super) empty: BTreeMap<Cell, u64>,
    ready: BTreeSet<(u64, Cell)>,
}

impl Reserve {
    pub(super) fn insert(&mut self, cell: Cell, at: u64) {
        self.empty.insert(cell, at);
        self.ready.insert((at, cell));
    }

    pub(super) fn restore(&mut self, now: u64) {
        // La elegibilidad depende del plazo, incluso si quedan vencimientos por limpiar.
        for _ in 0..32 {
            let Some(&(at, cell)) = self.ready.first() else {
                break;
            };
            if at > now {
                break;
            }
            self.ready.pop_first();
            if self.empty.get(&cell) == Some(&at) {
                self.empty.remove(&cell);
            }
        }
    }
}

pub(in crate::stream) struct Pasture<'a> {
    pub blocks: &'a BlockAuthority,
    pub water: Option<&'a SimWorld>,
    pub farm: &'a Farm,
    pub reserve: Option<&'a mut Reserve>,
    pub now: u64,
}

impl Pasture<'_> {
    /// Busca apoyo para los pies saltando secciones ausentes sin pedir su carga.
    pub(super) fn highest_surface(&self, x: i32, z: i32, low: i32, high: i32) -> Option<i32> {
        // La sección se elige por el suelo, incluso si los pies quedan en la siguiente.
        let mut top = high - 1;
        while top >= low - 1 {
            let bottom = (top.div_euclid(32) * 32).max(low - 1);
            if self.blocks.is_loaded([x, top, z]) {
                if let Some(y) = (bottom..=top)
                    .rev()
                    .find(|&y| self.surface([x, y + 1, z]).is_some())
                {
                    return Some(y + 1);
                }
            }
            top = bottom - 1;
        }
        None
    }

    pub(in crate::stream) fn available(&self, feet: Cell) -> bool {
        if feet[1].rem_euclid(B) != 0 {
            return false;
        }
        let [x, y, z] = feet.map(|v| v.div_euclid(B));
        self.surface([x, y, z]).is_some()
    }

    pub(super) fn surface(&self, cell: Cell) -> Option<vx_core::BlockId> {
        let [x, y, z] = cell;
        let ground = [x, y - 1, z];
        let block = self.blocks.block_at(ground)?;
        if !vx_core::is_grass_top(block)
            || self.blocks.is_partial(ground)
            || self.blocks.block_at(cell) != Some(vx_core::AIR)
            || self.blocks.is_partial(cell)
            || self.farm.field().get(cell).is_some()
            || self.water.is_some_and(|w| w.has_water_layer_at(cell))
            || self
                .reserve
                .as_ref()
                .and_then(|r| r.empty.get(&cell))
                .is_some_and(|at| *at > self.now)
        {
            return None;
        }
        Some(vx_core::material_id(block))
    }

    // Solo después de completar el segundo de pastoreo. El orden por ID arbitra empates.
    pub(in crate::stream) fn consume(&mut self, feet: Cell) {
        if let Some(r) = &mut self.reserve {
            r.insert(
                feet.map(|v| v.div_euclid(B)),
                self.now.saturating_add(REGROW),
            );
        }
    }
}
