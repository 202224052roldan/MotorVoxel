use super::blocks::ChangeOrigin;
use super::*;
use std::collections::BTreeSet;
use vx_core::boxels::{
    ray::{self, ShapeHit},
    CellChange, Shape, ShapeError,
};

impl Streamer {
    pub(crate) fn machine_columns(&self) -> impl Iterator<Item = &[i32; 2]> {
        self.loaded_cols.iter()
    }

    #[cfg(test)]
    pub(crate) fn workshop_fixture() -> Self {
        let mut s = Self::new(1, WorldKind::Plain, 42, 1);
        // Una sección uniforme no admite introducir un material ajeno a su paleta.
        let section =
            Section::from_fn(|_, y, _| if y == 7 { vx_core::STONE } else { vx_core::AIR });
        s.loaded.insert([0, 1, 0], Arc::new(section));
        s.loaded_cols.insert([0, 0]);
        s
    }

    #[cfg(test)]
    pub(crate) fn workshop_confirm(&mut self) -> Vec<(u64, bool)> {
        for _ in 0..1000 {
            self.sim_update();
            if self.last_pending_sequence().is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(self.last_pending_sequence(), None);
        self.take_confirmed_edits()
    }
    /// Rechaza huecos de streaming y microformas. Sólo se puede desplazar un cubo entero.
    pub(crate) fn machine_block(&self, cell: [i32; 3]) -> Option<vx_core::BlockId> {
        let base = self.base_block(cell)?;
        if self.edits.is_bedrock(cell[1])
            || self.water_at(cell) > 0
            || self.machine_tracks.contains(&cell)
        {
            return None;
        }
        match self.edits.cell(cell).map(|c| c.pieces()) {
            None => Some(base),
            Some([]) => Some(vx_core::AIR),
            Some([p]) if p.bounds.min() == [0; 3] && p.bounds.max() == [16; 3] => Some(p.block),
            _ => None,
        }
    }
    /// El pistón publica origen y destino en una única predicción. La autoridad
    /// acepta ambas celdas o revierte el conjunto.
    pub(crate) fn push_block(&mut self, from: [i32; 3], to: [i32; 3]) -> Option<u64> {
        use vx_core::boxels::CellParts;
        let block = self.machine_block(from)?;
        if !vx_core::boxels::is_solid(block)
            || self.machine_block(to)? != vx_core::AIR
            || self.machine_solids.contains(&to)
            || self.crop_at(to).is_some()
        {
            return None;
        }
        let next = self.edit_serial.checked_add(1)?;
        for p in [from, to] {
            self.start_block_edit(
                crate::building::full_cell_origin(p),
                &crate::building::full_block_shape(),
            )
            .ok()?;
        }
        let moved = self
            .edits
            .set_player_cell(to, Some(CellParts::from_block(block)))?;
        let Some(removed) = self.edits.set_player_cell(from, Some(CellParts::default())) else {
            self.edits.set_player_cell(to, moved.before);
            return None;
        };
        self.mark_shape_changes(vec![removed, moved], next, ChangeOrigin::Player);
        self.last_pending_sequence()
    }
    fn base_block(&self, cell: [i32; 3]) -> Option<vx_core::BlockId> {
        let section = cell.map(|v| v.div_euclid(32));
        let local = cell.map(|v| v.rem_euclid(32) as usize);
        Some(self.loaded.get(&section)?.get(local[0], local[1], local[2]))
    }
    pub fn select_shape_within(
        &self,
        origin: [f32; 3],
        direction: [f32; 3],
        limit: f64,
    ) -> Option<ShapeHit> {
        ray::cast(
            &self.edits,
            origin.map(f64::from),
            direction.map(f64::from),
            limit,
            |p| self.base_block(p),
        )
    }
    /// Consulta sin límite de brazo (conservada para pruebas de `stream`; el juego usa `select_shape_within`).
    #[cfg(test)]
    pub fn select_shape(&self, origin: [f32; 3], direction: [f32; 3]) -> Option<ShapeHit> {
        self.select_shape_within(origin, direction, (f64::from(self.radius) + 3.0) * 32.0)
    }
    pub fn place_shape(
        &mut self,
        origin: [i64; 3],
        shape: &Shape,
        block: vx_core::BlockId,
    ) -> Result<(), ShapeError> {
        if (0..6).any(|face| self.tilemap.try_layer(block, face).is_none()) {
            return Err(ShapeError::Material);
        }
        let next = self
            .edit_serial
            .checked_add(1)
            .ok_or(ShapeError::Coordinate)?;
        self.start_block_edit(origin, shape)?;
        let loaded = &self.loaded;
        let changed = self.edits.place_cells(origin, shape, block, |cell| {
            // Una microforma puede tocar más celdas que la de su origen.
            if self.machine_solids.contains(&cell) || self.machine_tracks.contains(&cell) {
                return None;
            }
            let local = cell.map(|v| v.rem_euclid(32) as usize);
            Some(
                loaded
                    .get(&cell.map(|v| v.div_euclid(32)))?
                    .get(local[0], local[1], local[2]),
            )
        })?;
        self.mark_shape_changes(changed, next, ChangeOrigin::Player);
        Ok(())
    }
    pub fn erase_shape(&mut self, origin: [i64; 3], shape: &Shape) -> Result<(), ShapeError> {
        let next = self
            .edit_serial
            .checked_add(1)
            .ok_or(ShapeError::Coordinate)?;
        self.start_block_edit(origin, shape)?;
        let loaded = &self.loaded;
        let changed = self.edits.erase_cells(origin, shape, |cell| {
            let local = cell.map(|v| v.rem_euclid(32) as usize);
            Some(
                loaded
                    .get(&cell.map(|v| v.div_euclid(32)))?
                    .get(local[0], local[1], local[2]),
            )
        })?;
        self.mark_shape_changes(changed, next, ChangeOrigin::Player);
        Ok(())
    }

    /// Se actualizan la sección propia y las vecinas que leen esta celda de borde.
    /// La luz y el AO incluyen diagonales. Una boca de túnel en la segunda capa
    /// también puede tapar el hueco de una celda parcial situada en la frontera.
    fn sections_reading_cell(&self, cell: [i32; 3]) -> Vec<Coord3> {
        let section = cell.map(|v| v.div_euclid(32));
        let local = cell.map(|v| v.rem_euclid(32));
        let mut options = [[0i32; 2]; 3];
        for axis in 0..3 {
            if local[axis] == 0 {
                options[axis][1] = -1;
            } else if local[axis] == 31 {
                options[axis][1] = 1;
            } else if self.lit && matches!(local[axis], 1 | 30) {
                let step = if local[axis] == 1 { -1 } else { 1 };
                let mut border = cell;
                border[axis] += step;
                if self
                    .edits
                    .cell(border)
                    .is_some_and(|parts| parts.blocks_light())
                {
                    options[axis][1] = step;
                }
            }
        }
        let mut out = Vec::new();
        for dx in options[0] {
            for dy in options[1] {
                for dz in options[2] {
                    let offset = [dx, dy, dz];
                    // Sin luz solo cuentan las caras: un único eje desplazado.
                    if !self.lit && offset.iter().filter(|v| **v != 0).count() > 1 {
                        continue;
                    }
                    let mut neighbor = section;
                    let mut ok = true;
                    for axis in 0..3 {
                        match section[axis].checked_add(offset[axis]) {
                            Some(value) => neighbor[axis] = value,
                            None => ok = false,
                        }
                    }
                    if ok {
                        out.push(neighbor);
                    }
                }
            }
        }
        out
    }

    /// F8-P5.3: activa o apaga el marcado con frontera y la luz incremental de las ediciones.
    ///
    /// Encendido (el valor por defecto) marca solo lo que la celda toca y actualiza la luz de
    /// forma incremental (ver `relight`). En `vx-game` solo las pruebas lo apagan para comparar
    /// con el marcado de antes de P5.3.
    #[cfg(test)]
    pub fn set_incremental_edits(&mut self, on: bool) {
        self.incremental_edits = on;
    }

    /// Como [`Self::set_incremental_edits`], para encadenar al construir (solo las pruebas).
    #[cfg(test)]
    pub fn with_incremental_edits(mut self) -> Self {
        self.incremental_edits = true;
        self
    }

    /// El marcado de antes de P5.3, tal cual: 26 vecinas (o 6 caras sin luz) y 3×3 columnas de
    /// luz recalculadas enteras. Es el comportamiento con `incremental_edits` apagado.
    fn mark_shape_changes_legacy(
        &mut self,
        changes: Vec<CellChange>,
        revision: u64,
        origin: ChangeOrigin,
    ) {
        self.edit_serial = revision;
        let changed: BTreeSet<Coord3> = changes
            .iter()
            .map(|change| change.cell.map(|v| v.div_euclid(32)))
            .collect();
        for &key in &changed {
            self.generated_shapes.remove(&key);
            self.occlusion_section_changed(key);
        }
        let mut dirty = BTreeSet::new();
        for &key in &changed {
            dirty.insert(key);
            if self.lit {
                for dx in -1..=1 {
                    for dy in -1..=1 {
                        for dz in -1..=1 {
                            if (dx, dy, dz) == (0, 0, 0) {
                                continue;
                            }
                            let mut neighbor = key;
                            let mut ok = true;
                            for (axis, delta) in [(0, dx), (1, dy), (2, dz)] {
                                match key[axis].checked_add(delta) {
                                    Some(value) => neighbor[axis] = value,
                                    None => ok = false,
                                }
                            }
                            if ok {
                                dirty.insert(neighbor);
                            }
                        }
                    }
                }
            } else {
                for (axis, delta) in [(0, -1), (0, 1), (1, -1), (1, 1), (2, -1), (2, 1)] {
                    let mut neighbor = key;
                    if let Some(value) = key[axis].checked_add(delta) {
                        neighbor[axis] = value;
                        dirty.insert(neighbor);
                    }
                }
            }
        }
        for key in dirty {
            self.mesh_revisions.insert(key, revision);
            match origin {
                ChangeOrigin::Player => {
                    self.note_mesh_edit(key);
                    self.queue_mesh(key);
                }
                ChangeOrigin::Simulation => self.queue_mesh(key),
            }
        }
        if self.lit {
            for key in &changed {
                self.prioritize_light_columns([key[0], key[2]]);
                self.invalidate_light_columns_around([key[0], key[2]]);
            }
        }
        self.macro_note_sections_edited(&changed);
    }

    pub(super) fn mark_shape_changes(
        &mut self,
        changes: Vec<CellChange>,
        revision: u64,
        origin: ChangeOrigin,
    ) {
        if !self.blocks.applying && !changes.is_empty() {
            self.predict_blocks(&changes);
        }
        self.water_terrain_changed(&changes);
        self.save_mark_changes(&changes, revision);
        if !self.incremental_edits {
            return self.mark_shape_changes_legacy(changes, revision, origin);
        }
        self.edit_serial = revision;
        let sections: BTreeSet<Coord3> = changes
            .iter()
            .map(|change| change.cell.map(|v| v.div_euclid(32)))
            .collect();
        for &key in &sections {
            // P6b: una sección editada deja de ser «solo generada» y se conserva al descargar.
            self.generated_shapes.remove(&key);
            // ADR-007: la oclusión de las luces móviles ve la forma nueva.
            self.occlusion_section_changed(key);
        }
        let mut dirty = BTreeSet::new();
        for change in &changes {
            dirty.extend(self.sections_reading_cell(change.cell));
        }
        // F8-P5.3: la luz se actualiza de forma incremental (o, si no cabe, se invalidan las
        // columnas como antes). Va ANTES de encolar las mallas: las que dependen de la luz
        // pendiente esperan a que llegue en vez de mallarse dos veces.
        if self.lit {
            self.note_light_changes(&changes);
        }
        for key in dirty {
            self.mesh_revisions.insert(key, revision);
            // R3/A7: una cascada de fondo no puede robar la prioridad de la edición del
            // jugador ni contaminar sus muestras de latencia.
            match origin {
                // El jugador: muestra de latencia + prioridad urgente + cola.
                ChangeOrigin::Player => {
                    self.note_mesh_edit(key);
                    self.queue_mesh(key);
                }
                // La cascada: solo cola, sin prioridad ni muestra (R3/A7).
                ChangeOrigin::Simulation => self.queue_mesh(key),
            }
        }
        self.macro_note_sections_edited(&sections);
    }
    pub(super) fn mesh_revision(&self, coord: Coord3) -> u64 {
        self.mesh_revisions.get(&coord).copied().unwrap_or(0)
    }
    pub(super) fn shape_snapshots(&self, coord: Coord3) -> vx_mesh::boxels::ShapeSnapshots {
        std::array::from_fn(|slot| {
            let mut key = coord;
            if slot > 0 {
                let axis = (slot - 1) / 2;
                key[axis] = key[axis].checked_add(if !slot.is_multiple_of(2) { -1 } else { 1 })?;
            }
            self.edits.snapshot(key)
        })
    }
}

#[cfg(test)]
mod tests;
