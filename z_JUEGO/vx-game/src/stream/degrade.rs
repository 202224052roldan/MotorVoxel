//! F9 (criterio 4 de ADR-001): degradación local de arcilla a arena en la autoridad de `vx-sim`.
//!
//! Envuelve [`DegradeField`] de `vx-core` conectándolo con [`BlockAuthority`] y [`SimWorld`]
//! dentro del hilo de simulación, y aporta las entradas del hilo principal para importar eventos
//! guardados y ensuciar columnas con eventos pendientes.
//!
//! Reloj: comparte el mismo origen absoluto (`epoch` de la partida) que `Farm` mediante
//! `SimulationCommand::SetClockOrigin`, de modo que los plazos guardados sobreviven intactos al
//! guardar y recargar en otra sesión.

use std::collections::BTreeSet;

use vx_core::save::PendingEvent;
use vx_core::sim::cascade::NEIGHBOR_OFFSETS;
use vx_core::sim::degrade::{
    clay_touches_face, water_degrade_parts, water_degrade_target, water_degrade_target_for_parts,
    DegradeField, DegradeRecord, DegradeStep, DEGRADE_EVENT_KIND, MAX_DEGRADES_PER_TICK,
    MAX_DEGRADE_SECTIONS_PER_TICK,
};
use vx_core::{BlockId, SEC};
use vx_jobs::{Coord2, Coord3};

use super::blocks::BlockAuthority;
use super::sim::SimWorld;
use super::simulation::SimulationCommand;
use super::Streamer;

type Cell = [i32; 3];

/// Origen en celdas de una sección, o `None` si la coordenada no cabe en `i32`.
///
/// Un mundo real nunca llega ahí; las pruebas de D-1 cargan secciones en los extremos de
/// `i32` a propósito y el escaneo de degradación debe ignorarlas, no desbordar.
fn section_origin(coord: Coord3) -> Option<Cell> {
    let cell = SEC as i32;
    Some([
        coord[0].checked_mul(cell)?,
        coord[1].checked_mul(cell)?,
        coord[2].checked_mul(cell)?,
    ])
}

/// Resultado triestado del contacto con agua en las seis caras ortogonales de una celda.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaterContact {
    /// Al menos una cara vecina tiene agua (capa simulada o `WATER` cargado).
    Wet,
    /// Ninguna de las caras que toca la arcilla puede tener agua.
    Dry,
    /// Ninguna cara de arcilla cargada toca agua y falta cargar una vecina que sí podría mojarla.
    Unknown,
}

/// ¿La celda tiene agua (capa simulada o bloque `WATER` generado en el terreno autoritativo)?
fn has_water_at(blocks: &BlockAuthority, water: Option<&SimWorld>, cell: Cell) -> bool {
    if water.is_some_and(|w| w.has_water_layer_at(cell)) {
        return true;
    }
    blocks
        .block_at(cell)
        .is_some_and(|block| vx_core::same_material(block, vx_core::WATER))
}

/// Clasifica el contacto con agua en las seis caras ortogonales de `cell`.
fn water_contact(blocks: &BlockAuthority, water: Option<&SimWorld>, cell: Cell) -> WaterContact {
    let parts = blocks.edits.cell(cell);
    let mut has_unloaded = false;
    for offset in NEIGHBOR_OFFSETS {
        if parts.is_some_and(|parts| !clay_touches_face(parts, offset)) {
            continue;
        }
        let Some(neighbor) = offset_cell(cell, offset) else {
            continue;
        };
        if has_water_at(blocks, water, neighbor) {
            return WaterContact::Wet;
        }
        if !blocks.is_loaded(neighbor) {
            has_unloaded = true;
        }
    }
    if has_unloaded {
        WaterContact::Unknown
    } else {
        WaterContact::Dry
    }
}

#[inline]
fn offset_cell(cell: Cell, offset: [i32; 3]) -> Option<Cell> {
    Some([
        cell[0].checked_add(offset[0])?,
        cell[1].checked_add(offset[1])?,
        cell[2].checked_add(offset[2])?,
    ])
}

/// Destino de degradación si queda arcilla en una celda editable y cargada.
fn degradable_target(blocks: &BlockAuthority, cell: Cell) -> Option<BlockId> {
    if !blocks.is_loaded(cell) || blocks.is_bedrock(cell) {
        return None;
    }
    match blocks.edits.cell(cell) {
        Some(parts) => water_degrade_target_for_parts(parts),
        None => blocks.block_at(cell).and_then(water_degrade_target),
    }
}

