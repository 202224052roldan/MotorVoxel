//! Mapa local de techos (32×32 bloques) para ocluir precipitación.
//!
//! Mantiene las alturas absolutas de la cara superior más alta alrededor del jugador
//! usando únicamente secciones ya cargadas en [`super::Streamer`], sin generar ni cargar
//! columnas. Se cachea por origen y por sellos de las ≤ 4 columnas de chunk que se
//! solapan con la ventana.

use std::sync::Arc;

use vx_core::boxels::{is_solid, CellParts, UNITS};
use vx_core::fasthash::FastMap;
use vx_core::world::WorldKey;
use vx_core::{material_id, BlockId, SEC, WATER};

/// Lado de la rejilla local de techos, en bloques.
const SIDE: usize = 32;
const SIDE_I32: i32 = SIDE as i32;
const HALF_I32: i32 = SIDE_I32 / 2;
const AREA: usize = SIDE * SIDE;
const SEC_I32: i32 = SEC as i32;
/// Altura usada cuando una columna no tiene techo cargado (no bloquea la lluvia).
const NO_ROOF: f32 = f32::NEG_INFINITY;
/// Unidades de subbloque de `BoxelEdits` (16 por bloque).
const SHAPE_UNITS: f32 = UNITS as f32;
// Las claves locales de columna empaquetan `(lx, lz)` en 5 bits por eje.
const _: () = assert!(SEC == 32 && SIDE == 32);

/// Mapa local de columnas dentro de un chunk: `(lz << 5) | lx` → alturas `y` ordenadas.
type ChunkColumns = FastMap<u16, Vec<i32>>;

/// Conjunto encapsulado de sólidos de máquina con índice espacial por chunk y columna `(x, z)`.
///
/// Mantiene una revisión que solo cambia cuando un alta o baja modifica efectivamente el
/// conjunto, permite consultar el techo por columna y evita penalizar `contains` cuando
/// no hay máquinas registradas.
#[derive(Debug, Default)]
pub(crate) struct MachineSolids {
    revision: u64,
    chunks: FastMap<[i32; 2], ChunkColumns>,
}

impl MachineSolids {
    /// Revisión lógica del conjunto; solo avanza tras una inserción o retirada efectiva.
    #[inline]
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// Inserta `cell` si no estaba presente y devuelve si el conjunto cambió.
    pub(crate) fn insert(&mut self, cell: [i32; 3]) -> bool {
        let (chunk, local) = split_column(cell[0], cell[2]);
        let heights = self
            .chunks
            .entry(chunk)
            .or_default()
            .entry(local)
            .or_default();
        match heights.binary_search(&cell[1]) {
            Ok(_) => false,
            Err(pos) => {
                heights.insert(pos, cell[1]);
                self.revision = self.revision.wrapping_add(1);
                true
            }
        }
    }

