//! F8-P4.4: medición pasiva de la materialización de columnas.
//!
//! Una columna «se materializa» desde que el streamer **la pide** y entra en el radio
//! mallable hasta que **toda su ventana residente** está mallada y subida a la GPU. El
//! camino real es: generar → instalar formas → aplicar el registro guardado → leer su
//! `last_tick` → mallar y subir. Este módulo solo **mide** ese camino: no cambia qué se
//! despacha ni cuándo.
//!
//! El arranque no es la entrada en el `target`: el objetivo llega a `radio + 2` y su anillo
//! exterior se carga como prefetch pero **no se malla** (le faltan vecinas). Medir desde
//! ahí incluiría el tiempo que tarda la cámara en acercarse, que no es materialización.
//!
//! Las muestras se separan en dos clases (columnas con ediciones guardadas y columnas
//! nuevas) y en cuatro tramos: espera a la región, generación, luz y malla. El tiempo se
//! da en ticks de juego (50 ms) y en milisegundos. Los ticks salen del hilo `vx-sim`
//! cuando existe; si no, de un [`Pacer`] de reserva que avanza el hilo principal (la misma
//! pieza de F8-P2: estado entero, sin `f32` acumulado ni reloj de pared dentro del tick).
//!
//! Los `Instant` de un registro en vuelo son **solo para la medida en ms**: nada de esto
//! lo lee el tick determinista ni decide un resultado.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::time::Instant;

use vx_core::save::store::region_of;
use vx_core::sim::Pacer;
use vx_jobs::{Coord2, Coord3};

use super::Streamer;

/// Muestras que se conservan por clase (anillo fijo, como las métricas de F8-P2).
const MAT_SAMPLES: usize = 4096;

/// Tramos de una materialización, en ticks de juego.
#[derive(Clone, Copy, Debug, Default)]
pub struct MatSpans {
    /// Espera a que la región de la columna esté leída.
    pub region: u64,
    /// Generación de la columna (desde la región hasta la instalación).
    pub generation: u64,
    /// Espera a que la luz de la columna cubra su ventana (0 en la ruta legacy).
    pub light: u64,
    /// Mallado y subida de toda la ventana residente.
    pub mesh: u64,
}

/// Una materialización completada.
#[derive(Clone, Copy, Debug, Default)]
struct MatSample {
    total_ticks: u64,
    total_ms: f64,
    spans: MatSpans,
}

/// Resumen de una clase de columnas para el log `[mat]`.
#[derive(Clone, Copy, Debug, Default)]
pub struct MatSummary {
    pub count: usize,
    pub p50_ticks: u64,
    pub p95_ticks: u64,
    pub max_ticks: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    pub spans_p50: MatSpans,
    pub spans_p95: MatSpans,
}

impl fmt::Display for MatSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "n={} p50 {} p95 {} máx {} ticks | {:.1}/{:.1}/{:.1} ms | tramos p50 {}/{}/{}/{} p95 {}/{}/{}/{}",
            self.count,
            self.p50_ticks,
            self.p95_ticks,
            self.max_ticks,
            self.p50_ms,
            self.p95_ms,
            self.max_ms,
            self.spans_p50.region,
            self.spans_p50.generation,
            self.spans_p50.light,
            self.spans_p50.mesh,
            self.spans_p95.region,
            self.spans_p95.generation,
            self.spans_p95.light,
            self.spans_p95.mesh
        )
    }
}

