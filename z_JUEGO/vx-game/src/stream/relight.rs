//! F8-P5.3: luz incremental tras una edición, en un worker.
//!
//! Antes, cada edición invalidaba las 9 columnas de luz de su entorno y las recalculaba
//! enteras (62x62 celdas por toda la altura) aunque la luz no cambiara. Ahora:
//!
//! * Una edición solo toca la luz si cambió lo que la luz lee de la celda: el **coste de
//!   transmisión** o la **emisión** (`vx_core::block_light::cell_light`). Tallar un trozo de
//!   piedra o cambiar tierra por piedra en una celda que sigue opaca no invalida nada.
//! * Si cambió, la celda entra en `relight_sky` / `relight_block` y un único trabajo
//!   [`vx_jobs::Job::Relight`] (decremento + incremento, ver `vx_core::relight`) actualiza la
//!   luz **guardada** de la ventana de secciones que alcanza la luz. Devuelve solo las
//!   secciones que cambiaron de verdad.
//! * Solo se re-mallan esas secciones y las vecinas que leen su capa de borde.
//!
//! # Cuándo se cae al recálculo de columnas
//!
//! La luz incremental parte de que la luz guardada es el punto fijo de la geometría anterior.
//! Si no puede asegurarlo, el camino de siempre (invalidar el 3×3 de columnas) sigue siendo la
//! respuesta, y es exacto por construcción:
//!
//! * alguna columna de la ventana está sucia, pendiente o en vuelo;
//! * la ventana no cabe en [`RELIGHT_MAX_SLOTS`] secciones o la edición toca más de
//!   [`RELIGHT_MAX_CELLS`] celdas;
//! * la celda editada no tiene luz guardada, o la luz alcanzaría una sección que no la tiene
//!   (por ejemplo un pozo de cielo que baja más allá de la banda de luz): `NeedsFull`;
//! * el trabajo falla.
//!
//! # Vigencia
//!
//! El resultado lleva los `Arc` de geometría, formas y luz de toda la ventana. Si alguno ya
//! no es el vigente (otra edición, otra luz, una columna que entra o sale) se descarta y las
//! celdas siguen pendientes: el siguiente despacho vuelve a empezar con datos frescos.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::light::section_has_block;
use super::*;
use vx_core::block_light::cell_light;
use vx_core::boxels::CellChange;
use vx_core::relight::{RelightError, RelightInput, RelightOutput, RelightSlot};
use vx_jobs::RelightWork;

/// Celdas editadas pendientes por encima de las cuales no se usa la ruta incremental.
pub(super) const RELIGHT_MAX_CELLS: usize = 512;
/// Secciones de la ventana por encima de las cuales no se usa la ruta incremental.
pub(super) const RELIGHT_MAX_SLOTS: usize = 512;
/// Radio, en secciones, de las mallas que esperan a la luz de una celda pendiente: la luz
/// cambia a ≤ 14 celdas (una sección) y una malla lee una sección más allá.
const HOLD_RADIUS: i32 = 2;

/// Contadores de la luz incremental (F8-P5.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RelightStats {
    /// Celdas editadas que cambiaron lo que lee la luz (cielo o bloque), acumuladas.
    pub cells: u64,
    /// Trabajos despachados.
    pub jobs: u64,
    /// Resultados aceptados.
    pub applied: u64,
    /// Resultados descartados por no ser vigentes (se reintentan).
    pub stale: u64,
    /// Veces que se cayó al recálculo de columnas.
    pub fallbacks: u64,
    /// Celdas que viajaron por esa vía.
    pub fallback_cells: u64,
    /// Secciones de luz cuyo contenido cambió y se re-mallaron por ello.
    pub sections_changed: u64,
    /// Celdas apagadas por la pasada de decremento, acumuladas.
    pub removed: u64,
    /// Mejoras de nivel de la pasada de incremento, acumuladas.
    pub raised: u64,
    /// Microsegundos de worker gastados en estos trabajos.
    pub worker_us: u64,
}

impl Streamer {
    /// Contadores de la luz incremental.
    pub fn relight_stats(&self) -> RelightStats {
        self.relight_stats
    }

    /// Celdas editadas que esperan a la luz incremental (cielo, bloque).
    pub fn relight_pending(&self) -> (usize, usize) {
        (self.relight_sky.len(), self.relight_block.len())
    }

    /// Bloque del terreno de una celda de mundo, si su sección está cargada.
    fn terrain_block(&self, cell: [i32; 3]) -> Option<vx_core::BlockId> {
        let section = cell.map(|v| v.div_euclid(32));
        let local = cell.map(|v| v.rem_euclid(32) as usize);
        Some(self.loaded.get(&section)?.get(local[0], local[1], local[2]))
    }