/// Comprobación barata `O(paleta + celdas_editadas)` de si una sección contiene alguna arcilla.
///
/// En mundos sin arcilla devuelve `false` en nanosegundos sin recorrer la rejilla de `32³`.
fn section_has_clay(blocks: &BlockAuthority, coord: Coord3) -> bool {
    if blocks.base_section(coord).is_some_and(|section| {
        section
            .palette()
            .iter()
            .any(|&block| water_degrade_target(block).is_some())
    }) {
        return true;
    }
    blocks.edits.edited_section(coord).is_some_and(|edited| {
        edited
            .cells()
            .any(|(_, parts)| water_degrade_target_for_parts(parts).is_some())
    })
}

/// Comprobación barata de si una sección tiene agua (capa materializada o `WATER` en paleta/ediciones).
fn section_has_water(blocks: &BlockAuthority, water: Option<&SimWorld>, coord: Coord3) -> bool {
    if water.is_some_and(|w| w.layer(coord).is_some()) {
        return true;
    }
    if blocks.base_section(coord).is_some_and(|section| {
        section
            .palette()
            .iter()
            .any(|&block| vx_core::same_material(block, vx_core::WATER))
    }) {
        return true;
    }
    blocks.edits.edited_section(coord).is_some_and(|edited| {
        edited.cells().any(|(_, parts)| {
            matches!(
                parts.pieces(),
                [piece]
                    if piece.bounds.min() == [0; 3]
                        && piece.bounds.max() == [16; 3]
                        && vx_core::same_material(piece.block, vx_core::WATER)
            )
        })
    })
}

/// Estado de degradación de arcilla dentro de la autoridad (`vx-sim`).
#[derive(Default)]
pub(super) struct ClayDegradation {
    field: DegradeField,
    /// Tick absoluto correspondiente al tick 0 de la sesión (`epoch` del guardado).
    origin: u64,
    /// Secciones recién cargadas o refrescadas cuya frontera con agua se revisa una sola vez.
    pending_loaded: Vec<Coord3>,
}

impl ClayDegradation {
    /// Tick absoluto del tick de simulación `tick`.
    pub(super) fn now(&self, tick: u64) -> u64 {
        self.origin.saturating_add(tick)
    }

    /// Fija el origen del reloj absoluto (recibido en `SetClockOrigin`).
    pub(super) fn set_origin(&mut self, origin: u64) {
        self.origin = origin;
    }

    /// Fija la semilla del mundo (recibida en `BlockCommand::Bootstrap`).
    pub(super) fn reseed(&mut self, seed: u64) {
        self.field.reseed(seed);
    }

    /// Instala los eventos `kind = DEGRADE_EVENT_KIND` importados desde el guardado.
    pub(super) fn import(&mut self, column: Coord2, events: &[PendingEvent]) {
        self.field.import(column, events);
    }

    /// Registra la carga de `coord` y marca la sección para una revisión única al arrancar
    /// `Phase::Scheduled` (después de que todas las órdenes de `Inputs` hayan entrado).
    pub(super) fn section_loaded(&mut self, coord: Coord3) {
        self.field.load_section(coord);
        self.pending_loaded.push(coord);
    }

    /// Descarga `coord`: conserva sus eventos pendientes fuera de la cola activa.
    pub(super) fn section_unloaded(&mut self, coord: Coord3) {
        self.field.unload_section(coord);
    }

    /// Anota que el agua de `coord` se refrescó (p. ej. `RefreshWater` tras `EnableWater`).
    pub(super) fn note_section_refresh(&mut self, coord: Coord3) {
        self.pending_loaded.push(coord);
    }

    /// Reconcilia una celda candidata:
    /// * si ya no queda arcilla, cancela siempre;
    /// * si está en contacto con agua (`Wet`), programa o reactiva conservando el `at_tick` original;
    /// * si la arcilla no puede tocar agua en ninguna cara (`Dry`), cancela inmediatamente;
    /// * si el contacto es indeterminado por streaming (`Unknown`), no programa ni cancela.
    fn reconcile_cell(
        &mut self,
        blocks: &BlockAuthority,
        water: Option<&SimWorld>,
        cell: Cell,
        now: u64,
    ) {
        // La sección de arcilla puede cargar después de la que contiene el agua.
        if !blocks.is_loaded(cell) {
            return;
        }
        let Some(target) = degradable_target(blocks, cell) else {
            let _ = self.field.cancel(cell);
            return;
        };
        match water_contact(blocks, water, cell) {
            WaterContact::Wet => {
                let _ = self.field.schedule(cell, target, now);
            }
            WaterContact::Dry => {
                let _ = self.field.cancel(cell);
            }
            WaterContact::Unknown => {}
        }
    }

