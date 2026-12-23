//! F8-P4.3/D-1: persistencia opt-in desde la vista confirmada del espejo del streamer.

use super::*;
use std::collections::VecDeque;
use std::ops::RangeInclusive;
#[cfg(test)]
use std::path::Path;
use std::sync::mpsc::{self, TryRecvError, TrySendError};
use vx_core::boxels::CellChange;
use vx_core::save::capture::{ColumnCapture, ColumnSave};
use vx_core::save::io::{IoRequest, IoResponse, IoWorker};
use vx_core::save::store::{region_of, IoSample, RegionCoord, StoreError};
use vx_core::save::{EditLog, GeneratedCell, WaterSection};
use vx_core::world::WorldKey;
// Los tests de `save/` importan con `use super::*` lo que antes usaba el productor.
#[cfg(test)]
use vx_core::save::{store::ColumnUpdate, SectionBody};
#[cfg(test)]
use vx_core::AIR;

use super::sim::{SimCommand, WaterSnapshot};

const CHECKPOINT: Duration = Duration::from_secs(30);
const MAX_PENDING_COLUMNS: usize = 8;
const MAIN_CACHE_REGIONS: usize = 16;
const CLOSE_FAILURES: u32 = 3;

struct Retry {
    failures: u32,
    close_failures: u32,
    next: Instant,
}

impl Retry {
    fn failed(previous: Option<Self>, closing: bool) -> Self {
        let failures = previous
            .as_ref()
            .map_or(1, |r| r.failures.saturating_add(1));
        let close_failures = previous.as_ref().map_or(0, |r| r.close_failures) + u32::from(closing);
        let seconds = (1u64 << failures.saturating_sub(1).min(4)).min(if closing { 2 } else { 16 });
        Self {
            failures,
            close_failures,
            next: Instant::now() + Duration::from_secs(seconds),
        }
    }
}

/// F8-D1b (entrega 7): petición de captura de las columnas de una región.
///
/// Viaja al hilo de simulación dentro de [`SimulationCommand::CaptureSave`]; la autoridad la
/// responde por `reply` en la fase de entradas del tick.
///
/// [`SimulationCommand::CaptureSave`]: super::simulation::SimulationCommand::CaptureSave
pub(super) struct SaveRequest {
    region: RegionCoord,
    columns: Vec<Coord2>,
    sy: RangeInclusive<i32>,
    reply: mpsc::Sender<SaveCapture>,
}

impl SaveRequest {
    /// Captura las columnas en la autoridad y responde. Solo clona `Arc`.
    pub(super) fn answer(
        &self,
        authority: &super::blocks::BlockAuthority,
        farm: &super::farm::Farm,
        degrade: &super::degrade::ClayDegradation,
    ) {
        let columns = self
            .columns
            .iter()
            .map(|&column| {
                authority
                    .capture_column(column, self.sy.clone())
                    .with_plants(farm.column(column))
                    .with_degradations(degrade.column(column))
            })
            .collect();
        // Sin receptor, el guardado ya se cerró y nadie espera la respuesta.
        let _ = self.reply.send(SaveCapture {
            region: self.region,
            columns,
        });
    }
}

/// Respuesta de la autoridad: las columnas de la región, capturadas en un mismo tick.
pub(super) struct SaveCapture {
    region: RegionCoord,
    columns: Vec<ColumnCapture>,
}

#[cfg(test)]
impl SaveRequest {
    /// Petición armada a mano para los tests de otros módulos del streamer.
    pub(super) fn for_tests(
        region: RegionCoord,
        columns: Vec<Coord2>,
        sy: RangeInclusive<i32>,
        reply: mpsc::Sender<SaveCapture>,
    ) -> Self {
        Self {
            region,
            columns,
            sy,
            reply,
        }
    }
}

#[cfg(test)]
impl SaveCapture {
    /// Columnas capturadas (para los tests de otros módulos del streamer).
    pub(super) fn into_columns(self) -> Vec<ColumnCapture> {
        self.columns
    }
}

/// Región capturada, lista para pedir su escritura al hilo de E/S.
struct CapturedRegion {
    /// Revisión de cada columna en el momento de pedir la captura (para el acuse).
    revisions: Vec<(Coord2, u64)>,
    columns: Vec<ColumnCapture>,
}

