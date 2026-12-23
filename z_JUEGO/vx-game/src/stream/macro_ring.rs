//! Anillo intermedio volumétrico (`×2` y `×4`) integrado en el [`Streamer`] (PR 4, ADR-009).
//!
//! Activo únicamente con `--lod-volumetric` en mundos de biomas verticales con ruta iluminada.
//! Sin activar (`macro_ring: None`), el streamer no asigna estas estructuras ni altera el
//! comportamiento de los anillos de detalle.
//!
//! Reparto horizontal determinista y exacto para cualquier radio `R >= 1` y cualquier centro
//! (incluidas coordenadas negativas):
//!
//! * **`×1` (detalle):** toda macro-celda `2×2` de columnas que toca `disc(c, R)` queda entera
//!   en `detail_cols` (ajuste hacia fuera a la rejilla `×2`). El streamer genera además un halo
//!   de 1 columna a su alrededor (8 vecinas) para luz/AO, pero solo malla y dibuja `detail_cols`.
//! * **`×2`:** toda macro-celda `4×4` que contiene algún hijo `×1` o toca `disc(c, 2R)` se
//!   divide en sus 4 hijos `×2`; los que no están en `detail_cols` van a `step2_cols`.
//! * **`×4`:** el resto de macro-celdas `4×4` que tocan `disc(c, 3R)` van a `step4_cols`.
//!
//! Por construcción jerárquica euclídea (`div_euclid`), toda columna de `disc(c, 3R)` queda
//! cubierta por **exactamente un** nivel (0 huecos, 0 solapes). En ambas caras de cada frontera
//! entre niveles (`×1 ↔ ×2` y `×2 ↔ ×4`) se marcan `transition_faces` para sellar grietas.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use vx_core::lod::{MacroKey, MacroLevel};
use vx_core::save::EditLog;
use vx_core::Section;
use vx_jobs::{BuiltMesh, BuiltVertices, Job, MacroMeshPayload, MacroWork};
use vx_mesh::lod::{TRANSITION_NEG_X, TRANSITION_NEG_Z, TRANSITION_POS_X, TRANSITION_POS_Z};
use vx_render::lit_vertex::{LitVertex, VertexLight};
use vx_render::{MeshVertex, RenderBackend, SectionKey};

use super::{Coord2, Coord3, Streamer};

pub(super) mod handoff;

use self::handoff::LodMesh;

/// Prioridad base de `×2`: estrictamente peor que cualquier trabajo del anillo de detalle `×1`.
const MACRO_PRIORITY_X2: u32 = 1 << 24;
/// Prioridad base de `×4`: estrictamente peor que cualquier trabajo `×2`.
const MACRO_PRIORITY_X4: u32 = (1 << 24) + (1 << 23);
/// Cota superior del rango de vista dentro de cada banda de prioridad.
const MACRO_RANK_MAX: u32 = (1 << 23) - 1;
/// Banda de los reemplazos de un relevo: van antes que las claves que solo amplían el anillo
/// (`×2`/`×4`) y siguen detrás de cualquier trabajo de detalle.
const MACRO_PRIORITY_REPLACEMENT: u32 = 1 << 23;
/// Semi-ancho mínimo vertical (en secciones ×1) cubierto por `×2` y `×4` (~±224 bloques).
const MACRO_MIN_HALF_SECTIONS: i32 = 7;

/// Direcciones horizontales y su bit correspondiente de `transition_faces`.
const HORIZ_TRANSITIONS: [([i32; 2], u8); 4] = [
    ([1, 0], TRANSITION_POS_X),
    ([-1, 0], TRANSITION_NEG_X),
    ([0, 1], TRANSITION_POS_Z),
    ([0, -1], TRANSITION_NEG_Z),
];

/// Seis desplazamientos de cara en la misma rejilla de macro-secciones (orden `Neighbors`).
const SIX_OFFSETS: [[i32; 3]; 6] = [
    [-1, 0, 0],
    [1, 0, 0],
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
];

/// Estadísticas del anillo intermedio volumétrico (`×2` y `×4`) para el log `[lod]` y pruebas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LodMacroStats {
    /// ¿Está activado `--lod-volumetric` en este streamer?
    pub enabled: bool,
    /// Macro-secciones `×2` con geometría residente en GPU.
    pub resident_x2: usize,
    /// Macro-secciones `×4` con geometría residente en GPU.
    pub resident_x4: usize,
    /// Macro-secciones pendientes de despachar (`×2` + `×4`).
    pub pending: usize,
    /// Trabajos `MacroMesh` actualmente en vuelo.
    pub in_flight: usize,
    /// Resultados descartados por cambio de época (cancelados en worker o recibidos rancios).
    pub discarded_epoch: u64,
    /// Triángulos acumulados en el anillo intermedio (`×2` + `×4`).
    pub tris: u64,
    /// Bytes de vértices + índices del anillo intermedio (`×2` + `×4`).
    pub mesh_bytes: u64,
    /// Época actual del anillo intermedio.
    pub epoch: u64,
}

/// Configuración de los anillos macro (`×2` y `×4`) en columnas de 32 bloques.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MacroRingsMode {
    /// Múltiplos por defecto del radio `×1` (`×2` = `2·R`, `×4` = `3·R`).
    #[default]
    Auto,
    /// Radios personalizados. Si `x2` es `None`, ambos anillos macro quedan apagados
    /// (nunca se dibuja `×4` sin `×2` para evitar grietas de transición).
    Custom { x2: Option<i32>, x4: Option<i32> },
}

impl MacroRingsMode {
    /// Devuelve los radios efectivos `(x2, x4)` en columnas a partir del radio `×1`.
    pub fn resolve_radii(self, detail_radius: i32) -> (Option<i32>, Option<i32>) {
        let r1 = detail_radius.max(1);
        match self {
            Self::Auto => (Some(r1.saturating_mul(2)), Some(r1.saturating_mul(3))),
            Self::Custom { x2: None, .. } => (None, None),
            Self::Custom { x2: Some(r2), x4 } => {
                let eff_x2 = r2.max(r1.saturating_add(1));
                let eff_x4 = x4.map(|r3| r3.max(eff_x2.saturating_add(1)));
                (Some(eff_x2), eff_x4)
            }
        }
    }
}

/// Reparto puro de columnas y macro-columnas de los tres anillos (`×1`, `×2`, `×4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RingLayout {
    /// Columnas ×1 que se mallan y dibujan (unión exacta de celdas `2×2`).
    pub(super) detail_cols: BTreeSet<Coord2>,
    /// Máscara `transition_faces` no nula de las columnas ×1 en el borde `×1 ↔ ×2`.
    pub(super) x1_transitions: BTreeMap<Coord2, u8>,
    /// Macro-columnas `×2` (coordenadas `[mx, mz]`) con su máscara de caras de transición.
    pub(super) step2_cols: BTreeMap<Coord2, u8>,
    /// Macro-columnas `×4` (coordenadas `[mx, mz]`) con su máscara de caras de transición.
    pub(super) step4_cols: BTreeMap<Coord2, u8>,
    /// Ventana vertical inclusiva `my_lo..=my_hi` para `×2`.
    pub(super) step2_my: (i32, i32),
    /// Ventana vertical inclusiva `my_lo..=my_hi` para `×4`.
    pub(super) step4_my: (i32, i32),
}