/// Resumen completo para el log `[mat]`.
#[derive(Clone, Copy, Debug, Default)]
pub struct MatReport {
    /// Columnas con ediciones guardadas.
    pub saved: MatSummary,
    /// Columnas nuevas (sin ediciones guardadas).
    pub fresh: MatSummary,
    /// Columnas en materialización ahora mismo.
    pub active: usize,
    /// De las anteriores, las que aún esperan a entrar en el radio mallable (prefetch del
    /// margen del objetivo): su reloj todavía no ha empezado.
    pub waiting: usize,
    /// Subidas a la GPU contadas (mallas reales y vacías).
    pub uploads: u64,
    /// De las anteriores, las de secciones de columnas con ediciones guardadas.
    pub saved_uploads: u64,
    /// Invariante de P4.4: subidas de una sección editada **antes** de importar su
    /// registro. Tiene que ser 0; si no, se está viendo el mundo viejo.
    pub old_world_uploads: u64,
    /// F8-P4.6a: columnas materializadas con `column_sleep_ticks > 0` que ejecutaron el
    /// avance en bloque (`columnas_avanzadas` en el log `[mat]`).
    pub advanced_columns: u64,
    /// F8-P4.6a: ticks dormidos recortados acumulados por superar `MAX_DORMANT_TICKS`
    /// (`dormant_recortado_ticks` en el log `[mat]`).
    pub dormant_clipped_ticks: u64,
    /// F8-P4.6a: ticks dormidos efectivamente avanzados en bloque al materializar.
    pub dormant_advanced_ticks: u64,
    /// F8-P4.6a: eventos disparados acumulados durante el avance en bloque.
    pub dormant_events_fired: u64,
}

/// Registro de una columna en materialización.
struct MatRecord {
    /// La columna ya está en el radio mallable: el reloj de la medida corre.
    started: bool,
    entered_tick: u64,
    entered_at: Instant,
    region: Option<(u64, Instant)>,
    loaded: Option<(u64, Instant)>,
    light: Option<(u64, Instant)>,
    uploaded: BTreeSet<i32>,
    saved: bool,
}

impl MatRecord {
    fn new(tick: u64, now: Instant, started: bool) -> Self {
        Self {
            started,
            entered_tick: tick,
            entered_at: now,
            region: None,
            loaded: None,
            light: None,
            uploaded: BTreeSet::new(),
            saved: false,
        }
    }

    /// Arranca el reloj cuando la columna entra en el radio mallable.
    ///
    /// Lo que ya se hizo antes (generación y lectura de la región) fue prefetch del margen
    /// del objetivo: no cuenta como latencia de materialización. Si la columna ya está
    /// cargada, los tramos anteriores se anclan al arranque; si no, la generación que
    /// quede sí se mide.
    fn start(&mut self, tick: u64, now: Instant) {
        self.started = true;
        self.entered_tick = tick;
        self.entered_at = now;
        self.region = Some((tick, now));
        self.loaded = self.loaded.map(|_| (tick, now));
        self.light = None;
    }

    /// Cierra la muestra. Los tramos que falten se anclan al anterior para que la suma
    /// siga siendo el total (nunca se inventa tiempo negativo).
    fn sample(&self, tick: u64, now: Instant) -> MatSample {
        let region = self.region.unwrap_or((self.entered_tick, self.entered_at));
        let loaded = self.loaded.unwrap_or(region);
        let light = self.light.unwrap_or(loaded);
        MatSample {
            total_ticks: tick.saturating_sub(self.entered_tick),
            total_ms: now.saturating_duration_since(self.entered_at).as_secs_f64() * 1000.0,
            spans: MatSpans {
                region: region.0.saturating_sub(self.entered_tick),
                generation: loaded.0.saturating_sub(region.0),
                light: light.0.saturating_sub(loaded.0),
                mesh: tick.saturating_sub(light.0),
            },
        }
    }
}

/// Estado de la medición (vacío si no hay columnas en vuelo ni muestras).
#[derive(Default)]
pub(super) struct MatStats {
    active: BTreeMap<Coord2, MatRecord>,
    saved: VecDeque<MatSample>,
    fresh: VecDeque<MatSample>,
    uploads: u64,
    saved_uploads: u64,
    old_world_uploads: u64,
    advanced_columns: u64,
    dormant_clipped_ticks: u64,
    dormant_advanced_ticks: u64,
    dormant_events_fired: u64,
}

impl MatStats {
    fn push(&mut self, sample: MatSample, saved: bool) {
        let ring = if saved {
            &mut self.saved
        } else {
            &mut self.fresh
        };
        if ring.len() == MAT_SAMPLES {
            ring.pop_front();
        }
        ring.push_back(sample);
    }