/// Plazo para que `vx-sim` responda las capturas pendientes al cerrar la partida.
const CAPTURE_CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) struct SaveState {
    io: IoWorker,
    water: vx_core::water::WaterSaveCache,
    water_pending: bool,
    water_ready: bool,
    water_clock: Option<u32>,
    water_clock_restored: bool,
    water_invalid_reported: bool,

    world: WorldKey,
    regions: BTreeMap<RegionCoord, EditLog>,
    wanted: BTreeSet<RegionCoord>,
    reading: BTreeSet<RegionCoord>,
    /// Columnas cuyo registro ya se importó en esta sesión.
    ///
    /// **Límite declarado**: crece con las columnas distintas importadas (~40 B por
    /// entrada; ~2 MB en una sesión de 30 min a 55 B/s). No se vacía al descargar: una
    /// recarga antes del acuse de escritura reimportaría el registro viejo y pisaría las
    /// ediciones de la sesión. Acotarlo exige actualizar la caché de la región de forma
    /// síncrona al descargar (fuera de P4.4).
    imported: BTreeSet<Coord2>,
    pending: BTreeMap<Coord2, JobResult>,
    dirty: BTreeMap<Coord2, u64>,
    flushing: BTreeSet<RegionCoord>,
    /// Regiones cuya captura se pidió a la autoridad y aún no ha llegado.
    capturing: BTreeMap<RegionCoord, Vec<(Coord2, u64)>>,
    /// Regiones capturadas que esperan hueco en la cola de E/S.
    captured: BTreeMap<RegionCoord, CapturedRegion>,
    capture_tx: mpsc::Sender<SaveCapture>,
    capture_rx: mpsc::Receiver<SaveCapture>,
    writing: BTreeMap<RegionCoord, Vec<(Coord2, u64)>>,
    epoch: u64,
    tick: u64,
    last_checkpoint: Instant,
    error: Option<String>,
    regions_written: u64,
    regions_read: u64,
    bytes_written: u64,
    errors: u64,
    frame_wait_ns: u64,
    samples: VecDeque<f64>,
    unavailable: BTreeMap<RegionCoord, String>,
    retry: BTreeMap<RegionCoord, Retry>,
    pipe_down: bool,
    closing: bool,
    clock_wanted: bool,
    clock_writing: bool,
    clock_target: u64,
    clock_retry: Option<Retry>,
    peak_regions: usize,
    /// F8-P4.4: `last_tick` guardado de cada columna importada (D-8), para el avance en
    /// bloque de P4.6. Solo columnas con registro en disco.
    ///
    /// **Límite declarado**: crece con las columnas distintas importadas en la sesión
    /// (~48 B por entrada en el `BTreeMap`). No se vacía al descargar porque el `last_tick`
    /// se necesita al recargar y la recarga no relee la región (la caché LRU puede haberla
    /// soltado). Para una sesión de 30 min a 55 B/s son ~50 000 columnas ≈ 2,4 MB; P4.6 lo
    /// consumirá y podrá acotarlo con una LRU si hace falta.
    loaded_ticks: BTreeMap<Coord2, u64>,
    /// F8-P4.4: columnas con ediciones guardadas vistas en las regiones leídas. Es la
    /// comprobación del invariante «nunca el mundo viejo» en el juego.
    ///
    /// **Límite declarado**: crece con las columnas distintas importadas (~40 B por
    /// entrada). No se vacía al descargar: una recarga antes del acuse de escritura
    /// reimportaría el registro viejo y pisaría las ediciones de la sesión. Acotarlo exige
    /// actualizar la caché de la región de forma síncrona al descargar (fuera de P4.4).
    saved_columns: BTreeSet<Coord2>,
}

impl SaveState {
    fn new(io: IoWorker, world: WorldKey) -> Self {
        let epoch = io.max_tick();
        let (capture_tx, capture_rx) = mpsc::channel();
        Self {
            io,
            water: vx_core::water::WaterSaveCache::default(),
            water_pending: false,
            water_ready: false,
            water_clock: None,
            water_clock_restored: false,
            water_invalid_reported: false,
            world,
            regions: BTreeMap::new(),
            wanted: BTreeSet::new(),
            reading: BTreeSet::new(),
            imported: BTreeSet::new(),
            pending: BTreeMap::new(),
            dirty: BTreeMap::new(),
            flushing: BTreeSet::new(),
            capturing: BTreeMap::new(),
            captured: BTreeMap::new(),
            capture_tx,
            capture_rx,
            writing: BTreeMap::new(),
            epoch,
            tick: epoch,
            last_checkpoint: Instant::now(),
            error: None,
            regions_written: 0,
            regions_read: 0,
            bytes_written: 0,
            errors: 0,
            frame_wait_ns: 0,
            samples: VecDeque::new(),
            unavailable: BTreeMap::new(),
            retry: BTreeMap::new(),
            pipe_down: false,
            closing: false,
            clock_wanted: false,
            clock_writing: false,
            clock_target: epoch,
            clock_retry: None,
            peak_regions: 0,
            loaded_ticks: BTreeMap::new(),
            saved_columns: BTreeSet::new(),
        }
    }

    pub(super) fn initial_water_clock(&mut self) -> u32 {
        self.water_clock_restored = true;
        self.water_clock.unwrap_or(0)
    }

    pub(super) fn water_section(&self, coord: Coord3) -> Option<&WaterSection> {
        self.water.get(&coord)
    }

    fn fail(&mut self, error: impl std::fmt::Display) {
        self.errors += 1;
        eprintln!("[save] error: {error}");
        self.error = Some(error.to_string());
    }

    fn write_failed(&mut self, region: RegionCoord, error: impl std::fmt::Display) {
        self.writing.remove(&region);
        let retry = Retry::failed(self.retry.remove(&region), self.closing);
        let wait = retry
            .next
            .saturating_duration_since(Instant::now())
            .as_secs_f64();
        // En partida solo importa la espera; el contador de intentos es del cierre.
        let attempt = if self.closing {
            format!("reintento de cierre {}/3", retry.close_failures)
        } else {
            String::from("se reintenta")
        };
        self.fail(format!(
            "guardado pendiente en región {region:?}: {error}; {attempt} en {wait:.1} s"
        ));
        self.retry.insert(region, retry);
        self.flushing.insert(region);
    }

    /// Recoge las capturas que la autoridad ya respondió (sin bloquear).
    fn accept_captures(&mut self) {
        while let Ok(capture) = self.capture_rx.try_recv() {
            // Una región retirada mientras tanto (fallo de lectura) descarta su captura.
            if let Some(revisions) = self.capturing.remove(&capture.region) {
                self.captured.insert(
                    capture.region,
                    CapturedRegion {
                        revisions,
                        columns: capture.columns,
                    },
                );
            }
        }
    }