    /// Revisa una sola vez las secciones recién cargadas o refrescadas:
    /// 1. Reconcilia los eventos pendientes propios y los de la cara fronteriza de las seis
    ///    secciones vecinas (`O(pendientes locales)`, sin barrer el mundo) para despertar o
    ///    cancelar bordes cuyo contacto era indeterminado.
    /// 2. Detecta nuevos contactos arcilla–agua en `coords` saltando secciones sin arcilla.
    pub(super) fn check_loaded(
        &mut self,
        blocks: &BlockAuthority,
        water: Option<&SimWorld>,
        now: u64,
    ) {
        if self.pending_loaded.is_empty() {
            return;
        }
        let coords: BTreeSet<Coord3> = self.pending_loaded.drain(..).collect();

        // 1. Reconciliar pendientes existentes de la propia sección y de la cara fronteriza vecina.
        let mut pending_to_reconcile = BTreeSet::new();
        for &coord in &coords {
            pending_to_reconcile.extend(self.field.section_pending(coord));
            for offset in NEIGHBOR_OFFSETS {
                let Some(neighbor) = offset_cell(coord, offset) else {
                    continue;
                };
                let (axis, face) = border_face(offset);
                pending_to_reconcile.extend(self.field.border_pending(neighbor, axis, face));
            }
        }
        for cell in pending_to_reconcile {
            self.reconcile_cell(blocks, water, cell, now);
        }

        // 2. Detectar nuevos contactos arcilla–agua introducidos por las secciones cargadas.
        let mut candidates = BTreeSet::new();

        for coord in coords {
            // Arcilla dentro de la propia sección (solo si la paleta o las ediciones tienen).
            if let Some(base) = blocks.base_section(coord) {
                if base
                    .palette()
                    .iter()
                    .any(|&block| water_degrade_target(block).is_some())
                {
                    let Some(base_origin) = section_origin(coord) else {
                        continue;
                    };
                    for y in 0..SEC {
                        for z in 0..SEC {
                            for x in 0..SEC {
                                if water_degrade_target(base.get(x, y, z)).is_some() {
                                    candidates.insert([
                                        base_origin[0] + x as i32,
                                        base_origin[1] + y as i32,
                                        base_origin[2] + z as i32,
                                    ]);
                                }
                            }
                        }
                    }
                }
            }
            if let Some(edited) = blocks.edits.edited_section(coord) {
                let Some(base_origin) = section_origin(coord) else {
                    continue;
                };
                for (&local, parts) in edited.cells() {
                    if water_degrade_target_for_parts(parts).is_some() {
                        candidates.insert([
                            base_origin[0] + i32::from(local[0]),
                            base_origin[1] + i32::from(local[1]),
                            base_origin[2] + i32::from(local[2]),
                        ]);
                    }
                }
            }

            // Agua en `coord` tocando la cara fronteriza de una sección vecina con arcilla.
            if !section_has_water(blocks, water, coord) {
                continue;
            }
            for offset in NEIGHBOR_OFFSETS {
                let Some(neighbor) = offset_cell(coord, offset) else {
                    continue;
                };
                if !section_has_clay(blocks, neighbor) {
                    continue;
                }
                let Some(origin) = section_origin(neighbor) else {
                    continue;
                };
                let (xs, ys, zs) = border_ranges(offset);
                for y in ys {
                    for z in zs.clone() {
                        for x in xs.clone() {
                            let cell = [origin[0] + x, origin[1] + y, origin[2] + z];
                            if degradable_target(blocks, cell).is_some() {
                                candidates.insert(cell);
                            }
                        }
                    }
                }
            }
        }

        for cell in candidates {
            if let Some(target) = degradable_target(blocks, cell) {
                if water_contact(blocks, water, cell) == WaterContact::Wet {
                    let _ = self.field.schedule(cell, target, now);
                }
            }
        }
    }

    /// Reacciona a cambios autoritativos de bloques (`Phase::Inputs` y `Phase::Blocks`).
    pub(super) fn blocks_changed(
        &mut self,
        blocks: &BlockAuthority,
        water: Option<&SimWorld>,
        cells: &[Cell],
        now: u64,
    ) {
        if cells.is_empty() {
            return;
        }
        let mut candidates = BTreeSet::new();
        for &cell in cells {
            candidates.insert(cell);
            for offset in NEIGHBOR_OFFSETS {
                if let Some(neighbor) = offset_cell(cell, offset) {
                    candidates.insert(neighbor);
                }
            }
        }
        for cell in candidates {
            self.reconcile_cell(blocks, water, cell, now);
        }
    }

    /// Reacciona a celdas cuya presencia de agua cambió (`0 <-> >0`): revisa solo sus seis
    /// caras vecinas (`O(superficie del cambio)`).
    pub(super) fn water_changed(
        &mut self,
        blocks: &BlockAuthority,
        water: Option<&SimWorld>,
        cells: &[Cell],
        now: u64,
    ) {
        if cells.is_empty() {
            return;
        }
        let mut candidates = BTreeSet::new();
        for &cell in cells {
            for offset in NEIGHBOR_OFFSETS {
                if let Some(neighbor) = offset_cell(cell, offset) {
                    candidates.insert(neighbor);
                }
            }
        }
        for cell in candidates {
            self.reconcile_cell(blocks, water, cell, now);
        }
    }

