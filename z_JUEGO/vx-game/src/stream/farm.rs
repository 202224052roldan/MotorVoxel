//! F8-P6.2: cultivos en la autoridad de `vx-sim` y su espejo en el hilo principal.
//!
//! El [`PlantField`] vive junto a la autoridad de bloques ([`Farm`], dentro del mundo de
//! simulación) porque el soporte de un cultivo (suelo debajo, aire en su celda) es un hecho de
//! la autoridad. El hilo principal solo manda órdenes (plantar, cosechar, importar lo guardado)
//! y mantiene un espejo por sección de lo publicado, que es lo que malla (P6.3).
//!
//! Reloj: los cultivos usan el **tick absoluto** de la partida (`origen + tick`), con el
//! origen que fija el guardado (`epoch` de la partida). Así una hora guardada en una sesión
//! vale igual en la siguiente (ADR-003 §7 #2).
//!
//! Orden dentro del tick: las órdenes y la carga o descarga de secciones van en
//! `Phase::Inputs`; el crecimiento en `Phase::Scheduled` (eventos con hora); la regla de soporte
//! se aplica a cada vector canónico de celdas cambiadas (Inputs y Blocks).

use std::collections::{BTreeMap, BTreeSet};

use vx_core::save::PendingEvent;
use vx_core::sim::plants::{is_soil, Crop, PlantField, PlantRecord, Species, MAX_CHANGES_PER_TICK};
use vx_jobs::{Coord2, Coord3};

use vx_render::{RenderBackend, SectionKey};

use super::blocks::{block_with_player_edit, BlockAuthority, SectionMemo};
use super::simulation::SimulationCommand;
use super::Streamer;

/// Secciones de cultivo que se mallan como mucho por frame (objetivo P6 · A3:
/// ≤ 4 secciones por tick).
///
/// Va en el hilo principal: una sección **llena** (1 024 cultivos) cuesta p50 0,11–0,15 ms y
/// p95 0,16–0,32 ms (`p63_coste_de_mallar_una_seccion_llena`). El pool añadiría identidades,
/// `Arc` y resultados rancios para ese coste.
pub(super) const CROP_MESHES_PER_FRAME: usize = 4;

/// Presupuesto de mallado de cultivos por frame en el hilo principal. Con una granja enorme
/// creciendo a la vez, todas sus secciones quedan sucias; el presupuesto acota el coste por
/// frame (como mucho una sección más allá de él) y las que no caben esperan al frame siguiente.
pub(super) const CROP_MESH_BUDGET: std::time::Duration = std::time::Duration::from_micros(250);

/// Celda de mundo.
type Cell = [i32; 3];

fn plantable(soil: Option<vx_core::BlockId>, above: Option<vx_core::BlockId>) -> bool {
    above == Some(vx_core::AIR) && soil.is_some_and(is_soil)
}

/// Cambios de cultivos publicados en un tick (valor nuevo; `None` = sin cultivo).
pub(super) type CropDelta = BTreeMap<Cell, Option<Crop>>;

/// Cultivos de la autoridad (hilo `vx-sim`).
#[derive(Default)]
pub(super) struct Farm {
    field: PlantField,
    /// Tick absoluto del tick 0 de esta sesión (`epoch` del guardado; 0 sin guardado).
    origin: u64,
}

impl Farm {
    /// Tick absoluto del tick de simulación `tick`.
    pub(super) fn now(&self, tick: u64) -> u64 {
        self.origin.saturating_add(tick)
    }

    /// Fija el origen del reloj absoluto (lo manda el guardado al abrir la partida).
    pub(super) fn set_origin(&mut self, origin: u64) {
        self.origin = origin;
    }

    /// Semilla del calendario: la del mundo. Solo se cambia con el campo vacío.
    pub(super) fn reseed(&mut self, seed: u64) {
        if self.field.is_empty() && self.field.seed() != seed {
            self.field = PlantField::new(seed);
        }
    }

