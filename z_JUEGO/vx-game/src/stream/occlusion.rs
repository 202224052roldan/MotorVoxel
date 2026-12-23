//! ADR-007 (O2): volumen de oclusión de las luces móviles, mantenido por el streamer.
//!
//! El streamer es quien sabe cuándo llega una sección, cuándo se edita y cuándo se
//! descarga; aquí solo se traducen esos tres momentos a escrituras del volumen y, una vez
//! por frame, se recentra en la cámara y se sube lo que cambió. Sin `--light-occlusion`
//! `occlusion` es `None` y nada de esto se ejecuta.
//!
//! Los costes se calculan en el hilo principal (`section_costs`, ~0,04 ms por sección
//! mixta): solo entran las secciones que caen dentro del volumen de 128×64×128, como mucho
//! dos por columna en vertical. El agua simulada de F9 (`--water`) no está en `Section` y no
//! se refleja en el volumen; el agua generada sí.

use std::time::Instant;

use vx_core::sky::section_costs;
use vx_jobs::Coord3;
use vx_render::occlusion::{OcclusionVolume, SECTION};
use vx_render::{RenderBackend, RenderError};

use super::Streamer;

/// Estado del volumen de oclusión en el streamer.
pub(crate) struct OcclusionState {
    volume: OcclusionVolume,
    /// `false` hasta el primer `sync`: el volumen se crea donde está la cámara y se rellena
    /// entero con lo que ya esté cargado.
    primed: bool,
    stats: OcclusionStreamStats,
}

/// Contadores acumulados del volumen (para el log y la medición de O3).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OcclusionStreamStats {
    /// Secciones escritas en el volumen (llegada, edición, recentrado).
    pub sections_written: u64,
    /// Tiempo de CPU en costes y escritura, en µs.
    pub cpu_us: u64,
    /// Bytes subidos a la GPU (cajas y origen).
    pub uploaded_bytes: u64,
}

impl Streamer {
    /// Activa la oclusión de luces. El backend debe haberse creado con la ruta de oclusión.
    pub fn enable_light_occlusion(&mut self) {
        if self.occlusion.is_none() {
            self.occlusion = Some(OcclusionState {
                volume: OcclusionVolume::new([0, 0, 0]),
                primed: false,
                stats: OcclusionStreamStats::default(),
            });
        }
    }

    /// Contadores del volumen (cero sin oclusión).
    pub fn occlusion_stats(&self) -> OcclusionStreamStats {
        self.occlusion
            .as_ref()
            .map_or_else(OcclusionStreamStats::default, |state| state.stats)
    }

    /// Recentra el volumen en la cámara, rellena lo que entra y sube lo que cambió.
    /// Se llama una vez por frame, después de [`Streamer::update`].
    pub fn sync_light_occlusion(
        &mut self,
        backend: &mut dyn RenderBackend,
        eye: [f32; 3],
    ) -> Result<(), RenderError> {
        let Some(state) = self.occlusion.as_mut() else {
            return Ok(());
        };
        let center = eye.map(|v| v.floor() as i32);
        let entering = if state.primed {
            state.volume.recenter(center)
        } else {
            state.volume = OcclusionVolume::new(center);
            state.primed = true;
            state.volume.sections()
        };
        for coord in entering {
            self.occlusion_section_changed(coord);
        }
        if let Some(state) = self.occlusion.as_mut() {
            let bytes = backend.upload_light_occlusion(&mut state.volume)?;
            state.stats.uploaded_bytes = state.stats.uploaded_bytes.saturating_add(bytes);
        }
        Ok(())
    }

    /// Una sección cambió (llegó o se editó): se reescribe si cae dentro del volumen.
    pub(super) fn occlusion_section_changed(&mut self, coord: Coord3) {
        let Some(state) = self.occlusion.as_mut() else {
            return;
        };
        if !state.primed || !state.volume.contains(coord.map(|v| v * SECTION)) {
            return;
        }
        let Some(section) = self.loaded.get(&coord) else {
            return;
        };
        let started = Instant::now();
        let shapes = self.edits.snapshot(coord);
        let costs = section_costs(section, shapes.as_deref());
        if state.volume.write_section(coord, &costs).is_ok() {
            state.stats.sections_written += 1;
        }
        state.stats.cpu_us = state
            .stats
            .cpu_us
            .saturating_add(started.elapsed().as_micros() as u64);
    }

    /// Una sección se descargó: su zona del volumen vuelve a 0 (sin oclusión, nunca datos
    /// viejos).
    pub(super) fn occlusion_section_unloaded(&mut self, coord: Coord3) {
        let Some(state) = self.occlusion.as_mut() else {
            return;
        };
        if state.primed && state.volume.contains(coord.map(|v| v * SECTION)) {
            let zeros = vec![0u8; (SECTION * SECTION * SECTION) as usize];
            let _ = state.volume.write_section(coord, &zeros);
        }
    }
}

#[cfg(test)]
mod tests;