#[inline]
fn dist2_i128(a: Coord2, b: Coord2) -> i128 {
    let dx = i128::from(a[0]) - i128::from(b[0]);
    let dz = i128::from(a[1]) - i128::from(b[1]);
    dx * dx + dz * dz
}

/// Rango inclusivo `my_lo..=my_hi` para un nivel macro que cubre al menos `center_sy ± half`.
pub(super) fn macro_my_window(
    level: MacroLevel,
    center_sy: i32,
    mesh_half: i32,
    sy_min: i32,
    sy_max: i32,
) -> (i32, i32) {
    let half = mesh_half.max(MACRO_MIN_HALF_SECTIONS);
    let sy_lo = center_sy.saturating_sub(half).max(sy_min);
    let sy_hi = center_sy.saturating_add(half).min(sy_max);
    let s = level.sections_per_axis();
    let world_range = level.vertical_my_range();
    let my_lo = sy_lo.div_euclid(s).max(*world_range.start());
    let my_hi = sy_hi.div_euclid(s).min(*world_range.end());
    if my_lo <= my_hi {
        (my_lo, my_hi)
    } else {
        (*world_range.start(), *world_range.start())
    }
}

impl RingLayout {
    /// Calcula el reparto horizontal y vertical de los tres anillos alrededor de `center`
    /// usando los múltiplos por defecto (`×2 = 2R`, `×4 = 3R`).
    #[cfg(test)]
    pub(super) fn compute(
        center: Coord2,
        radius: i32,
        center_sy: i32,
        mesh_half: i32,
        sy_min: i32,
        sy_max: i32,
    ) -> Self {
        let r1 = radius.max(1);
        Self::compute_with(
            center,
            radius,
            Some(r1.saturating_mul(2)),
            Some(r1.saturating_mul(3)),
            center_sy,
            mesh_half,
            sy_min,
            sy_max,
        )
    }

    /// Calcula el reparto horizontal y vertical con radios explícitos para `×2` y `×4`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn compute_with(
        center: Coord2,
        radius: i32,
        radius_x2: Option<i32>,
        radius_x4: Option<i32>,
        center_sy: i32,
        mesh_half: i32,
        sy_min: i32,
        sy_max: i32,
    ) -> Self {
        let r1_cols = radius.max(1);
        let r1 = i128::from(r1_cols);
        let r1_sq = r1 * r1;
        let r2_cols = radius_x2.map(|v| v.max(r1_cols.saturating_add(1)));
        let r2_sq = r2_cols.map(|v| i128::from(v).pow(2));
        let r3_cols = match (r2_cols, radius_x4) {
            (Some(r2), Some(r3)) => Some(r3.max(r2.saturating_add(1))),
            _ => None,
        };
        let r3_sq = r3_cols.map(|v| i128::from(v).pow(2));
        let outer = r3_cols.or(r2_cols).unwrap_or(r1_cols);

        let is_x1_cell = |mx2: i32, mz2: i32| -> bool {
            let bx = mx2 * 2;
            let bz = mz2 * 2;
            (0..2).any(|dz| (0..2).any(|dx| dist2_i128([bx + dx, bz + dz], center) <= r1_sq))
        };

        let is_split_x4 = |mx4: i32, mz4: i32| -> bool {
            let any_x1 = (0..2).any(|gz| (0..2).any(|gx| is_x1_cell(mx4 * 2 + gx, mz4 * 2 + gz)));
            if any_x1 {
                return true;
            }
            let Some(sq2) = r2_sq else {
                return false;
            };
            let bx = mx4 * 4;
            let bz = mz4 * 4;
            (0..4).any(|dz| (0..4).any(|dx| dist2_i128([bx + dx, bz + dz], center) <= sq2))
        };

        let touches_r3_x4 = |mx4: i32, mz4: i32| -> bool {
            let Some(sq3) = r3_sq else {
                return false;
            };
            let bx = mx4 * 4;
            let bz = mz4 * 4;
            (0..4).any(|dz| (0..4).any(|dx| dist2_i128([bx + dx, bz + dz], center) <= sq3))
        };

        let mut detail_cols = BTreeSet::new();
        let mut step2_set = BTreeSet::new();
        let mut step4_set = BTreeSet::new();

        let mx4_lo = center[0]
            .saturating_sub(outer)
            .div_euclid(4)
            .saturating_sub(1);
        let mx4_hi = center[0]
            .saturating_add(outer)
            .div_euclid(4)
            .saturating_add(1);
        let mz4_lo = center[1]
            .saturating_sub(outer)
            .div_euclid(4)
            .saturating_sub(1);
        let mz4_hi = center[1]
            .saturating_add(outer)
            .div_euclid(4)
            .saturating_add(1);

        for mz4 in mz4_lo..=mz4_hi {
            for mx4 in mx4_lo..=mx4_hi {
                if is_split_x4(mx4, mz4) {
                    for gz in 0..2 {
                        for gx in 0..2 {
                            let mx2 = mx4 * 2 + gx;
                            let mz2 = mz4 * 2 + gz;
                            if is_x1_cell(mx2, mz2) {
                                for dz in 0..2 {
                                    for dx in 0..2 {
                                        detail_cols.insert([mx2 * 2 + dx, mz2 * 2 + dz]);
                                    }
                                }
                            } else if r2_sq.is_some() {
                                step2_set.insert([mx2, mz2]);
                            }
                        }
                    }
                } else if touches_r3_x4(mx4, mz4) {
                    step4_set.insert([mx4, mz4]);
                }
            }
        }

        // Caras de transición en el borde exterior de `×1` (solo si hay anillo `×2` fuera).
        let mut x1_transitions = BTreeMap::new();
        if !step2_set.is_empty() {
            for &col in &detail_cols {
                let mut mask = 0u8;
                for ([dx, dz], bit) in HORIZ_TRANSITIONS {
                    if !detail_cols.contains(&[col[0] + dx, col[1] + dz]) {
                        mask |= bit;
                    }
                }
                if mask != 0 {
                    x1_transitions.insert(col, mask);
                }
            }
        }

        // Caras de transición en ambas fronteras de `×2` (`×2 ↔ ×1` y `×2 ↔ ×4`).
        let mut step2_cols = BTreeMap::new();
        for &m2 in &step2_set {
            let mut mask = 0u8;
            for ([dx, dz], bit) in HORIZ_TRANSITIONS {
                if !step2_set.contains(&[m2[0] + dx, m2[1] + dz]) {
                    mask |= bit;
                }
            }
            step2_cols.insert(m2, mask);
        }

        // Caras de transición en la frontera interior de `×4` (`×4 ↔ ×2`), nunca hacia el horizonte.
        let mut step4_cols = BTreeMap::new();
        for &m4 in &step4_set {
            let mut mask = 0u8;
            for ([dx, dz], bit) in HORIZ_TRANSITIONS {
                let nb4 = [m4[0] + dx, m4[1] + dz];
                if step4_set.contains(&nb4) {
                    continue;
                }
                let touches_inner = (0..2).any(|gz| {
                    (0..2).any(|gx| {
                        let c2 = [nb4[0] * 2 + gx, nb4[1] * 2 + gz];
                        step2_set.contains(&c2) || detail_cols.contains(&[c2[0] * 2, c2[1] * 2])
                    })
                });
                if touches_inner {
                    mask |= bit;
                }
            }
            step4_cols.insert(m4, mask);
        }

        let step2_my = macro_my_window(MacroLevel::Step2, center_sy, mesh_half, sy_min, sy_max);
        let step4_my = macro_my_window(MacroLevel::Step4, center_sy, mesh_half, sy_min, sy_max);

        Self {
            detail_cols,
            x1_transitions,
            step2_cols,
            step4_cols,
            step2_my,
            step4_my,
        }
    }

    /// Expande las columnas macro de `×2` y `×4` en el mapa `MacroKey -> transition_faces`.
    fn macro_targets(&self) -> BTreeMap<MacroKey, u8> {
        let mut out = BTreeMap::new();
        for (&[mx, mz], &mask) in &self.step2_cols {
            for my in self.step2_my.0..=self.step2_my.1 {
                out.insert(MacroKey::new(MacroLevel::Step2, [mx, my, mz]), mask);
            }
        }
        for (&[mx, mz], &mask) in &self.step4_cols {
            for my in self.step4_my.0..=self.step4_my.1 {
                out.insert(MacroKey::new(MacroLevel::Step4, [mx, my, mz]), mask);
            }
        }
        out
    }
}