    fn summary(&self, saved: bool) -> MatSummary {
        let ring = if saved { &self.saved } else { &self.fresh };
        let mut total_ticks: Vec<u64> = ring.iter().map(|sample| sample.total_ticks).collect();
        let mut total_ms: Vec<f64> = ring.iter().map(|sample| sample.total_ms).collect();
        let mut spans: [Vec<u64>; 4] = std::array::from_fn(|_| Vec::with_capacity(ring.len()));
        for sample in ring {
            spans[0].push(sample.spans.region);
            spans[1].push(sample.spans.generation);
            spans[2].push(sample.spans.light);
            spans[3].push(sample.spans.mesh);
        }
        let p50 = |values: &mut Vec<u64>| percentile_u64(values, 0.50);
        let p95 = |values: &mut Vec<u64>| percentile_u64(values, 0.95);
        MatSummary {
            count: ring.len(),
            p50_ticks: p50(&mut total_ticks),
            p95_ticks: p95(&mut total_ticks),
            max_ticks: total_ticks.iter().copied().max().unwrap_or(0),
            p50_ms: percentile_f64(&mut total_ms, 0.50),
            p95_ms: percentile_f64(&mut total_ms, 0.95),
            max_ms: total_ms.iter().copied().fold(0.0, f64::max),
            spans_p50: MatSpans {
                region: p50(&mut spans[0]),
                generation: p50(&mut spans[1]),
                light: p50(&mut spans[2]),
                mesh: p50(&mut spans[3]),
            },
            spans_p95: MatSpans {
                region: p95(&mut spans[0]),
                generation: p95(&mut spans[1]),
                light: p95(&mut spans[2]),
                mesh: p95(&mut spans[3]),
            },
        }
    }
}

/// Percentil de una lista de enteros (la misma definición que las métricas de F8-P2).
fn percentile_u64(values: &mut [u64], p: f64) -> u64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    let index = ((values.len() as f64 * p).ceil() as usize).saturating_sub(1);
    values[index.min(values.len() - 1)]
}