    /// Retira `cell` si estaba presente y limpia columnas o chunks vacíos.
    pub(crate) fn remove(&mut self, cell: &[i32; 3]) -> bool {
        if self.chunks.is_empty() {
            return false;
        }
        let (chunk, local) = split_column(cell[0], cell[2]);
        let Some(cols) = self.chunks.get_mut(&chunk) else {
            return false;
        };
        let Some(heights) = cols.get_mut(&local) else {
            return false;
        };
        let Ok(pos) = heights.binary_search(&cell[1]) else {
            return false;
        };
        heights.remove(pos);
        if heights.is_empty() {
            cols.remove(&local);
            if cols.is_empty() {
                self.chunks.remove(&chunk);
            }
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Comprueba pertenencia saliendo enseguida sin hash cuando no hay máquinas.
    #[inline]
    pub(crate) fn contains(&self, cell: &[i32; 3]) -> bool {
        if self.chunks.is_empty() {
            return false;
        }
        let (chunk, local) = split_column(cell[0], cell[2]);
        self.chunks
            .get(&chunk)
            .and_then(|cols| cols.get(&local))
            .is_some_and(|heights| heights.binary_search(&cell[1]).is_ok())
    }

    /// Altura `y` más alta ocupada por una máquina en la columna `(x, z)`.
    #[inline]
    pub(crate) fn column_top(&self, x: i32, z: i32) -> Option<i32> {
        if self.chunks.is_empty() {
            return None;
        }
        let (chunk, local) = split_column(x, z);
        self.chunks
            .get(&chunk)
            .and_then(|cols| cols.get(&local))
            .and_then(|heights| heights.last().copied())
    }

    /// Invoca `visit(lx, lz, top_y)` para cada columna con sólidos dentro del rectángulo
    /// local inclusivo del chunk `col`. El orden de visita no está especificado.
    fn for_each_top_in_chunk(
        &self,
        col: [i32; 2],
        local_bounds: (usize, usize, usize, usize),
        mut visit: impl FnMut(usize, usize, i32),
    ) {
        let Some(cols) = self.chunks.get(&col) else {
            return;
        };
        let (lx_lo, lx_hi, lz_lo, lz_hi) = local_bounds;
        let area = (lx_hi - lx_lo + 1) * (lz_hi - lz_lo + 1);
        if area < cols.len() {
            for lz in lz_lo..=lz_hi {
                for lx in lx_lo..=lx_hi {
                    let key = ((lz as u16) << 5) | (lx as u16);
                    if let Some(top) = cols.get(&key).and_then(|ys| ys.last().copied()) {
                        visit(lx, lz, top);
                    }
                }
            }
        } else {
            for (&key, ys) in cols {
                let lx = (key & 31) as usize;
                let lz = (key >> 5) as usize;
                if (lx_lo..=lx_hi).contains(&lx) && (lz_lo..=lz_hi).contains(&lz) {
                    if let Some(&top) = ys.last() {
                        visit(lx, lz, top);
                    }
                }
            }
        }
    }
}

/// Modo de sincronización de `machine_tops` respecto al estado previo de `RoofMap`.
enum MachineRefresh {
    /// Reset completo: todas las celdas ya están marcadas para reescaneo.
    Reset,
    /// Solo cambió el origen; la revisión de máquinas no varió.
    ShiftOnly,
    /// Cambió la revisión de máquinas (con o sin desplazamiento de origen).
    Diff { shifted: bool },
}

/// Estado por columna de chunk intersectada por la ventana de 32×32 bloques.
#[derive(Default)]
struct ColumnStamp {
    populated: bool,
    col: [i32; 2],
    loaded: bool,
    version: Option<u64>,
    /// Revisión de capas de agua publicadas en la columna (`0` si no hay).
    water_rev: u64,
    /// Direcciones de `Arc<Section>` por índice vertical (`0` si la sección falta).
    sections: Vec<usize>,
    water: Vec<Option<Arc<[u8]>>>,
    /// Direcciones de `Arc<ShapeSection>` en `world.edits` (`0` si no hay ediciones).
    edit_ptrs: Vec<usize>,
    /// Revisiones registradas en `world.mesh_revisions` (`0` si no hay entrada).
    edit_revs: Vec<u64>,
}

/// Caché del mapa local de alturas de techo de 32×32 bloques centrado en el jugador.
///
/// La rejilla se indexa por fila `z * 32 + x` respecto al origen `[ox, oz]` devuelto por
/// [`RoofMap::update`]. Cada celda contiene la coordenada `Y` absoluta de la cara
/// superior del bloque sólido, agua, vidrio, cristal o pieza editada más alta de la
/// columna, o `f32::NEG_INFINITY` si la columna está cargada sin techo o sin cargar.
///
/// `Default` no reserva memoria en el heap hasta la primera llamada a [`RoofMap::update`].
#[derive(Default)]
pub(crate) struct RoofMap {
    initialized: bool,
    pending_rain: bool,
    origin: [i32; 2],
    world_key: Option<WorldKey>,
    sy_min: i32,
    sy_max: i32,
    last_edit_serial: u64,
    last_machine_rev: u64,
    has_machine_tops: bool,
    heights: Vec<f32>,
    scratch: Vec<f32>,
    dirty: Vec<bool>,
    unresolved: Vec<u16>,
    stamps: [ColumnStamp; 4],
    next_stamps: [ColumnStamp; 4],
    machine_tops: Vec<Option<i32>>,
    next_machine_tops: Vec<Option<i32>>,
    /// Soporte de nieve en (x mod 32, z mod 32). None indica una columna por comprobar.
    snow_cache: Vec<Option<bool>>,
}

impl RoofMap {
    /// La nieve también consulta el mapa en días secos. Conservar el aviso de
    /// cambios hasta que la precipitación vuelva a necesitarlo en la GPU.
    pub(crate) fn for_precipitation(
        &mut self,
        world: &super::Streamer,
        eye: [f32; 3],
    ) -> ([i32; 2], Option<&[f32]>) {
        let changed = self.update(world, eye).1.is_some();
        let upload = std::mem::take(&mut self.pending_rain) || changed;
        (self.origin, upload.then_some(&self.heights))
    }

    pub(crate) fn for_snow(
        &mut self,
        world: &super::Streamer,
        eye: [f32; 3],
    ) -> ([i32; 2], &[f32]) {
        if self.update(world, eye).1.is_some() {
            self.pending_rain = true;
        }
        (self.origin, &self.heights)
    }

    /// Actualiza el mapa para nieve sin perder el aviso de lluvia y rellena `out` en
    /// row-major 32×32, consultando `supports_snow` solo en ranuras desconocidas válidas.
    pub(crate) fn fill_snow_cells(
        &mut self,
        world: &super::Streamer,
        eye: [f32; 3],
        expected_origin: [i32; 2],
        depth_at: impl FnMut(i32, i32) -> f32,
        out: &mut Vec<[f32; 2]>,
    ) -> Option<bool> {
        let (base, _) = self.for_snow(world, eye);
        (base == expected_origin)
            .then(|| self.fill_snow_cells_with(depth_at, out, |c| world.supports_snow(c)))
    }

    fn fill_snow_cells_with(
        &mut self,
        mut depth_at: impl FnMut(i32, i32) -> f32,
        out: &mut Vec<[f32; 2]>,
        mut supports: impl FnMut([i32; 3]) -> bool,
    ) -> bool {
        if self.snow_cache.len() != AREA {
            self.snow_cache.resize(AREA, None);
        }
        let (origin, mut visible) = (self.origin, false);
        out.clear();
        for (idx, &top) in self.heights.iter().enumerate() {
            let x = origin[0].saturating_add((idx % SIDE) as i32);
            let z = origin[1].saturating_add((idx / SIDE) as i32);
            let depth = depth_at(x, z);
            // No tapar el agua ni rellenar piezas cinceladas parciales.
            let ok = depth > 0.0
                && top.is_finite()
                && top.fract() == 0.0
                && *self.snow_cache[snow_slot(x, z)]
                    .get_or_insert_with(|| supports([x, (top as i32).saturating_sub(1), z]));
            visible |= ok;
            out.push(if ok { [top, depth] } else { [NO_ROOF, 0.0] });
        }
        visible
    }

    /// Actualiza la rejilla local de 32×32 bloques centrada en `eye`.
    ///
    /// Devuelve `([origen_x, origen_z], Some(alturas))` cuando el origen cambia o cuando
    /// algún bloque relevante altera el mapa, y `([origen_x, origen_z], None)` cuando el
    /// consumidor puede reutilizar el slice previo sin volver a subirlo.
    ///
    /// Solo consulta datos cargados en `world`; nunca solicita generación ni carga de
    /// chunks. Si `eye` tiene `X` o `Z` no finitos, conserva el estado previo sin pánico
    /// (o devuelve un mapa vacío de `f32::NEG_INFINITY` si aún no se había inicializado).
    pub(crate) fn update(
        &mut self,
        world: &super::Streamer,
        eye: [f32; 3],
    ) -> ([i32; 2], Option<&[f32]>) {
        let Some(origin) = origin_for(eye) else {
            if !self.initialized {
                self.heights.resize(AREA, NO_ROOF);
                self.heights.fill(NO_ROOF);
                return ([0, 0], Some(&self.heights));
            }
            return (self.origin, None);
        };

        let world_key = world.world_key();
        let range_changed = world.sy_min != self.sy_min || world.sy_max != self.sy_max;
        let world_changed = self.world_key != Some(world_key);
        let full_reset = !self.initialized || world_changed || range_changed;
        let origin_changed = !self.initialized || origin != self.origin;
        let machine_rev = world.machine_solids.revision();
        let cx_min = origin[0].div_euclid(SEC_I32);
        let cx_max = (origin[0] + SIDE_I32 - 1).div_euclid(SEC_I32);
        let cz_min = origin[1].div_euclid(SEC_I32);
        let cz_max = (origin[1] + SIDE_I32 - 1).div_euclid(SEC_I32);

        if !full_reset
            && !origin_changed
            && world.edit_serial == self.last_edit_serial
            && machine_rev == self.last_machine_rev
            && self.columns_unchanged(world, [cx_min, cx_max], [cz_min, cz_max])
        {
            return (self.origin, None);
        }

        if self.heights.len() != AREA {
            self.heights.resize(AREA, NO_ROOF);
        }
        if self.scratch.len() != AREA {
            self.scratch.resize(AREA, NO_ROOF);
        }
        if self.dirty.len() != AREA {
            self.dirty.resize(AREA, false);
        }

        let mut any_dirty = false;
        if full_reset {
            self.scratch.fill(NO_ROOF);
            self.dirty.fill(true);
            any_dirty = true;
        } else if origin_changed {
            self.shift_heights(origin);
            any_dirty = true;
        } else {
            self.dirty.fill(false);
        }

        let check_edits = full_reset || world.edit_serial != self.last_edit_serial;

        for stamp in &mut self.next_stamps {
            stamp.populated = false;
        }

        let mut chunks = [[0i32; 2]; 4];
        let mut overlaps = [(0usize, 0usize, 0usize, 0usize); 4];
        let mut chunk_count = 0usize;

        for cz in cz_min..=cz_max {
            for cx in cx_min..=cx_max {
                if chunk_count >= self.next_stamps.len() {
                    break;
                }
                let col = [cx, cz];
                let overlap = chunk_overlap(origin, col);
                let prev = self
                    .stamps
                    .iter()
                    .find(|stamp| stamp.populated && stamp.col == col);
                let max_dirty_sy = collect_column_stamp(
                    world,
                    col,
                    prev,
                    &mut self.next_stamps[chunk_count],
                    check_edits,
                    full_reset,
                );
                if let Some(dirty_sy) = max_dirty_sy {
                    if !full_reset {
                        let ref_heights = if origin_changed {
                            &self.scratch
                        } else {
                            &self.heights
                        };
                        if mark_overlap_dirty(
                            &mut self.dirty,
                            ref_heights,
                            overlap,
                            dirty_sy,
                            world.sy_max,
                        ) {
                            any_dirty = true;
                        }
                    }
                }
                chunks[chunk_count] = col;
                overlaps[chunk_count] = overlap;
                chunk_count += 1;
            }
        }

        let machine_changed = machine_rev != self.last_machine_rev;
        let machine_mode = if full_reset {
            Some(MachineRefresh::Reset)
        } else if machine_changed {
            Some(MachineRefresh::Diff {
                shifted: origin_changed,
            })
        } else if origin_changed {
            Some(MachineRefresh::ShiftOnly)
        } else {
            None
        };
        if let Some(mode) = machine_mode {
            if self.refresh_machine_tops(
                world,
                origin,
                &chunks[..chunk_count],
                &overlaps[..chunk_count],
                mode,
            ) {
                any_dirty = true;
            }
        }

        if !origin_changed && !full_reset {
            if !any_dirty {
                std::mem::swap(&mut self.stamps, &mut self.next_stamps);
                self.last_edit_serial = world.edit_serial;
                self.last_machine_rev = machine_rev;
                return (self.origin, None);
            }
            self.scratch.copy_from_slice(&self.heights);
        }

        for slot in 0..chunk_count {
            let loaded = self.next_stamps[slot].loaded;
            self.scan_chunk_overlap(world, origin, chunks[slot], overlaps[slot], loaded);
        }

        std::mem::swap(&mut self.stamps, &mut self.next_stamps);
        self.last_edit_serial = world.edit_serial;
        self.last_machine_rev = machine_rev;
        self.world_key = Some(world_key);
        self.sy_min = world.sy_min;
        self.sy_max = world.sy_max;

        // Al cambiar de mundo o rango la GPU también necesita el mapa inicial,
        // aunque las alturas coincidan con las de la sesión anterior.
        let heights_changed = full_reset
            || origin_changed
            || self
                .scratch
                .iter()
                .zip(&self.heights)
                .any(|(next, prev)| next.to_bits() != prev.to_bits());

        self.origin = origin;
        self.initialized = true;

        if heights_changed {
            std::mem::swap(&mut self.heights, &mut self.scratch);
            (self.origin, Some(&self.heights))
        } else {
            (self.origin, None)
        }
    }

    /// Comprueba si las ≤ 4 columnas de la ventana mantienen carga, versión y agua.
    fn columns_unchanged(&self, world: &super::Streamer, cx: [i32; 2], cz: [i32; 2]) -> bool {
        let mut count = 0usize;
        for z in cz[0]..=cz[1] {
            for x in cx[0]..=cx[1] {
                let col = [x, z];
                let Some(stamp) = self.stamps.get(count) else {
                    return false;
                };
                if !stamp.populated
                    || stamp.col != col
                    || stamp.loaded != world.loaded_cols.contains(&col)
                    || stamp.version != world.versions.get(&col).copied()
                    || stamp.water_rev != world.weather_water_column_rev(col)
                {
                    return false;
                }
                count += 1;
            }
        }
        self.stamps[count..].iter().all(|stamp| !stamp.populated)
    }

    /// Desplaza las alturas cacheadas al nuevo origen y marca solo la franja descubierta.
    fn shift_heights(&mut self, origin: [i32; 2]) {
        let dx = i64::from(origin[0]) - i64::from(self.origin[0]);
        let dz = i64::from(origin[1]) - i64::from(self.origin[1]);
        let side = i64::from(SIDE_I32);
        if dx.abs() >= side || dz.abs() >= side {
            self.scratch.fill(NO_ROOF);
            self.dirty.fill(true);
            return;
        }
        for z_new in 0..SIDE {
            let z_old = z_new as i64 + dz;
            for x_new in 0..SIDE {
                let x_old = x_new as i64 + dx;
                let dst = z_new * SIDE + x_new;
                if (0..side).contains(&x_old) && (0..side).contains(&z_old) {
                    self.scratch[dst] = self.heights[z_old as usize * SIDE + x_old as usize];
                    self.dirty[dst] = false;
                } else {
                    self.scratch[dst] = NO_ROOF;
                    self.dirty[dst] = true;
                }
            }
        }
    }

    /// Actualiza los techos de máquina dentro de los ≤ 4 chunks de la ventana y marca
    /// únicamente las celdas cargadas cuya altura pueda cambiar.
    fn refresh_machine_tops(
        &mut self,
        world: &super::Streamer,
        origin: [i32; 2],
        chunks: &[[i32; 2]],
        overlaps: &[(usize, usize, usize, usize)],
        mode: MachineRefresh,
    ) -> bool {
        let prev_has_tops = self.has_machine_tops;
        let mut next_has_tops = false;

        if !world.machine_solids.is_empty() {
            let mut cleared = false;
            for (&col, &overlap) in chunks.iter().zip(overlaps.iter()) {
                let local_bounds = chunk_local_bounds(origin, overlap);
                world
                    .machine_solids
                    .for_each_top_in_chunk(col, local_bounds, |lx, lz, top| {
                        if !cleared {
                            if self.next_machine_tops.len() != AREA {
                                self.next_machine_tops.resize(AREA, None);
                            } else {
                                self.next_machine_tops.fill(None);
                            }
                            cleared = true;
                        }
                        let x_rel = overlap.0 + (lx - local_bounds.0);
                        let z_rel = overlap.2 + (lz - local_bounds.2);
                        self.next_machine_tops[z_rel * SIDE + x_rel] = Some(top);
                        next_has_tops = true;
                    });
            }
        }

        if !prev_has_tops && !next_has_tops {
            return false;
        }

        let mut marked = false;
        if let MachineRefresh::Diff { shifted } = mode {
            let dx = if shifted {
                i64::from(origin[0]) - i64::from(self.origin[0])
            } else {
                0
            };
            let dz = if shifted {
                i64::from(origin[1]) - i64::from(self.origin[1])
            } else {
                0
            };
            let side = i64::from(SIDE_I32);
            if dx.abs() < side && dz.abs() < side {
                let ref_heights = if shifted {
                    &self.scratch
                } else {
                    &self.heights
                };
                for (slot, &(x_lo, x_hi, z_lo, z_hi)) in overlaps.iter().enumerate() {
                    if !self.next_stamps[slot].loaded {
                        continue;
                    }
                    for z_rel in z_lo..=z_hi {
                        let z_old = z_rel as i64 + dz;
                        if !(0..side).contains(&z_old) {
                            continue;
                        }
                        for x_rel in x_lo..=x_hi {
                            let x_old = x_rel as i64 + dx;
                            if !(0..side).contains(&x_old) {
                                continue;
                            }
                            let dst = z_rel * SIDE + x_rel;
                            if self.dirty[dst] {
                                continue;
                            }
                            let old_top = if prev_has_tops {
                                self.machine_tops[z_old as usize * SIDE + x_old as usize]
                            } else {
                                None
                            };
                            let new_top = if next_has_tops {
                                self.next_machine_tops[dst]
                            } else {
                                None
                            };
                            if old_top != new_top
                                && machine_top_affects_height(old_top, new_top, ref_heights[dst])
                            {
                                self.dirty[dst] = true;
                                marked = true;
                            }
                        }
                    }
                }
            }
        }

        if next_has_tops {
            std::mem::swap(&mut self.machine_tops, &mut self.next_machine_tops);
        }
        self.has_machine_tops = next_has_tops;
        marked
    }

    /// Escanea de arriba abajo las celdas sucias que caen dentro de una columna de chunk.
    fn scan_chunk_overlap(
        &mut self,
        world: &super::Streamer,
        origin: [i32; 2],
        col: [i32; 2],
        overlap: (usize, usize, usize, usize),
        loaded: bool,
    ) {
        let (x_lo, x_hi, z_lo, z_hi) = overlap;
        self.unresolved.clear();
        for z_rel in z_lo..=z_hi {
            for x_rel in x_lo..=x_hi {
                let idx = z_rel * SIDE + x_rel;
                if self.dirty[idx] {
                    self.scratch[idx] = NO_ROOF;
                    if !self.snow_cache.is_empty() {
                        let wx = origin[0].saturating_add(x_rel as i32);
                        let wz = origin[1].saturating_add(z_rel as i32);
                        self.snow_cache[snow_slot(wx, wz)] = None;
                    }
                    if loaded {
                        self.unresolved.push(idx as u16);
                    }
                }
            }
        }
        if !loaded || self.unresolved.is_empty() {
            return;
        }

        let has_machines = self.has_machine_tops;
        let scratch = &mut self.scratch;
        let machine_tops = &self.machine_tops;
        let unresolved = &mut self.unresolved;

        for sy in (world.sy_min..=world.sy_max).rev() {
            if unresolved.is_empty() {
                break;
            }
            let sy_lo_y = sy.saturating_mul(SEC_I32);
            let sy_hi_y = sy_lo_y.saturating_add(SEC_I32 - 1);
            let coord = [col[0], sy, col[1]];
            let Some(section) = world.loaded.get(&coord) else {
                continue;
            };
            let edits = world.edits.snapshot(coord);
            let edits_ref = edits.as_deref().filter(|shape| !shape.is_empty());
            let uniform = section.uniform_block();
            let water = world.weather_water(coord);

            if edits_ref.is_none() {
                if let Some(block) = uniform {
                    if is_roof_block(block) {
                        let section_top = (sy_hi_y + 1) as f32;
                        for &cell_idx in unresolved.iter() {
                            let idx = cell_idx as usize;
                            let top = if has_machines {
                                machine_tops[idx].map_or(section_top, |m_wy| {
                                    section_top.max(machine_top_f32(m_wy))
                                })
                            } else {
                                section_top
                            };
                            scratch[idx] = top;
                        }
                        unresolved.clear();
                        break;
                    }
                    if water.is_none() {
                        if has_machines {
                            unresolved.retain(|&cell_idx| {
                                let idx = cell_idx as usize;
                                if let Some(m_wy) = machine_tops[idx] {
                                    if m_wy >= sy_lo_y {
                                        scratch[idx] = machine_top_f32(m_wy);
                                        return false;
                                    }
                                }
                                true
                            });
                        }
                        continue;
                    }
                }
            }

            unresolved.retain(|&cell_idx| {
                let idx = cell_idx as usize;
                let x_rel = idx & (SIDE - 1);
                let z_rel = idx >> 5;
                let lx = (origin[0] + x_rel as i32).rem_euclid(SEC_I32) as usize;
                let lz = (origin[1] + z_rel as i32).rem_euclid(SEC_I32) as usize;
                let machine_wy = if has_machines {
                    machine_tops[idx]
                } else {
                    None
                };

                for ly in (0..SEC).rev() {
                    let wy = sy_lo_y + ly as i32;
                    let wet = || {
                        water
                            .and_then(|cells| cells.get(vx_core::idx(lx, ly, lz)))
                            .is_some_and(|v| *v != 0)
                    };
                    if let Some(m_wy) = machine_wy {
                        if wy <= m_wy {
                            scratch[idx] = machine_top_f32(m_wy);
                            return false;
                        }
                    }
                    if let Some(shape_sec) = edits_ref {
                        if let Some(parts) = shape_sec.get([lx as u8, ly as u8, lz as u8]) {
                            if let Some(top_y) = solid_parts_top(wy, parts) {
                                scratch[idx] = top_y;
                                return false;
                            }
                            // Igual que `Streamer::cell`: un hueco explícito no hereda el
                            // bloque base, pero sí el agua simulada viva en la celda.
                            if parts.pieces().is_empty() && wet() {
                                scratch[idx] = (wy + 1) as f32;
                                return false;
                            }
                            continue;
                        }
                    }
                    let block = section.get(lx, ly, lz);
                    if is_roof_block(block) || wet() {
                        scratch[idx] = (wy + 1) as f32;
                        return false;
                    }
                }
                true
            });
        }

        if has_machines {
            for &cell_idx in unresolved.iter() {
                let idx = cell_idx as usize;
                if let Some(m_wy) = machine_tops[idx] {
                    scratch[idx] = machine_top_f32(m_wy);
                }
            }
        }
        unresolved.clear();
    }
}

impl super::Streamer {
    /// El manto de un bloque entero no representa recortes de microbloques.
    pub(crate) fn supports_snow(&self, cell: [i32; 3]) -> bool {
        use crate::player::{Cell, Terrain};
        self.edits.cell(cell).is_none() && matches!(self.cell(cell), Cell::Solid)
    }

    /// Superficie alcanzable desde el cielo sin cargar terreno ni consultar
    /// la generación. También sirve lejos de la caja de precipitación.
    pub(crate) fn weather_surface(&self, x: i32, z: i32) -> Option<f32> {
        use crate::player::{Cell, Terrain};
        let col = [x.div_euclid(SEC_I32), z.div_euclid(SEC_I32)];
        if !self.loaded_cols.contains(&col) {
            return None;
        }
        let machine_top = self.machine_solids.column_top(x, z);
        for sy in (self.sy_min..=self.sy_max).rev() {
            let coord = [col[0], sy, col[1]];
            let section = self.loaded.get(&coord)?;
            let sy_lo_y = sy.saturating_mul(SEC_I32);
            let sy_hi_y = sy_lo_y.saturating_add(SEC_I32 - 1);
            if section
                .uniform_block()
                .is_some_and(|block| !is_roof_block(block))
                && self.weather_water(coord).is_none()
                && self.edits.snapshot(coord).is_none()
            {
                if let Some(m_wy) = machine_top.filter(|wy| (sy_lo_y..=sy_hi_y).contains(wy)) {
                    return Some(machine_top_f32(m_wy));
                }
                continue;
            }
            for ly in (0..SEC_I32).rev() {
                let y = sy_lo_y + ly;
                let cell = [x, y, z];
                if matches!(self.cell(cell), Cell::Solid | Cell::Water) {
                    let shape = self
                        .edits
                        .cell(cell)
                        .and_then(|parts| solid_parts_top(y, parts));
                    return Some(shape.unwrap_or_else(|| machine_top_f32(y)));
                }
            }
        }
        None
    }
}

/// Calcula el origen `[ox, oz]` para centrar la rejilla de 32×32 bloques en `eye`.
fn origin_for(eye: [f32; 3]) -> Option<[i32; 2]> {
    if !eye[0].is_finite() || !eye[2].is_finite() {
        return None;
    }
    let axis_origin = |value: f32| -> i32 {
        let floored = f64::from(value)
            .floor()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX));
        let block = floored as i32;
        block
            .saturating_sub(HALF_I32)
            .min(i32::MAX - (SIDE_I32 - 1))
    };
    Some([axis_origin(eye[0]), axis_origin(eye[2])])
}