    fn read_failed(&mut self, region: RegionCoord, error: impl std::fmt::Display) {
        let reason = error.to_string();
        self.reading.remove(&region);
        self.writing.remove(&region);
        self.capturing.remove(&region);
        self.captured.remove(&region);
        self.wanted.remove(&region);
        self.flushing.remove(&region);
        self.retry.remove(&region);
        self.regions.remove(&region);
        self.pending.retain(|col, _| region_of(*col) != region);
        self.unavailable.insert(region, reason.clone());
        self.fail(reason);
    }

    /// F8-P4.4: ¿la columna tiene ediciones guardadas en su región?
    pub(super) fn has_saved_column(&self, col: Coord2) -> bool {
        self.saved_columns.contains(&col)
    }

    /// F8-P4.4: ¿ya se importó el registro de esta columna en esta sesión?
    pub(super) fn is_imported(&self, col: Coord2) -> bool {
        self.imported.contains(&col)
    }

    /// F8-P4.4: ¿la región quedó no disponible tras un fallo de lectura?
    pub(super) fn is_unavailable(&self, region: RegionCoord) -> bool {
        self.unavailable.contains_key(&region)
    }

    fn clear_warning_if_healthy(&mut self) {
        if self.retry.is_empty()
            && self.unavailable.is_empty()
            && self.clock_retry.is_none()
            && !self.pipe_down
        {
            self.error = None;
        }
    }

    fn trim_regions(&mut self, center: Coord2) {
        while self.regions.len() > MAIN_CACHE_REGIONS {
            let farthest = self.regions.keys().copied().max_by_key(|region| {
                let distance = (i64::from(region[0]) * 16 - i64::from(center[0])).unsigned_abs()
                    + (i64::from(region[1]) * 16 - i64::from(center[1])).unsigned_abs();
                (distance, *region)
            });
            if let Some(region) = farthest {
                self.regions.remove(&region);
            }
        }
    }

    fn accept(&mut self, response: IoResponse) {
        match response {
            IoResponse::WaterClock(remainder) => {
                self.water_clock = remainder;
            }
            IoResponse::Read {
                region,
                log,
                sample,
            } => {
                self.reading.remove(&region);
                // F8-P4.4: columnas con ediciones guardadas de esta región (para el
                // invariante de «nunca el mundo viejo» y para clasificar `[mat]`).
                for (col, _) in log.columns() {
                    self.saved_columns.insert(*col);
                }
                let seen_tick = log
                    .columns()
                    .map(|(_, column)| column.last_tick())
                    .max()
                    .unwrap_or(0);
                self.epoch = self.epoch.max(seen_tick);
                self.tick = self.tick.max(seen_tick);
                self.regions.insert(region, log);
                self.peak_regions = self.peak_regions.max(self.regions.len());
                self.regions_read += 1;
                self.record_sample(sample);
            }
            IoResponse::Written { region, sample } => {
                self.retry.remove(&region);
                if let Some(revisions) = self.writing.remove(&region) {
                    for (column, revision) in revisions {
                        if self.dirty.get(&column) == Some(&revision) {
                            self.dirty.remove(&column);
                        }
                    }
                }
                // Si se editó durante la escritura, queda pendiente otra versión de la región.
                if self.dirty.keys().any(|col| region_of(*col) == region) {
                    self.flushing.insert(region);
                }
                self.record(sample);
                self.clear_warning_if_healthy();
            }
            IoResponse::ReadFailed { region, error } => self.read_failed(region, error),
            IoResponse::WriteFailed { region, error } => self.write_failed(region, error),
            IoResponse::Checkpointed { tick } => {
                self.clock_writing = false;
                self.clock_retry = None;
                self.clock_wanted = self.clock_target > tick;
                self.clear_warning_if_healthy();
            }
            IoResponse::CheckpointFailed(error) => {
                self.clock_writing = false;
                self.clock_wanted = true;
                self.clock_retry = Some(Retry::failed(self.clock_retry.take(), self.closing));
                self.fail(format!("reloj pendiente: {error}"));
            }
            IoResponse::Failed(error) => {
                self.pipe_down = true;
                self.fail(error);
            }
            IoResponse::Opened { .. } => self.fail("respuesta de arranque duplicada"),
        }
    }

    fn record(&mut self, sample: IoSample) {
        self.regions_written += 1;
        self.bytes_written += sample.bytes;
        self.record_sample(sample);
    }

    fn record_sample(&mut self, sample: IoSample) {
        if self.samples.len() == 1024 {
            self.samples.pop_front();
        }
        self.samples.push_back(sample.us_per_column());
        self.report();
    }

    fn report(&self) {
        let mut samples: Vec<_> = self.samples.iter().copied().collect();
        samples.sort_by(f64::total_cmp);
        let percentile = |p: f64| {
            samples
                .get(((samples.len() as f64 * p).ceil() as usize).saturating_sub(1))
                .copied()
                .unwrap_or(0.0)
                / 1000.0
        };
        println!("[save] regiones_escritas={} regiones_leidas={} bytes={} io_col_p50_ms={:.3} io_col_p95_ms={:.3} espera_disco_frame_ms={:.6} errores={} sucias={} no_disponibles={} cache={}/18 limite_estable=16 pico_cache={}",
            self.regions_written, self.regions_read, self.bytes_written, percentile(0.50), percentile(0.95), self.frame_wait_ns as f64 / 1e6, self.errors,
            self.dirty.len(), self.unavailable.len(), self.regions.len(), self.peak_regions);
    }
}

