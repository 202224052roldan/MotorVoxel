//! Relevos de geometría entre niveles dentro de una celda alineada ×4.
//!
//! Al cruzar de columna cambia el reparto de los anillos: una zona `×4` pasa a `×2`, una
//! `×2` pasa a detalle `×1` y las columnas de detalle que salen pasan a `×2`. Si se retirara
//! la malla vieja al instante, la zona quedaría sin geometría hasta que el worker terminara el
//! reemplazo (huecos de varios segundos al moverse). Este módulo mantiene la cobertura
//! anterior **visible** mientras prepara los reemplazos en GPU en estado oculto
//! ([`vx_render::TerrainMeshVisibility::Staged`]) y, cuando todos los reemplazos de una celda
//! alineada `×4` están residentes, hace el cambio en el mismo frame:
//!
//! 1. [`Streamer::macro_prepare_handoffs`] se llama al cambiar de columna central, antes de
//!    retirar nada: retiene cada malla que deja de ser deseada (con su tamaño en bytes) y
//!    anota los reemplazos que cubren su volumen.
//! 2. El streamer sube los reemplazos y los deja `Staged` (no se dibujan ni cuentan para la
//!    cobertura del horizonte) en cuanto llegan.
//! 3. [`Streamer::macro_publish_handoffs`] corre una vez por frame: si todos los reemplazos
//!    de la celda están residentes (o venció el plazo [`MAX_RETENTION`]) retira lo viejo y
//!    publica lo nuevo `Visible` en el mismo frame, sin z-fighting.
//!
//! Los topes [`MAX_RETAINED_BYTES`] y [`MAX_RETAINED_MESHES`] acotan el coste en memoria; lo
//! que no cabe se retira al instante, como antes. Todas las colecciones son `BTreeMap`/
//! `BTreeSet`: el orden de decisión no depende de hashes (determinismo, AGENTS §9).
//!
//! Solo se activa si el backend declara
//! [`vx_render::RenderBackend::supports_terrain_handoffs`]; con un backend sin esa capacidad
//! el comportamiento es exactamente el anterior.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use vx_render::TerrainMeshVisibility::{Staged, Visible};

use super::{
    Coord3, MacroKey, MacroLevel, MacroRingState, RenderBackend, RingLayout, SectionKey, Streamer,
};

/// Tope de bytes de geometría retenida (la que sigue dibujándose mientras llega el reemplazo).
const MAX_RETAINED_BYTES: u64 = 48 * 1024 * 1024;
/// Tope de mallas retenidas a la vez.
const MAX_RETAINED_MESHES: usize = 512;
/// Plazo máximo de una retención: aunque el reemplazo no llegue, lo viejo se libera.
const MAX_RETENTION: Duration = Duration::from_secs(5);

/// Malla de terreno que participa en un relevo: una sección `×1` o una macro-sección.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::stream) enum LodMesh {
    Detail(Coord3),
    Macro(MacroKey),
}

impl LodMesh {
    /// Clave base de sección `×1` con la que el backend identifica sus búferes.
    pub(in crate::stream) fn section(self) -> SectionKey {
        SectionKey(match self {
            Self::Detail(coord) => coord,
            Self::Macro(key) => key.base_section(),
        })
    }

    /// Lado en secciones `×1` que cubre la malla (1, 2 o 4).
    pub(in crate::stream) fn span(self) -> i32 {
        match self {
            Self::Detail(_) => 1,
            Self::Macro(key) => key.level.sections_per_axis(),
        }
    }

    /// Celda alineada `×4` en la que vive la malla; los relevos se publican por celda.
    pub(in crate::stream) fn cell(self) -> MacroKey {
        MacroKey::from_section(MacroLevel::Step4, self.section().0)
    }
}

/// Malla vieja retenida: cuántos bytes ocupa y cuándo deja de esperar a su reemplazo.
#[derive(Clone, Copy)]
struct RetainedMesh {
    bytes: u64,
    expires: Instant,
}