    /// Procesa los eventos vencidos del tick (`Phase::Scheduled`) aplicando cada transformación
    /// en `BlockAuthority` tras revalidar la arcilla restante y el contacto con agua. Si alguna cara
    /// vecina aún no está cargada (`Unknown`), aparca el evento conservando su `at_tick` original.
    pub(super) fn tick(
        &mut self,
        blocks: &mut BlockAuthority,
        water: Option<&SimWorld>,
        now: u64,
    ) -> Vec<Cell> {
        self.field.tick(
            now,
            MAX_DEGRADES_PER_TICK,
            MAX_DEGRADE_SECTIONS_PER_TICK,
            |cell, target| {
                if degradable_target(blocks, cell) != Some(target) {
                    return DegradeStep::Cancel;
                }
                match water_contact(blocks, water, cell) {
                    WaterContact::Wet => {
                        let applied = match blocks.edits.cell(cell) {
                            Some(parts) => water_degrade_parts(parts, target)
                                .is_some_and(|parts| blocks.set_parts_from_simulation(cell, parts)),
                            None => blocks.set_block_from_simulation(cell, target),
                        };
                        if applied {
                            DegradeStep::Applied
                        } else {
                            DegradeStep::Cancel
                        }
                    }
                    WaterContact::Dry => DegradeStep::Cancel,
                    WaterContact::Unknown => DegradeStep::DeferUnknown,
                }
            },
        )
    }

    /// Degradaciones pendientes de `column` para la captura del guardado.
    pub(super) fn column(&self, column: Coord2) -> Vec<DegradeRecord> {
        self.field.column(column)
    }

    /// Columnas cuya lista de eventos pendientes cambió desde la última publicación.
    pub(super) fn take_dirty_columns(&mut self) -> BTreeSet<Coord2> {
        self.field.take_dirty_columns()
    }

    /// Acceso de solo lectura al calendario (pruebas de determinismo y cancelación).
    #[cfg(test)]
    pub(super) fn field(&self) -> &DegradeField {
        &self.field
    }
}

/// Eje (`0 = x`, `1 = y`, `2 = z`) y coordenada local (`0` o `31`) de la cara de la sección
/// vecina en dirección `offset` que toca a la sección origen.
fn border_face(offset: [i32; 3]) -> (usize, u8) {
    if offset[0] != 0 {
        (0, if offset[0] > 0 { 0 } else { (SEC - 1) as u8 })
    } else if offset[1] != 0 {
        (1, if offset[1] > 0 { 0 } else { (SEC - 1) as u8 })
    } else {
        (2, if offset[2] > 0 { 0 } else { (SEC - 1) as u8 })
    }
}

/// Rangos locales `(xs, ys, zs)` de la cara de la sección vecina en dirección `offset` que toca
/// a la sección origen (p. ej. si `offset = [+1, 0, 0]`, la cara compartida de la vecina es `x = 0`).
fn border_ranges(
    offset: [i32; 3],
) -> (
    std::ops::Range<i32>,
    std::ops::Range<i32>,
    std::ops::Range<i32>,
) {
    let full = 0..SEC as i32;
    let axis_range = |d: i32| match d {
        1 => 0..1,
        -1 => (SEC as i32 - 1)..SEC as i32,
        _ => full.clone(),
    };
    (
        axis_range(offset[0]),
        axis_range(offset[1]),
        axis_range(offset[2]),
    )
}

impl Streamer {
    /// Envía a la autoridad las degradaciones pendientes guardadas (`kind = 2`) de una columna.
    pub(super) fn degrade_import(&mut self, column: Coord2, events: &[PendingEvent]) {
        let degradations: Vec<PendingEvent> = events
            .iter()
            .copied()
            .filter(|event| event.kind == DEGRADE_EVENT_KIND)
            .collect();
        if degradations.is_empty() {
            return;
        }
        match self.ensure_sim() {
            Ok(host) => {
                host.send(SimulationCommand::ImportDegradations {
                    column,
                    events: degradations,
                });
            }
            Err(error) => eprintln!("[degrade] no se importan eventos de {column:?}: {error}"),
        }
    }

    /// Marca como sucias las columnas cuya cola de degradación cambió en `vx-sim`.
    pub(super) fn degrade_apply_dirty_columns(&mut self, columns: BTreeSet<Coord2>) {
        if columns.is_empty() || self.save.is_none() {
            return;
        }
        self.edit_serial = self.edit_serial.saturating_add(1);
        self.save_mark_columns(&columns, self.edit_serial);
    }
}