impl Streamer {
    /// Solo al arrancar: la validación bloqueante ocurre dentro de `vx-save`, antes del juego.
    #[cfg(test)]
    pub fn enable_saving(&mut self, path: &Path, world: WorldKey) -> Result<(), StoreError> {
        self.attach_save_worker(IoWorker::open(path.to_owned(), world)?, world)
    }

    pub fn attach_save_worker(&mut self, io: IoWorker, world: WorldKey) -> Result<(), StoreError> {
        if self.save.is_some() || !self.loaded.is_empty() {
            return Err(StoreError::Invalid(
                "el guardado debe activarse antes de cargar columnas",
            ));
        }
        let tick = io.max_tick();
        // Petición explícita de arranque: los demás clientes de IoWorker no reciben
        // respuestas nuevas sin haberlas pedido. La espera precede al primer frame.
        io.try_send(IoRequest::ReadWaterClock)
            .map_err(|_| StoreError::Worker("no se pudo pedir el reloj inicial del agua"))?;
        let clock = match io.recv()? {
            IoResponse::WaterClock(clock) => clock,
            _ => return Err(StoreError::Worker("falta reloj inicial del agua")),
        };
        let mut state = SaveState::new(io, world);
        state.water_clock = clock;
        let epoch = state.epoch;
        self.save = Some(state);
        self.crops_set_origin(epoch);
        if self.water.is_some() {
            let remainder = self.save.as_mut().map_or(0, SaveState::initial_water_clock);
            self.sim_send_water(SimCommand::Persistent);
            self.sim_send_water(SimCommand::RestoreClock(remainder));
        }
        println!("[save] partida validada; regiones 16x16; E/S en vx-save; checkpoint 30 s; tick_inicial={tick}");
        Ok(())
    }

    /// Tiempo de juego de la sesión en ticks enteros, añadido al máximo reloj guardado.
    ///
    /// F8-P4.4: `ticks` es el tick que publica el hilo `vx-sim` (D-8), no un reloj de pared.
    /// Con `--save-dir` el hilo se lanza aunque no haya agua ni entidades, así que el reloj
    /// de juego siempre existe y el estado solo guarda enteros.
    pub fn set_save_elapsed_ticks(&mut self, ticks: u64) {
        if let Some(save) = &mut self.save {
            save.tick = save.tick.max(save.epoch.saturating_add(ticks));
        }
    }

    /// F8-P4.4 / P4.6a: `last_tick` guardado de una columna cargada (D-8), si su registro lo tenía.
    ///
    /// Lo consume el avance en bloque de P4.6a al materializar la columna.
    pub fn column_last_tick(&self, col: Coord2) -> Option<u64> {
        self.save.as_ref()?.loaded_ticks.get(&col).copied()
    }

    /// F8-P4.4 / P4.6a: ticks dormidos de una columna = reloj de juego actual − su `last_tick`.
    ///
    /// El «ahora» es el reloj de juego de la partida (`save.tick`, que avanza con el tick de
    /// `vx-sim`), no el de pared. Devuelve `None` si la columna no tenía registro guardado.
    pub fn column_sleep_ticks(&self, col: Coord2) -> Option<u64> {
        let save = self.save.as_ref()?;
        let last = *save.loaded_ticks.get(&col)?;
        Some(save.tick.saturating_sub(last))
    }

    /// Programa un checkpoint sin esperar al disco; `last_tick` es tiempo de juego.
    pub fn checkpoint_save(&mut self, last_tick: u64) {
        if let Err(error) = self.checkpoint_wildlife(false) {
            if let Some(save) = &mut self.save {
                save.fail(error);
            }
        }
        if let Some(save) = &mut self.save {
            save.tick = save.tick.max(last_tick);
        }
        self.flush_dormant_dirty(None);
        self.save_request_water(false);
        if let Some(save) = &mut self.save {
            save.flushing
                .extend(save.dirty.keys().copied().map(region_of));
            save.last_checkpoint = Instant::now();
            save.clock_target = save.tick;
            save.clock_wanted = true;
        }
    }

    /// F8-P4.6b: sincroniza las columnas con sistemas dormidos pendientes (`dormant_dirty`)
    /// hacia `save.dirty` con su `last_tick = dormant_synced` (o el tick de juego actual si
    /// aún no se habían sincronizado).
    fn flush_dormant_dirty(&mut self, filter_col: Option<Coord2>) {
        use vx_core::sim::dormant::DeadlineSystem;
        let Some(save) = &mut self.save else {
            return;
        };
        let cols: Vec<Coord2> = match filter_col {
            Some(col) => {
                if self.dormant_dirty.contains(&col) || self.dormant.contains_key(&col) {
                    vec![col]
                } else {
                    return;
                }
            }
            None => self.dormant_dirty.iter().copied().collect(),
        };
        for col in cols {
            self.dormant_dirty.remove(&col);
            let Some(system) = self.dormant.get(&col) else {
                continue;
            };
            if system.pending_events() == 0 {
                continue;
            }
            let default_tick = match system.next_deadline() {
                Some(next) if next <= save.tick => save
                    .loaded_ticks
                    .get(&col)
                    .copied()
                    .filter(|&t| t < next)
                    .unwrap_or_else(|| next.saturating_sub(1)),
                _ => save.tick,
            };
            let synced = *self.dormant_synced.entry(col).or_insert(default_tick);
            save.loaded_ticks.entry(col).or_insert(synced);
            save.saved_columns.insert(col);
            self.edit_serial += 1;
            save.dirty.insert(col, self.edit_serial);
        }
    }