/// Estado de una macro-sección ya resuelta (con buffers en GPU o vacía confirmada).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MacroResident {
    transition_faces: u8,
    edit_serial: u64,
    tris: u64,
    mesh_bytes: u64,
    has_gpu: bool,
}

/// Macro-sección cacheada en CPU para reutilizarla al mallar vecinas o cambios de transición.
struct CachedMacroSection {
    own_edit_serial: u64,
    section: Arc<Section>,
}

/// Estado del anillo intermedio volumétrico dentro de [`Streamer`].
#[derive(Default)]
pub(super) struct MacroRingState {
    initialized: bool,
    mode: MacroRingsMode,
    layout: RingLayout,
    applied_detail_cols: BTreeSet<Coord2>,
    applied_x1_transitions: BTreeMap<Coord2, u8>,
    /// `transition_faces` enviado en cada petición `LitWork` viva (`request -> mask`).
    x1_sent_transition: HashMap<u64, u8>,
    /// Objetivo vigente de macro-secciones (`key -> transition_faces` deseado).
    target: BTreeMap<MacroKey, u8>,
    /// Macro-secciones ya resueltas (`has_gpu == true` significa buffers residentes en GPU).
    resident: BTreeMap<MacroKey, MacroResident>,
    /// Relevos pendientes: cobertura anterior retenida y reemplazos preparados (PR 5).
    handoffs: handoff::Handoffs,
    /// Macro-secciones pendientes de despachar.
    pending: BTreeSet<MacroKey>,
    /// Cola ordenada por `(prioridad, key)` para despacho acotado O(log N).
    order: BTreeSet<(u32, MacroKey)>,
    /// Prioridad registrada en `order` para cada `key` pendiente.
    order_key: BTreeMap<MacroKey, u32>,
    /// Trabajos `MacroMesh` actualmente en vuelo (`key -> (request, epoch)`).
    inflight: BTreeMap<MacroKey, (u64, u64)>,
    /// Caché acotada de `Arc<Section>` generadas para `target` y sus 6 vecinas.
    sections: BTreeMap<MacroKey, CachedMacroSection>,
    /// Serie de edición propia de cada macro-clave tocada por ediciones del jugador.
    edited_key_serial: BTreeMap<MacroKey, u64>,
    /// Serie global de ediciones para invalidar `cached_edit_log`.
    edits_version: u64,
    /// Instantánea perezosa de `EditLog` para `edits_version`.
    cached_edit_log: Option<(u64, Arc<EditLog>)>,
    /// Época actual del anillo (avanza al cambiar la columna central).
    epoch: u64,
    /// Secuencia monótona de peticiones `MacroMesh`.
    next_request: u64,
    resident_x2: usize,
    resident_x4: usize,
    tris: u64,
    mesh_bytes: u64,
    discarded_epoch: u64,
    #[cfg(test)]
    recompute_count: u64,
}

impl MacroRingState {
    fn own_edit_serial(&self, key: MacroKey) -> u64 {
        self.edited_key_serial.get(&key).copied().unwrap_or(0)
    }

    /// Máxima serie de edición en `key` y sus 6 vecinas del mismo nivel (`0` si no hay ediciones).
    fn neighborhood_edit_serial(&self, key: MacroKey) -> u64 {
        if self.edited_key_serial.is_empty() {
            return 0;
        }
        let mut serial = self.own_edit_serial(key);
        for offset in SIX_OFFSETS {
            if let Some(&s) = self.edited_key_serial.get(&key.neighbor(offset)) {
                serial = serial.max(s);
            }
        }
        serial
    }

    fn enqueue(&mut self, key: MacroKey, priority: u32) {
        if let Some(old_prio) = self.order_key.insert(key, priority) {
            self.order.remove(&(old_prio, key));
        }
        self.pending.insert(key);
        self.order.insert((priority, key));
    }

    fn dequeue(&mut self, key: MacroKey) {
        self.pending.remove(&key);
        if let Some(prio) = self.order_key.remove(&key) {
            self.order.remove(&(prio, key));
        }
    }

    fn pop_next(&mut self) -> Option<(u32, MacroKey)> {
        let entry = self.order.pop_first()?;
        self.pending.remove(&entry.1);
        self.order_key.remove(&entry.1);
        Some(entry)
    }

    fn set_resident(&mut self, key: MacroKey, next: MacroResident) {
        if let Some(prev) = self.resident.insert(key, next) {
            self.subtract_stats(key.level, prev);
        }
        self.add_stats(key.level, next);
    }

    fn remove_resident(&mut self, key: MacroKey) -> Option<MacroResident> {
        let prev = self.resident.remove(&key)?;
        self.subtract_stats(key.level, prev);
        Some(prev)
    }

    fn add_stats(&mut self, level: MacroLevel, entry: MacroResident) {
        if entry.has_gpu {
            match level {
                MacroLevel::Step2 => self.resident_x2 += 1,
                MacroLevel::Step4 => self.resident_x4 += 1,
            }
            self.tris = self.tris.saturating_add(entry.tris);
            self.mesh_bytes = self.mesh_bytes.saturating_add(entry.mesh_bytes);
        }
    }

    fn subtract_stats(&mut self, level: MacroLevel, entry: MacroResident) {
        if entry.has_gpu {
            match level {
                MacroLevel::Step2 => self.resident_x2 = self.resident_x2.saturating_sub(1),
                MacroLevel::Step4 => self.resident_x4 = self.resident_x4.saturating_sub(1),
            }
            self.tris = self.tris.saturating_sub(entry.tris);
            self.mesh_bytes = self.mesh_bytes.saturating_sub(entry.mesh_bytes);
        }
    }

    fn cached_section(&self, key: MacroKey) -> Option<Arc<Section>> {
        let expected = self.own_edit_serial(key);
        self.sections
            .get(&key)
            .filter(|entry| entry.own_edit_serial == expected)
            .map(|entry| Arc::clone(&entry.section))
    }

    fn store_section(&mut self, key: MacroKey, section: Arc<Section>) {
        // Solo cacheamos claves del objetivo o adyacentes a él para mantener la RAM acotada.
        let keep = self.target.contains_key(&key)
            || SIX_OFFSETS
                .iter()
                .any(|&off| self.target.contains_key(&key.neighbor(off)));
        if !keep {
            return;
        }
        let own_edit_serial = self.own_edit_serial(key);
        self.sections.insert(
            key,
            CachedMacroSection {
                own_edit_serial,
                section,
            },
        );
    }