/// ¿El bloque detiene la lluvia? Sólidos (incluye vidrio, cristal y hojas) y agua.
#[inline]
fn is_roof_block(block: BlockId) -> bool {
    is_solid(block) || material_id(block) == WATER
}

/// Cara superior más alta (Y absoluta) entre las piezas sólidas de una celda editada.
#[inline]
fn solid_parts_top(wy: i32, parts: &CellParts) -> Option<f32> {
    parts
        .pieces()
        .iter()
        .filter(|piece| is_solid(piece.block))
        .map(|piece| piece.bounds.max()[1])
        .max()
        .map(|max_y| wy as f32 + f32::from(max_y) / SHAPE_UNITS)
}

/// Ranura modular `(x mod 32, z mod 32)` dentro de la caché perezosa de nieve.
#[inline]
fn snow_slot(x: i32, z: i32) -> usize {
    z.rem_euclid(SIDE_I32) as usize * SIDE + x.rem_euclid(SIDE_I32) as usize
}

/// Divide `(x, z)` en chunk `[cx, cz]` y clave local `(lz << 5) | lx` (coordenadas euclidianas).
#[inline]
fn split_column(x: i32, z: i32) -> ([i32; 2], u16) {
    let cx = x.div_euclid(SEC_I32);
    let cz = z.div_euclid(SEC_I32);
    let lx = x.rem_euclid(SEC_I32) as u16;
    let lz = z.rem_euclid(SEC_I32) as u16;
    ([cx, cz], (lz << 5) | lx)
}