    pub fn save_error(&self) -> Option<&str> {
        self.save.as_ref()?.error.as_deref()
    }

    pub(super) fn save_mark_changes(&mut self, changes: &[CellChange], revision: u64) {
        if let Some(save) = &mut self.save {
            for change in changes {
                save.dirty.insert(
                    [change.cell[0].div_euclid(32), change.cell[2].div_euclid(32)],
                    revision,
                );
            }
        }
    }

    pub(super) fn save_mark_columns(&mut self, columns: &BTreeSet<Coord2>, revision: u64) {
        if let Some(save) = &mut self.save {
            for &column in columns {
                save.dirty.insert(column, revision);
            }
        }
    }

    pub(super) fn save_request(&mut self, column: Coord2) {
        if let Some(save) = &mut self.save {
            let region = region_of(column);
            if save.imported.contains(&column) || save.unavailable.contains_key(&region) {
                return;
            }
            if !save.regions.contains_key(&region) && !save.reading.contains(&region) {
                save.wanted.insert(region);
            }
        }
    }

    pub(super) fn save_unloading(&mut self, column: Coord2) {
        self.flush_dormant_dirty(Some(column));
        if let Some(system) = self.dormant.get_mut(&column) {
            use vx_core::sim::dormant::DeadlineSystem;
            let events = system.export_pending_events();
            if !events.is_empty() {
                let seed = self
                    .save
                    .as_ref()
                    .map_or(0, |save| u64::from(save.world.seed()));
                let sys_seed = if system.seed() != 0 {
                    system.seed()
                } else {
                    seed
                };
                system.import_pending_events(sys_seed, &events);
            }
        }
        if let Some(save) = &mut self.save {
            save.pending.remove(&column);
            if save.dirty.contains_key(&column) {
                save.flushing.insert(region_of(column));
            }
        }
    }

    /// ¿El guardado no tiene nada sucio ni en camino? (para los tests de otros módulos)
    #[cfg(test)]
    pub(super) fn save_settled(&self) -> bool {
        self.save.as_ref().is_none_or(|save| {
            save.dirty.is_empty()
                && save.capturing.is_empty()
                && save.captured.is_empty()
                && save.writing.is_empty()
        })
    }

    /// `epoch` de la partida guardada (tick absoluto del arranque de la sesión).
    pub(super) fn save_epoch(&self) -> Option<u64> {
        self.save.as_ref().map(|save| save.epoch)
    }

    pub(super) fn save_generation_full(&self) -> bool {
        self.save
            .as_ref()
            .is_some_and(|save| save.pending.len() >= MAX_PENDING_COLUMNS)
    }

    /// Espera ambos productores: nunca se publica una columna sin importar primero su disco.
    pub(super) fn save_prepare(&mut self, result: JobResult) -> Option<JobResult> {
        let (col, version, sections, shapes) = match &result {
            JobResult::ColumnGeneratedShaped {
                col,
                version,
                sections,
                shapes,
                ..
            } => (*col, *version, sections, Some(shapes.as_slice())),
            JobResult::ColumnGenerated {
                col,
                version,
                sections,
                ..
            } => (*col, *version, sections, None),
            _ => return Some(result),
        };
        let Some(save) = &mut self.save else {
            // Sin guardado no hay región que esperar: la columna está lista ya.
            self.mat_region_ready(col, false);
            return Some(result);
        };
        if self.versions.get(&col).copied() != Some(version) {
            return Some(result);
        }
        let region = region_of(col);
        if save.unavailable.contains_key(&region) {
            return None;
        }
        if save.imported.contains(&col) {
            // Recarga de una columna ya importada en esta sesión: sus celdas del jugador
            // siguen en la capa, así que no hay nada que volver a aplicar.
            let saved = save.saved_columns.contains(&col);
            self.mat_region_ready(col, saved);
            return Some(result);
        }
        let Some(region_log) = save.regions.get_mut(&region) else {
            save.wanted.insert(region);
            save.pending.insert(col, result);
            return None;
        };
        let log = region_log.take_column_log(col);
        // F8-P4.4: el `last_tick` guardado (D-8) y si la columna trae ediciones. Se anotan
        // antes de aplicar para que el avance en bloque de P4.6 los tenga al cargar.
        let last_tick = log.last_tick(col);
        let saved = !log.is_empty();
        let sy_min = self.sy_min;
        let applied = log.apply_to_with_base(&mut self.edits, |cell| {
            let sy = usize::try_from(cell[1].div_euclid(32) - sy_min).ok()?;
            let local = cell.map(|v| v.rem_euclid(32) as u8);
            let section = sections.get(sy)?;
            let generated = shapes
                .and_then(|shapes| shapes.get(sy))
                .and_then(Option::as_ref)
                .and_then(|shapes| shapes.get(local));
            Some(match generated {
                Some(parts) => GeneratedCell::Parts(parts.clone()),
                None => GeneratedCell::Block(section.get(
                    usize::from(local[0]),
                    usize::from(local[1]),
                    usize::from(local[2]),
                )),
            })
        });
        if let Err(error) = applied {
            save.read_failed(
                region,
                format!("{}: {error}", save.io.region_path(region).display()),
            );
            return None;
        }
        if let Some(column) = log.column(col) {
            for (&sy, section) in column.water() {
                save.water.insert([col[0], sy, col[1]], section.clone());
            }
        }
        // F8-P6.2 / F9: los eventos de cultivo (`kind = 1`) y degradación (`kind = 2`) van a
        // la autoridad; al horno solo los suyos (`kind = 0`).
        let all_events = log.events(col).to_vec();
        self.crops_import(col, &all_events);
        self.degrade_import(col, &all_events);
        if saved {
            self.macro_note_edits_imported();
        }
        let Some(save) = &mut self.save else {
            return Some(result);
        };
        let events: Vec<_> = all_events
            .into_iter()
            .filter(|event| event.kind == vx_core::sim::dormant::FURNACE_EVENT_KIND)
            .collect();
        let events = events.as_slice();
        if !events.is_empty() {
            use vx_core::sim::dormant::{DeadlineSystem, FurnaceSystem};
            let seed = u64::from(save.world.seed());
            let system = self
                .dormant
                .entry(col)
                .or_insert_with(|| FurnaceSystem::with_seed(seed));
            let sys_seed = if system.seed() != 0 {
                system.seed()
            } else {
                seed
            };
            system.import_pending_events(sys_seed, events);
        }
        save.imported.insert(col);
        if let Some(tick) = last_tick {
            save.loaded_ticks.insert(col, tick);
        }
        self.mat_region_ready(col, saved);
        Some(result)
    }

