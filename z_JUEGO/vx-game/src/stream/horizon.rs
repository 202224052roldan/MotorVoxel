//! Publicación por tandas de las particiones completas del pool de streaming.

use std::time::{Duration, Instant};

use vx_jobs::horizon::{HorizonBuilder, HorizonSnapshot};
use vx_mesh::horizon::{HorizonConfig, Pass, Resolution, VisibilityWarning};
use vx_render::horizon::{Depth, Vertex};
use vx_render::{RenderBackend, RenderError};

use super::{Coord2, Streamer};

const MAX_JOBS: usize = 8;
const MAX_UPLOAD_TILES: usize = 32;
const UPLOAD_BUDGET: Duration = Duration::from_micros(650);

type SnapshotId = (u64, Pass);

fn id(snapshot: &HorizonSnapshot) -> SnapshotId {
    (snapshot.epoch(), snapshot.pass())
}

pub(super) struct HorizonStream {
    pub(super) builder: HorizonBuilder<'static>,
    config: HorizonConfig,
    sea_level: i32,
    requested: Option<Coord2>,
    displayed: Option<SnapshotId>,
    upload: Option<HorizonSnapshot>,
    cursor: usize,
    vertices: Vec<Vertex>,
}

impl HorizonStream {
    fn publish_step(&mut self, backend: &mut dyn RenderBackend) -> Result<(), RenderError> {
        let start = Instant::now();
        if self.upload.is_none() {
            let Some(snapshot) = self
                .builder
                .snapshot()
                .filter(|s| Some(id(s)) != self.displayed)
            else {
                return Ok(());
            };
            let leaves = snapshot.tiles().len() as u32;
            if leaves == 0 {
                return Ok(());
            }
            backend.begin_horizon(leaves, self.config.resolution.cells() as u32)?;
            self.cursor = 0;
            self.upload = Some(snapshot.clone());
        }
        let Some(snapshot) = &self.upload else {
            return Ok(());
        };
        for (key, tile) in snapshot.tiles().skip(self.cursor).take(MAX_UPLOAD_TILES) {
            if start.elapsed() >= UPLOAD_BUDGET {
                break;
            }
            self.vertices.clear();
            self.vertices
                .extend(tile.surface_vertices_with_water_weight(self.sea_level).map(
                    |(v, weight)| Vertex {
                        xz: v.xz,
                        height_twice: v.height_twice,
                        normal: v.normal,
                        biome: v.biome | (weight << 5),
                        tile: 0,
                    },
                ));
            backend.upload_horizon_tile(key.origin(), &mut self.vertices)?;
            self.cursor += 1;
        }
        if self.cursor == snapshot.tiles().len() {
            backend.finish_horizon()?;
            self.displayed = Some(id(snapshot));
            self.upload = None;
        }
        Ok(())
    }
}

impl Streamer {
    /// Progreso de CPU y última época y pasada publicadas en GPU.
    pub fn horizon_progress(&self) -> Option<(u64, usize, Option<SnapshotId>)> {
        let horizon = self.horizon.as_ref()?;
        let (epoch, pending) = horizon.builder.progress();
        Some((epoch, pending, horizon.displayed))
    }

    /// Configuración activa del horizonte, o `None` si está apagado.
    pub fn horizon_config(&self) -> Option<HorizonConfig> {
        self.horizon.as_ref().map(|horizon| horizon.config)
    }

    fn horizon_config_for(&self, radius: u32, depth: Depth) -> HorizonConfig {
        let resolution = if depth == Depth::Reverse {
            Resolution::Desktop
        } else {
            Resolution::Laptop
        };
        if self.macro_ring.is_some() {
            let near = (self.radius.max(1) as u32).saturating_mul(vx_core::SEC as u32);
            let (outer_vol, overlap) = self.effective_volumetric_outer_blocks();
            let inner = outer_vol.saturating_sub(overlap);
            HorizonConfig::for_rings(near, inner, radius, resolution)
        } else {
            HorizonConfig::for_detail(self.radius as u32, radius, resolution)
        }
    }

    pub fn enable_horizon(&mut self, radius: u32, depth: Depth, sea_level: i32) {
        let config = self.horizon_config_for(radius, depth);
        if let Some(warning) = config.visibility_warning() {
            eprintln!("[lod] aviso: {warning}");
        }
        self.horizon = Some(Box::new(HorizonStream {
            builder: HorizonBuilder::detached(&self.jobs),
            config,
            sea_level,
            requested: None,
            displayed: None,
            upload: None,
            cursor: 0,
            vertices: Vec::new(),
        }));
    }

    /// Cambia el radio exterior del horizonte en caliente (activándolo si estaba apagado) y
    /// programa una nueva petición al pool.
    pub fn set_horizon_radius(
        &mut self,
        radius: u32,
        depth: Depth,
        sea_level: i32,
    ) -> Option<VisibilityWarning> {
        let config = self.horizon_config_for(radius, depth);
        let warning = config.visibility_warning();
        if let Some(horizon) = &mut self.horizon {
            horizon.config = config;
            horizon.sea_level = sea_level;
            horizon.requested = None;
            horizon.displayed = None;
            horizon.upload = None;
        } else {
            self.horizon = Some(Box::new(HorizonStream {
                builder: HorizonBuilder::detached(&self.jobs),
                config,
                sea_level,
                requested: None,
                displayed: None,
                upload: None,
                cursor: 0,
                vertices: Vec::new(),
            }));
        }
        warning
    }

    /// Apaga el horizonte en caliente y descarta su malla en GPU.
    pub fn disable_horizon(&mut self, backend: &mut dyn RenderBackend) -> bool {
        if self.horizon.take().is_some() {
            backend.clear_horizon();
            true
        } else {
            false
        }
    }

    /// Fuerza la reconstrucción del horizonte manteniendo su configuración vigente.
    pub fn reload_horizon(&mut self) -> bool {
        let Some(horizon) = &mut self.horizon else {
            return false;
        };
        horizon.requested = None;
        horizon.displayed = None;
        horizon.upload = None;
        true
    }

    /// Reajusta el hueco interior del horizonte cuando cambian los anillos `×2`/`×4` en caliente.
    pub(super) fn sync_horizon_inner(&mut self) {
        let (outer_vol, overlap) = self.effective_volumetric_outer_blocks();
        let inner = outer_vol.saturating_sub(overlap);
        let Some(horizon) = &mut self.horizon else {
            return;
        };
        if horizon.config.inner != inner {
            horizon.config.inner = inner;
            horizon.requested = None;
        }
    }

    pub(super) fn pump_horizon(&mut self, backend: &mut dyn RenderBackend, limit: usize) {
        let budget = if self.over_budget() {
            0
        } else {
            limit.min(MAX_JOBS)
        };
        let Some(horizon) = &mut self.horizon else {
            return;
        };
        if horizon.requested != Some(self.center_col) {
            let center = self.center_col.map(|c| f64::from(c) * vx_core::SEC as f64);
            if let Err(error) = horizon.builder.request(center, horizon.config) {
                eprintln!("[lod] layout del horizonte: {error}");
                return;
            }
            horizon.requested = Some(self.center_col);
        }
        horizon.builder.pump_with_budget(&self.jobs, budget);
        if let Err(error) = horizon.publish_step(backend) {
            eprintln!("[lod] subida del horizonte: {error}");
            horizon.upload = None;
        }
    }
}

#[cfg(test)]
mod tests;
