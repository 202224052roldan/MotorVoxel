//! Preparación y publicación de snapshots CPU del horizonte en el pool compartido.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use vx_core::gen::{HydroLayer, WorldKind};
use vx_mesh::horizon::{
    layout, HorizonConfig, LayoutError, Leaf, Pass, RawTile, Resolution, TileKey, TileMesh,
    CAMERA_GUARD,
};

use crate::{FailTag, Job, JobResult, JobSystem};

/// Petición de una hoja, sellada con la época del snapshot que la necesita.
#[derive(Debug)]
pub struct HorizonWork {
    pub(crate) leaf: Leaf,
    pub(crate) resolution: Resolution,
    pub(crate) epoch: u64,
}

impl HorizonWork {
    pub(crate) fn run(
        self,
        kind: WorldKind,
        seed: u32,
        hydro: Option<&dyn HydroLayer>,
        epoch: &AtomicU64,
    ) -> Option<TileMesh> {
        let cancelled = || epoch.load(Ordering::Relaxed) != self.epoch;
        let raw =
            RawTile::sample_with(self.leaf.key, self.resolution, kind, seed, hydro, cancelled)?;
        let mesh = raw.stitch(self.leaf.edges);
        (!cancelled()).then_some(mesh)
    }
}

/// Trabajo realizado para preparar una publicación.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BuildStats {
    /// Hojas nuevas que necesitaron muestreo.
    pub generated: usize,
    /// Hojas reutilizadas cuya máscara cambió.
    pub restitched: usize,
}

/// Una partición completa e inmutable. Los clones comparten el contenido de las hojas.
#[derive(Clone, Debug)]
pub struct HorizonSnapshot {
    epoch: u64,
    pass: Pass,
    target: Target,
    tiles: BTreeMap<TileKey, Arc<TileMesh>>,
    stats: BuildStats,
}

impl HorizonSnapshot {
    /// Época de la petición publicada.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Pasada del bootstrap o partición definitiva.
    pub fn pass(&self) -> Pass {
        self.pass
    }

    /// Centro X/Z en bloques de esta publicación.
    pub fn center(&self) -> [f64; 2] {
        self.target.center
    }

    /// Hojas listas para consumir, en orden estable.
    pub fn tiles(&self) -> impl ExactSizeIterator<Item = (TileKey, &TileMesh)> {
        self.tiles.iter().map(|(&key, mesh)| (key, mesh.as_ref()))
    }

    /// Cantidad de hojas generadas o re-stitcheadas en la preparación.
    pub fn stats(&self) -> BuildStats {
        self.stats
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Target {
    config: HorizonConfig,
    center: [f64; 2],
}

struct Stage {
    target: Target,
    leaves: Vec<Leaf>,
    refinement: Option<Vec<Leaf>>,
    waiting: VecDeque<Leaf>,
    tiles: BTreeMap<TileKey, Arc<TileMesh>>,
    stats: BuildStats,
}

impl Stage {
    fn new(
        target: Target,
        leaves: Vec<Leaf>,
        refinement: Option<Vec<Leaf>>,
        active: Option<&HorizonSnapshot>,
        previous: Option<&Self>,
    ) -> Self {
        let mut stage = Self {
            target,
            leaves,
            refinement,
            waiting: VecDeque::new(),
            tiles: BTreeMap::new(),
            stats: BuildStats::default(),
        };
        for &leaf in &stage.leaves {
            let cached = [active.map(|s| &s.tiles), previous.map(|s| &s.tiles)]
                .into_iter()
                .flatten()
                .filter_map(|tiles| tiles.get(&leaf.key))
                .find(|mesh| mesh.raw().resolution() == target.config.resolution);
            if let Some(mesh) = cached {
                let mesh = if mesh.edges() == leaf.edges {
                    Arc::clone(mesh)
                } else {
                    stage.stats.restitched += 1;
                    Arc::new(mesh.raw().stitch(leaf.edges))
                };
                stage.tiles.insert(leaf.key, mesh);
            } else {
                stage.waiting.push_back(leaf);
            }
        }
        stage
    }

    fn leaf(&self, key: TileKey) -> Option<Leaf> {
        self.leaves
            .binary_search_by_key(&key, |leaf| leaf.key)
            .ok()
            .map(|i| self.leaves[i])
    }
}

/// Coordina un horizonte por pool, desde el hilo que consume resultados.
/// El consumidor dirige cada resultado de horizonte a este coordinador y llama a pump
/// para llenar el cupo bulk disponible y publicar las pasadas completas.
pub struct HorizonBuilder<'a> {
    jobs: Option<&'a JobSystem>,
    clock: Arc<AtomicU64>,
    epoch: u64,
    active: Option<HorizonSnapshot>,
    stage: Option<Stage>,
}

impl<'a> HorizonBuilder<'a> {
    /// Vincula la caché a la semilla y al generador fijos del pool.
    pub fn new(jobs: &'a JobSystem) -> Self {
        Self {
            jobs: Some(jobs),
            clock: Arc::clone(&jobs.horizon_epoch),
            epoch: 0,
            active: None,
            stage: None,
        }
    }

    /// Mantiene el estado en el mismo dueño que el pool, sin tomarlo prestado.
    pub fn detached(jobs: &JobSystem) -> HorizonBuilder<'static> {
        HorizonBuilder {
            jobs: None,
            clock: Arc::clone(&jobs.horizon_epoch),
            epoch: 0,
            active: None,
            stage: None,
        }
    }