    fn prune_section_cache(&mut self) {
        let target = &self.target;
        self.sections.retain(|&key, _| {
            target.contains_key(&key)
                || SIX_OFFSETS
                    .iter()
                    .any(|&off| target.contains_key(&key.neighbor(off)))
        });
    }

    fn next_request(&mut self) -> Option<u64> {
        let next = self.next_request.checked_add(1)?;
        self.next_request = next;
        Some(next)
    }

    fn stats(&self) -> LodMacroStats {
        LodMacroStats {
            enabled: true,
            resident_x2: self.resident_x2,
            resident_x4: self.resident_x4,
            pending: self.pending.len(),
            in_flight: self.inflight.len(),
            discarded_epoch: self.discarded_epoch,
            tris: self.tris,
            mesh_bytes: self.mesh_bytes,
            epoch: self.epoch,
        }
    }
}

impl Streamer {
    /// Activa el anillo intermedio volumétrico (`×2` y `×4`, opt-in `--lod-volumetric`).
    ///
    /// Devuelve `true` si se activó; devuelve `false` y no hace nada si el streamer no usa la
    /// ruta iluminada o el mundo no es de biomas verticales (`VerticalBiomes` / `VerticalScenic`).
    pub fn enable_lod_volumetric(&mut self) -> bool {
        if !self.lit || !self.kind.is_biomes() {
            return false;
        }
        if self.macro_ring.is_none() {
            let mut state = MacroRingState::default();
            // Si ya había ediciones importadas antes de encender el anillo, registrarlas ahora.
            let edited = self.edits.edited_sections();
            if !edited.is_empty() {
                state.edits_version = 1;
                for (sec, _) in edited {
                    for level in [MacroLevel::Step2, MacroLevel::Step4] {
                        state
                            .edited_key_serial
                            .insert(MacroKey::from_section(level, sec), 1);
                    }
                }
            }
            self.macro_ring = Some(state);
        }
        true
    }

    /// Estadísticas del anillo intermedio volumétrico (`enabled == false` si no está activo).
    pub fn lod_macro_stats(&self) -> LodMacroStats {
        self.macro_ring
            .as_ref()
            .map_or_else(LodMacroStats::default, MacroRingState::stats)
    }

    /// Radios efectivos `(×2, ×4)` en columnas, o `None` si los anillos macro no están activos.
    pub fn lod_rings_radii(&self) -> Option<(Option<i32>, Option<i32>)> {
        self.macro_ring
            .as_ref()
            .map(|state| state.mode.resolve_radii(self.radius))
    }

    /// Ajusta en caliente los radios (o apagado) de `×2` y `×4` y programa el recálculo en el
    /// próximo `update`. Devuelve `false` si no aplica en esta sesión (sin luz o sin biomas).
    pub fn set_lod_rings_mode(&mut self, mode: MacroRingsMode) -> bool {
        if !self.lit || !self.kind.is_biomes() {
            return false;
        }
        if self.macro_ring.is_none() && !self.enable_lod_volumetric() {
            return false;
        }
        if let Some(state) = &mut self.macro_ring {
            state.mode = mode;
            state.initialized = false;
        }
        self.sync_horizon_inner();
        true
    }

    /// Fuerza el recálculo y sincronización de los anillos macro `×2`/`×4` en caliente.
    pub fn reload_lod_rings(&mut self) -> bool {
        let Some(state) = &mut self.macro_ring else {
            return false;
        };
        state.initialized = false;
        true
    }

    /// Alcance exterior de la malla volumétrica y solape esperado con el horizonte, en bloques.
    pub(super) fn effective_volumetric_outer_blocks(&self) -> (u32, u32) {
        let sec = vx_core::SEC as u32;
        let near = (self.radius.max(1) as u32).saturating_mul(sec);
        let Some(state) = &self.macro_ring else {
            return (near, sec);
        };
        match state.mode.resolve_radii(self.radius) {
            (Some(_), Some(r3)) => (
                (r3.max(1) as u32).saturating_mul(sec),
                vx_mesh::horizon::MACRO_OVERLAP,
            ),
            (Some(r2), None) => ((r2.max(1) as u32).saturating_mul(sec), 2 * sec),
            (None, _) => (near, sec),
        }
    }

    /// Cuenta columnas del disco exterior sin contenido resuelto a ninguna escala.
    ///
    /// Una clave macro resuelta cubre su columna aunque su malla esté vacía (`has_gpu ==
    /// false`): no hay geometría que dibujar, pero el contenido ya se resolvió. Las mallas
    /// preparadas (`Staged`) no cubren: están ocultas esperando su relevo, que sí conserva
    /// visible la cobertura anterior. En detalle, una sección trivial (sin geometría por
    /// naturaleza) o con la malla vacía subida también cubre. Solo cuenta como hueco una
    /// columna cuyo contenido aún no se ha resuelto a ninguna escala. Es diagnóstico: se
    /// calcula solo al imprimir el `[lod]`, en orden estable y con coste acotado al disco.
    pub fn lod_uncovered_columns(&self, backend: &dyn RenderBackend) -> usize {
        let Some(state) = &self.macro_ring else {
            return 0;
        };
        // Columnas macro con al menos una clave resuelta y visible (las retenidas cuentan).
        let mut macro_columns = BTreeSet::new();
        for &key in state.resident.keys() {
            if state.handoffs.stages(LodMesh::Macro(key)) {
                continue;
            }
            macro_columns.insert((key.level, [key.coord[0], key.coord[2]]));
        }
        let [cx, cz] = self.center_col;
        let (r2, r3) = state.mode.resolve_radii(self.radius);
        let radius = r3.or(r2).unwrap_or(self.radius.max(1)).max(1);
        let radius_sq = i128::from(radius).pow(2);
        let (sy_lo, sy_hi) = self.resident_span();
        let mut uncovered = 0;
        for x in cx.saturating_sub(radius)..=cx.saturating_add(radius) {
            for z in cz.saturating_sub(radius)..=cz.saturating_add(radius) {
                if dist2_i128([x, z], self.center_col) > radius_sq {
                    continue;
                }
                let macro_covered =
                    [MacroLevel::Step2, MacroLevel::Step4]
                        .into_iter()
                        .any(|level| {
                            let scale = level.sections_per_axis();
                            macro_columns
                                .contains(&(level, [x.div_euclid(scale), z.div_euclid(scale)]))
                        });
                if macro_covered {
                    continue;
                }
                let detail_covered = (sy_lo..=sy_hi).any(|sy| {
                    let coord = [x, sy, z];
                    // Una malla preparada está oculta: no cubre hasta que se publique.
                    if state.handoffs.stages(LodMesh::Detail(coord)) {
                        return false;
                    }
                    // Una subida vacía (sección sin caras de terreno) sigue siendo contenido
                    // resuelto: el backend la retira del índice pero `uploaded_ao` la recuerda.
                    self.trivial.contains(&coord)
                        || self.uploaded_ao.contains_key(&coord)
                        || backend.detail_mesh_resident(SectionKey(coord))
                });
                if !detail_covered {
                    uncovered += 1;
                }
            }
        }
        uncovered
    }