/// Convierte la `y` entera de un sólido de máquina en la cota superior en `f32` sin desbordar.
#[inline]
fn machine_top_f32(wy: i32) -> f32 {
    (i64::from(wy) + 1) as f32
}

/// ¿Cambiar el techo de máquina de `old_top` a `new_top` puede alterar la altura `ref_h`?
#[inline]
fn machine_top_affects_height(old_top: Option<i32>, new_top: Option<i32>, ref_h: f32) -> bool {
    old_top.is_some_and(|wy| machine_top_f32(wy) >= ref_h)
        || new_top.is_some_and(|wy| machine_top_f32(wy) >= ref_h)
}

/// Convierte un solape local de la ventana `[0..32]` en límites inclusivos dentro del chunk.
fn chunk_local_bounds(
    origin: [i32; 2],
    overlap: (usize, usize, usize, usize),
) -> (usize, usize, usize, usize) {
    let (x_lo, x_hi, z_lo, z_hi) = overlap;
    let lx_lo = (origin[0] + x_lo as i32).rem_euclid(SEC_I32) as usize;
    let lx_hi = (origin[0] + x_hi as i32).rem_euclid(SEC_I32) as usize;
    let lz_lo = (origin[1] + z_lo as i32).rem_euclid(SEC_I32) as usize;
    let lz_hi = (origin[1] + z_hi as i32).rem_euclid(SEC_I32) as usize;
    (lx_lo, lx_hi, lz_lo, lz_hi)
}

/// Intervalo inclusivo `(x_lo, x_hi, z_lo, z_hi)` dentro de `0..32` que toca `col`.
fn chunk_overlap(origin: [i32; 2], col: [i32; 2]) -> (usize, usize, usize, usize) {
    let chunk_x_lo = col[0] * SEC_I32;
    let chunk_x_hi = chunk_x_lo + (SEC_I32 - 1);
    let chunk_z_lo = col[1] * SEC_I32;
    let chunk_z_hi = chunk_z_lo + (SEC_I32 - 1);
    let x_lo = (chunk_x_lo.max(origin[0]) - origin[0]) as usize;
    let x_hi = (chunk_x_hi.min(origin[0] + (SIDE_I32 - 1)) - origin[0]) as usize;
    let z_lo = (chunk_z_lo.max(origin[1]) - origin[1]) as usize;
    let z_hi = (chunk_z_hi.min(origin[1] + (SIDE_I32 - 1)) - origin[1]) as usize;
    (x_lo, x_hi, z_lo, z_hi)
}

/// Marca las celdas del solape cuya altura cacheada pueda quedar afectada por `max_dirty_sy`.
fn mark_overlap_dirty(
    dirty: &mut [bool],
    heights: &[f32],
    overlap: (usize, usize, usize, usize),
    max_dirty_sy: i32,
    sy_max: i32,
) -> bool {
    let (x_lo, x_hi, z_lo, z_hi) = overlap;
    let force_all = max_dirty_sy >= sy_max;
    let ceil_y = max_dirty_sy.saturating_add(1).saturating_mul(SEC_I32) as f32;
    let mut marked = false;
    for z_rel in z_lo..=z_hi {
        for x_rel in x_lo..=x_hi {
            let idx = z_rel * SIDE + x_rel;
            if !dirty[idx] && (force_all || heights[idx] <= ceil_y) {
                dirty[idx] = true;
                marked = true;
            }
        }
    }
    marked
}

