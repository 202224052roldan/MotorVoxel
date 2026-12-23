//! F8-P5.4: un planificador y un cupo para todos los consumidores de malla.
//!
//! `pending_mesh`/`mesh_ready` son el índice de terreno (incluida su espera por luz).
//! `water_keys`/`water_ready` son el índice del mismo espacio de secciones para agua.
//! El mínimo de ambos índices es una única entrada lógica: sus causas se fusionan antes
//! de gastar cupo. Así no se recorre toda la cola por frame ni se duplica una sección.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Instant;

use super::water::WaterAttempt;
use super::{Coord3, MeshAttempt, RenderBackend, Streamer, MESH_SCAN_SLACK};

/// Secciones triviales que se pueden resolver por frame fuera del cupo de despacho.
///
/// Resolver una trivial no prepara trabajo ni ocupa un worker: sube una sección vacía
/// (unos microsegundos). Antes gastaba uno de los huecos del cupo (`--dispatch`) igual que
/// una malla real; en los mundos verticales la mitad de las secciones son aire o roca maciza,
/// así que el cupo se iba en ellas y los workers esperaban. Este tope y el reloj del frame
/// acotan lo que se resuelve, no el cupo.
pub(super) const TRIVIAL_PER_FRAME: usize = 64;

pub(super) type MeshKey = (u64, i32, i32, i32);

#[derive(Default)]
pub(super) struct RemeshState {
    pub(super) urgent: BTreeSet<Coord3>,
    pub(super) light_edits: BTreeSet<[i32; 2]>,
    pub(super) again: BTreeSet<Coord3>,
    uploaded: BTreeSet<Coord3>,
    water_keys: BTreeMap<Coord3, MeshKey>,
    water_ready: BTreeSet<MeshKey>,
    /// Centro y vista con los que están calculadas las claves de agua.
    water_order: Option<([i32; 2], Option<super::view::ViewOrder>)>,
    edits: BTreeMap<Coord3, (u64, Instant)>,
    latency: VecDeque<(u64, f64)>,
    frame: u64,
    seen: BTreeSet<Coord3>,
    examined: usize,
    /// Triviales resueltas en este frame (no cuentan en `metrics.dispatched`).
    trivial_done: usize,
    metrics: MeshStats,
}

/// Contadores del último frame; las latencias cubren las últimas 4096 secciones editadas.
#[derive(Clone, Copy, Debug, Default)]
pub struct MeshStats {
    pub budget: usize,
    pub dispatched: usize,
    pub max_dispatched: usize,
    pub totals: [u64; 4],
    /// Edición y su luz, anillo cercano nuevo, agua, resto (causa de mayor prioridad).
    pub sources: [usize; 4],
    pub pending: usize,
    /// Secciones triviales resueltas en el último frame, fuera del cupo.
    pub trivial: usize,
    pub duplicates: u64,
    pub latency_samples: usize,
    pub frames_p50: u64,
    pub frames_p95: u64,
    pub ms_p50: f64,
    pub ms_p95: f64,
}

impl RemeshState {
    pub(super) fn begin_frame(&mut self, budget: usize) {
        self.frame += 1;
        self.seen.clear();
        self.examined = 0;
        self.trivial_done = 0;
        self.metrics.trivial = 0;
        self.metrics.budget = budget;
        self.metrics.dispatched = 0;
        self.metrics.sources = [0; 4];
    }

    fn remove_water(&mut self, coord: Coord3) {
        if let Some(key) = self.water_keys.remove(&coord) {
            self.water_ready.remove(&key);
        }
    }
}

impl Streamer {
    pub fn mesh_stats(&self) -> MeshStats {
        let mut stats = self.remesh.metrics;
        let mut frames: Vec<u64> = self.remesh.latency.iter().map(|v| v.0).collect();
        let mut ms: Vec<f64> = self.remesh.latency.iter().map(|v| v.1).collect();
        frames.sort_unstable();
        ms.sort_by(f64::total_cmp);
        stats.latency_samples = frames.len();
        if !frames.is_empty() {
            let at = |percent: usize| (frames.len() * percent).div_ceil(100) - 1;
            stats.frames_p50 = frames[at(50)];
            stats.frames_p95 = frames[at(95)];
            stats.ms_p50 = ms[at(50)];
            stats.ms_p95 = ms[at(95)];
        }
        stats
    }