    /// ¿Está activado `--lod-volumetric` en este streamer?
    #[cfg(test)]
    pub fn has_lod_volumetric(&self) -> bool {
        self.macro_ring.is_some()
    }

    /// ¿Está activado `--lod-volumetric` pero pendiente de calcular su primer reparto?
    pub(super) fn macro_needs_init(&self) -> bool {
        self.macro_ring.as_ref().is_some_and(|s| !s.initialized)
    }

    /// ¿Pertenece `col` al anillo interior `×1` mallable? Sin `--lod-volumetric`, siempre `true`.
    pub(super) fn is_detail_column(&self, col: Coord2) -> bool {
        let Some(state) = &self.macro_ring else {
            return true;
        };
        if !state.initialized {
            return true;
        }
        state.layout.detail_cols.contains(&col)
    }

    /// Máscara `transition_faces` que corresponde a la sección `×1` en `coord` (`0` en interior
    /// o con `--lod-volumetric` apagado).
    pub(super) fn x1_transition_faces(&self, coord: Coord3) -> u8 {
        let Some(state) = &self.macro_ring else {
            return 0;
        };
        if !state.initialized {
            return 0;
        }
        state
            .layout
            .x1_transitions
            .get(&[coord[0], coord[2]])
            .copied()
            .unwrap_or(0)
    }

    /// Anota el `transition_faces` enviado en un trabajo `LitWork` (solo con anillo activo).
    pub(super) fn record_x1_sent_transition(&mut self, request: u64, mask: u8) {
        if let Some(state) = &mut self.macro_ring {
            state.x1_sent_transition.insert(request, mask);
        }
    }

    /// Recoge el `transition_faces` con el que se envió un trabajo `LitWork`.
    pub(super) fn take_x1_sent_transition(&mut self, request: u64) -> u8 {
        self.macro_ring
            .as_mut()
            .and_then(|state| state.x1_sent_transition.remove(&request))
            .unwrap_or(0)
    }

    /// Prioridad de un trabajo `MacroMesh`: siempre peor que `×1`, con `×2` antes que `×4`,
    /// ordenado por vista (`section_rank`) dentro de cada nivel. Los reemplazos de un relevo
    /// pendiente van en su propia banda, por delante de las claves que solo amplían el anillo.
    fn macro_priority(&self, key: MacroKey) -> u32 {
        let s = key.level.sections_per_axis();
        let approx_coord = [
            key.coord[0].saturating_mul(s).saturating_add(s / 2),
            key.coord[1].saturating_mul(s).saturating_add(s / 2),
            key.coord[2].saturating_mul(s).saturating_add(s / 2),
        ];
        let rank = self.section_rank(approx_coord).min(MACRO_RANK_MAX);
        // PR 5: un reemplazo tapa un hueco visible; las claves que solo amplían el anillo
        // pueden esperar.
        let replacement = self
            .macro_ring
            .as_ref()
            .is_some_and(|state| state.handoffs.stages(LodMesh::Macro(key)));
        if replacement {
            return MACRO_PRIORITY_REPLACEMENT + rank;
        }
        let base = match key.level {
            MacroLevel::Step2 => MACRO_PRIORITY_X2,
            MacroLevel::Step4 => MACRO_PRIORITY_X4,
        };
        base + rank
    }

    /// Calcula el reparto de anillos en `refresh_target` y rellena `self.target` con
    /// `detail_cols` + halo de 1 columna (8 vecinas) para luz/AO de `×1`.
    pub(super) fn macro_prepare_target_in_refresh(&mut self, center: Coord2) {
        let radius = self.radius;
        let center_sy = self.center_sy;
        let mesh_half = self.mesh_half;
        let sy_min = self.sy_min;
        let sy_max = self.sy_max;
        let Some(state) = &mut self.macro_ring else {
            return;
        };
        let (r2, r3) = state.mode.resolve_radii(radius);
        let layout =
            RingLayout::compute_with(center, radius, r2, r3, center_sy, mesh_half, sy_min, sy_max);
        #[cfg(test)]
        {
            state.recompute_count += 1;
        }
        // Rellenamos `self.target` con `detail_cols` y su halo de 1 columna (Chebyshev ≤ 1).
        for &col in &layout.detail_cols {
            for dz in -1..=1i32 {
                for dx in -1..=1i32 {
                    if let (Some(cx), Some(cz)) = (col[0].checked_add(dx), col[1].checked_add(dz)) {
                        self.target.insert([cx, cz]);
                    }
                }
            }
        }
        state.layout = layout;
        state.initialized = true;
    }