    /// ¿La celda sostiene un cultivo? Cargada, en aire y con suelo debajo.
    fn supported(authority: &BlockAuthority, cell: Cell) -> bool {
        let [x, y, z] = cell;
        y.checked_sub(1).is_some_and(|below| {
            plantable(authority.block_at([x, below, z]), authority.block_at(cell))
        })
    }

    /// Igual que [`Self::supported`], leyendo por un memo de secciones: para comprobar muchas
    /// celdas seguidas sin escribir en la autoridad entre medias.
    fn supported_with(memo: &SectionMemo, authority: &BlockAuthority, cell: Cell) -> bool {
        let [x, y, z] = cell;
        y.checked_sub(1).is_some_and(|below| {
            plantable(
                memo.block_at(authority, [x, below, z]),
                memo.block_at(authority, cell),
            )
        })
    }

    /// Planta si la celda lo admite. Devuelve si se plantó.
    pub(super) fn plant(
        &mut self,
        authority: &BlockAuthority,
        cell: Cell,
        species: Species,
        now: u64,
    ) -> bool {
        Self::supported(authority, cell) && self.field.plant(cell, species, now)
    }

    /// Cosecha (o arranca) el cultivo de la celda.
    pub(super) fn harvest(&mut self, cell: Cell) -> Option<Crop> {
        self.field.remove(cell)
    }

    pub(super) fn reap(&mut self, cell: Cell) -> bool {
        self.field.get(cell).is_some_and(|crop| crop.is_mature()) && self.harvest(cell).is_some()
    }

    /// Cultivos guardados de una columna (eventos `kind = 1`; el resto se ignora).
    pub(super) fn import(&mut self, column: Coord2, events: &[PendingEvent], now: u64) {
        self.field.import(column, events, now);
    }

    pub(super) fn section_loaded(&mut self, coord: Coord3, now: u64) {
        self.field.load_section(coord, now);
    }

    pub(super) fn section_unloaded(&mut self, coord: Coord3) {
        self.field.unload_section(coord);
    }

    /// Regla de soporte sobre un vector canónico de celdas cambiadas: un bloque en la celda
    /// del cultivo o un suelo que deja de serlo lo quitan.
    pub(super) fn blocks_changed(&mut self, authority: &BlockAuthority, cells: &[Cell]) {
        let candidates: BTreeSet<Cell> = cells
            .iter()
            .flat_map(|&cell| [cell, [cell[0], cell[1] + 1, cell[2]]])
            .collect();
        // La autoridad no cambia durante el recorrido (solo se quitan cultivos del campo).
        let memo = SectionMemo::default();
        for cell in candidates {
            if self.field.get(cell).is_some() && !Self::supported_with(&memo, authority, cell) {
                self.field.remove(cell);
            }
        }
    }

    /// Crecimiento del tick (`Phase::Scheduled`), con el tope de cambios por tick.
    pub(super) fn tick(&mut self, authority: &BlockAuthority, now: u64) -> usize {
        // El crecimiento solo lee la autoridad: las celdas del tick comparten el memo.
        let memo = SectionMemo::default();
        self.field.tick(now, MAX_CHANGES_PER_TICK, |cell| {
            Self::supported_with(&memo, authority, cell)
        })
    }

    /// Cultivos de una columna para el guardado.
    pub(super) fn column(&self, column: Coord2) -> Vec<PlantRecord> {
        self.field.column(column)
    }

    pub(super) fn take_changes(&mut self) -> CropDelta {
        self.field.take_changes()
    }

    /// Incluye los cultivos que ocupan aire a efectos de las consultas de terreno.
    pub(super) fn field(&self) -> &PlantField {
        &self.field
    }
}

/// ¿El backend dibuja cultivos? Se pregunta una vez, al hacer falta la primera malla.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CropBackend {
    #[default]
    Unknown,
    Ready,
    Unsupported,
}