    pub(super) fn remesh_key(&self, coord: Coord3, water: bool) -> MeshKey {
        let distance = Self::column_distance([coord[0], coord[2]], self.center_col);
        let rank = self.section_rank(coord);
        let class = if self.remesh.urgent.contains(&coord) {
            0u64
        } else if distance <= 4 && !self.remesh.uploaded.contains(&coord) {
            1
        } else if water {
            2
        } else {
            3
        };
        (
            (class << 32) | u64::from(rank),
            coord[0],
            coord[1],
            coord[2],
        )
    }

    pub(super) fn prioritize_mesh(&mut self, coord: Coord3) {
        if !self.loaded.contains_key(&coord) || !self.in_resident(coord) {
            return;
        }
        let old = self.mesh_key(coord);
        self.mesh_ready.remove(&old);
        self.remesh.urgent.insert(coord);
        if self.pending_mesh.contains(&coord) && !self.mesh_waiting.contains(&coord) {
            self.mesh_ready.insert(self.mesh_key(coord));
        }
        self.rekey_water(coord);
    }

    pub(super) fn prioritize_light_columns(&mut self, col: [i32; 2]) {
        for dx in -1..=1 {
            for dz in -1..=1 {
                let (Some(x), Some(z)) = (col[0].checked_add(dx), col[1].checked_add(dz)) else {
                    continue;
                };
                if self.loaded_cols.contains(&[x, z]) {
                    self.remesh.light_edits.insert([x, z]);
                }
            }
        }
    }

    pub(super) fn note_mesh_edit(&mut self, coord: Coord3) {
        if !self.loaded.contains_key(&coord) || !self.in_resident(coord) {
            return;
        }
        self.remesh
            .edits
            .entry(coord)
            .or_insert((self.remesh.frame, Instant::now()));
        self.prioritize_mesh(coord);
    }

    pub(super) fn remesh_uploaded(&mut self, coord: Coord3) {
        self.mesh_ready.remove(&self.mesh_key(coord));
        self.remesh.uploaded.insert(coord);
        self.remesh.urgent.remove(&coord);
        if self.pending_mesh.contains(&coord) && !self.mesh_waiting.contains(&coord) {
            self.mesh_ready.insert(self.mesh_key(coord));
        }
        self.rekey_water(coord);
        if let Some((frame, start)) = self.remesh.edits.remove(&coord) {
            if self.remesh.latency.len() == 4096 {
                self.remesh.latency.pop_front();
            }
            self.remesh.latency.push_back((
                self.remesh.frame - frame,
                start.elapsed().as_secs_f64() * 1000.0,
            ));
        }
    }

    /// Legacy no lleva identidad de petición en el resultado: conserva su slot al
    /// descargar hasta recibirlo. Así un resultado/fallo viejo nunca libera otro nuevo
    /// de la misma coordenada. Lit sí puede cancelar por su identidad monótona.
    pub(super) fn cancel_mesh_slot(&mut self, coord: Coord3) {
        if !self.lit {
            return;
        }
        if let Some(request) = self.mesh_inflight.remove(&coord) {
            let _ = self.take_x1_sent_transition(request);
        }
    }

    pub(super) fn finish_legacy_slot(&mut self, coord: Coord3, version: u64) {
        if self.mesh_inflight.get(&coord) == Some(&0) {
            self.mesh_inflight.remove(&coord);
            if self.versions.get(&[coord[0], coord[2]]).copied() != Some(version) {
                self.remesh.again.remove(&coord);
                self.queue_mesh(coord);
            }
        }
    }

    pub(super) fn forget_remesh(&mut self, coord: Coord3) {
        self.remesh.remove_water(coord);
        self.remesh.uploaded.remove(&coord);
        self.remesh.urgent.remove(&coord);
        self.remesh.again.remove(&coord);
        self.remesh.edits.remove(&coord);
        self.uploaded_ao.remove(&coord);
    }