    /// Sincroniza el estado del anillo intermedio con el backend tras moverse `center_col` o
    /// `center_sy` (o en la primera inicialización). Nunca se llama si la cámara no cambió de
    /// columna ni de sección vertical.
    pub(super) fn macro_sync(
        &mut self,
        backend: &mut dyn RenderBackend,
        col_changed: bool,
        sy_changed: bool,
    ) {
        let Some(state) = &mut self.macro_ring else {
            return;
        };
        if !state.initialized {
            return;
        }

        // Si solo cambió `center_sy` (sin cambiar de columna), solo recalculamos las bandas `my`.
        if !col_changed {
            if !sy_changed {
                return;
            }
            let new_my2 = macro_my_window(
                MacroLevel::Step2,
                self.center_sy,
                self.mesh_half,
                self.sy_min,
                self.sy_max,
            );
            let new_my4 = macro_my_window(
                MacroLevel::Step4,
                self.center_sy,
                self.mesh_half,
                self.sy_min,
                self.sy_max,
            );
            if new_my2 == state.layout.step2_my && new_my4 == state.layout.step4_my {
                return;
            }
            state.layout.step2_my = new_my2;
            state.layout.step4_my = new_my4;
            #[cfg(test)]
            {
                state.recompute_count += 1;
            }
        } else {
            // Al cambiar de columna central avanzamos la época compartida del pool para que
            // cualquier `MacroMesh` obsoleto en curso aborte cooperativamente.
            let next_epoch = state.epoch.saturating_add(1);
            state.epoch = next_epoch;
            // Los vuelos de la época anterior quedan invalidados y se descartarán al llegar.
            state.inflight.clear();
            self.jobs.set_macro_epoch(next_epoch);
        }

        // PR 5 (LOD sin huecos): prepara los relevos ANTES de retirar nada. `layout` ya es el
        // objetivo nuevo y `applied_detail_cols` sigue siendo el anterior, justo lo que
        // necesita `DesiredCoverage` para saber qué cobertura se pierde.
        if col_changed {
            self.macro_prepare_handoffs(backend);
        }

        // 1) Diferencias en columnas `×1` (salidas, entradas y cambios de `transition_faces`).
        let mut x1_leaving = Vec::new();
        let mut x1_entering = Vec::new();
        let mut x1_border_changed = Vec::new();
        if col_changed {
            let state = self.macro_ring.as_mut().expect("macro_ring activo");
            for &col in &state.applied_detail_cols {
                if !state.layout.detail_cols.contains(&col) {
                    x1_leaving.push(col);
                }
            }
            for &col in &state.layout.detail_cols {
                if !state.applied_detail_cols.contains(&col) {
                    x1_entering.push(col);
                } else {
                    let old_tf = state.applied_x1_transitions.get(&col).copied().unwrap_or(0);
                    let new_tf = state.layout.x1_transitions.get(&col).copied().unwrap_or(0);
                    if old_tf != new_tf {
                        x1_border_changed.push(col);
                    }
                }
            }
            state.applied_detail_cols = state.layout.detail_cols.clone();
            state.applied_x1_transitions = state.layout.x1_transitions.clone();
        }

        // Retiramos de GPU las columnas que salieron de `detail_cols` (pasan a ser cubiertas
        // por `×2`; sus datos siguen en `loaded` como halo hasta que `column_kept` las descargue).
        // PR 5: lo que tiene un relevo pendiente conserva visibles su terreno, agua y cultivos
        // hasta que el reemplazo macro esté residente (lo retira `macro_publish_handoffs`).
        for col in x1_leaving {
            for sy in self.sy_min..=self.sy_max {
                let coord = Self::coord3(col, sy);
                self.dequeue_mesh(coord);
                self.cancel_mesh_slot(coord);
                self.trivial.remove(&coord);
                if self.macro_retains_detail(coord) {
                    continue;
                }
                if self.loaded.contains_key(&coord) {
                    backend.remove_section(SectionKey(coord));
                }
                self.water_section_left_window(backend, coord);
                self.crops_section_gone(backend, coord);
            }
        }
        // Encolamos las columnas ya cargadas que acaban de entrar en `detail_cols`.
        let (res_lo, res_hi) = self.resident_span();
        for col in x1_entering {
            if !self.loaded_cols.contains(&col) {
                continue;
            }
            self.queue_mesh_column(col);
            for sy in res_lo..=res_hi {
                let coord = Self::coord3(col, sy);
                self.water_section_entered_window(coord);
                self.crops_section_entered(coord);
            }
        }
        // Remallamos las columnas ×1 cuya máscara de caras de transición cambió (incluyendo las
        // macizas que antes se saltaron como triviales interiores).
        for col in x1_border_changed {
            if !self.loaded_cols.contains(&col) {
                continue;
            }
            for sy in res_lo..=res_hi {
                let coord = Self::coord3(col, sy);
                if self.loaded.contains_key(&coord) {
                    self.trivial.remove(&coord);
                    self.queue_mesh(coord);
                }
            }
        }

        // 2) Diferencias en el objetivo de macro-secciones (`×2` y `×4`).
        let new_targets = self
            .macro_ring
            .as_ref()
            .expect("macro_ring activo")
            .layout
            .macro_targets();

        let mut to_remove = Vec::new();
        let mut to_queue = Vec::new();
        {
            let state = self.macro_ring.as_mut().expect("macro_ring activo");
            for &old_key in state.target.keys() {
                if !new_targets.contains_key(&old_key) {
                    to_remove.push(old_key);
                }
            }
            for &key in &to_remove {
                state.dequeue(key);
                state.inflight.remove(&key);
                // PR 5: una clave con relevo pendiente sigue residente y visible hasta que
                // lleguen sus reemplazos; la retira `macro_publish_handoffs`.
                if state.handoffs.retains(LodMesh::Macro(key)) {
                    continue;
                }
                if state.remove_resident(key).is_some_and(|prev| prev.has_gpu) {
                    backend
                        .remove_section_scaled(SectionKey(key.base_section()), key.level.scale());
                }
            }
            state.target = new_targets;
            state.prune_section_cache();

            // Copia de las claves objetivo: el bucle saca de la cola (préstamo mutable).
            let targets: Vec<_> = state.target.iter().map(|(&k, &tf)| (k, tf)).collect();
            for (key, desired_tf) in targets {
                let desired_edit = state.neighborhood_edit_serial(key);
                let up_to_date = state.resident.get(&key).is_some_and(|res| {
                    res.transition_faces == desired_tf && res.edit_serial == desired_edit
                });
                if up_to_date {
                    state.dequeue(key);
                    continue;
                }
                if state.inflight.contains_key(&key) {
                    continue;
                }
                to_queue.push(key);
            }
        }

        for key in to_queue {
            let prio = self.macro_priority(key);
            if let Some(state) = &mut self.macro_ring {
                state.enqueue(key, prio);
            }
        }
    }

    /// Reordena la cola pendiente del anillo intermedio cuando cambia la dirección de vista.
    pub(super) fn macro_reorder_for_view(&mut self) {
        let keys: Vec<MacroKey> = match &self.macro_ring {
            Some(state) if !state.pending.is_empty() => state.pending.iter().copied().collect(),
            _ => return,
        };
        let scored: Vec<(u32, MacroKey)> = keys
            .into_iter()
            .map(|key| (self.macro_priority(key), key))
            .collect();
        if let Some(state) = &mut self.macro_ring {
            state.order.clear();
            state.order_key.clear();
            for (prio, key) in scored {
                state.order.insert((prio, key));
                state.order_key.insert(key, prio);
            }
        }
    }

    /// Construye (o reutiliza) el [`EditLog`] compartido si la vecindad de `key` tiene ediciones.
    fn macro_edits_for_neighborhood(&mut self, key: MacroKey) -> (u64, Option<Arc<EditLog>>) {
        let serial = self
            .macro_ring
            .as_ref()
            .map_or(0, |s| s.neighborhood_edit_serial(key));
        if serial == 0 {
            return (0, None);
        }
        let version = self.macro_ring.as_ref().map_or(0, |s| s.edits_version);
        if let Some(cached) = self
            .macro_ring
            .as_ref()
            .and_then(|s| s.cached_edit_log.as_ref())
            .filter(|(v, _)| *v == version)
            .map(|(_, log)| Arc::clone(log))
        {
            return (serial, Some(cached));
        }
        let log = Arc::new(EditLog::from_edits(&self.edits, self.world_key, 0));
        if let Some(state) = &mut self.macro_ring {
            state.cached_edit_log = Some((version, Arc::clone(&log)));
        }
        (serial, Some(log))
    }

    /// Despacha trabajos [`Job::MacroMesh`] respetando presupuesto, prioridad del detalle ×1 y
    /// cupo bulk del pool único (`can_accept_bulk`, nunca roba `mesh_reserve`).
    pub(super) fn macro_dispatch(&mut self, max_dispatch: usize) {
        if max_dispatch == 0 || self.macro_ring.is_none() || self.over_budget() {
            return;
        }
        // Las ediciones interactivas del jugador tienen prioridad absoluta sobre el anillo lejano.
        if !self.remesh.urgent.is_empty()
            || self.relight_inflight
            || !self.relight_sky.is_empty()
            || !self.relight_block.is_empty()
        {
            return;
        }
        let detail_busy = !self.mesh_ready.is_empty()
            || !self.light_pending.is_empty()
            || self.missing_at < self.missing_cols.len();
        let cap = if detail_busy {
            (max_dispatch / 4).clamp(1, 2)
        } else {
            max_dispatch
        };

        let mut dispatched = 0usize;
        while dispatched < cap {
            if !self.jobs.can_accept_bulk() || (dispatched > 0 && self.over_budget()) {
                break;
            }
            let popped = self.macro_ring.as_mut().and_then(MacroRingState::pop_next);
            let Some((priority, key)) = popped else {
                break;
            };
            let (desired_tf, epoch, center, neighbors, request) = {
                let state = self.macro_ring.as_mut().expect("macro_ring activo");
                let Some(&tf) = state.target.get(&key) else {
                    continue;
                };
                if state.inflight.contains_key(&key) {
                    continue;
                }
                let Some(request) = state.next_request() else {
                    break;
                };
                let center = state.cached_section(key);
                let neighbors = std::array::from_fn(|slot| {
                    state.cached_section(key.neighbor(SIX_OFFSETS[slot]))
                });
                (tf, state.epoch, center, neighbors, request)
            };
            let (edit_serial, edits) = self.macro_edits_for_neighborhood(key);
            let job = Job::MacroMesh {
                priority,
                work: Box::new(MacroWork {
                    key,
                    request,
                    epoch,
                    transition_faces: desired_tf,
                    edit_serial,
                    center,
                    neighbors,
                    edits,
                }),
            };
            if !self.jobs.submit(job) {
                if let Some(state) = &mut self.macro_ring {
                    state.enqueue(key, priority);
                }
                break;
            }
            if let Some(state) = &mut self.macro_ring {
                state.inflight.insert(key, (request, epoch));
            }
            dispatched += 1;
        }
    }