    /// Anota qué celdas editadas cambiaron lo que la luz lee de ellas.
    ///
    /// Una edición que no cambia ni el coste de transmisión ni la emisión (tallar un trozo de
    /// un bloque que sigue tapando la luz, cambiar el material de una celda opaca por otro sin
    /// emisión) **no deja nada pendiente**: la luz guardada sigue siendo exacta.
    pub(super) fn note_light_changes(&mut self, changes: &[CellChange]) {
        let empty = EmissionTable::default();
        let table = self.emissions.as_deref().unwrap_or(&empty);
        let block_channel = !table.is_empty();
        let mut sky = Vec::new();
        let mut block = Vec::new();
        for change in changes {
            let Some(base) = self.terrain_block(change.cell) else {
                continue;
            };
            let before = cell_light(base, change.before.as_ref(), table);
            let after = cell_light(base, self.edits.cell(change.cell), table);
            if before.cost != after.cost {
                sky.push(change.cell);
            }
            if block_channel && before != after {
                block.push(change.cell);
            }
        }
        if sky.is_empty() && block.is_empty() {
            return;
        }
        self.relight_stats.cells += sky.len().max(block.len()) as u64;
        let total = self.relight_sky.len() + self.relight_block.len() + sky.len() + block.len();
        self.relight_sky.extend(sky);
        self.relight_block.extend(block);
        if total > RELIGHT_MAX_CELLS {
            self.relight_fallback();
        } else {
            self.refresh_relight_hold();
        }
    }

    /// ¿Se puede confiar en la luz guardada de la columna para actualizarla de forma
    /// incremental? Cargada, con la banda vigente y sin ningún trabajo de columna pendiente.
    fn relight_column_clean(&self, col: Coord2) -> bool {
        self.loaded_cols.contains(&col)
            && self.light_covers(col)
            && !self.light_pending.contains(&col)
            && !self.light_inflight.contains(&col)
    }

    /// Cae al recálculo de columnas: invalida el 3×3 alrededor de cada celda pendiente.
    pub(super) fn relight_fallback(&mut self) {
        let cells: BTreeSet<[i32; 3]> = self
            .relight_sky
            .iter()
            .chain(self.relight_block.iter())
            .copied()
            .collect();
        self.relight_sky.clear();
        self.relight_block.clear();
        self.relight_stats.fallbacks += 1;
        self.relight_stats.fallback_cells += cells.len() as u64;
        let columns: BTreeSet<Coord2> = cells
            .iter()
            .map(|cell| [cell[0].div_euclid(32), cell[2].div_euclid(32)])
            .collect();
        for col in columns {
            self.prioritize_light_columns(col);
            self.invalidate_light_columns_around(col);
        }
        self.refresh_relight_hold();
    }

    /// Recalcula las secciones cuya malla espera a la luz pendiente y reevalúa las que
    /// entran o salen de esa espera.
    pub(super) fn refresh_relight_hold(&mut self) {
        let sections: BTreeSet<Coord3> = self
            .relight_sky
            .iter()
            .chain(self.relight_block.iter())
            .map(|cell| cell.map(|v| v.div_euclid(32)))
            .collect();
        let mut hold = BTreeSet::new();
        for section in sections {
            for dy in -HOLD_RADIUS..=HOLD_RADIUS {
                for dz in -HOLD_RADIUS..=HOLD_RADIUS {
                    for dx in -HOLD_RADIUS..=HOLD_RADIUS {
                        let (Some(x), Some(y), Some(z)) = (
                            section[0].checked_add(dx),
                            section[1].checked_add(dy),
                            section[2].checked_add(dz),
                        ) else {
                            continue;
                        };
                        if (self.sy_min..=self.sy_max).contains(&y) {
                            hold.insert([x, y, z]);
                        }
                    }
                }
            }
        }
        let old = std::mem::replace(&mut self.relight_hold, hold);
        let changed: Vec<Coord3> = old
            .symmetric_difference(&self.relight_hold)
            .copied()
            .filter(|coord| self.pending_mesh.contains(coord))
            .collect();
        for coord in changed {
            self.queue_mesh(coord);
        }
    }

    /// Despacha la luz incremental de las celdas pendientes, si se puede.
    pub(super) fn dispatch_relight(&mut self) {
        if !self.lit || self.relight_inflight {
            return;
        }
        // Las celdas de una columna que ya no está cargada no tienen luz que mantener.
        let gone: Vec<[i32; 3]> = self
            .relight_sky
            .iter()
            .chain(self.relight_block.iter())
            .filter(|cell| {
                !self
                    .loaded_cols
                    .contains(&[cell[0].div_euclid(32), cell[2].div_euclid(32)])
            })
            .copied()
            .collect();
        if !gone.is_empty() {
            for cell in gone {
                self.relight_sky.remove(&cell);
                self.relight_block.remove(&cell);
            }
            self.refresh_relight_hold();
        }
        if self.relight_sky.is_empty() && self.relight_block.is_empty() {
            return;
        }
        if !self.jobs.can_accept() {
            return;
        }
        match self.relight_input() {
            Some(input) => {
                let job = Job::Relight {
                    priority: 0,
                    work: Box::new(RelightWork { input }),
                };
                if self.jobs.submit(job) {
                    self.relight_inflight = true;
                    self.relight_stats.jobs += 1;
                }
            }
            None => self.relight_fallback(),
        }
    }

