//! Un único hilo de E/S con dos canales acotados. En un frame solo se usan `try_*`.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use super::capture::ColumnSave;
use super::store::{ColumnUpdate, IoSample, RegionCoord, RegionStore, StoreError};
use super::EditLog;
use crate::world::WorldKey;

pub const QUEUE_CAPACITY: usize = 4;

#[derive(Debug)]
pub enum IoRequest {
    ReadWaterClock,
    Read(RegionCoord),
    Write {
        region: RegionCoord,
        updates: Vec<ColumnUpdate>,
    },
    /// F8-D1b: columnas capturadas de la autoridad, **sin codificar**. El hilo de E/S las
    /// codifica (ver [`ColumnSave::encode`]) y escribe la región: ni el tick ni el frame
    /// pagan la codificación. Un fallo de codificación se responde como `WriteFailed`.
    WriteColumns {
        region: RegionCoord,
        columns: Vec<ColumnSave>,
    },
    Checkpoint(u64),
    WaterCheckpoint {
        tick: u64,
        remainder: u32,
    },
}

#[derive(Debug)]
pub enum IoResponse {
    WaterClock(Option<u32>),
    Opened {
        max_tick: u64,
    },
    Read {
        region: RegionCoord,
        log: EditLog,
        sample: IoSample,
    },
    Written {
        region: RegionCoord,
        sample: IoSample,
    },
    Failed(StoreError),
    ReadFailed {
        region: RegionCoord,
        error: StoreError,
    },
    WriteFailed {
        region: RegionCoord,
        error: StoreError,
    },
    Checkpointed {
        tick: u64,
    },
    CheckpointFailed(StoreError),
}

pub struct IoWorker {
    sender: Option<SyncSender<IoRequest>>,
    receiver: Receiver<IoResponse>,
    thread: Option<JoinHandle<()>>,
    max_tick: u64,
    blocking_wait_ns: Cell<u64>,
    directory: PathBuf,
}