/// Relevo de una celda alineada `×4`: lo que sigue visible y lo que hay que ver residente.
#[derive(Default)]
struct Handoff {
    old: BTreeMap<LodMesh, RetainedMesh>,
    next: BTreeSet<LodMesh>,
}

/// Relevos vivos de todas las celdas.
pub(super) struct Handoffs {
    cells: BTreeMap<MacroKey, Handoff>,
    /// Bytes de geometría retenida (para el tope de memoria).
    pub(super) bytes: u64,
    /// Número de mallas retenidas (para el tope de cantidad).
    pub(super) count: usize,
    max_retention: Duration,
    max_retained_bytes: u64,
    max_retained_meshes: usize,
}

impl Default for Handoffs {
    fn default() -> Self {
        Self::new(MAX_RETENTION, MAX_RETAINED_BYTES, MAX_RETAINED_MESHES)
    }
}

impl Handoffs {
    fn new(max_retention: Duration, max_retained_bytes: u64, max_retained_meshes: usize) -> Self {
        Self {
            cells: BTreeMap::new(),
            bytes: 0,
            count: 0,
            max_retention,
            max_retained_bytes,
            max_retained_meshes,
        }
    }

    /// Ajusta el plazo de retención (lo usan las pruebas para no esperar 5 s).
    #[cfg(test)]
    pub(super) fn set_retention(&mut self, max_retention: Duration) {
        self.max_retention = max_retention;
    }

    /// Ajusta los topes de memoria y cantidad (las pruebas usan topes pequeños).
    #[cfg(test)]
    pub(super) fn set_caps(&mut self, max_retained_bytes: u64, max_retained_meshes: usize) {
        self.max_retained_bytes = max_retained_bytes;
        self.max_retained_meshes = max_retained_meshes;
    }

    /// Topes vigentes de retención: bytes y número de mallas (los cambian las pruebas).
    #[cfg(test)]
    pub(super) fn caps(&self) -> (u64, usize) {
        (self.max_retained_bytes, self.max_retained_meshes)
    }

    /// ¿Se retiene `mesh` esperando su reemplazo? (su malla sigue visible)
    pub(super) fn retains(&self, mesh: LodMesh) -> bool {
        self.cells
            .get(&mesh.cell())
            .is_some_and(|handoff| handoff.old.contains_key(&mesh))
    }

    /// ¿Está `mesh` preparado como reemplazo pendiente? (reside en GPU, aún oculto)
    pub(super) fn stages(&self, mesh: LodMesh) -> bool {
        self.cells
            .get(&mesh.cell())
            .is_some_and(|handoff| handoff.next.contains(&mesh))
    }

    /// Retiene `mesh` si sirve para tapar el hueco de un reemplazo aún no residente.
    ///
    /// No se retiene lo que ya es deseado, lo que no tiene geometría (`bytes == 0`), lo que
    /// ya venció, ni lo que no cabe en los topes: en esos casos el streamer usa el camino
    /// anterior (retirada inmediata).
    fn retain(
        &mut self,
        desired: &DesiredCoverage<'_>,
        mesh: LodMesh,
        retained: RetainedMesh,
        now: Instant,
    ) {
        if retained.bytes == 0
            || retained.expires <= now
            || self.count >= self.max_retained_meshes
            || retained.bytes > self.max_retained_bytes.saturating_sub(self.bytes)
            || desired.wants(mesh)
        {
            return;
        }
        let next = desired.replacements(mesh);
        if next.is_empty() {
            // Sin reemplazo no hay relevo que esperar: lo cubre el horizonte.
            return;
        }
        let cell = self.cells.entry(mesh.cell()).or_default();
        if cell.old.insert(mesh, retained).is_none() {
            self.bytes += retained.bytes;
            self.count += 1;
        }
        cell.next.extend(next);
    }