    /// Aplica un resultado [`vx_jobs::JobResult::MacroMeshed`], descartando épocas viejas o
    /// claves ya salidas del objetivo.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_macro_result(
        &mut self,
        backend: &mut dyn RenderBackend,
        key: MacroKey,
        request: u64,
        epoch: u64,
        transition_faces: u8,
        edit_serial: u64,
        section: Option<Arc<Section>>,
        extra_sections: Vec<(MacroKey, Arc<Section>)>,
        mesh: MacroMeshPayload,
    ) -> bool {
        let Some(state) = &mut self.macro_ring else {
            return false;
        };

        // Liberar el slot de vuelo solo si pertenece a esta petición exacta.
        if state.inflight.get(&key).copied() == Some((request, epoch)) {
            state.inflight.remove(&key);
        }

        // Cancelación por cambio de época (cooperativa en worker o recibida rancia).
        if epoch != state.epoch || matches!(mesh, MacroMeshPayload::Cancelled) {
            state.discarded_epoch = state.discarded_epoch.saturating_add(1);
            return false;
        }

        // Cacheamos la sección central y las vecinas generadas si siguen dentro del objetivo
        // y con la misma serie de edición, para amortizar los vecinos siguientes.
        if let Some(sec) = section.filter(|_| state.neighborhood_edit_serial(key) == edit_serial) {
            state.store_section(key, sec);
        }
        for (extra_key, extra_sec) in extra_sections {
            if state.own_edit_serial(extra_key) <= edit_serial {
                state.store_section(extra_key, extra_sec);
            }
        }

        let Some(&desired_tf) = state.target.get(&key) else {
            return false;
        };
        let desired_edit = state.neighborhood_edit_serial(key);
        if transition_faces != desired_tf || edit_serial != desired_edit {
            let prio = self.macro_priority(key);
            if let Some(state) = &mut self.macro_ring {
                state.enqueue(key, prio);
            }
            return false;
        }

        // Resultado vigente (misma época, máscara y ediciones): si la clave se había vuelto a
        // encolar mientras tanto, ya no hace falta mallarla otra vez.
        if let Some(state) = &mut self.macro_ring {
            state.dequeue(key);
        }

        match mesh {
            MacroMeshPayload::Cancelled => false,
            MacroMeshPayload::Empty => {
                if let Some(state) = &mut self.macro_ring {
                    let had_gpu = state.resident.get(&key).is_some_and(|r| r.has_gpu);
                    if had_gpu {
                        backend.remove_section_scaled(
                            SectionKey(key.base_section()),
                            key.level.scale(),
                        );
                    }
                    state.set_resident(
                        key,
                        MacroResident {
                            transition_faces,
                            edit_serial,
                            tris: 0,
                            mesh_bytes: 0,
                            has_gpu: false,
                        },
                    );
                }
                true
            }
            MacroMeshPayload::Built(built) => match built {
                Ok(BuiltMesh {
                    vertices: BuiltVertices::Lit(vertices),
                    indices,
                }) => self.upload_macro_mesh(
                    backend,
                    key,
                    transition_faces,
                    edit_serial,
                    &vertices,
                    &indices,
                ),
                Ok(_) => {
                    eprintln!("[lod] macro-sección {key:?}: vértices de otra ruta");
                    false
                }
                Err(error) => {
                    eprintln!("[lod] macro-sección {key:?}: {error}");
                    false
                }
            },
            MacroMeshPayload::Lit(lit) => {
                let buffers = match lit.build_buffers(&self.tilemap) {
                    Ok(buffers) => buffers,
                    Err(error) => {
                        eprintln!("[lod] macro-sección {key:?}: {error}");
                        return false;
                    }
                };
                let mut vertices = Vec::with_capacity(buffers.verts.len());
                for vertex in &buffers.verts {
                    let light =
                        match VertexLight::new(vertex.sky, vertex.block, vertex.ao, vertex.flags) {
                            Ok(light) => light,
                            Err(error) => {
                                eprintln!("[lod] macro-sección {key:?}: {error}");
                                return false;
                            }
                        };
                    vertices.push(LitVertex::new(
                        MeshVertex::new(vertex.pos, vertex.normal, vertex.layer),
                        light,
                    ));
                }
                self.upload_macro_mesh(
                    backend,
                    key,
                    transition_faces,
                    edit_serial,
                    &vertices,
                    &buffers.indices,
                )
            }
        }
    }

    fn upload_macro_mesh(
        &mut self,
        backend: &mut dyn RenderBackend,
        key: MacroKey,
        transition_faces: u8,
        edit_serial: u64,
        vertices: &[LitVertex],
        indices: &[u32],
    ) -> bool {
        if vertices.is_empty() || indices.is_empty() {
            if let Some(state) = &mut self.macro_ring {
                let had_gpu = state.resident.get(&key).is_some_and(|r| r.has_gpu);
                if had_gpu {
                    backend
                        .remove_section_scaled(SectionKey(key.base_section()), key.level.scale());
                }
                state.set_resident(
                    key,
                    MacroResident {
                        transition_faces,
                        edit_serial,
                        tris: 0,
                        mesh_bytes: 0,
                        has_gpu: false,
                    },
                );
            }
            return true;
        }
        match backend.upload_section_lit_scaled(
            SectionKey(key.base_section()),
            vertices,
            indices,
            key.level.scale(),
        ) {
            Ok(()) => {
                let tris = (indices.len() / 3) as u64;
                let mesh_bytes =
                    (vertices.len() * LitVertex::SIZE + std::mem::size_of_val(indices)) as u64;
                if let Some(state) = &mut self.macro_ring {
                    state.set_resident(
                        key,
                        MacroResident {
                            transition_faces,
                            edit_serial,
                            tris,
                            mesh_bytes,
                            has_gpu: true,
                        },
                    );
                }
                // PR 5: un reemplazo de relevo se queda oculto hasta que se publique junto
                // con la retirada de la cobertura anterior.
                self.macro_stage_mesh(backend, LodMesh::Macro(key));
                true
            }
            Err(error) => {
                eprintln!("[lod] subida macro {key:?}: {error}");
                let prio = self.macro_priority(key);
                if let Some(state) = &mut self.macro_ring {
                    state.enqueue(key, prio);
                }
                false
            }
        }
    }

    /// Recupera un trabajo [`Job::MacroMesh`] fallado por pánico en un worker.
    pub(super) fn macro_failed(&mut self, key: MacroKey, request: u64) {
        let should_requeue = {
            let Some(state) = &mut self.macro_ring else {
                return;
            };
            let matches = state
                .inflight
                .get(&key)
                .is_some_and(|&(req, _)| req == request);
            if matches {
                state.inflight.remove(&key);
            }
            matches && state.target.contains_key(&key)
        };
        if should_requeue {
            let prio = self.macro_priority(key);
            if let Some(state) = &mut self.macro_ring {
                state.enqueue(key, prio);
            }
        }
    }

    /// Notifica ediciones sobre secciones `×1`: invalida la caché de las macro-secciones
    /// cubiertas y reencola las activas (y sus 6 vecinas del mismo nivel) que estén en el anillo.
    pub(super) fn macro_note_sections_edited(&mut self, sections: &BTreeSet<Coord3>) {
        if sections.is_empty() || self.macro_ring.is_none() {
            return;
        }
        let mut to_requeue = BTreeSet::new();
        {
            let state = self.macro_ring.as_mut().expect("macro_ring activo");
            state.edits_version = state.edits_version.saturating_add(1);
            let version = state.edits_version;
            state.cached_edit_log = None;

            for &sec in sections {
                for level in [MacroLevel::Step2, MacroLevel::Step4] {
                    let mkey = MacroKey::from_section(level, sec);
                    state.edited_key_serial.insert(mkey, version);
                    state.sections.remove(&mkey);
                    if state.target.contains_key(&mkey) {
                        to_requeue.insert(mkey);
                    }
                    for offset in SIX_OFFSETS {
                        let nb = mkey.neighbor(offset);
                        if state.target.contains_key(&nb) {
                            to_requeue.insert(nb);
                        }
                    }
                }
            }
        }
        for key in to_requeue {
            let prio = self.macro_priority(key);
            if let Some(state) = self
                .macro_ring
                .as_mut()
                .filter(|s| !s.inflight.contains_key(&key))
            {
                state.enqueue(key, prio);
            }
        }
    }

    /// Notifica una descarga de columna: si esa columna conserva ediciones del jugador aún no
    /// registradas en el índice macro, las anota y reencola las macro-secciones activas afectadas.
    pub(super) fn macro_note_column_unloaded(&mut self, col: Coord2) {
        let Some(state) = &self.macro_ring else {
            return;
        };
        if self.edits.is_empty() {
            return;
        }
        let mut unindexed = BTreeSet::new();
        for sy in self.sy_min..=self.sy_max {
            let coord = Self::coord3(col, sy);
            if !self.edits.has_edits(coord) {
                continue;
            }
            let already_indexed = [MacroLevel::Step2, MacroLevel::Step4].iter().all(|&level| {
                state
                    .edited_key_serial
                    .contains_key(&MacroKey::from_section(level, coord))
            });
            if !already_indexed {
                unindexed.insert(coord);
            }
        }
        if !unindexed.is_empty() {
            self.macro_note_sections_edited(&unindexed);
        }
    }

    /// Notifica una importación masiva de ediciones (`import_edit_log` o carga de región).
    pub(super) fn macro_note_edits_imported(&mut self) {
        if self.macro_ring.is_none() {
            return;
        }
        let sections: BTreeSet<Coord3> = self
            .edits
            .edited_sections()
            .into_iter()
            .map(|(sec, _)| sec)
            .collect();
        if !sections.is_empty() {
            self.macro_note_sections_edited(&sections);
        }
    }

    #[cfg(test)]
    pub(super) fn macro_layout(&self) -> Option<&RingLayout> {
        self.macro_ring
            .as_ref()
            .filter(|s| s.initialized)
            .map(|s| &s.layout)
    }

    #[cfg(test)]
    pub(super) fn macro_recompute_count(&self) -> u64 {
        self.macro_ring.as_ref().map_or(0, |s| s.recompute_count)
    }

    #[cfg(test)]
    pub(super) fn macro_target_mask(&self, key: MacroKey) -> Option<u8> {
        self.macro_ring
            .as_ref()
            .and_then(|s| s.target.get(&key).copied())
    }

    #[cfg(test)]
    pub(super) fn macro_pending_keys(&self) -> BTreeSet<MacroKey> {
        self.macro_ring
            .as_ref()
            .map(|s| s.pending.clone())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(super) fn macro_resident_keys(&self) -> BTreeSet<MacroKey> {
        self.macro_ring
            .as_ref()
            .map(|s| s.resident.keys().copied().collect())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(super) fn macro_edit_serial_of(&self, key: MacroKey) -> u64 {
        self.macro_ring
            .as_ref()
            .map_or(0, |s| s.neighborhood_edit_serial(key))
    }

    /// Ajusta el plazo de retención de los relevos (pruebas: no esperar los 5 s de producción).
    #[cfg(test)]
    pub(super) fn macro_set_handoff_retention(&mut self, retention: std::time::Duration) {
        if let Some(state) = &mut self.macro_ring {
            state.handoffs.set_retention(retention);
        }
    }

    /// Ajusta los topes de memoria y cantidad de mallas retenidas (pruebas con topes pequeños).
    #[cfg(test)]
    pub(super) fn macro_set_handoff_caps(&mut self, max_bytes: u64, max_meshes: usize) {
        if let Some(state) = &mut self.macro_ring {
            state.handoffs.set_caps(max_bytes, max_meshes);
        }
    }

    /// Huella ordenada del estado de relevos (prueba de determinismo del recorrido).
    #[cfg(test)]
    pub(super) fn macro_handoff_fingerprint(&self) -> u64 {
        self.macro_ring
            .as_ref()
            .map_or(0, |state| state.handoffs.fingerprint())
    }

    /// Celdas `×4` con un relevo pendiente.
    #[cfg(test)]
    pub(super) fn macro_handoff_cells(&self) -> usize {
        self.macro_ring
            .as_ref()
            .map_or(0, |state| state.handoffs.cell_count())
    }

    /// Topes vigentes de retención (bytes, mallas) para las pruebas del tope.
    #[cfg(test)]
    pub(super) fn macro_handoff_caps(&self) -> (u64, usize) {
        self.macro_ring
            .as_ref()
            .map_or((0, 0), |state| state.handoffs.caps())
    }

    /// Bytes de geometría retenida por relevos.
    #[cfg(test)]
    pub(super) fn macro_handoff_bytes(&self) -> u64 {
        self.macro_ring
            .as_ref()
            .map_or(0, |state| state.handoffs.bytes)
    }

    /// Número de mallas retenidas por relevos.
    #[cfg(test)]
    pub(super) fn macro_handoff_count(&self) -> usize {
        self.macro_ring
            .as_ref()
            .map_or(0, |state| state.handoffs.count)
    }

    /// Mallas retenidas: siguen visibles esperando su reemplazo.
    #[cfg(test)]
    pub(super) fn macro_retained_meshes(&self) -> BTreeSet<LodMesh> {
        self.macro_ring
            .as_ref()
            .map_or_else(BTreeSet::new, |state| state.handoffs.retained_meshes())
    }

    /// Mallas preparadas: reemplazos residentes en GPU pero aún ocultos.
    #[cfg(test)]
    pub(super) fn macro_staged_meshes(&self) -> BTreeSet<LodMesh> {
        self.macro_ring
            .as_ref()
            .map_or_else(BTreeSet::new, |state| state.handoffs.staged_meshes())
    }
}