/// Construye el sello de una columna de chunk y devuelve la `sy` más alta modificada.
fn collect_column_stamp(
    world: &super::Streamer,
    col: [i32; 2],
    prev: Option<&ColumnStamp>,
    out: &mut ColumnStamp,
    check_edits: bool,
    full_reset: bool,
) -> Option<i32> {
    let section_count = world
        .sy_max
        .checked_sub(world.sy_min)
        .and_then(|span| span.checked_add(1))
        .unwrap_or(0)
        .max(0) as usize;
    let loaded = world.loaded_cols.contains(&col);
    let version = world.versions.get(&col).copied();

    out.populated = true;
    out.col = col;
    out.loaded = loaded;
    out.version = version;
    out.water_rev = world.weather_water_column_rev(col);
    out.sections.clear();
    out.water.clear();
    out.edit_ptrs.clear();
    out.edit_revs.clear();
    out.sections.reserve(section_count);
    out.water.reserve(section_count);
    out.edit_ptrs.reserve(section_count);
    out.edit_revs.reserve(section_count);

    let can_diff = !full_reset
        && prev.is_some_and(|old| {
            old.populated
                && old.col == col
                && old.loaded == loaded
                && old.version == version
                && old.sections.len() == section_count
                && old.edit_ptrs.len() == section_count
                && old.edit_revs.len() == section_count
        });

    let mut max_dirty_sy = if can_diff { None } else { Some(world.sy_max) };
    let old = prev.filter(|_| can_diff);
    let reuse_edits = can_diff && !check_edits;

    for i in 0..section_count {
        let sy = world.sy_min + i as i32;
        let coord = [col[0], sy, col[1]];
        let sec_ptr = world
            .loaded
            .get(&coord)
            .map_or(0, |section| Arc::as_ptr(section) as usize);
        let (edit_ptr, edit_rev) = if reuse_edits {
            match old {
                Some(stamp) => (stamp.edit_ptrs[i], stamp.edit_revs[i]),
                None => (0, 0),
            }
        } else {
            let ptr = world
                .edits
                .snapshot(coord)
                .map_or(0, |shape| Arc::as_ptr(&shape) as usize);
            let rev = world.mesh_revisions.get(&coord).copied().unwrap_or(0);
            (ptr, rev)
        };
        out.sections.push(sec_ptr);
        let water = world.weather_water(coord);
        out.water.push(water.cloned());
        out.edit_ptrs.push(edit_ptr);
        out.edit_revs.push(edit_rev);

        if let Some(stamp) = old {
            let same_water = match (stamp.water[i].as_ref(), water) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            };
            if stamp.sections[i] != sec_ptr
                || !same_water
                || stamp.edit_ptrs[i] != edit_ptr
                || stamp.edit_revs[i] != edit_rev
            {
                max_dirty_sy = Some(max_dirty_sy.map_or(sy, |cur| cur.max(sy)));
            }
        }
    }

    max_dirty_sy
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::sim::{DirtyLayer, PublishedWater};
    use crate::stream::Streamer;
    use vx_core::boxels::Shape;
    use vx_core::gen::WorldKind;
    use vx_core::tex::foliage;
    use vx_core::{Section, AIR, CRYSTAL, STONE};
    use vx_jobs::JobKind;
    use vx_render::{
        BackendInfo, Camera, FrameStats, MeshVertex, RenderBackend, RenderError, SectionKey,
    };

    const GLASS: BlockId = vx_core::block_id(12, 0);

    #[derive(Default)]
    struct WaterBackend;

    impl RenderBackend for WaterBackend {
        fn info(&self) -> &BackendInfo {
            panic!("esta prueba no consulta información de GPU")
        }
        fn size(&self) -> (u32, u32) {
            (1, 1)
        }
        fn resize(&mut self, _: u32, _: u32) {}
        fn upload_section(
            &mut self,
            _: SectionKey,
            _: &[MeshVertex],
            _: &[u32],
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn remove_section(&mut self, _: SectionKey) {}
        fn resident_sections(&self) -> usize {
            0
        }
        fn set_camera(&mut self, _: Camera) {}
        fn render(&mut self, _: f32) -> Result<FrameStats, RenderError> {
            Ok(FrameStats::default())
        }
        fn enable_water(&mut self) -> Result<(), RenderError> {
            Ok(())
        }
    }

    fn cell_idx(origin: [i32; 2], wx: i32, wz: i32) -> usize {
        let rx = (wx - origin[0]) as usize;
        let rz = (wz - origin[1]) as usize;
        rz * SIDE + rx
    }

    fn insert_column(
        world: &mut Streamer,
        col: [i32; 2],
        version: u64,
        mut block_at: impl FnMut(i32, i32, i32) -> BlockId,
    ) {
        let base_x = col[0] * SEC_I32;
        let base_z = col[1] * SEC_I32;
        for sy in world.sy_min..=world.sy_max {
            let base_y = sy * SEC_I32;
            let section = Section::from_fn(|lx, ly, lz| {
                block_at(base_x + lx as i32, base_y + ly as i32, base_z + lz as i32)
            });
            world.loaded.insert([col[0], sy, col[1]], Arc::new(section));
        }
        world.loaded_cols.insert(col);
        world.versions.insert(col, version);
    }

    #[test]
    #[ignore = "medición manual en release, sin GPU"]
    fn coste_clima_cpu_techos() {
        use std::{hint::black_box, time::Instant};

        let mut world = Streamer::new(1, WorldKind::VerticalBiomes, 42, 1);
        for col in [[0, 0], [-1, 0], [0, -1], [-1, -1]] {
            insert_column(
                &mut world,
                col,
                1,
                |_, y, _| if y == 384 { STONE } else { AIR },
            );
        }
        let mut roofs = RoofMap::default();
        let eye = [0.5, 386., 0.5];
        roofs.update(&world, eye);
        for machines in [0, 512] {
            for x in 100..100 + machines {
                world.machine_solids.insert([x, 400, x]);
            }
            let start = Instant::now();
            for _ in 0..10_000 {
                black_box(roofs.for_precipitation(black_box(&world), eye));
            }
            let roof = start.elapsed().as_nanos() / 10_000;
            let start = Instant::now();
            for _ in 0..10_000 {
                black_box(black_box(&world).weather_surface(0, 0));
            }
            let surface = start.elapsed().as_nanos() / 10_000;
            println!(
                "{machines} máquinas lejanas, ns por consulta, techos {roof}, superficie {surface}"
            );
        }
    }

    #[test]
    fn nieve_solo_en_techo_solido_y_sin_perder_cambios_para_lluvia() {
        let mut world = Streamer::new(1, WorldKind::VerticalBiomes, 42, 1);
        insert_column(&mut world, [0, 0], 1, |x, y, _| match (x, y) {
            (10, 410) => WATER,
            (11, 415) => STONE,
            (_, 400) => STONE,
            _ => AIR,
        });
        let eye = [16.0, 404.0, 16.0];
        let mut map = RoofMap::default();
        let (origin, h) = map.for_snow(&world, eye);
        assert_eq!(h[cell_idx(origin, 11, 16)], 416.0);
        assert_eq!(h[cell_idx(origin, 10, 16)], 411.0);
        assert!(world.supports_snow([11, 415, 16]));
        assert!(!world.supports_snow([10, 410, 16]));
        assert!(!world.supports_snow([-1, 410, 16]));
        assert!(map.for_precipitation(&world, eye).1.is_some());
        assert!(map.for_precipitation(&world, eye).1.is_none());
    }

    #[test]
    fn la_descarga_se_ancla_en_la_cara_expuesta_de_una_columna_cargada() {
        let mut world = Streamer::new(1, WorldKind::VerticalBiomes, 42, 1);
        insert_column(
            &mut world,
            [-1, 0],
            1,
            |_, y, _| if y <= 400 { STONE } else { AIR },
        );
        assert_eq!(world.weather_surface(-1, 2), Some(401.0));
        assert_eq!(world.weather_surface(0, 2), None);
        world.machine_solids.insert([-1, 410, 2]);
        assert_eq!(world.weather_surface(-1, 2), Some(411.0));
    }

    #[test]
    fn centered_row_major_and_cache_reuse() {
        let mut world = Streamer::new(1, WorldKind::VerticalBiomes, 42, 1);
        insert_column(&mut world, [0, 0], 1, |x, y, z| {
            if x == 0 && y == 400 && z == 1 {
                STONE
            } else {
                AIR
            }
        });
        let mut roof = RoofMap::default();
        let (origin, first) = roof.update(&world, [0.5, 390.0, 0.5]);
        assert_eq!(origin, [-16, -16]);
        let heights = first.expect("la primera actualización debe devolver alturas");
        assert_eq!(heights.len(), AREA);
        assert_eq!(heights[cell_idx(origin, 0, 1)], 401.0);
        assert_eq!(heights[cell_idx(origin, 0, 0)], NO_ROOF);

        let (origin_again, second) = roof.update(&world, [0.9, 390.0, 0.2]);
        assert_eq!(origin_again, [-16, -16]);
        assert!(second.is_none(), "sin cambios debe reutilizar el previo");
    }

    #[test]
    fn glass_crystal_water_and_cave_block_rain_but_tall_grass_does_not() {
        let mut world = Streamer::new(1, WorldKind::VerticalBiomes, 42, 1);
        insert_column(&mut world, [0, 0], 1, |x, y, z| {
            if z != 0 {
                return AIR;
            }
            match (x, y) {
                (1, 405) => GLASS,
                (2, 404) => CRYSTAL,
                (3, 384) => WATER,
                (4, 300) | (4, 350) => STONE,
                (5, 389) => STONE,
                (5, 390) | (6, 390) => foliage::BLOCK,
                _ => AIR,
            }
        });
        let mut roof = RoofMap::default();
        let (origin, heights) = roof.update(&world, [0.5, 302.0, 0.5]);
        let heights = heights.expect("debe calcular el mapa inicial");
        assert_eq!(heights[cell_idx(origin, 1, 0)], 406.0);
        assert_eq!(heights[cell_idx(origin, 2, 0)], 405.0);
        assert_eq!(heights[cell_idx(origin, 3, 0)], 385.0);
        assert_eq!(heights[cell_idx(origin, 4, 0)], 351.0);
        assert_eq!(heights[cell_idx(origin, 5, 0)], 390.0);
        assert_eq!(heights[cell_idx(origin, 6, 0)], NO_ROOF);
    }

    #[test]
    fn edits_invalidate_local_roof_and_ignore_far_or_lower_edits() {
        let mut world = Streamer::new(1, WorldKind::VerticalBiomes, 42, 1);
        insert_column(
            &mut world,
            [0, 0],
            1,
            |_, y, _| if y == 384 { STONE } else { AIR },
        );
        insert_column(
            &mut world,
            [10, 10],
            2,
            |_, y, _| {
                if y == 384 {
                    STONE
                } else {
                    AIR
                }
            },
        );
        let mut roof = RoofMap::default();
        let (origin, heights) = roof.update(&world, [0.5, 386.0, 0.5]);
        let heights = heights.expect("mapa inicial");
        assert_eq!(heights[cell_idx(origin, 0, 0)], 385.0);

        let slab = Shape::rectangular([16, 8, 16]).expect("losa válida");
        world
            .place_shape([0, 392 * 16, 0], &slab, GLASS)
            .expect("colocar losa de vidrio");
        let (_, updated) = roof.update(&world, [0.5, 386.0, 0.5]);
        let updated = updated.expect("la losa encima debe invalidar el caché");
        assert_eq!(updated[cell_idx(origin, 0, 0)], 392.5);

        // Edición bajo el techo cacheado (y = 300 < 384): no altera ninguna altura.
        world
            .place_shape([0, 300 * 16, 0], &slab, STONE)
            .expect("colocar losa subterránea");
        assert!(roof.update(&world, [0.5, 386.0, 0.5]).1.is_none());

        // Edición en columna lejana: no invalida el mapa local.
        world
            .place_shape([10 * 32 * 16, 400 * 16, 10 * 32 * 16], &slab, STONE)
            .expect("colocar losa lejana");
        assert!(roof.update(&world, [0.5, 386.0, 0.5]).1.is_none());

        // Borrar la losa de vidrio devuelve el techo al suelo.
        world
            .erase_shape([0, 392 * 16, 0], &slab)
            .expect("quitar losa de vidrio");
        let (_, restored) = roof.update(&world, [0.5, 386.0, 0.5]);
        let restored = restored.expect("quitar el techo debe actualizar el mapa");
        assert_eq!(restored[cell_idx(origin, 0, 0)], 385.0);
    }

    #[test]
    fn shift_preserves_values_and_never_loads_or_generates_chunks() {
        let mut world = Streamer::new(1, WorldKind::VerticalBiomes, 42, 1);
        insert_column(&mut world, [0, 0], 1, |x, y, z| {
            if x == 2 && y == 410 && z == 3 {
                STONE
            } else {
                AIR
            }
        });
        let mut roof = RoofMap::default();
        let (origin_a, heights_a) = roof.update(&world, [0.5, 390.0, 0.5]);
        assert_eq!(origin_a, [-16, -16]);
        let heights_a = heights_a.expect("mapa inicial");
        assert_eq!(heights_a[cell_idx(origin_a, 2, 3)], 411.0);
        assert_eq!(heights_a[cell_idx(origin_a, -1, 0)], NO_ROOF);

        let (origin_b, heights_b) = roof.update(&world, [1.5, 390.0, 0.5]);
        assert_eq!(origin_b, [-15, -16]);
        let heights_b = heights_b.expect("cambiar de bloque debe devolver nuevo origen");
        assert_eq!(heights_b[cell_idx(origin_b, 2, 3)], 411.0);
        assert_eq!(heights_b[cell_idx(origin_b, -1, 0)], NO_ROOF);

        assert!(world.missing_cols.is_empty());
        assert_eq!(world.stats().columns_loaded, 0);
        assert_eq!(world.job_tally(JobKind::Generate).submitted, 0);
    }

    #[test]
    fn simulated_water_and_machine_solids_occlude_rain() {
        let mut world = Streamer::new(1, WorldKind::VerticalBiomes, 42, 1);
        insert_column(&mut world, [0, 0], 1, |_, _, _| AIR);
        world.enable_water(&mut WaterBackend).expect("activar agua");

        let mut roof = RoofMap::default();
        let (origin, initial) = roof.update(&world, [0.5, 390.0, 0.5]);
        assert_eq!(
            initial.expect("mapa inicial")[cell_idx(origin, 0, 0)],
            NO_ROOF
        );

        let mut cells = vec![0u8; vx_core::SEC_VOLUME];
        cells[vx_core::idx(0, 16, 0)] = vx_core::water::SOURCE | vx_core::water::MAX_LEVEL;
        world.water_apply_published(PublishedWater {
            tick: 1,
            hash: 0x1234,
            active: true,
            steps: 1,
            dirty: vec![DirtyLayer {
                coord: [0, 12, 0],
                cells: Some(Arc::from(cells)),
            }],
        });
        let (_, wet) = roof.update(&world, [0.5, 390.0, 0.5]);
        assert_eq!(wet.expect("agua publicada")[cell_idx(origin, 0, 0)], 401.0);

        world.machine_solids.insert([0, 410, 0]);
        let (_, with_machine) = roof.update(&world, [0.5, 390.0, 0.5]);
        assert_eq!(
            with_machine.expect("sólido de máquina")[cell_idx(origin, 0, 0)],
            411.0
        );

        world.machine_solids.remove(&[0, 410, 0]);
        world.water_apply_published(PublishedWater {
            tick: 2,
            hash: 0,
            active: false,
            steps: 2,
            dirty: vec![DirtyLayer {
                coord: [0, 12, 0],
                cells: None,
            }],
        });
        let (_, dry) = roof.update(&world, [0.5, 390.0, 0.5]);
        assert_eq!(
            dry.expect("sin agua ni máquina")[cell_idx(origin, 0, 0)],
            NO_ROOF
        );
    }

    #[test]
    fn machine_solids_revision_heights_and_negative_bounds() {
        let mut solids = MachineSolids::default();
        assert!(solids.is_empty());
        assert_eq!(solids.revision(), 0);
        assert!(!solids.contains(&[0, 0, 0]));
        assert!(!solids.remove(&[0, 0, 0]));
        assert_eq!(solids.revision(), 0);

        // Altas duplicadas y bajas ausentes no alteran la revisión.
        assert!(solids.insert([-1, 410, -33]));
        assert_eq!(solids.revision(), 1);
        assert!(!solids.insert([-1, 410, -33]));
        assert_eq!(solids.revision(), 1);
        assert!(!solids.remove(&[-1, 405, -33]));
        assert_eq!(solids.revision(), 1);

        // Varias alturas en la misma columna mantienen el techo exacto al quitar la intermedia,
        // la superior y la última.
        assert!(solids.insert([-1, 405, -33]));
        assert!(solids.insert([-1, 420, -33]));
        assert_eq!(solids.revision(), 3);
        assert_eq!(solids.column_top(-1, -33), Some(420));
        assert!(solids.contains(&[-1, 405, -33]));
        assert!(solids.remove(&[-1, 405, -33]));
        assert_eq!(solids.column_top(-1, -33), Some(420));
        assert!(solids.remove(&[-1, 420, -33]));
        assert_eq!(solids.column_top(-1, -33), Some(410));
        assert!(solids.remove(&[-1, 410, -33]));
        assert_eq!(solids.column_top(-1, -33), None);
        assert!(solids.is_empty());
        assert_eq!(solids.revision(), 6);

        // Coordenadas extremas sin desbordamientos.
        assert!(solids.insert([i32::MIN, i32::MIN, i32::MIN]));
        assert!(solids.insert([i32::MAX, i32::MAX, i32::MAX]));
        assert!(solids.contains(&[i32::MIN, i32::MIN, i32::MIN]));
        assert!(solids.contains(&[i32::MAX, i32::MAX, i32::MAX]));
        assert_eq!(solids.column_top(i32::MIN, i32::MIN), Some(i32::MIN));
        assert_eq!(solids.column_top(i32::MAX, i32::MAX), Some(i32::MAX));
        assert!(solids.remove(&[i32::MIN, i32::MIN, i32::MIN]));
        assert!(solids.remove(&[i32::MAX, i32::MAX, i32::MAX]));
        assert!(solids.is_empty());

        // Camino denso de `for_each_top_in_chunk` (área de consulta < columnas del chunk).
        for z in 0..8i32 {
            for x in 0..8i32 {
                assert!(solids.insert([x, 100 + x + z, z]));
            }
        }
        let mut visited = Vec::new();
        solids.for_each_top_in_chunk([0, 0], (1, 2, 1, 2), |lx, lz, top| {
            visited.push((lx, lz, top));
        });
        visited.sort_unstable();
        assert_eq!(
            visited,
            vec![(1, 1, 102), (1, 2, 103), (2, 1, 103), (2, 2, 104)]
        );
    }

    #[test]
    fn machine_invalidation_handles_stack_last_removal_and_below_roof() {
        let mut world = Streamer::new(1, WorldKind::VerticalBiomes, 42, 1);
        insert_column(
            &mut world,
            [0, 0],
            1,
            |_, y, _| if y == 400 { STONE } else { AIR },
        );
        insert_column(
            &mut world,
            [-1, -1],
            2,
            |_, y, _| if y == 390 { STONE } else { AIR },
        );

        let mut roof = RoofMap::default();
        let eye = [0.5, 402.0, 0.5];
        let (origin, initial) = roof.update(&world, eye);
        let initial = initial.expect("mapa inicial");
        assert_eq!(initial[cell_idx(origin, 0, 0)], 401.0);
        assert_eq!(initial[cell_idx(origin, -1, -1)], 391.0);
        assert!(!roof.has_machine_tops);

        // Máquina bajo el techo sólido: avanza la revisión sin invalidar el mapa.
        assert!(world.machine_solids.insert([0, 350, 0]));
        assert!(roof.update(&world, eye).1.is_none());
        assert_eq!(roof.last_machine_rev, world.machine_solids.revision());
        assert!(roof.has_machine_tops);

        // Máquina lejana fuera de la ventana: no invalida ni toca columnas locales.
        assert!(world.machine_solids.insert([200, 500, 200]));
        assert!(roof.update(&world, eye).1.is_none());
        assert_eq!(roof.last_machine_rev, world.machine_solids.revision());

        // Dos máquinas apiladas sobre el techo: la más baja no invalida mientras siga la alta.
        assert!(world.machine_solids.insert([0, 410, 0]));
        let (_, raised) = roof.update(&world, eye);
        assert_eq!(
            raised.expect("techo elevado")[cell_idx(origin, 0, 0)],
            411.0
        );

        assert!(world.machine_solids.insert([0, 405, 0]));
        assert!(roof.update(&world, eye).1.is_none());
        assert_eq!(roof.last_machine_rev, world.machine_solids.revision());

        // Retirar la superior baja al techo de la intermedia.
        assert!(world.machine_solids.remove(&[0, 410, 0]));
        let (_, lowered) = roof.update(&world, eye);
        assert_eq!(
            lowered.expect("baja a máquina intermedia")[cell_idx(origin, 0, 0)],
            406.0
        );

        // Retirar la intermedia restaura el terreno aunque siga la subterránea y una lejana.
        assert!(world.machine_solids.remove(&[0, 405, 0]));
        let (_, terrain) = roof.update(&world, eye);
        assert_eq!(
            terrain.expect("vuelve al terreno")[cell_idx(origin, 0, 0)],
            401.0
        );

        // Retirar la última máquina dentro de la ventana (queda la lejana) limpia `has_machine_tops`.
        assert!(world.machine_solids.remove(&[0, 350, 0]));
        assert!(roof.update(&world, eye).1.is_none());
        assert!(!roof.has_machine_tops);

        // Coordenada negativa y cambio simultáneo de origen + alta de máquina.
        assert!(world.machine_solids.insert([-1, 412, -1]));
        let (shifted_origin, shifted) = roof.update(&world, [1.5, 402.0, 0.5]);
        assert_eq!(shifted_origin, [-15, -16]);
        assert_eq!(
            shifted.expect("shift con nueva máquina")[cell_idx(shifted_origin, -1, -1)],
            413.0
        );

        // Retirar la máquina negativa con desplazamiento simultáneo restaura su terreno.
        assert!(world.machine_solids.remove(&[-1, 412, -1]));
        let (origin_back, restored) = roof.update(&world, [0.5, 402.0, 0.5]);
        assert_eq!(origin_back, [-16, -16]);
        assert_eq!(
            restored.expect("shift con retirada")[cell_idx(origin_back, -1, -1)],
            391.0
        );
        assert!(!roof.has_machine_tops);

        // Reset por cambio de mundo con la misma revisión de máquinas debe reconstruir `machine_tops`.
        let mut world_a = Streamer::new(1, WorldKind::VerticalBiomes, 10, 1);
        let mut world_b = Streamer::new(1, WorldKind::VerticalBiomes, 20, 1);
        insert_column(&mut world_a, [0, 0], 1, |_, _, _| AIR);
        insert_column(&mut world_b, [0, 0], 1, |_, _, _| AIR);
        assert!(world_a.machine_solids.insert([0, 410, 0]));
        assert!(world_b.machine_solids.insert([0, 420, 0]));
        assert_eq!(
            world_a.machine_solids.revision(),
            world_b.machine_solids.revision()
        );
        let mut reset_roof = RoofMap::default();
        let (o, ha) = reset_roof.update(&world_a, [0.5, 400.0, 0.5]);
        assert_eq!(ha.expect("mundo a")[cell_idx(o, 0, 0)], 411.0);
        let (_, hb) = reset_roof.update(&world_b, [0.5, 400.0, 0.5]);
        assert_eq!(hb.expect("mundo b")[cell_idx(o, 0, 0)], 421.0);
    }

    #[test]
    fn unloaded_column_and_far_machine_keep_weather_consistent() {
        let mut world = Streamer::new(1, WorldKind::VerticalBiomes, 42, 1);
        insert_column(
            &mut world,
            [0, 0],
            1,
            |_, y, _| if y == 400 { STONE } else { AIR },
        );

        let mut roof = RoofMap::default();
        let eye = [0.5, 402.0, 0.5];
        let (origin, initial) = roof.update(&world, eye);
        assert_eq!(
            initial.expect("mapa inicial")[cell_idx(origin, 0, 0)],
            401.0
        );
        assert_eq!(roof.machine_tops.capacity(), 0);

        // Máquina en chunk lejano no asigna búferes locales ni invalida el mapa.
        assert!(world.machine_solids.insert([500, 450, 500]));
        assert!(roof.update(&world, eye).1.is_none());
        assert!(!roof.has_machine_tops);
        assert_eq!(roof.machine_tops.capacity(), 0);
        assert_eq!(roof.next_machine_tops.capacity(), 0);

        // `weather_surface` no pierde el salto de aire en otras columnas del mismo chunk ni
        // frente a máquinas lejanas; sí refleja máquinas en su propia columna.
        assert_eq!(world.weather_surface(0, 0), Some(401.0));
        assert_eq!(world.machine_solids.column_top(0, 0), None);
        assert!(world.machine_solids.insert([1, 450, 0]));
        assert_eq!(world.weather_surface(0, 0), Some(401.0));
        assert_eq!(world.weather_surface(1, 0), Some(451.0));
        assert!(world.machine_solids.insert([1, 470, 0]));
        assert_eq!(world.weather_surface(1, 0), Some(471.0));
        assert!(world.machine_solids.remove(&[1, 470, 0]));
        assert_eq!(world.weather_surface(1, 0), Some(451.0));
        assert!(world.machine_solids.insert([0, 350, 0]));
        assert_eq!(world.weather_surface(0, 0), Some(401.0));
        assert!(world.machine_solids.remove(&[1, 450, 0]));
        assert!(world.machine_solids.remove(&[0, 350, 0]));
        assert_eq!(world.weather_surface(1, 0), Some(401.0));

        // Máquina en columna descargada (coordenada negativa) no altera el mapa ni
        // `weather_surface` hasta cargar la columna; retirarla descargada deja `NO_ROOF`.
        assert!(world.machine_solids.insert([-1, 410, -1]));
        assert_eq!(world.weather_surface(-1, -1), None);
        assert!(roof.update(&world, eye).1.is_none());

        insert_column(&mut world, [-1, -1], 2, |_, _, _| AIR);
        assert_eq!(world.weather_surface(-1, -1), Some(411.0));
        let (_, loaded) = roof.update(&world, eye);
        assert_eq!(
            loaded.expect("columna cargada con máquina previa")[cell_idx(origin, -1, -1)],
            411.0
        );

        for sy in world.sy_min..=world.sy_max {
            world.loaded.remove(&[-1, sy, -1]);
        }
        world.loaded_cols.remove(&[-1, -1]);
        world.versions.remove(&[-1, -1]);
        let (_, unloaded) = roof.update(&world, eye);
        assert_eq!(
            unloaded.expect("columna descargada")[cell_idx(origin, -1, -1)],
            NO_ROOF
        );

        assert!(world.machine_solids.remove(&[-1, 410, -1]));
        assert!(roof.update(&world, eye).1.is_none());

        insert_column(&mut world, [-1, -1], 3, |_, _, _| AIR);
        assert_eq!(world.weather_surface(-1, -1), None);
        assert!(roof.update(&world, eye).1.is_none());

        // La ventana de lluvia solo consulta terreno residente. Al entrar sin cargar
        // la columna debe seguir abierta. Tras cargarla se ve el techo de la máquina.
        let (o, unloaded) = roof.update(&world, [500.5, 440.0, 500.5]);
        assert_eq!(unloaded.unwrap()[cell_idx(o, 500, 500)], NO_ROOF);
        insert_column(&mut world, [15, 15], 4, |_, _, _| AIR);
        let (far_origin, far_heights) = roof.update(&world, [500.5, 440.0, 500.5]);
        assert_eq!(
            far_heights.expect("entra máquina lejana")[cell_idx(far_origin, 500, 500)],
            451.0
        );
    }

    #[test]
    fn fast_path_skips_dirty_and_tracks_water_and_edits() {
        let mut world = Streamer::new(1, WorldKind::VerticalBiomes, 42, 1);
        insert_column(&mut world, [0, 0], 1, |_, _, _| AIR);
        world.enable_water(&mut WaterBackend).expect("activar agua");
        let publish = |w: &mut Streamer, tick: u64, coord: [i32; 3], ly: Option<usize>| {
            let cells: Option<Arc<[u8]>> = ly.map(|y| {
                let mut data = vec![0u8; vx_core::SEC_VOLUME];
                data[vx_core::idx(0, y, 0)] = vx_core::water::SOURCE | vx_core::water::MAX_LEVEL;
                Arc::from(data)
            });
            let dirty = vec![DirtyLayer { coord, cells }];
            let payload = PublishedWater {
                tick,
                hash: tick,
                active: true,
                steps: tick,
                dirty,
            };
            w.water_apply_published(payload);
        };
        let (eye, mut roof) = ([0.5, 390.0, 0.5], RoofMap::default());
        let (origin, initial) = roof.update(&world, eye);
        let cell = cell_idx(origin, 0, 0);
        assert_eq!(initial.expect("inicial")[cell], NO_ROOF);
        // Reposo y agua lejana no tocan `dirty`.
        roof.dirty[0] = true;
        assert!(roof.update(&world, eye).1.is_none() && roof.dirty[0]);
        publish(&mut world, 1, [10, 12, 10], Some(16));
        assert!(roof.update(&world, eye).1.is_none() && roof.dirty[0]);
        // Alta local invalida; republicar bytes iguales mantiene el fast path.
        publish(&mut world, 2, [0, 12, 0], Some(16));
        assert_eq!(roof.update(&world, eye).1.expect("agua")[cell], 401.0);
        assert!(!roof.dirty[0]);
        roof.dirty[0] = true;
        publish(&mut world, 3, [0, 12, 0], Some(16));
        assert!(roof.update(&world, eye).1.is_none() && roof.dirty[0]);
        // Retirar y reinsertar no pierde cambios; vaciar no fuga columnas.
        publish(&mut world, 4, [0, 12, 0], None);
        publish(&mut world, 5, [0, 12, 0], Some(18));
        assert_eq!(roof.update(&world, eye).1.expect("reinsert")[cell], 403.0);
        publish(&mut world, 6, [0, 12, 0], None);
        publish(&mut world, 7, [10, 12, 10], None);
        assert_eq!(roof.update(&world, eye).1.expect("retirada")[cell], NO_ROOF);
        assert_eq!(world.weather_water_rev_len(), 0);
        // Edición local invalida el fast path.
        let slab = Shape::rectangular([16, 8, 16]).expect("losa válida");
        world
            .place_shape([0, 392 * 16, 0], &slab, STONE)
            .expect("colocar");
        assert_eq!(roof.update(&world, eye).1.expect("editada")[cell], 392.5);
    }

    #[test]
    fn snow_cache_reuses_overlap_and_invalidates_dirty_slots() {
        let make_world = |seed: u32| {
            let mut w = Streamer::new(1, WorldKind::VerticalBiomes, seed, 1);
            for col in [[0, 0], [1, 0]] {
                insert_column(&mut w, col, 1, |x, y, z| match (x, y, z) {
                    (0, 400, 0) => STONE,
                    (0, _, 0) | (2, _, 0) => AIR,
                    (10, 420, 16) => WATER,
                    (_, 420, _) => STONE,
                    _ => AIR,
                });
            }
            w
        };
        let (mut w, mut map, mut cells) = (make_world(42), RoofMap::default(), Vec::new());
        let (eye, eye_x) = ([16.5, 425.0, 16.5], [17.5, 425.0, 16.5]);
        fn run(
            map: &mut RoofMap,
            cells: &mut Vec<[f32; 2]>,
            w: &Streamer,
            e: [f32; 3],
            exp: [i32; 2],
            skip: Option<(i32, i32)>,
        ) -> usize {
            assert_eq!(map.for_snow(w, e).0, exp);
            let mut q = 0usize;
            let d = |x: i32, z: i32| if skip == Some((x, z)) { 0.0 } else { 0.25 };
            let vis = map.fill_snow_cells_with(d, cells, |c| {
                q += 1;
                w.supports_snow(c)
            });
            assert!(vis && cells.len() == AREA);
            q
        }
        // Inicial omite espesor 0 en (1, 0) y NO_ROOF en (2, 0); luego solo (1, 0); repetir es 0.
        assert_eq!(
            run(&mut map, &mut cells, &w, eye, [0, 0], Some((1, 0))),
            1022
        );
        assert_eq!(cells[cell_idx([0, 0], 0, 0)], [401.0, 0.25]);
        assert_eq!(cells[cell_idx([0, 0], 10, 16)], [NO_ROOF, 0.0]);
        assert!(map.for_precipitation(&w, eye).1.is_some());
        assert_eq!(run(&mut map, &mut cells, &w, eye, [0, 0], None), 1);
        assert_eq!(run(&mut map, &mut cells, &w, eye, [0, 0], None), 0);
        // Al caminar 1 bloque, lluvia consume primero el cambio y nieve consulta solo 32 ranuras.
        assert!(map.for_precipitation(&w, eye_x).1.is_some());
        assert_eq!(run(&mut map, &mut cells, &w, eye_x, [1, 0], None), 32);
        assert_eq!(cells[cell_idx([1, 0], 32, 0)], [421.0, 0.25]);
        assert!(map.for_precipitation(&w, eye_x).1.is_none());
        // Volver 1 bloque con nieve primero conserva la notificación pendiente de lluvia.
        assert_eq!(run(&mut map, &mut cells, &w, eye, [0, 0], None), 32);
        assert!(map.for_precipitation(&w, eye).1.is_some());
        // Edición que mantiene altura 401.0 invalida (0, 0) tras consumir lluvia el cambio.
        let half = Shape::rectangular([16, 8, 16]).expect("media caja válida");
        w.erase_shape([0, 400 * 16, 0], &half).expect("recortar");
        assert!(map.for_precipitation(&w, eye).1.is_none());
        assert_eq!(run(&mut map, &mut cells, &w, eye, [0, 0], None), 1);
        assert_eq!(cells[cell_idx([0, 0], 0, 0)], [NO_ROOF, 0.0]);
        // Cambio de mundo y altura fraccionaria invalidan y omiten el bloque parcial.
        let mut w_b = make_world(99);
        assert!(map.for_precipitation(&w_b, eye).1.is_some());
        assert_eq!(run(&mut map, &mut cells, &w_b, eye, [0, 0], None), 1023);
        assert_eq!(cells[cell_idx([0, 0], 0, 0)], [401.0, 0.25]);
        w_b.place_shape([16, 430 * 16, 0], &half, STONE)
            .expect("losa");
        assert_eq!(run(&mut map, &mut cells, &w_b, eye, [0, 0], None), 1022);
        assert_eq!(cells[cell_idx([0, 0], 1, 0)], [NO_ROOF, 0.0]);
    }
}