/// Contadores de la malla de cultivos (para el log y las pruebas).
// P-60 (agricultura diferida en vx-game): queda viva para las pruebas de `stream/`.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CropMeshStats {
    /// Mallas de cultivo subidas (con geometría).
    pub meshes: u64,
    /// Secciones cuya malla se retiró (sin cultivos, descargadas o fuera de ventana).
    pub removed: u64,
    /// Nanosegundos de mallado en el hilo principal (acumulado y peor caso).
    pub mesh_ns: u64,
    pub max_mesh_ns: u64,
    /// Secciones con malla de cultivo residente.
    pub resident: usize,
    /// Secciones sucias que esperan malla.
    pub pending: usize,
    /// Secciones malladas y coste del mallador en la última actualización.
    pub frame_sections: usize,
    pub frame_mesh_ns: u64,
}

/// Espejo de los cultivos en el hilo principal, por sección.
#[derive(Default)]
pub(super) struct CropMirror {
    sections: BTreeMap<Coord3, BTreeMap<Cell, Crop>>,
    /// Secciones cuyos cultivos (o su luz) cambiaron y esperan malla.
    pub(super) dirty: BTreeSet<Coord3>,
    /// Secciones con malla de cultivo subida.
    meshed: BTreeSet<Coord3>,
    backend: CropBackend,
    stats: CropMeshStats,
    /// Buffers de mallado reutilizados entre secciones y entre frames (ver
    /// `vx_jobs::crops::mesh_section_into`): conservan la capacidad de la sección más grande.
    scratch_vertices: Vec<vx_render::lit_vertex::LitVertex>,
    scratch_indices: Vec<u32>,
}

impl CropMirror {
    /// Aplica lo publicado por `vx-sim`. Devuelve las celdas donde un cultivo **apareció o
    /// desapareció**: son las únicas que hay que guardar, porque un cambio de etapa se deduce
    /// del calendario (el evento guardado da el mismo estado al cargar, ADR-003 §4.3).
    pub(super) fn apply(&mut self, delta: CropDelta) -> Vec<Cell> {
        let mut presence = Vec::new();
        for (cell, crop) in delta {
            let coord = cell.map(|v| v.div_euclid(32));
            let had = match crop {
                Some(crop) => self
                    .sections
                    .entry(coord)
                    .or_default()
                    .insert(cell, crop)
                    .is_some(),
                None => {
                    let (had, empty) = match self.sections.get_mut(&coord) {
                        Some(crops) => (crops.remove(&cell).is_some(), crops.is_empty()),
                        None => (false, false),
                    };
                    if empty {
                        self.sections.remove(&coord);
                    }
                    had
                }
            };
            if had != crop.is_some() {
                presence.push(cell);
            }
            self.dirty.insert(coord);
        }
        presence
    }

    #[allow(dead_code)]
    pub(super) fn get(&self, cell: Cell) -> Option<Crop> {
        self.sections
            .get(&cell.map(|v| v.div_euclid(32)))?
            .get(&cell)
            .copied()
    }

    #[allow(dead_code)]
    pub(super) fn len(&self) -> usize {
        self.sections.values().map(BTreeMap::len).sum()
    }
}

impl Streamer {
    /// Planta trigo en `cell` (la celda de aire encima del suelo). La autoridad valida suelo,
    /// aire y sección cargada en la fase de entradas del siguiente tick; lanza el hilo de
    /// simulación si no existía.
    ///
    /// # Errors
    ///
    /// Devuelve el error si no se puede lanzar el hilo de simulación.
    // P-60 (agricultura diferida en vx-game): la API queda viva para las pruebas de `stream/`.
    #[allow(dead_code)]
    pub fn plant_crop(&mut self, cell: Cell) -> Result<(), String> {
        if self.machine_solids.contains(&cell) || self.machine_tracks.contains(&cell) {
            return Err("El mecanismo ocupa esta celda".into());
        }
        let host = self.ensure_sim()?;
        host.send(SimulationCommand::Plant {
            cell,
            species: Species::Wheat,
        });
        Ok(())
    }