    /// Huella ordenada del estado de relevos (sin instantes): determinismo del recorrido.
    #[cfg(test)]
    pub(super) fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        self.cells.len().hash(&mut hash);
        self.bytes.hash(&mut hash);
        self.count.hash(&mut hash);
        for (cell, handoff) in &self.cells {
            cell.hash(&mut hash);
            handoff.old.len().hash(&mut hash);
            for (mesh, retained) in &handoff.old {
                mesh.hash(&mut hash);
                retained.bytes.hash(&mut hash);
            }
            handoff.next.len().hash(&mut hash);
            for mesh in &handoff.next {
                mesh.hash(&mut hash);
            }
        }
        hash.finish()
    }

    /// Número de celdas `×4` con relevo pendiente (pruebas).
    #[cfg(test)]
    pub(super) fn cell_count(&self) -> usize {
        self.cells.len()
    }

    /// Mallas retenidas (pruebas): lo que sigue visible esperando reemplazo.
    #[cfg(test)]
    pub(super) fn retained_meshes(&self) -> BTreeSet<LodMesh> {
        self.cells
            .values()
            .flat_map(|handoff| handoff.old.keys().copied())
            .collect()
    }

    /// Mallas preparadas (pruebas): reemplazos residentes en GPU pero aún ocultos.
    #[cfg(test)]
    pub(super) fn staged_meshes(&self) -> BTreeSet<LodMesh> {
        self.cells
            .values()
            .flat_map(|handoff| handoff.next.iter().copied())
            .collect()
    }
}

/// Qué malla `×1`/macro cubre cada sección según el reparto objetivo y la ventana vertical.
struct DesiredCoverage<'a> {
    layout: &'a RingLayout,
    detail_span: (i32, i32),
}

impl DesiredCoverage<'_> {
    /// Malla deseada que contiene la sección `coord` (`None` si queda fuera del anillo).
    fn at(&self, coord: Coord3) -> Option<LodMesh> {
        let [x, y, z] = coord;
        if self.layout.detail_cols.contains(&[x, z]) {
            return (self.detail_span.0..=self.detail_span.1)
                .contains(&y)
                .then_some(LodMesh::Detail(coord));
        }
        let x2 = MacroKey::from_section(MacroLevel::Step2, coord);
        let [mx, my, mz] = x2.coord;
        if self.layout.step2_cols.contains_key(&[mx, mz]) {
            let (lo, hi) = self.layout.step2_my;
            return (lo..=hi).contains(&my).then_some(LodMesh::Macro(x2));
        }
        let x4 = MacroKey::from_section(MacroLevel::Step4, coord);
        let [mx, my, mz] = x4.coord;
        let (lo, hi) = self.layout.step4_my;
        (self.layout.step4_cols.contains_key(&[mx, mz]) && (lo..=hi).contains(&my))
            .then_some(LodMesh::Macro(x4))
    }

    /// ¿La malla `mesh` sigue siendo la deseada para su sección?
    fn wants(&self, mesh: LodMesh) -> bool {
        self.at(mesh.section().0) == Some(mesh)
    }

    /// Mallas deseadas que cubren el volumen de `mesh` (sus reemplazos al cambiar de nivel).
    fn replacements(&self, mesh: LodMesh) -> BTreeSet<LodMesh> {
        let [x, y, z] = mesh.section().0;
        let span = mesh.span();
        let mut replacements = BTreeSet::new();
        for dx in 0..span {
            for dy in 0..span {
                for dz in 0..span {
                    replacements.extend(self.at([x + dx, y + dy, z + dz]));
                }
            }
        }
        replacements
    }
}