    fn rekey_water(&mut self, coord: Coord3) {
        if self.remesh.water_keys.contains_key(&coord) {
            self.remesh.remove_water(coord);
            let key = self.remesh_key(coord, true);
            self.remesh.water_keys.insert(coord, key);
            self.remesh.water_ready.insert(key);
        }
    }

    pub(super) fn prepare_water_meshes(&mut self) {
        let order = (self.center_col, self.order_view);
        if self.remesh.water_order != Some(order) {
            let coords: Vec<_> = self.remesh.water_keys.keys().copied().collect();
            for coord in coords {
                self.rekey_water(coord);
            }
            self.remesh.water_order = Some(order);
        }
        let Some(water) = self.water.as_mut() else {
            return;
        };
        let changes = std::mem::take(&mut water.pending);
        for coord in changes {
            self.remesh.remove_water(coord);
            if !self.loaded.contains_key(&coord)
                || !self.in_resident(coord)
                || self.data_only.contains(&[coord[0], coord[2]])
                || (self.lit && self.light.snapshot(coord).is_none())
            {
                // La carga, entrada en ventana o llegada de luz vuelve a avisar.
                continue;
            }
            let key = self.remesh_key(coord, true);
            self.remesh.water_keys.insert(coord, key);
            self.remesh.water_ready.insert(key);
        }
    }

    pub(super) fn collect_results(
        &mut self,
        backend: &mut dyn RenderBackend,
        limit: usize,
        applied: &mut usize,
    ) {
        while *applied < limit {
            if *applied > 0 && self.over_apply_budget() {
                break;
            }
            let Some(result) = self.jobs.try_recv() else {
                break;
            };
            *applied += 1;
            self.stats.jobs_done += 1;
            let kind = result.kind();
            let us = result.elapsed_us();
            let failed = matches!(result, vx_jobs::JobResult::Failed { .. });
            let accepted = self.apply_result(backend, result);
            self.note_job_outcome(kind, failed, accepted, us);
        }
    }