    /// Busca de arriba abajo la primera celda de aire cargada que tenga suelo debajo,
    /// aplicando las ediciones del jugador igual que la autoridad.
    #[allow(dead_code)]
    pub fn highest_crop_cell(&self, x: i32, z: i32) -> Option<Cell> {
        let sx = x.div_euclid(32);
        let sz = z.div_euclid(32);
        let lx = x.rem_euclid(32) as usize;
        let lz = z.rem_euclid(32) as usize;
        let mut above = None;
        for sy in (self.sy_min..=self.sy_max).rev() {
            let Some(section) = self.loaded.get(&[sx, sy, sz]) else {
                above = None;
                continue;
            };
            for ly in (0..32).rev() {
                let y = sy * 32 + ly as i32;
                let block = Some(block_with_player_edit(
                    &self.edits,
                    [x, y, z],
                    section.get(lx, ly, lz),
                ));
                if plantable(block, above) {
                    return Some([x, y + 1, z]);
                }
                above = block;
            }
        }
        None
    }

    /// Cosecha o arranca el cultivo de `cell` (no hace nada si no hay).
    #[allow(dead_code)]
    pub fn harvest_crop(&mut self, cell: Cell) {
        if let Some(host) = self.sim.as_mut() {
            host.send(SimulationCommand::Harvest(cell));
        }
    }

    pub(crate) fn reap_crop(
        &mut self,
        cell: Cell,
    ) -> Option<std::sync::Arc<std::sync::atomic::AtomicU8>> {
        let reply = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
        self.ensure_sim()
            .ok()?
            .send(SimulationCommand::Reap(cell, reply.clone()));
        Some(reply)
    }

    /// Cultivo de la celda según el último estado publicado (puede ir un tick por detrás).
    #[allow(dead_code)]
    pub fn crop_at(&self, cell: Cell) -> Option<Crop> {
        self.crops.get(cell)
    }

    /// Cultivos que conoce el espejo.
    #[allow(dead_code)]
    pub fn crop_count(&self) -> usize {
        self.crops.len()
    }

    /// Aplica los cultivos publicados por `vx-sim` (lo llama `sim_update`).
    ///
    /// Sembrar o quitar un cultivo ensucia su columna para el guardado.
    pub(super) fn crops_apply_published(&mut self, delta: CropDelta) {
        if delta.is_empty() {
            return;
        }
        let changes: Vec<vx_core::boxels::CellChange> = self
            .crops
            .apply(delta)
            .into_iter()
            .map(|cell| vx_core::boxels::CellChange { cell, before: None })
            .collect();
        if !changes.is_empty() {
            self.edit_serial = self.edit_serial.saturating_add(1);
            self.save_mark_changes(&changes, self.edit_serial);
        }
    }

    /// Envía a la autoridad los cultivos guardados de una columna recién importada del disco.
    pub(super) fn crops_import(&mut self, column: Coord2, events: &[PendingEvent]) {
        let plants: Vec<PendingEvent> = events
            .iter()
            .copied()
            .filter(|event| event.kind == vx_core::sim::plants::PLANT_EVENT_KIND)
            .collect();
        if plants.is_empty() {
            return;
        }
        match self.ensure_sim() {
            Ok(host) => {
                host.send(SimulationCommand::ImportPlants {
                    column,
                    events: plants,
                });
            }
            Err(error) => eprintln!("[farm] no se importan los cultivos de {column:?}: {error}"),
        }
    }

    /// Fija el origen del reloj absoluto de los cultivos en `vx-sim` (el `epoch` del guardado).
    pub(super) fn crops_set_origin(&mut self, origin: u64) {
        if let Some(host) = self.sim.as_mut() {
            host.send(SimulationCommand::SetClockOrigin(origin));
        }
    }
}

impl Streamer {
    /// Contadores de la malla de cultivos.
    #[allow(dead_code)]
    pub fn crop_mesh_stats(&self) -> CropMeshStats {
        CropMeshStats {
            resident: self.crops.meshed.len(),
            pending: self.crops.dirty.len(),
            ..self.crops.stats
        }
    }

    /// Cambió la luz de una sección: su malla de cultivos (si tiene) lleva luz por vértice.
    pub(super) fn crops_light_changed(&mut self, coord: Coord3) {
        if self.crops.sections.contains_key(&coord) {
            self.crops.dirty.insert(coord);
        }
    }