    /// Reúne la ventana de secciones de las celdas pendientes. `None` = no hay forma de
    /// hacerlo de manera incremental y exacta (se cae al recálculo de columnas).
    pub(super) fn relight_input(&self) -> Option<RelightInput> {
        let sky: Vec<[i32; 3]> = self.relight_sky.iter().copied().collect();
        let block: Vec<[i32; 3]> = self.relight_block.iter().copied().collect();
        // Columnas de las celdas y su 3×3: hasta donde llega la luz de una edición.
        let mut involved: BTreeSet<Coord2> = BTreeSet::new();
        for cell in sky.iter().chain(block.iter()) {
            let col = [cell[0].div_euclid(32), cell[2].div_euclid(32)];
            for dz in -1..=1i32 {
                for dx in -1..=1i32 {
                    involved.insert([col[0].checked_add(dx)?, col[1].checked_add(dz)?]);
                }
            }
        }
        let mut lo_y = i32::MAX;
        let mut hi_y = i32::MIN;
        for &col in &involved {
            if !self.loaded_cols.contains(&col) {
                continue;
            }
            if !self.relight_column_clean(col) {
                return None;
            }
            let (lo, hi) = self.light_band.get(&col).copied()?;
            lo_y = lo_y.min(lo);
            hi_y = hi_y.max(hi);
        }
        if lo_y > hi_y {
            return None;
        }
        let min_col = [
            involved.iter().map(|c| c[0]).min()?,
            involved.iter().map(|c| c[1]).min()?,
        ];
        let max_col = [
            involved.iter().map(|c| c[0]).max()?,
            involved.iter().map(|c| c[1]).max()?,
        ];
        let dims = [
            usize::try_from(i64::from(max_col[0]) - i64::from(min_col[0]) + 1).ok()?,
            usize::try_from(i64::from(hi_y) - i64::from(lo_y) + 1).ok()?,
            usize::try_from(i64::from(max_col[1]) - i64::from(min_col[1]) + 1).ok()?,
        ];
        let count = dims[0].checked_mul(dims[1])?.checked_mul(dims[2])?;
        if count == 0 || count > RELIGHT_MAX_SLOTS {
            return None;
        }
        let origin = [min_col[0], lo_y, min_col[1]];
        let mut slots = Vec::with_capacity(count);
        for iy in 0..dims[1] {
            for iz in 0..dims[2] {
                for ix in 0..dims[0] {
                    let coord = [
                        origin[0] + ix as i32,
                        origin[1] + iy as i32,
                        origin[2] + iz as i32,
                    ];
                    let col = [coord[0], coord[2]];
                    let slot = if !self.loaded_cols.contains(&col) {
                        RelightSlot::Absent
                    } else if !involved.contains(&col) {
                        RelightSlot::Unknown
                    } else {
                        let band = self.light_band.get(&col).copied()?;
                        match (
                            (band.0..=band.1).contains(&coord[1]),
                            self.loaded.get(&coord),
                            self.light.snapshot(coord),
                        ) {
                            (true, Some(section), Some(light)) => RelightSlot::Lit {
                                section: section.clone(),
                                shapes: self.edits.snapshot(coord),
                                light: light.shared().clone(),
                            },
                            _ => RelightSlot::Unknown,
                        }
                    };
                    slots.push(slot);
                }
            }
        }
        Some(RelightInput {
            origin,
            dims,
            slots,
            sy_min: self.sy_min,
            sy_max: self.sy_max,
            sky_cells: sky,
            block_cells: block,
            emissions: self.emissions.clone(),
        })
    }