    pub(super) fn save_poll(&mut self, backend: &mut dyn RenderBackend) {
        let Some(before) = self.save.as_ref().map(|save| save.io.blocking_wait_ns()) else {
            return;
        };
        self.save_pump();
        if let Some(save) = &mut self.save {
            save.frame_wait_ns += save.io.blocking_wait_ns().saturating_sub(before);
        }
        let ready = if let Some(save) = &mut self.save {
            let cols: Vec<_> = save
                .pending
                .keys()
                .copied()
                .filter(|col| save.regions.contains_key(&region_of(*col)))
                .collect();
            cols.into_iter()
                .filter_map(|col| save.pending.remove(&col))
                .collect::<Vec<_>>()
        } else {
            return;
        };
        for result in ready {
            self.apply_result(backend, result);
        }
        if let Some(save) = &mut self.save {
            save.trim_regions(self.center_col);
        }
    }

    pub(super) fn save_mark_water_dirty(&mut self, water: &super::sim::PublishedWater) {
        let Some(save) = &mut self.save else {
            return;
        };
        // Es una señal para pedir otra captura, no una edición confirmada: importar o
        // republicar una capa idéntica no ensucia la columna ni provoca otra escritura.
        if water
            .dirty
            .iter()
            .any(|layer| layer.cells.is_some() || save.water.contains_key(&layer.coord))
        {
            save.water_ready = false;
        }
    }

    /// Petición y acuse viajan por los canales existentes; ningún frame espera.
    pub(super) fn save_request_water(&mut self, freeze: bool) {
        if self.water.is_none() || self.save.as_ref().is_none_or(|s| s.water_pending) {
            return;
        }
        if self.sim.as_mut().is_some_and(|host| {
            host.send(super::simulation::SimulationCommand::CaptureWater { freeze })
        }) {
            if let Some(save) = &mut self.save {
                save.water_pending = true;
                save.water_ready = false;
            }
        } else if let Some(save) = &mut self.save {
            save.fail("vx-sim no acepta el checkpoint del agua");
        }
    }

    pub(super) fn save_accept_water(&mut self, snapshot: WaterSnapshot) {
        let Some(save) = &mut self.save else {
            return;
        };
        save.water_pending = false;
        save.water_ready = true;
        save.water_clock_restored = true;
        save.water_clock = Some(snapshot.remainder);
        save.tick = save.tick.max(save.epoch.saturating_add(snapshot.tick));
        save.clock_target = save.clock_target.max(save.tick);
        let mut invalid = false;
        let valid = snapshot.sections.into_iter().filter(|(key, _)| {
            let keep =
                snapshot.owned.contains(key) && key[1] >= self.sy_min && key[1] <= self.sy_max;
            invalid |= !keep;
            keep
        });
        let changed = save.water.apply_delta(valid);
        if invalid && !save.water_invalid_reported {
            save.water_invalid_reported = true;
            save.fail("captura de agua: se descartan claves de propiedad o rango inválidos");
        }
        for col in changed {
            self.edit_serial += 1;
            save.dirty.insert(col, self.edit_serial);
            save.flushing.insert(region_of(col));
        }
        if let Some(host) = &mut self.sim {
            host.send(super::simulation::SimulationCommand::AcknowledgeWater(
                snapshot.tick,
            ));
        }
    }