    /// La sección volvió a la ventana: sus cultivos se vuelven a mallar.
    pub(super) fn crops_section_entered(&mut self, coord: Coord3) {
        if self.crops.sections.contains_key(&coord) {
            self.crops.dirty.insert(coord);
        }
    }

    /// La sección se descargó o salió de la ventana: su malla de cultivos se retira.
    pub(super) fn crops_section_gone(&mut self, backend: &mut dyn RenderBackend, coord: Coord3) {
        self.crops.dirty.remove(&coord);
        if self.crops.meshed.remove(&coord) {
            backend.remove_crop_section(SectionKey(coord));
            self.crops.stats.removed += 1;
        }
    }

    /// Malla y sube como mucho [`CROP_MESHES_PER_FRAME`] secciones de cultivo, las más
    /// cercanas primero. La malla del terreno no se toca nunca.
    pub(super) fn crops_update_meshes(&mut self, backend: &mut dyn RenderBackend) {
        self.crops.stats.frame_sections = 0;
        self.crops.stats.frame_mesh_ns = 0;
        if self.crops.dirty.is_empty() {
            return;
        }
        if self.crops.backend == CropBackend::Unknown {
            self.crops.backend = match backend.enable_crops() {
                Ok(()) => CropBackend::Ready,
                Err(error) => {
                    eprintln!("[farm] los cultivos no se dibujan: {error}");
                    CropBackend::Unsupported
                }
            };
        }
        if self.crops.backend == CropBackend::Unsupported {
            self.crops.dirty.clear();
            return;
        }
        let mut order: Vec<(i64, Coord3)> = self
            .crops
            .dirty
            .iter()
            .map(|&coord| {
                let col = [coord[0], coord[2]];
                (
                    i64::from(Self::column_distance(col, self.center_col)),
                    coord,
                )
            })
            .collect();
        order.sort_unstable();
        // Se sacan del espejo mientras dura el bucle (que también lee `self.crops`) y vuelven
        // al final con la capacidad que hayan alcanzado.
        let mut vertices = std::mem::take(&mut self.crops.scratch_vertices);
        let mut indices = std::mem::take(&mut self.crops.scratch_indices);
        let frame = std::time::Instant::now();
        for (_, coord) in order.into_iter().take(CROP_MESHES_PER_FRAME) {
            if frame.elapsed() >= CROP_MESH_BUDGET {
                break;
            }
            let light = self.light.snapshot(coord);
            if self.lit && light.is_none() && self.crops.sections.contains_key(&coord) {
                // La luz todavía no llegó: su llegada vuelve a avisar.
                self.crops.dirty.remove(&coord);
                continue;
            }
            self.crops.dirty.remove(&coord);
            let visible = self.loaded.contains_key(&coord) && self.in_resident(coord);
            let crops = self.crops.sections.get(&coord).filter(|_| visible);
            let Some(crops) = crops else {
                self.crops_section_gone(backend, coord);
                continue;
            };
            let started = std::time::Instant::now();
            vx_jobs::crops::mesh_section_into(
                coord,
                crops.iter().map(|(&cell, &crop)| (cell, crop)),
                light.as_ref().map(|snapshot| snapshot.light()),
                &mut vertices,
                &mut indices,
            );
            let ns = started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
            self.crops.stats.frame_sections += 1;
            self.crops.stats.frame_mesh_ns += ns;
            self.crops.stats.mesh_ns = self.crops.stats.mesh_ns.saturating_add(ns);
            self.crops.stats.max_mesh_ns = self.crops.stats.max_mesh_ns.max(ns);
            match backend.upload_crop_section(SectionKey(coord), &vertices, &indices) {
                Ok(()) => {
                    self.crops.meshed.insert(coord);
                    self.crops.stats.meshes += 1;
                }
                Err(error) => eprintln!("[farm] no se pudo subir {coord:?}: {error}"),
            }
        }
        self.crops.scratch_vertices = vertices;
        self.crops.scratch_indices = indices;
    }
}