impl Streamer {
    /// Calcula los relevos antes de que el streaming retire las columnas de detalle.
    ///
    /// Se llama al cambiar de columna central, cuando `layout` ya es el objetivo nuevo y
    /// `applied_detail_cols` sigue siendo el anterior. Debe correr **antes** de retirar
    /// nada de la GPU: aquí se decide qué malla vieja se conserva visible.
    pub(in crate::stream) fn macro_prepare_handoffs(&mut self, backend: &mut dyn RenderBackend) {
        if !backend.supports_terrain_handoffs() {
            return;
        }
        let detail_span = self.resident_span();
        let Some(state) = self.macro_ring.as_mut() else {
            return;
        };
        let desired = DesiredCoverage {
            layout: &state.layout,
            detail_span,
        };
        let now = Instant::now();
        let max_retention = state.handoffs.max_retention;
        let caps = (
            state.handoffs.max_retained_bytes,
            state.handoffs.max_retained_meshes,
        );
        let expires = now.checked_add(max_retention).unwrap_or(now);
        let previous = std::mem::take(&mut state.handoffs);
        let mut next = Handoffs::new(max_retention, caps.0, caps.1);

        // 1) Los relevos pendientes de frames anteriores se revalidan con el reparto nuevo:
        //    si su reemplazo sigue existiendo lo heredan; si no, se liberan.
        for group in previous.cells.values() {
            for (&mesh, &retained) in &group.old {
                next.retain(&desired, mesh, retained, now);
            }
        }
        // 2) Columnas `×1` que salen del anillo de detalle: se retiene su malla visible.
        for &[x, z] in state
            .applied_detail_cols
            .difference(&state.layout.detail_cols)
        {
            for y in detail_span.0..=detail_span.1 {
                let coord = [x, y, z];
                let bytes = backend.visible_detail_mesh_bytes(SectionKey(coord));
                next.retain(
                    &desired,
                    LodMesh::Detail(coord),
                    RetainedMesh { bytes, expires },
                    now,
                );
            }
        }
        // 3) Macro-secciones residentes que dejan de ser objetivo. Las que ya eran reemplazo
        //    preparado no se retienen: no están dibujándose (el viejo de ese hueco ya se retiene).
        for (&key, resident) in &state.resident {
            let mesh = LodMesh::Macro(key);
            if resident.has_gpu && !previous.stages(mesh) && !previous.retains(mesh) {
                next.retain(
                    &desired,
                    mesh,
                    RetainedMesh {
                        bytes: resident.mesh_bytes,
                        expires,
                    },
                    now,
                );
            }
        }

        // 4) Deshacer preparaciones que ya no tocan y retirar lo que se quedó sin relevo.
        let mut retired = Vec::new();
        for group in previous.cells.values() {
            for &mesh in &group.next {
                if !next.stages(mesh) {
                    backend.set_terrain_mesh_visibility(
                        mesh.section(),
                        mesh.span() as f32,
                        Visible,
                    );
                }
            }
            for &mesh in group.old.keys() {
                if !next.retains(mesh) && !desired.wants(mesh) {
                    retired.push(mesh);
                }
            }
        }
        for group in next.cells.values() {
            for &mesh in &group.next {
                backend.set_terrain_mesh_visibility(mesh.section(), mesh.span() as f32, Staged);
            }
        }
        state.handoffs = next;
        for mesh in retired {
            self.remove_retained_mesh(backend, mesh);
        }
    }

    /// ¿Conserva esta sección `×1` la malla antigua hasta que llegue su reemplazo macro?
    pub(in crate::stream) fn macro_retains_detail(&self, coord: Coord3) -> bool {
        self.macro_ring
            .as_ref()
            .is_some_and(|state| state.handoffs.retains(LodMesh::Detail(coord)))
    }

    /// Oculta en la GPU una malla recién subida que es reemplazo de un relevo pendiente.
    pub(in crate::stream) fn macro_stage_mesh(
        &self,
        backend: &mut dyn RenderBackend,
        mesh: LodMesh,
    ) {
        if self
            .macro_ring
            .as_ref()
            .is_some_and(|state| state.handoffs.stages(mesh))
        {
            backend.set_terrain_mesh_visibility(mesh.section(), mesh.span() as f32, Staged);
        }
    }