    fn save_pump(&mut self) {
        if self.water.is_some()
            && self.save.as_ref().is_some_and(|save| {
                !save.water_ready && (!save.flushing.is_empty() || save.clock_wanted)
            })
        {
            self.save_request_water(false);
        }
        let checkpoint = self
            .save
            .as_ref()
            .filter(|save| save.last_checkpoint.elapsed() >= CHECKPOINT)
            .map(|save| save.tick);
        if let Some(tick) = checkpoint {
            self.checkpoint_save(tick);
        }
        let Some(mut save) = self.save.take() else {
            return;
        };
        loop {
            match save.io.try_recv() {
                Ok(response) => save.accept(response),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    save.pipe_down = true;
                    save.fail("el hilo vx-save se desconectó");
                    break;
                }
            }
        }
        if !save.water_clock_restored && self.water.is_some() {
            if let Some(remainder) = save.water_clock {
                self.sim_send_water(SimCommand::RestoreClock(remainder));
                save.water_clock_restored = true;
            }
        }
        if !save.pipe_down {
            // Como máximo dos lecturas pendientes: la cola de cuatro conserva hueco
            // para guardar aunque la cámara siga entrando en regiones nuevas.
            while save.reading.len() < 2 {
                let Some(region) = save.wanted.first().copied() else {
                    break;
                };
                // Puede haberse pedido a la vez desde el despacho y desde un resultado.
                if save.reading.contains(&region)
                    || save.regions.contains_key(&region)
                    || save.unavailable.contains_key(&region)
                {
                    save.wanted.remove(&region);
                    continue;
                }
                match save.io.try_send(IoRequest::Read(region)) {
                    Ok(()) => {
                        save.wanted.remove(&region);
                        save.reading.insert(region);
                    }
                    Err(TrySendError::Full(_)) => break,
                    Err(TrySendError::Disconnected(_)) => {
                        save.pipe_down = true;
                        save.fail("el hilo vx-save se desconectó");
                        break;
                    }
                }
            }
            let regions: Vec<_> = save
                .flushing
                .iter()
                .copied()
                .filter(|region| {
                    !save.writing.contains_key(region)
                        && !save.capturing.contains_key(region)
                        && !save.captured.contains_key(region)
                        && !save.unavailable.contains_key(region)
                })
                .filter(|region| {
                    save.retry.get(region).is_none_or(|retry| {
                        retry.next <= Instant::now()
                            && (!save.closing || retry.close_failures < CLOSE_FAILURES)
                    })
                })
                .collect();
            for region in regions {
                if self.water.is_some() && (!save.water_ready || save.water_pending) {
                    continue;
                }
                let revisions: Vec<_> = save
                    .dirty
                    .iter()
                    .filter(|(col, _)| region_of(**col) == region)
                    .map(|(col, rev)| (*col, *rev))
                    .collect();
                save.flushing.remove(&region);
                if revisions.is_empty() {
                    continue;
                }
                self.save_capture_region(&mut save, region, revisions);
            }
            save.accept_captures();
            self.save_send_captured(&mut save);
            let retry_clock = save.clock_retry.as_ref().is_none_or(|retry| {
                retry.next <= Instant::now()
                    && (!save.closing || retry.close_failures < CLOSE_FAILURES)
            });
            if save.clock_wanted
                && !save.clock_writing
                && retry_clock
                && !save.pipe_down
                && !save.water_pending
                && (self.water.is_none() || save.water_ready)
            {
                let request = match save.water_clock {
                    Some(remainder) => IoRequest::WaterCheckpoint {
                        tick: save.clock_target,
                        remainder,
                    },
                    None => IoRequest::Checkpoint(save.clock_target),
                };
                match save.io.try_send(request) {
                    Ok(()) => save.clock_writing = true,
                    Err(TrySendError::Full(_)) => {}
                    Err(TrySendError::Disconnected(_)) => {
                        save.pipe_down = true;
                        save.fail("el hilo vx-save se desconectó");
                    }
                }
            }
        }
        self.save = Some(save);
    }

    /// Pide la captura de una región. Con autoridad en `vx-sim` la captura la hace el tick
    /// (solo `Arc`); sin hilo de simulación se captura aquí de la vista confirmada.
    fn save_capture_region(
        &mut self,
        save: &mut SaveState,
        region: RegionCoord,
        revisions: Vec<(Coord2, u64)>,
    ) {
        let columns: Vec<Coord2> = revisions.iter().map(|(col, _)| *col).collect();
        let sy = self.sy_min..=self.sy_max;
        if let Some(host) = self.sim.as_mut() {
            let request = SaveRequest {
                region,
                columns,
                sy,
                reply: save.capture_tx.clone(),
            };
            if host.send(super::simulation::SimulationCommand::CaptureSave(request)) {
                save.capturing.insert(region, revisions);
            } else {
                save.write_failed(region, "vx-sim no acepta la captura del guardado");
            }
            return;
        }
        let columns = columns
            .into_iter()
            .map(|col| {
                let confirmed = self.confirmed_block_edits(Some(col));
                ColumnCapture::capture(col, sy.clone(), &confirmed, |coord| {
                    self.loaded.get(&coord).cloned()
                })
            })
            .collect();
        save.captured
            .insert(region, CapturedRegion { revisions, columns });
    }

    /// Envía al hilo de E/S las regiones capturadas, completando cada columna con lo que
    /// posee el hilo principal: su reloj, sus eventos dormidos y su agua. No codifica nada.
    fn save_send_captured(&mut self, save: &mut SaveState) {
        while let Some(region) = save.captured.keys().next().copied() {
            let Some(ready) = save.captured.remove(&region) else {
                break;
            };
            let columns: Vec<ColumnSave> = ready
                .columns
                .iter()
                .map(|capture| self.save_column(capture.clone(), save))
                .collect();
            match save
                .io
                .try_send(IoRequest::WriteColumns { region, columns })
            {
                Ok(()) => {
                    save.writing.insert(region, ready.revisions);
                }
                Err(TrySendError::Full(_)) => {
                    save.captured.insert(region, ready);
                    break;
                }
                Err(TrySendError::Disconnected(_)) => {
                    save.captured.insert(region, ready);
                    save.pipe_down = true;
                    save.fail("el hilo vx-save se desconectó");
                    break;
                }
            }
        }
    }

    /// Una columna capturada más lo que es del hilo principal (reloj, eventos y agua).
    fn save_column(&self, capture: ColumnCapture, save: &SaveState) -> ColumnSave {
        use vx_core::sim::dormant::DeadlineSystem;
        let column = capture.column();
        let column_tick = if self.dormant.contains_key(&column) {
            self.dormant_synced
                .get(&column)
                .copied()
                .unwrap_or(save.tick)
        } else {
            save.tick
        };
        let events = self
            .dormant
            .get(&column)
            .map(|system| system.export_pending_events())
            .unwrap_or_default();
        ColumnSave {
            capture,
            column_tick,
            session_tick: save.tick,
            events,
            water: save.water.column(column).cloned().unwrap_or_default(),
        }
    }

    fn save_drain_water(&mut self) -> Result<(), StoreError> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.save.as_ref().is_some_and(|save| save.water_pending) {
            self.sim_update();
            self.save_pump();
            if Instant::now() >= deadline {
                return Err(StoreError::Worker("vx-sim no respondió al cierre"));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    /// ¿Queda estado de guardado vivo?
    ///
    /// Tras un cierre fallido distingue si el error dejó el guardado disponible para
    /// reintentar (true) o si ya se consumió y el cierre es terminal (false).
    pub fn save_pending(&self) -> bool {
        self.save.is_some()
    }

    /// Única espera durante la sesión: se llama después del último frame, al cerrar.
    pub fn finish_saving(&mut self) -> Result<(), StoreError> {
        if self.save.is_none() {
            return Ok(());
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.blocks.pending.is_empty() {
            self.sim_update();
            if Instant::now() >= deadline {
                return Err(StoreError::Worker(
                    "vx-sim no confirmó los bloques al cerrar",
                ));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // Solo tras el último frame: drena el pedido anterior y después congela vx-sim.
        self.save_drain_water()?;
        self.save_request_water(true);
        self.save_drain_water()?;
        self.checkpoint_wildlife(true)?;
        self.flush_dormant_dirty(None);
        let Some(save) = &mut self.save else {
            return Ok(());
        };
        save.wanted.clear();
        save.pending.clear();
        save.closing = true;
        for retry in save.retry.values_mut() {
            retry.close_failures = 0;
            retry.next = Instant::now();
        }
        if let Some(retry) = &mut save.clock_retry {
            retry.close_failures = 0;
            retry.next = Instant::now();
        }
        save.clock_target = save.tick;
        save.clock_wanted = true;
        save.flushing
            .extend(save.dirty.keys().copied().map(region_of));
        let mut capture_deadline = None;
        loop {
            self.save_pump();
            let Some(save) = &mut self.save else { break };
            // F8-D1b: una captura pedida a vx-sim llega por su canal, no por el de E/S; se
            // espera con sondeo corto y con plazo (vx-sim sigue vivo hasta soltar el streamer).
            if !save.capturing.is_empty() && !save.pipe_down {
                let deadline =
                    *capture_deadline.get_or_insert_with(|| Instant::now() + CAPTURE_CLOSE_TIMEOUT);
                if Instant::now() >= deadline {
                    save.capturing.clear();
                    save.fail("vx-sim no respondió la captura del guardado al cerrar");
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
            }
            let active = !save.reading.is_empty()
                || !save.writing.is_empty()
                || !save.captured.is_empty()
                || save.clock_writing;
            let retryable = save.dirty.keys().any(|col| {
                let region = region_of(*col);
                !save.unavailable.contains_key(&region)
                    && save
                        .retry
                        .get(&region)
                        .is_none_or(|r| r.close_failures < CLOSE_FAILURES)
            });
            let clock_retryable = save.clock_wanted
                && save
                    .clock_retry
                    .as_ref()
                    .is_none_or(|r| r.close_failures < CLOSE_FAILURES);
            if save.pipe_down || (!active && !retryable && !clock_retryable) {
                break;
            }
            if active {
                match save.io.recv() {
                    Ok(response) => save.accept(response),
                    Err(error) => {
                        save.pipe_down = true;
                        save.fail(error);
                    }
                }
            } else {
                // Solo al cerrar: se respeta el backoff sin gastar CPU en espera activa.
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let Some(save) = self.save.take() else {
            return Ok(());
        };
        save.report();
        let unsaved = save.dirty.len();
        let shutdown = save.io.finish();
        if unsaved != 0 || save.clock_wanted || shutdown.is_err() {
            return Err(StoreError::Message(format!(
                "cierre incompleto: {unsaved} columnas sin guardar; reloj_pendiente={}; {}",
                save.clock_wanted,
                save.error.unwrap_or_else(|| "falló el hilo de E/S".into())
            )));
        }
        println!(
            "[save] cierre ordenado; regiones_escritas={} bytes={} espera_disco_frame_ms={:.6} tick_final={}",
            save.regions_written,
            save.bytes_written,
            save.frame_wait_ns as f64 / 1e6,
            save.tick
        );
        Ok(())
    }
}

impl Drop for Streamer {
    fn drop(&mut self) {
        if let Err(error) = self.finish_saving() {
            eprintln!("[save] cierre: {error}");
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod water_tests;

#[cfg(test)]
mod incremental_tests;

#[cfg(test)]
mod d1_tests;

#[cfg(test)]
mod e7_tests;

#[cfg(test)]
mod rivers_tests;