    pub(super) fn dispatch_remeshes(&mut self, backend: &mut dyn RenderBackend, limit: usize) {
        let mut deferred = Vec::new();
        while self.remesh.examined < limit.saturating_add(MESH_SCAN_SLACK) {
            if self.remesh.metrics.dispatched >= limit || limit == 0 {
                break;
            }
            let terrain = self.mesh_ready.first().copied();
            let water = self.remesh.water_ready.first().copied();
            let Some(key) = terrain.into_iter().chain(water).min() else {
                break;
            };
            // La recogida anticipada ya ha reservado tiempo para aplicar resultados.
            // Una edición puede usar el resto del mismo techo de 2 ms; el fondo sigue
            // cediendo el último cuarto. No se añade otro presupuesto temporal.
            let expired = if key.0 >> 32 == 0 {
                self.over_apply_budget()
            } else {
                self.over_budget()
            };
            if (self.remesh.metrics.dispatched > 0 || self.remesh.trivial_done > 0) && expired {
                break;
            }
            let coord = [key.1, key.2, key.3];
            // Si se ensució en vuelo, ambas causas esperan al resultado. La selección se
            // retira solo del índice, conservando la pertenencia hasta el próximo frame.
            // F9-P2: el agua también tiene una sola malla en vuelo por sección.
            if self.mesh_inflight.contains_key(&coord)
                || self.remesh.seen.contains(&coord)
                || (self.lit && self.relight_hold.contains(&coord))
                || (self.remesh.water_keys.contains_key(&coord) && self.water_in_flight(coord))
            {
                self.remesh.examined += 1;
                self.mesh_ready.remove(&self.mesh_key(coord));
                if let Some(water_key) = self.remesh.water_keys.get(&coord) {
                    self.remesh.water_ready.remove(water_key);
                }
                deferred.push(coord);
                continue;
            }
            let terrain_key = self.mesh_key(coord);
            let has_terrain = self.mesh_ready.contains(&terrain_key);
            let has_water = self.remesh.water_keys.contains_key(&coord);
            let trivial = if has_terrain {
                self.trivial_rule
                    .then(|| self.trivial_kind(coord))
                    .flatten()
            } else {
                None
            };
            if let (Some(kind), false) = (trivial, has_water) {
                // Una trivial sin agua no lanza trabajo: no gasta cupo ni turno de examen,
                // solo el tope propio y el reloj del frame (comprobado arriba).
                if self.remesh.trivial_done >= TRIVIAL_PER_FRAME {
                    break;
                }
                self.resolve_trivial(backend, coord, kind);
                if !self.remesh.seen.insert(coord) {
                    self.remesh.metrics.duplicates += 1;
                }
                self.remesh.trivial_done += 1;
                self.remesh.metrics.trivial += 1;
                continue;
            }
            self.remesh.examined += 1;
            let mut started = false;
            if has_terrain {
                if let Some(kind) = trivial {
                    // Con agua en la misma sección la entrada lanza el trabajo del agua, que
                    // es el que gasta cupo; la resolución vacía va con ella.
                    self.resolve_trivial(backend, coord, kind);
                    started = true;
                } else if self.jobs.can_accept() {
                    #[cfg(test)]
                    super::bump(&self.probe.mesh_examined);
                    self.mesh_ready.remove(&terrain_key);
                    match self.dispatch_mesh(coord) {
                        MeshAttempt::Started => started = true,
                        MeshAttempt::Waiting => {
                            self.mesh_waiting.insert(coord);
                        }
                        MeshAttempt::Full => {
                            self.mesh_ready.insert(terrain_key);
                        }
                    }
                }
            }
            let mut water_full = false;
            if has_water {
                let water_key = self.remesh.water_keys.get(&coord).copied();
                self.remesh.remove_water(coord);
                if self.loaded.contains_key(&coord)
                    && self.in_resident(coord)
                    && !self.data_only.contains(&[coord[0], coord[2]])
                {
                    // F9-P2: el mallado de agua va a un worker; aquí solo se reúnen `Arc`.
                    match self.water_dispatch_section(coord) {
                        WaterAttempt::Started => started = true,
                        WaterAttempt::Skipped => {}
                        WaterAttempt::Full => {
                            // Sin cupo: la sección conserva su turno para el siguiente frame.
                            if let Some(key) = water_key {
                                self.remesh.water_keys.insert(coord, key);
                                self.remesh.water_ready.insert(key);
                            }
                            water_full = true;
                        }
                    }
                }
            }
            if !started {
                if water_full || self.mesh_ready.contains(&terrain_key) {
                    break;
                }
                continue;
            }
            if !self.remesh.seen.insert(coord) {
                self.remesh.metrics.duplicates += 1;
            }
            #[cfg(test)]
            self.probe.remesh_log.borrow_mut().push((
                self.probe.frame.get(),
                coord,
                (key.0 >> 32) as usize,
            ));
            self.remesh.metrics.dispatched += 1;
            self.remesh.metrics.sources[(key.0 >> 32) as usize] += 1;
            self.remesh.metrics.totals[(key.0 >> 32) as usize] += 1;
        }
        for coord in deferred {
            if self.pending_mesh.contains(&coord) && !self.mesh_waiting.contains(&coord) {
                self.mesh_ready.insert(self.mesh_key(coord));
            }
            if let Some(key) = self.remesh.water_keys.get(&coord) {
                self.remesh.water_ready.insert(*key);
            }
        }
    }

    pub(super) fn finish_remesh_frame(&mut self) {
        self.remesh.metrics.max_dispatched = self
            .remesh
            .metrics
            .max_dispatched
            .max(self.remesh.metrics.dispatched);
        let mut extra = self.remesh.again.clone();
        extra.extend(self.remesh.water_keys.keys().copied());
        if let Some(water) = &self.water {
            extra.extend(water.pending.iter().copied());
        }
        self.remesh.metrics.pending = self.pending_mesh.len()
            + extra
                .iter()
                .filter(|coord| !self.pending_mesh.contains(*coord))
                .count();
    }
}