impl IoWorker {
    /// La única espera de arranque: valida la partida antes de admitir frames o ediciones.
    pub fn open(path: PathBuf, world: WorldKey) -> Result<Self, StoreError> {
        let directory = path.clone();
        let (sender, requests) = mpsc::sync_channel(QUEUE_CAPACITY);
        let (responses, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
        let thread = thread::Builder::new()
            .name("vx-save".into())
            .spawn(move || {
                let store = match RegionStore::open(&path, world) {
                    Ok(store) => store,
                    Err(error) => {
                        let _ = responses.send(IoResponse::Failed(error));
                        return;
                    }
                };
                if responses
                    .send(IoResponse::Opened {
                        max_tick: store.max_tick(),
                    })
                    .is_err()
                {
                    return;
                }
                let mut unavailable = BTreeSet::new();
                let mut checkpoint_seen = false;
                while let Ok(request) = requests.recv() {
                    let response = match request {
                        IoRequest::ReadWaterClock => {
                            IoResponse::WaterClock(store.water_remainder())
                        }
                        IoRequest::Read(region) => match store.read_region(region) {
                            Ok((log, sample)) => IoResponse::Read {
                                region,
                                log,
                                sample,
                            },
                            Err(error) => {
                                unavailable.insert(region);
                                IoResponse::ReadFailed { region, error }
                            }
                        },
                        IoRequest::Write { region, updates } => {
                            if unavailable.contains(&region) {
                                let error = StoreError::Unavailable {
                                    path: store.region_path(region),
                                    reason: "escritura bloqueada tras un fallo de lectura".into(),
                                };
                                if responses
                                    .send(IoResponse::ReadFailed { region, error })
                                    .is_err()
                                {
                                    return;
                                }
                                continue;
                            }
                            match store.update_region_data(region, updates) {
                                Ok(sample) => IoResponse::Written { region, sample },
                                Err(error @ StoreError::Unavailable { .. }) => {
                                    unavailable.insert(region);
                                    IoResponse::ReadFailed { region, error }
                                }
                                Err(error) => IoResponse::WriteFailed { region, error },
                            }
                        }
                        IoRequest::WriteColumns { region, columns } => {
                            if unavailable.contains(&region) {
                                let error = StoreError::Unavailable {
                                    path: store.region_path(region),
                                    reason: "escritura bloqueada tras un fallo de lectura".into(),
                                };
                                if responses
                                    .send(IoResponse::ReadFailed { region, error })
                                    .is_err()
                                {
                                    return;
                                }
                                continue;
                            }
                            let world = store.world();
                            let updates: Result<Vec<_>, _> = columns
                                .into_iter()
                                .map(|column| column.encode(world))
                                .collect();
                            match updates
                                .map_err(StoreError::from)
                                .and_then(|updates| store.update_region_data(region, updates))
                            {
                                Ok(sample) => IoResponse::Written { region, sample },
                                Err(error @ StoreError::Unavailable { .. }) => {
                                    unavailable.insert(region);
                                    IoResponse::ReadFailed { region, error }
                                }
                                Err(error) => IoResponse::WriteFailed { region, error },
                            }
                        }
                        IoRequest::WaterCheckpoint { tick, remainder } => {
                            checkpoint_seen = true;
                            match store.checkpoint_water(tick, remainder) {
                                Ok(()) => IoResponse::Checkpointed {
                                    tick: store.max_tick(),
                                },
                                Err(error) => IoResponse::CheckpointFailed(error),
                            }
                        }
                        IoRequest::Checkpoint(tick) => {
                            checkpoint_seen = true;
                            match store.checkpoint(tick) {
                                Ok(()) => IoResponse::Checkpointed {
                                    tick: store.max_tick(),
                                },
                                Err(error) => IoResponse::CheckpointFailed(error),
                            }
                        }
                    };
                    if responses.send(response).is_err() {
                        return;
                    }
                }
                if let Err(error) = if checkpoint_seen {
                    Ok(())
                } else {
                    store.checkpoint(store.max_tick())
                } {
                    let _ = responses.send(IoResponse::CheckpointFailed(error));
                }
            })
            .map_err(|_| StoreError::Worker("no se pudo crear el hilo vx-save"))?;
        let mut worker = Self {
            sender: Some(sender),
            receiver,
            thread: Some(thread),
            max_tick: 0,
            blocking_wait_ns: Cell::new(0),
            directory,
        };
        match worker.recv()? {
            IoResponse::Opened { max_tick } => {
                worker.max_tick = max_tick;
                Ok(worker)
            }
            IoResponse::Failed(error) => Err(error),
            _ => Err(StoreError::Worker("respuesta de arranque inesperada")),
        }
    }

    pub fn max_tick(&self) -> u64 {
        self.max_tick
    }

    pub fn region_path(&self, region: RegionCoord) -> PathBuf {
        self.directory
            .join(format!("r.{}.{}.vxrg", region[0], region[1]))
    }

    /// Tiempo dentro de la API bloqueante del llamante. En los frames no debe aumentar;
    /// las esperas de arranque y cierre se contabilizan aparte.
    pub fn blocking_wait_ns(&self) -> u64 {
        self.blocking_wait_ns.get()
    }

    /// No espera ni al disco ni a que haya hueco. Un `Full` devuelve el trabajo al llamante.
    pub fn try_send(&self, request: IoRequest) -> Result<(), TrySendError<IoRequest>> {
        match &self.sender {
            Some(sender) => sender.try_send(request),
            None => Err(TrySendError::Disconnected(request)),
        }
    }

    pub fn try_recv(&self) -> Result<IoResponse, TryRecvError> {
        self.receiver.try_recv()
    }

    /// Solo para arranque/cierre y bancos, nunca desde un frame.
    pub fn recv(&self) -> Result<IoResponse, StoreError> {
        let start = Instant::now();
        let result = self
            .receiver
            .recv()
            .map_err(|_| StoreError::Worker("el hilo vx-save se desconectó"));
        self.blocking_wait_ns.set(
            self.blocking_wait_ns
                .get()
                .saturating_add(start.elapsed().as_nanos() as u64),
        );
        result
    }

    pub fn finish(mut self) -> Result<Vec<IoResponse>, StoreError> {
        let responses = self.close();
        if self
            .thread
            .take()
            .is_some_and(|thread| thread.join().is_err())
        {
            return Err(StoreError::Worker("el hilo vx-save terminó con pánico"));
        }
        if let Some(message) = responses.iter().find_map(|response| match response {
            IoResponse::CheckpointFailed(error) => Some(error.to_string()),
            _ => None,
        }) {
            return Err(StoreError::Message(message));
        }
        Ok(responses)
    }

    fn close(&mut self) -> Vec<IoResponse> {
        self.sender.take();
        // Se drena mientras termina: evita un interbloqueo con el canal de respuestas lleno.
        let mut responses = Vec::new();
        while let Ok(response) = self.receiver.recv() {
            responses.push(response);
        }
        responses
    }
}

impl Drop for IoWorker {
    fn drop(&mut self) {
        self.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn un_worker_detenido_y_una_cola_llena_no_bloquean_el_frame() {
        let (sender, requests) = mpsc::sync_channel(QUEUE_CAPACITY);
        let (responses, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
        let (release, gate) = mpsc::channel();
        let thread = thread::spawn(move || {
            gate.recv().unwrap();
            while requests.recv().is_ok() {
                responses.send(IoResponse::Opened { max_tick: 0 }).unwrap();
            }
        });
        let worker = IoWorker {
            sender: Some(sender),
            receiver,
            thread: Some(thread),
            max_tick: 0,
            blocking_wait_ns: Cell::new(0),
            directory: PathBuf::new(),
        };
        let start = Instant::now();
        for i in 0..QUEUE_CAPACITY {
            worker.try_send(IoRequest::Read([i as i32, 0])).unwrap();
        }
        assert!(matches!(
            worker.try_send(IoRequest::Read([99, 0])),
            Err(TrySendError::Full(_))
        ));
        assert!(matches!(worker.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(worker.blocking_wait_ns(), 0);
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "el consumidor sigue detenido"
        );
        release.send(()).unwrap();
        assert_eq!(worker.finish().unwrap().len(), QUEUE_CAPACITY);
    }
}