    /// Cambia la geometría entre dos dibujos del mundo cuando el relevo completo está listo.
    ///
    /// Se llama una vez por frame, después de aplicar resultados: si todos los reemplazos de
    /// una celda están residentes (o venció el plazo), retira lo viejo y publica lo nuevo en
    /// el mismo frame. El cambio es por celda alineada `×4`, así no hay z-fighting intermedio.
    pub(in crate::stream) fn macro_publish_handoffs(&mut self, backend: &mut dyn RenderBackend) {
        let Some(state) = self.macro_ring.as_ref() else {
            return;
        };
        if state.handoffs.cells.is_empty() {
            return;
        }
        let now = Instant::now();
        let complete: Vec<MacroKey> = state
            .handoffs
            .cells
            .iter()
            .filter(|(_, handoff)| {
                // Hasta que venza la última malla retenida de la celda se puede seguir
                // mostrando la cobertura anterior; vencer una sola no basta para retirarla.
                handoff.old.values().all(|mesh| mesh.expires <= now)
                    || handoff
                        .next
                        .iter()
                        .all(|&mesh| self.handoff_ready(state, mesh))
            })
            .map(|(&cell, _)| cell)
            .collect();
        for cell in complete {
            // Se extrae el relevo antes de tocar el backend para no mantener el préstamo
            // mutable de `self.macro_ring`.
            let Some(handoff) = self
                .macro_ring
                .as_mut()
                .and_then(|state| state.handoffs.cells.remove(&cell))
            else {
                continue;
            };
            let bytes = handoff.old.values().map(|mesh| mesh.bytes).sum::<u64>();
            let count = handoff.old.len();
            if let Some(state) = &mut self.macro_ring {
                state.handoffs.bytes = state.handoffs.bytes.saturating_sub(bytes);
                state.handoffs.count = state.handoffs.count.saturating_sub(count);
            }
            for &mesh in handoff.old.keys() {
                self.remove_retained_mesh(backend, mesh);
            }
            for &mesh in &handoff.next {
                backend.set_terrain_mesh_visibility(mesh.section(), mesh.span() as f32, Visible);
                if let LodMesh::Macro(key) = mesh {
                    let pending = self
                        .macro_ring
                        .as_ref()
                        .is_some_and(|state| state.pending.contains(&key));
                    if pending {
                        let priority = self.macro_priority(key);
                        if let Some(state) = &mut self.macro_ring {
                            state.enqueue(key, priority);
                        }
                    }
                }
            }
        }
    }

    /// ¿Está ya residente el reemplazo `mesh` de un relevo?
    fn handoff_ready(&self, state: &MacroRingState, mesh: LodMesh) -> bool {
        match mesh {
            LodMesh::Detail(coord) => {
                self.uploaded_ao.contains_key(&coord) || self.trivial.contains(&coord)
            }
            LodMesh::Macro(key) => state.resident.get(&key).is_some_and(|resident| {
                state.target.get(&key) == Some(&resident.transition_faces)
                    && resident.edit_serial == state.neighborhood_edit_serial(key)
            }),
        }
    }

    /// Retira una malla retenida por un relevo, con el mismo camino que su retirada normal.
    fn remove_retained_mesh(&mut self, backend: &mut dyn RenderBackend, mesh: LodMesh) {
        match mesh {
            LodMesh::Macro(key) => {
                if let Some(state) = &mut self.macro_ring {
                    state.remove_resident(key);
                }
                backend.remove_section_scaled(SectionKey(key.base_section()), key.level.scale());
            }
            LodMesh::Detail(coord) => {
                // Mismo camino que el bucle `x1_leaving`: terreno, agua y cultivos, además de
                // la contabilidad de la sección (cola, slot en vuelo y marca de trivial).
                self.dequeue_mesh(coord);
                self.cancel_mesh_slot(coord);
                self.trivial.remove(&coord);
                backend.remove_section(SectionKey(coord));
                if self.loaded.contains_key(&coord) {
                    self.water_section_left_window(backend, coord);
                } else {
                    // La columna ya se descargó mientras el relevo estaba pendiente: hay que
                    // soltar también el estado de simulación e importación del agua, como en
                    // la descarga normal, no solo retirar su malla.
                    self.water_section_unloaded(backend, coord);
                }
                self.crops_section_gone(backend, coord);
            }
        }
    }
}