    /// Prepara una nueva vista. Si la partición pendiente sigue siendo válida, conserva
    /// sus trabajos en vuelo. Si cambia, invalida la época y reutiliza las muestras listas.
    ///
    /// # Errors
    ///
    /// Devuelve un error de layout sin modificar la petición en curso.
    pub fn request(&mut self, center: [f64; 2], config: HorizonConfig) -> Result<(), LayoutError> {
        let target = Target { center, config };
        if self.stage.as_ref().map(|s| s.target).or_else(|| {
            self.active
                .as_ref()
                .filter(|s| s.pass == Pass::Fine)
                .map(|s| s.target)
        }) == Some(target)
        {
            return Ok(());
        }

        let bootstrap = config.outer != 0
            && self.active.as_ref().is_none_or(|s| {
                s.target.config.outer == 0
                    || s.target.config.resolution != config.resolution
                    || (0..2).any(|i| (center[i] - s.center()[i]).abs() > f64::from(CAMERA_GUARD))
            });
        let pass = if bootstrap { Pass::Coarse } else { Pass::Fine };
        let leaves = layout(center, config, pass)?;
        let same_stage = self.stage.as_mut().filter(|stage| {
            stage.target.config.resolution == config.resolution
                && stage.leaves == leaves
                && stage.refinement.is_some() == bootstrap
        });
        if same_stage.is_none() {
            self.epoch = self.clock.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        }
        let refinement = bootstrap
            .then(|| layout(center, config, Pass::Fine))
            .transpose()?;
        if let Some(stage) = same_stage {
            stage.target = target;
            stage.refinement = refinement;
            return Ok(());
        }
        self.stage = Some(Stage::new(
            target,
            leaves,
            refinement,
            self.active.as_ref(),
            self.stage.as_ref(),
        ));
        Ok(())
    }

    /// Cancela lo pendiente y conserva la última publicación completa.
    pub fn cancel(&mut self) {
        if self.stage.take().is_some() {
            self.epoch = self.clock.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        }
    }

    /// Último snapshot completo. Sigue disponible mientras haya trabajo pendiente.
    pub fn snapshot(&self) -> Option<&HorizonSnapshot> {
        self.active.as_ref()
    }

    /// Época solicitada y cantidad de teselas aún sin resultado en la pasada en curso.
    pub fn progress(&self) -> (u64, usize) {
        let pending = self
            .stage
            .as_ref()
            .map_or(0, |stage| stage.leaves.len() - stage.tiles.len());
        (self.epoch, pending)
    }

    /// Acepta un resultado del pool. Las épocas antiguas se descartan incluso si el
    /// worker terminó antes de observar la cancelación.
    pub fn accept(&mut self, result: JobResult) -> bool {
        let Some(stage) = self.stage.as_mut() else {
            return false;
        };
        match result {
            JobResult::HorizonMeshed {
                epoch,
                mesh: Some(mesh),
                ..
            } if epoch == self.epoch => {
                let key = mesh.raw().key();
                if stage
                    .leaf(key)
                    .is_some_and(|leaf| leaf.edges == mesh.edges())
                    && mesh.raw().resolution() == stage.target.config.resolution
                    && stage.tiles.insert(key, mesh).is_none()
                {
                    stage.stats.generated += 1;
                    return true;
                }
            }
            JobResult::Failed {
                tag: FailTag::Horizon { key, epoch },
                ..
            } if epoch == self.epoch => {
                if let Some(leaf) = stage.leaf(key) {
                    stage.waiting.push_back(leaf);
                }
            }
            _ => {}
        }
        false
    }

    /// Despacha hojas pendientes y devuelve solo una publicación nueva por llamada.
    pub fn pump(&mut self) -> Option<&HorizonSnapshot> {
        self.pump_with_budget(self.jobs?, usize::MAX)
    }

    /// Limita los despachos de este frame sin impedir publicar una pasada lista.
    pub fn pump_with_budget(&mut self, jobs: &JobSystem, limit: usize) -> Option<&HorizonSnapshot> {
        if !Arc::ptr_eq(&jobs.horizon_epoch, &self.clock) {
            return None;
        }
        let stage = self.stage.as_mut()?;
        for _ in 0..limit {
            let Some(&leaf) = stage.waiting.front() else {
                break;
            };
            if !jobs.submit(Job::HorizonMesh {
                priority: u32::MAX,
                work: HorizonWork {
                    leaf,
                    resolution: stage.target.config.resolution,
                    epoch: self.epoch,
                },
            }) {
                break;
            }
            stage.waiting.pop_front();
        }
        if stage.tiles.len() != stage.leaves.len() {
            return None;
        }
        let stage = self.stage.take()?;
        let pass = if stage.refinement.is_some() {
            Pass::Coarse
        } else {
            Pass::Fine
        };
        self.active = Some(HorizonSnapshot {
            epoch: self.epoch,
            pass,
            target: stage.target,
            tiles: stage.tiles,
            stats: stage.stats,
        });
        self.stage = stage
            .refinement
            .map(|fine| Stage::new(stage.target, fine, None, self.active.as_ref(), None));
        self.active.as_ref()
    }
}

impl Drop for HorizonBuilder<'_> {
    fn drop(&mut self) {
        self.cancel();
    }
}