/// Percentil de una lista de milisegundos.
fn percentile_f64(values: &mut [f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    let index = ((values.len() as f64 * p).ceil() as usize).saturating_sub(1);
    values[index.min(values.len() - 1)]
}

/// Reloj de juego de reserva cuando no hay hilo `vx-sim` (solo para `[mat]`).
///
/// Es el [`Pacer`] de F8-P2: estado entero, sin `f32` acumulado. El hilo principal le pasa
/// el «ahora» en microsegundos desde su arranque; el reloj no guarda ningún `Instant`.
pub(super) struct GameClock {
    pacer: Pacer,
    now_us: u64,
}

impl GameClock {
    pub(super) fn new() -> Self {
        Self {
            pacer: Pacer::new(0),
            now_us: 0,
        }
    }

    pub(super) fn set_now_us(&mut self, now_us: u64) {
        self.now_us = now_us;
    }

    /// Avanza el marcapasos con el «ahora» actual y devuelve los ticks ejecutados.
    ///
    /// Lo que no cabe en el tope de catch-up se descarta y se cuenta como atrasado, igual
    /// que en el hilo `vx-sim`: el reloj de juego va más lento, no acumula deuda.
    pub(super) fn advance(&mut self) -> u64 {
        let _ = self.pacer.plan(self.now_us);
        self.pacer.ticks()
    }

    pub(super) fn ticks(&self) -> u64 {
        self.pacer.ticks()
    }
}

impl Streamer {
    /// F8-P4.4: el streamer pide una columna; empieza su materialización.
    ///
    /// Si la columna cae fuera del radio mallable (el anillo de margen del objetivo) el
    /// registro nace **sin arrancar**: se cargará como prefetch y el reloj empezará cuando
    /// la cámara se acerque lo suficiente para mallarla.
    pub(super) fn mat_dispatched(&mut self, col: Coord2) {
        let tick = self.game_tick();
        let now = Instant::now();
        let started = Self::column_distance(col, self.center_col) <= self.meshable_r2();
        self.mat
            .active
            .insert(col, MatRecord::new(tick, now, started));
    }

    /// Radio², en columnas, dentro del cual una columna se puede mallar ya: sus cuatro
    /// vecinas horizontales están en el objetivo (`radio + 2`).
    fn meshable_r2(&self) -> u32 {
        let r = (self.radius + 1).max(0) as u32;
        r.saturating_mul(r)
    }

    /// F8-P4.4: la región de la columna ya está disponible (o no hay guardado).
    pub(super) fn mat_region_ready(&mut self, col: Coord2, saved: bool) {
        let tick = self.game_tick();
        let now = Instant::now();
        if let Some(record) = self.mat.active.get_mut(&col) {
            if record.region.is_none() {
                record.region = Some((tick, now));
            }
            record.saved |= saved;
        }
    }

    /// F8-P4.4 / P4.6a: la columna ya está instalada (generación aplicada y registro importado).
    ///
    /// Avanza en bloque (`vx_core::sim::dormant::advance`) desde el último tick sincronizado
    /// en `dormant_synced` (o, en la primera carga de la sesión, desde `column_last_tick`)
    /// hasta el tick de juego actual, y registra ese tick en `dormant_synced`. Así una recarga
    /// de la misma columna en la sesión solo avanza el tiempo transcurrido desde la carga
    /// anterior, sin tocar `save.loaded_ticks`. Cuando haya simulación despierta (P6),
    /// `dormant_synced` deberá actualizarse también mientras la columna está cargada.
    pub(super) fn mat_loaded(&mut self, col: Coord2) {
        let tick = self.game_tick();
        let now = Instant::now();
        if let Some(record) = self.mat.active.get_mut(&col) {
            if record.loaded.is_none() {
                record.loaded = Some((tick, now));
            }
        }
        if let Some((disk_last, disk_sleep)) =
            self.column_last_tick(col).zip(self.column_sleep_ticks(col))
        {
            let from_tick = self.dormant_synced.get(&col).copied().unwrap_or(disk_last);
            let now_tick = disk_last.saturating_add(disk_sleep).max(from_tick);
            self.dormant_synced.insert(col, now_tick);
            if now_tick > from_tick {
                let report = match self.dormant.get_mut(&col) {
                    Some(system) => {
                        let report = vx_core::sim::dormant::advance(system, from_tick, now_tick);
                        if system.pending_events() > 0 {
                            self.dormant_dirty.insert(col);
                        }
                        report
                    }
                    None => vx_core::sim::dormant::advance(&mut (), from_tick, now_tick),
                };
                self.mat.advanced_columns += 1;
                self.mat.dormant_clipped_ticks += report.clipped_ticks;
                self.mat.dormant_advanced_ticks += report.advanced_ticks;
                self.mat.dormant_events_fired += report.events_fired;
            }
        }
    }

    /// F8-P4.6a/b: instala o reemplaza el sistema de entidades con fecha límite de una columna.
    #[allow(dead_code)]
    pub fn set_column_dormant(
        &mut self,
        col: Coord2,
        system: vx_core::sim::dormant::FurnaceSystem,
    ) {
        self.dormant_synced.remove(&col);
        if system.pending_events() > 0 {
            self.dormant_dirty.insert(col);
        } else {
            self.dormant_dirty.remove(&col);
        }
        self.dormant.insert(col, system);
    }

    /// F8-P4.6a: consulta el sistema de entidades con fecha límite de una columna.
    #[allow(dead_code)]
    pub fn column_dormant(&self, col: Coord2) -> Option<&vx_core::sim::dormant::FurnaceSystem> {
        self.dormant.get(&col)
    }

    /// F8-P4.4: una sección se subió a la GPU (malla real o vacía).
    pub(super) fn mat_note_upload(&mut self, coord: Coord3) {
        let col = [coord[0], coord[2]];
        self.mat.uploads += 1;
        if let Some(record) = self.mat.active.get_mut(&col) {
            record.uploaded.insert(coord[1]);
        }
        // Invariante de P4.4: una sección de una columna con ediciones guardadas no se sube
        // antes de importar su registro. El contador debe quedarse en 0; si no, hay una
        // fuga del mundo viejo y el log lo dice.
        if let Some(save) = &self.save {
            if save.has_saved_column(col) {
                self.mat.saved_uploads += 1;
                if !save.is_imported(col) {
                    self.mat.old_world_uploads += 1;
                }
            }
        }
    }

    /// F8-P4.4: la columna se descargó antes de completar su materialización.
    pub(super) fn mat_column_unloaded(&mut self, col: Coord2) {
        self.mat.active.remove(&col);
    }

    /// F8-P4.4: cierra las materializaciones que ya tienen toda su ventana residente
    /// mallada y subida.
    pub(super) fn mat_update(&mut self) {
        if self.mat.active.is_empty() {
            return;
        }
        let tick = self.game_tick();
        let now = Instant::now();
        let (lo, hi) = self.resident_span();
        let cols: Vec<Coord2> = self.mat.active.keys().copied().collect();
        for col in cols {
            // La columna acaba de entrar en el radio mallable: arranca su reloj.
            let started = self
                .mat
                .active
                .get(&col)
                .is_some_and(|record| record.started);
            if !started {
                if Self::column_distance(col, self.center_col) > self.meshable_r2() {
                    continue;
                }
                if let Some(record) = self.mat.active.get_mut(&col) {
                    record.start(tick, now);
                }
            }
            let Some((loaded, light_done, uploaded)) = self.mat.active.get(&col).map(|record| {
                (
                    record.loaded.is_some(),
                    record.light.is_some(),
                    (lo..=hi).all(|sy| record.uploaded.contains(&sy)),
                )
            }) else {
                continue;
            };
            if !loaded {
                // Una región no disponible deja la columna sin materializar a propósito: no
                // es una materialización en curso y no debe quedarse en el contador.
                if self
                    .save
                    .as_ref()
                    .is_some_and(|save| save.is_unavailable(region_of(col)))
                {
                    self.mat.active.remove(&col);
                }
                continue;
            }
            if !light_done {
                if self.lit && !self.light_covers(col) {
                    continue;
                }
                if let Some(record) = self.mat.active.get_mut(&col) {
                    record.light = Some((tick, now));
                }
            }
            if uploaded {
                if let Some(record) = self.mat.active.remove(&col) {
                    let sample = record.sample(tick, now);
                    self.mat.push(sample, record.saved);
                }
            }
        }
    }

    /// F8-P4.4: resumen de la materialización para el log `[mat]`.
    pub fn mat_report(&self) -> MatReport {
        MatReport {
            saved: self.mat.summary(true),
            fresh: self.mat.summary(false),
            active: self.mat.active.len(),
            waiting: self
                .mat
                .active
                .values()
                .filter(|record| !record.started)
                .count(),
            uploads: self.mat.uploads,
            saved_uploads: self.mat.saved_uploads,
            old_world_uploads: self.mat.old_world_uploads,
            advanced_columns: self.mat.advanced_columns,
            dormant_clipped_ticks: self.mat.dormant_clipped_ticks,
            dormant_advanced_ticks: self.mat.dormant_advanced_ticks,
            dormant_events_fired: self.mat.dormant_events_fired,
        }
    }

    /// F8-P4.4: tick de juego actual. Sale del hilo `vx-sim` cuando existe; si no, del
    /// [`Pacer`] de reserva que avanza el hilo principal.
    pub fn game_tick(&self) -> u64 {
        match &self.sim {
            Some(host) => host.last_tick(),
            None => self.game_clock.ticks(),
        }
    }

    /// La fase del frente y el viento sobreviven al cierre de una partida.
    /// Solo el dibujo interpola la fracción entre dos ticks de simulación.
    pub(crate) fn weather_clock(&self) -> (u64, f32) {
        use vx_core::sim::{alpha_from_deadline, TICK_US};
        let tick = self
            .save_epoch()
            .unwrap_or_default()
            .saturating_add(self.game_tick());
        let alpha = match &self.sim {
            Some(host) => host.alpha(),
            None => alpha_from_deadline(
                self.game_clock.now_us,
                self.game_clock
                    .pacer
                    .next_deadline_us()
                    .saturating_sub(TICK_US),
            ),
        };
        (tick, alpha)
    }

    /// F8-P4.4: «ahora» del hilo principal (µs desde su arranque) para el reloj de reserva.
    ///
    /// Solo se usa cuando no hay hilo `vx-sim`; el estado guarda el [`Pacer`] (enteros), no
    /// el instante.
    pub fn set_game_elapsed_us(&mut self, now_us: u64) {
        self.game_clock.set_now_us(now_us);
    }
}
