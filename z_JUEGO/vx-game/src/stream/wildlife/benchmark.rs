//! F10.8. Carga reproducible con los perfiles del juego y terreno residente, sin guardado.
use super::{
    animal_body, location, population, Animal, Bodies, Life, Pasture, Population, Profile,
    Wildlife, B,
};
use crate::stream::{
    profiles,
    simulation::{SimulationCommand, SimulationOutput},
    Streamer,
};
use std::sync::Arc;
use vx_core::sim::behavior::distance_sq;
use vx_render::StatsWindow;

const WARMUP: usize = 120;
const TICKS: usize = 160;

#[derive(Clone)]
pub(super) struct Trial {
    target: usize,
    species: [Arc<Profile>; 3],
    sites: Vec<[i32; 3]>,
    serial: u32,
}

impl Trial {
    pub(super) fn new(target: usize, catalog: &profiles::Catalog) -> Result<Self, String> {
        let get = |name: &str| {
            catalog
                .get(name)
                .filter(|p| p.population.is_some() && p.behavior.is_some())
                .cloned()
                .ok_or_else(|| format!("Falta el perfil con IA y población de {name}"))
        };
        Ok(Self {
            target,
            species: [get("rabbit")?, get("wolf")?, get("lynx")?],
            sites: Vec::new(),
            serial: 0,
        })
    }

    // El ensayo sustituye la natalidad natural por reposición tras cada baja.
    // No se altera el tope de población de las partidas ni se solicitan secciones.
    pub(super) fn fill(
        &mut self,
        bodies: &mut Bodies,
        pasture: &Pasture<'_>,
        player: [i32; 3],
        population: &mut Population,
    ) {
        let plot = location(player);
        if self.sites.is_empty() {
            let [sx, sz] = plot.map(|v| v * 32);
            let top = player[1].div_euclid(B);
            if !pasture.blocks.is_loaded([sx, top - 24, sz]) {
                return;
            }
            for z in sz + 1..sz + 31 {
                for x in sx + 1..sx + 31 {
                    let Some(y) = pasture.highest_surface(x, z, top - 44, top) else {
                        continue;
                    };
                    let feet = [x * B + B / 2, y * B, z * B + B / 2];
                    if distance_sq(player, feet) <= population::NEAR.pow(2)
                        && animal_body(feet, false, self.species[1].model)
                            .is_some_and(|b| bodies.fits(pasture, b))
                    {
                        self.sites.push(feet);
                    }
                }
            }
            if self.sites.is_empty() {
                return;
            }
            self.sites.sort_unstable_by_key(|&[x, _, z]| {
                population::hash(
                    ((x as u64) << 32) ^ u64::from(z as u32) ^ u64::from(population.seed),
                )
            });
        }
        while bodies.active.len() < self.target && self.serial < population::LAST_SERIAL {
            let i = self.serial as usize;
            let profile = self.species[match i % 16 {
                0 if i < self.target => 1,
                8 if i < self.target => 2,
                _ => 0,
            }]
            .clone();
            let feet = self.sites[i % self.sites.len()];
            self.serial += 1;
            let Some(body) =
                animal_body(feet, false, profile.model).and_then(|b| bodies.placed(pasture, b))
            else {
                return;
            };
            // Parte de los cazadores alcanza el umbral de hambre durante la medición.
            let hunt_later = profile.hunt.is_some() && !(i / 8).is_multiple_of(3);
            Animal {
                id: population::prefix(location(feet)) | u64::from(self.serial),
                feet,
                velocity: [0; 3],
                life: Life {
                    age: 497 + ((i / 8) % 3) as u32,
                    health: profile.species.health,
                    young: false,
                    cooldown: 200,
                },
                hunger: if hunt_later {
                    9
                } else if profile.hunt.is_some() {
                    12
                } else {
                    (i % 45) as u8
                },
                subsecond: (i % 20) as u32,
                profile,
            }
            .enter(bodies, population.seed, body);
        }
    }
}

pub(in crate::stream) struct Sample {
    target: usize,
    elapsed: usize,
    ticks: StatsWindow,
    frames: StatsWindow,
    render: StatsWindow,
    active: usize,
    visible: usize,
    captures: usize,
    paths: usize,
    waiting: usize,
    merged: u64,
}

impl Sample {
    pub(in crate::stream) fn record(&mut self, out: &SimulationOutput, ns: u64, merged: u32) {
        self.elapsed += 1;
        if self.elapsed <= WARMUP || self.ticks.len() == TICKS {
            return;
        }
        self.ticks.push(ns as f32 / 1e6);
        self.merged += u64::from(merged);
        self.active = self.active.min(
            out.behaviors
                .iter()
                .filter(|s| s.mind.is_some() && !s.sleeping)
                .count(),
        );
        self.captures += out.behaviors.iter().filter(|s| s.action.strike).count();
        self.paths = self.paths.max(out.wildlife_levels.paths);
        self.waiting = self.waiting.max(out.wildlife_levels.waiting);
    }
}

impl Streamer {
    pub(crate) fn benchmark_wildlife(&mut self, count: usize) -> Result<(), String> {
        let profiles = profiles::load()?;
        let mut state = Wildlife::new(self.world_key().seed(), &profiles);
        state.trial = Some(Box::new(Trial::new(count, &profiles)?));
        let host = self.ensure_sim()?;
        if !host.send(SimulationCommand::Wildlife(Box::new(state))) {
            return Err("Simulación no disponible".into());
        }
        host.wildlife.enabled = true;
        host.wildlife.sample = Some(Box::new(Sample {
            target: count,
            elapsed: 0,
            ticks: StatsWindow::new(TICKS),
            frames: StatsWindow::new(16384),
            render: StatsWindow::new(16384),
            active: usize::MAX,
            visible: usize::MAX,
            captures: 0,
            paths: 0,
            waiting: 0,
            merged: 0,
        }));
        Ok(())
    }

    pub(crate) fn benchmark_frame(&mut self, frame_ms: f32, render_ms: f32) -> bool {
        let Some(host) = self.sim.as_mut() else {
            return false;
        };
        let Some(s) = &mut host.wildlife.sample else {
            return false;
        };
        if s.ticks.is_empty() {
            return false;
        }
        s.frames.push(frame_ms);
        s.render.push(render_ms);
        s.visible = s.visible.min(host.rabbits.visible_count());
        if s.ticks.len() < TICKS {
            return false;
        }
        let stats = |w: &StatsWindow| {
            format!(
                "{:.4}/{:.4}/{:.4}/{:.4}",
                w.percentile(0.50),
                w.percentile(0.95),
                w.percentile(0.99),
                w.percentile(1.0)
            )
        };
        let l = host.wildlife.levels;
        println!("[bench-fauna] n={} activos_min={} visibles_min={} L1={} L2={} grupos={} L3={} capturas={} rutas_max={} cola_max={} ticks={} fusionados={} frames={} fps={:.2} ms_p50/p95/p99/max tick={} frame={} render={}",
            s.target,s.active,s.visible,l.individuals,l.grouped,l.cohorts,l.resting,s.captures,s.paths,s.waiting,s.ticks.len(),s.merged,s.frames.len(),1000./s.frames.mean(),stats(&s.ticks),stats(&s.frames),stats(&s.render));
        true
    }
}