    /// ¿Siguen vigentes la geometría, las formas y la luz de toda la ventana?
    fn relight_work_is_current(&self, work: &RelightWork) -> bool {
        let input = &work.input;
        match (&input.emissions, &self.emissions) {
            (None, None) => {}
            (Some(used), Some(current)) if Arc::ptr_eq(used, current) => {}
            _ => return false,
        }
        let mut columns: BTreeSet<Coord2> = BTreeSet::new();
        for (index, slot) in input.slots.iter().enumerate() {
            let coord = input.slot_section(index);
            let col = [coord[0], coord[2]];
            match slot {
                RelightSlot::Lit {
                    section,
                    shapes,
                    light,
                } => {
                    match self.loaded.get(&coord) {
                        Some(current) if Arc::ptr_eq(current, section) => {}
                        _ => return false,
                    }
                    match (self.edits.snapshot(coord), shapes) {
                        (None, None) => {}
                        (Some(current), Some(used)) if Arc::ptr_eq(&current, used) => {}
                        _ => return false,
                    }
                    match self.light.snapshot(coord) {
                        Some(current) if Arc::ptr_eq(current.shared(), light) => {}
                        _ => return false,
                    }
                    columns.insert(col);
                }
                RelightSlot::Absent => {
                    if self.loaded_cols.contains(&col) {
                        return false;
                    }
                }
                RelightSlot::Unknown => {}
            }
        }
        // Una columna que se puso a recalcular mientras tanto vuelve a calcular su luz con la
        // geometría vigente: este resultado ya no aporta nada que no vaya a dar ella.
        columns.iter().all(|col| {
            !self.light_pending.contains(col)
                && !self.light_inflight.contains(col)
                && !self.light_dirty.contains(col)
        })
    }

    /// Acepta (o descarta) el resultado de la luz incremental.
    pub(super) fn apply_relight_result(
        &mut self,
        work: Box<RelightWork>,
        result: Result<RelightOutput, RelightError>,
        elapsed_us: u64,
    ) -> bool {
        self.relight_inflight = false;
        self.relight_stats.worker_us = self.relight_stats.worker_us.saturating_add(elapsed_us);
        if !self.relight_work_is_current(&work) {
            // Las celdas siguen pendientes: el siguiente despacho usa datos frescos.
            self.relight_stats.stale += 1;
            return false;
        }
        let output = match result {
            Ok(output) => output,
            Err(error) => {
                if cfg!(debug_assertions) && std::env::var_os("VX_RELIGHT_LOG").is_some() {
                    eprintln!("[relight] {error}: se recalculan las columnas");
                }
                self.relight_fallback();
                return false;
            }
        };
        self.relight_stats.applied += 1;
        self.relight_stats.removed += output.stats.removed as u64;
        self.relight_stats.raised += output.stats.raised as u64;
        // Mismo contador de trabajo que la propagación por columna: emisores vistos.
        self.stats.block_emitters = self
            .stats
            .block_emitters
            .saturating_add(output.stats.emitters as u64);
        for change in output.changes {
            let coord = change.coord;
            let previous = self.light.snapshot(coord);
            if previous
                .as_ref()
                .is_some_and(|snapshot| snapshot.light() == &change.light)
            {
                continue;
            }
            if let Some(previous) = &previous {
                if section_has_block(previous.light()) {
                    self.light_with_block = self.light_with_block.saturating_sub(1);
                }
            }
            let has_block = section_has_block(&change.light);
            // F8-P5.5 (B5): el mallador de agua solo lee la luz de las celdas **mojadas** de la
            // propia sección. Si la sección ya tiene malla de agua y la luz solo cambió en
            // celdas secas, no hay nada que re-mallar. Sin malla todavía se conserva el aviso
            // (es el de entrada en ventana / llegada de la luz).
            let water_reads_change = match &previous {
                None => true,
                Some(previous) => {
                    !self.water_meshed(coord)
                        || self.wet_light_changed(coord, previous.light(), &change.light)
                }
            };
            match self.light.insert(coord, change.light) {
                Ok(_) => {
                    if has_block {
                        self.light_with_block += 1;
                    }
                    self.relight_stats.sections_changed += 1;
                    if water_reads_change {
                        self.water_light_changed(coord);
                    }
                    self.crops_light_changed(coord);
                    // Re-malla solo a quien lee alguna celda cambiada: la sección y las
                    // vecinas que tocan su capa de borde.
                    for bit in 0..27i32 {
                        if change.readers & (1 << bit) == 0 {
                            continue;
                        }
                        let offset = [bit % 3 - 1, (bit / 3) % 3 - 1, bit / 9 - 1];
                        let mut reader = coord;
                        let mut ok = true;
                        for axis in 0..3 {
                            match coord[axis].checked_add(offset[axis]) {
                                Some(value) => reader[axis] = value,
                                None => ok = false,
                            }
                        }
                        if ok {
                            self.prioritize_mesh(reader);
                            self.queue_mesh(reader);
                        }
                    }
                }
                Err(error) => eprintln!("[relight] no se pudo insertar {coord:?}: {error}"),
            }
        }
        for cell in &work.input.sky_cells {
            self.relight_sky.remove(cell);
        }
        for cell in &work.input.block_cells {
            self.relight_block.remove(cell);
        }
        self.refresh_relight_hold();
        true
    }

    /// Un trabajo de luz incremental falló (pánico en un worker): se recalculan las columnas.
    pub(super) fn relight_failed(&mut self) {
        self.relight_inflight = false;
        self.relight_fallback();
    }
}
