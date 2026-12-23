//! La terminal puede tardar más de un frame en consumir el informe de un segundo.
//! Solo cruza al hilo de salida el texto ya capturado, nunca el estado del mundo.

use std::io::{self, Write};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};

pub(super) struct ReportOutput {
    sender: SyncSender<String>,
    worker: JoinHandle<()>,
}

impl ReportOutput {
    pub(super) fn start() -> io::Result<Self> {
        Self::spawn(|report| {
            let mut out = io::stdout().lock();
            out.write_all(report.as_bytes())?;
            out.flush()
        })
    }

    fn spawn(mut write: impl FnMut(&str) -> io::Result<()> + Send + 'static) -> io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel::<String>(1);
        let worker = thread::Builder::new()
            .name("vx-report".into())
            .spawn(move || {
                for report in receiver {
                    if write(&report).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { sender, worker })
    }

    /// A lo sumo un informe en escritura y otro en espera. Si la terminal sigue
    /// ocupada se omite la muestra completa, sin bloquear el siguiente frame.
    pub(super) fn submit(&self, report: String) -> bool {
        self.sender.try_send(report).is_ok()
    }

    /// Solo al salir del bucle de eventos, antes del informe final.
    pub(super) fn finish(self) {
        drop(self.sender);
        let _ = self.worker.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn slow_output_never_blocks_render_and_drains_in_order() {
        let (written, received) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let output = ReportOutput::spawn(move |report| {
            written.send(report.to_owned()).unwrap();
            if report == "uno\n" {
                blocked.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            Ok(())
        })
        .unwrap();
        assert!(output.submit("uno\n".into()));
        assert_eq!(received.recv().unwrap(), "uno\n");
        assert!(output.submit("dos\ntres\n".into()));
        assert!(!output.submit("cuatro\n".into()));
        release.send(()).unwrap();
        output.finish();
        assert_eq!(received.into_iter().collect::<Vec<_>>(), ["dos\ntres\n"]);
    }
}
