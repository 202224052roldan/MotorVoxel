//! Hilo de simulación dedicado (decisión D8-1) y canales con el hilo principal.
//!
//! El hilo vx-sim **posee** el mundo (`W: TickWorld + Send`) y es el único que lo toca.
//! Habla con el hilo principal por dos canales mpsc:
//!
//! * principal → simulación: comandos ([`SimRunner::send`]); se aplican al **comienzo del
//!   siguiente tick**, en la fase de entradas y en orden de llegada;
//! * simulación → principal: frames ([`SimFrame`]) por tick con lo que el mundo publica, el
//!   deadline del tick y las métricas. El canal es **acotado** y el runner fusiona frames
//!   cuando está lleno ([`FrameOutbox`]): el tick nunca espera al principal y la memoria
//!   no crece sin tope.
//!
//! Nada de locks compartidos: el hilo principal nunca espera al tick y el tick nunca espera
//! a la GPU (spec §1.3). El cierre es limpio: [`SimRunner::shutdown`] manda la parada y hace
//! `join`; [`Drop`] lo repite si nadie lo llamó. Si el hilo hace pánico, el principal lo
//! nota porque el canal de salida se desconecta y lo reporta por `eprintln!`, sin `unwrap`.
//!
//! El único reloj de pared del tick está **aquí** (dormir, medir y calcular `alpha`), nunca
//! dentro de [`super::run_tick`].

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::clock::{alpha_from_deadline, Pacer, TICK_US};
use super::frames::{FrameOutbox, SimFrame, FRAMES_BACKLOG};
use super::{run_tick, Phase, TickObserver, TickWorld};

/// Mensaje interno del canal principal → simulación.
enum Message<C> {
    Command(C),
    Start,
    Stop,
}

/// Marca de tiempo por fase: el observador es el único que lee `Instant`.
struct PhaseTimer<'a> {
    start: Instant,
    ns: &'a mut [u64; Phase::COUNT],
}

impl TickObserver for PhaseTimer<'_> {
    fn phase_started(&mut self, _phase: Phase) {
        self.start = Instant::now();
    }

    fn phase_finished(&mut self, phase: Phase) {
        self.ns[phase.index()] = self.start.elapsed().as_nanos() as u64;
    }
}

/// Propietario del hilo de simulación y de los dos canales.
///
/// Se puede lanzar ya corriendo ([`SimRunner::spawn`]) o en pausa para preparar comandos y
/// arrancar después ([`SimRunner::spawn_paused`] + [`SimRunner::start`]); lo segundo hace
/// determinista el tick 0 en las pruebas.
pub struct SimRunner<W: TickWorld> {
    commands: Sender<Message<W::Command>>,
    published: Receiver<SimFrame<W::Published>>,
    join: Option<JoinHandle<()>>,
    /// Instante de arranque del hilo, compartido para poder calcular `alpha` desde el hilo
    /// principal con el mismo reloj que el marcapasos.
    start: Arc<OnceLock<Instant>>,
    started: bool,
    reported_dead: bool,
}

impl<W: TickWorld> SimRunner<W> {
    /// Lanza el hilo y empieza a tickear de inmediato.
    pub fn spawn(world: W) -> std::io::Result<Self> {
        let mut runner = Self::spawn_paused(world)?;
        runner.start();
        Ok(runner)
    }

    /// Lanza el hilo **en pausa**: acumula comandos en orden hasta [`SimRunner::start`].
    pub fn spawn_paused(world: W) -> std::io::Result<Self> {
        let (commands_tx, commands_rx) = mpsc::channel();
        let (published_tx, published_rx) = mpsc::sync_channel(FRAMES_BACKLOG);
        let start = Arc::new(OnceLock::new());
        let thread_start = Arc::clone(&start);
        let join = thread::Builder::new()
            .name(String::from("vx-sim"))
            .spawn(move || runner_thread(world, commands_rx, published_tx, thread_start))?;
        Ok(Self {
            commands: commands_tx,
            published: published_rx,
            join: Some(join),
            start,
            started: false,
            reported_dead: false,
        })
    }

    /// Arranca el reloj (idempotente). Devuelve false si el hilo ya no está.
    pub fn start(&mut self) -> bool {
        if self.started {
            return true;
        }
        self.started = self.commands.send(Message::Start).is_ok();
        if !self.started {
            self.report_dead();
        }
        self.started
    }

    /// Encola un comando. Se aplicará en la fase de entradas del **siguiente** tick.
    ///
    /// Devuelve false si el hilo ya no escucha (p. ej. pánico); el aviso se imprime una
    /// sola vez para no inundar el log.
    pub fn send(&mut self, command: W::Command) -> bool {
        if self.commands.send(Message::Command(command)).is_ok() {
            true
        } else {
            self.report_dead();
            false
        }
    }

    /// Lo siguiente publicado, si hay algo (no bloquea). El hilo principal lo llama cada
    /// frame.
    pub fn try_next(&mut self) -> Option<SimFrame<W::Published>> {
        match self.published.try_recv() {
            Ok(frame) => Some(frame),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.report_dead();
                None
            }
        }
    }

    /// Espera como mucho el timeout a lo siguiente publicado (pruebas y banco).
    pub fn next_timeout(&mut self, timeout: Duration) -> Option<SimFrame<W::Published>> {
        match self.published.recv_timeout(timeout) {
            Ok(frame) => Some(frame),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                self.report_dead();
                None
            }
        }
    }

    /// Microsegundos desde el arranque del hilo de simulación (None si aún no arrancó).
    ///
    /// Es el mismo reloj que usa el marcapasos, así que sirve para calcular `alpha` sin un
    /// acumulador aparte en el hilo principal.
    pub fn elapsed_us(&self) -> Option<u64> {
        self.start.get().map(|start| elapsed_us(*start))
    }

    /// `alpha` de presentación para el render: fracción del tick transcurrida desde
    /// `last_deadline_us` (el `deadline_us` del último frame publicado).
    ///
    /// Devuelve None si el hilo todavía no ha arrancado.
    pub fn alpha(&self, last_deadline_us: u64) -> Option<f32> {
        self.elapsed_us()
            .map(|now_us| alpha_from_deadline(now_us, last_deadline_us))
    }

    /// Pide la parada y hace `join`. Devuelve false si el hilo terminó con pánico.
    ///
    /// El hilo puede estar durmiendo hasta el siguiente deadline, así que el cierre tarda
    /// como mucho un tick (≤ 50 ms): no hay `recv_timeout` que lo despierte antes.
    ///
    /// Es idempotente: [`Drop`] lo llama y, si ya se llamó, no hace nada.
    pub fn shutdown(&mut self) -> bool {
        let _ = self.commands.send(Message::Stop);
        match self.join.take() {
            Some(join) => join.join().is_ok(),
            None => true,
        }
    }

    /// ¿El hilo sigue escuchando? (deja de serlo tras un pánico o un cierre)
    pub fn is_running(&self) -> bool {
        !self.reported_dead && self.join.is_some()
    }

    /// Avisa una sola vez de que el hilo de simulación ya no está.
    fn report_dead(&mut self) {
        if self.reported_dead {
            return;
        }
        self.reported_dead = true;
        eprintln!(
            "[sim] el hilo de simulación terminó (pánico o cierre); la simulación se detiene"
        );
    }
}

impl<W: TickWorld> Drop for SimRunner<W> {
    fn drop(&mut self) {
        if !self.shutdown() {
            eprintln!("[sim] el hilo de simulación terminó con pánico");
        }
    }
}

/// Cuerpo del hilo: espera el arranque, duerme por deadline absoluto y publica cada tick.
fn runner_thread<W: TickWorld>(
    mut world: W,
    commands: Receiver<Message<W::Command>>,
    published: SyncSender<SimFrame<W::Published>>,
    start_slot: Arc<OnceLock<Instant>>,
) {
    let mut pending: Vec<W::Command> = Vec::new();
    // Arranque en pausa: lo enviado antes de Start se aplica en el Inputs del tick 0.
    loop {
        match commands.recv() {
            Ok(Message::Command(command)) => pending.push(command),
            Ok(Message::Start) => break,
            Ok(Message::Stop) | Err(_) => return,
        }
    }

    let start = Instant::now();
    // El hilo principal calcula alpha con este mismo instante.
    let _ = start_slot.set(start);
    let mut pacer = Pacer::new(0);
    let mut outbox = FrameOutbox::new();
    let mut tick: u64 = 0;
    loop {
        // Duerme hasta el deadline del siguiente tick. Se usa `thread::sleep` y **no**
        // `recv_timeout`: en Windows `recv_timeout` espera con la granularidad del
        // temporizador del sistema (~15,6 ms) y el tick empezaba 8–15 ms tarde, mientras que
        // `thread::sleep` usa un temporizador de alta resolución desde Rust 1.75 (medido en
        // este banco: retraso p50 ~0,3 ms). Los comandos no necesitan despertar al hilo
        // porque se aplican al principio del siguiente tick: se drenan aquí abajo con
        // `try_recv`. El precio es que el `Stop` espera como mucho un tick (≤ 50 ms).
        let plan = loop {
            let plan = pacer.plan(elapsed_us(start));
            if plan.ticks > 0 {
                break plan;
            }
            thread::sleep(Duration::from_micros(plan.sleep_us.max(1)));
        };
        // Comandos que ya estén en el canal sin bloquear: entran en el Inputs de este tick.
        loop {
            match commands.try_recv() {
                Ok(Message::Command(command)) => pending.push(command),
                Ok(Message::Stop) | Err(TryRecvError::Disconnected) => {
                    outbox.flush(&published);
                    return;
                }
                Ok(Message::Start) | Err(TryRecvError::Empty) => break,
            }
        }

        for index in 0..plan.ticks {
            let tick_start = Instant::now();
            // «Ahora» al empezar el tick: es el mismo instante que se compara con el
            // deadline para el desvío del reloj (ver sim_report).
            let started_us = elapsed_us(start);
            let deadline_us = plan.first_deadline_us + u64::from(index) * TICK_US;
            let mut phase_ns = [0u64; Phase::COUNT];
            let payload = {
                let mut timer = PhaseTimer {
                    start: tick_start,
                    ns: &mut phase_ns,
                };
                run_tick(&mut world, tick, &pending, &mut timer)
            };
            let frame = SimFrame {
                tick,
                tick_ns: tick_start.elapsed().as_nanos() as u64,
                phase_ns,
                elapsed_us: started_us,
                deadline_us,
                late_ticks: pacer.late_ticks(),
                reanchors: pacer.reanchors(),
                ticks_merged: 0,
                payload,
            };
            // Si el principal se fue, el canal está roto: se termina sin pánico. Si está
            // lleno, el outbox fusiona y no se bloquea (salida acotada).
            if !outbox.offer(frame, &published) {
                return;
            }
            tick += 1;
            // Cada tick consume los comandos recibidos; los que lleguen a mitad del tick
            // entran en el siguiente, que es lo que pide el contrato de entradas.
            pending.clear();
        }
    }
}

/// Microsegundos transcurridos desde el instante dado, saturados a u64 (sin unwrap).
fn elapsed_us(start: Instant) -> u64 {
    start.elapsed().as_micros().min(u64::MAX as u128) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{Coalesce, Phase, TickWorld};

    /// Fusionar una tupla de prueba: gana la más nueva.
    impl Coalesce for (u64, u32) {
        fn coalesce(older: &mut Self, newer: Self) {
            *older = newer;
        }
    }

    /// Mundo de prueba: cuenta ticks y fases y recuerda los comandos aplicados.
    #[derive(Default)]
    struct Recorder {
        phases: Vec<Phase>,
        ticks: u64,
        inputs: Vec<u32>,
    }

    impl TickWorld for Recorder {
        type Command = u32;
        type Published = (u64, u32);
        fn run_phase(&mut self, phase: Phase, _tick: u64, commands: &[Self::Command]) {
            self.phases.push(phase);
            if phase == Phase::Inputs {
                self.inputs.extend_from_slice(commands);
            }
        }
        fn publish(&mut self, tick: u64) -> (u64, u32) {
            self.ticks += 1;
            (tick, self.inputs.len() as u32)
        }
    }

    #[test]
    fn el_hilo_publica_ticks_consecutivos_y_cierra_limpio() {
        let mut runner = SimRunner::spawn(Recorder::default()).expect("hilo");
        let mut seen = Vec::new();
        while seen.len() < 4 {
            let Some(frame) = runner.next_timeout(Duration::from_secs(5)) else {
                panic!("no llegó el tick {}: {seen:?}", seen.len());
            };
            seen.push(frame.tick);
        }
        assert_eq!(seen, vec![0, 1, 2, 3]);
        assert!(runner.shutdown(), "el cierre debe ser limpio");
        assert!(!runner.is_running());
    }

    #[test]
    fn los_comandos_enviados_antes_de_arrancar_entran_en_el_tick_cero() {
        let mut runner = SimRunner::spawn_paused(Recorder::default()).expect("hilo");
        assert!(runner.send(7));
        assert!(runner.send(9));
        assert!(runner.start());
        let frame = runner
            .next_timeout(Duration::from_secs(5))
            .expect("primer tick");
        assert_eq!(frame.tick, 0);
        assert_eq!(
            frame.payload,
            (0, 2),
            "los dos comandos en el Inputs del tick 0"
        );
        assert!(runner.shutdown());
    }

    /// Cada frame publica el deadline que el marcapasos había fijado para su tick, y el
    /// `elapsed` del arranque del tick no va por detrás del deadline.
    #[test]
    fn cada_frame_publica_su_deadline_y_el_alpha_sale_de_ahi() {
        let mut runner = SimRunner::spawn(Recorder::default()).expect("hilo");
        for expected_tick in 0..3u64 {
            let frame = runner
                .next_timeout(Duration::from_secs(5))
                .expect("tick a tiempo");
            assert_eq!(frame.tick, expected_tick);
            // El deadline es absoluto: el tick nunca empieza antes de que venza. (Con un
            // tirón del SO el marcapasos puede re-anclar y el deadline no coincide con
            // (tick + 1) · TICK_US; por eso no se fija ese valor exacto aquí.)
            assert!(
                frame.elapsed_us >= frame.deadline_us,
                "el tick no empieza antes de su deadline"
            );
            assert!(frame.deadline_us > 0);
            let alpha = runner.alpha(frame.deadline_us).expect("hilo arrancado");
            assert!((0.0..=1.0).contains(&alpha), "alpha saturado: {alpha}");
        }
        assert!(runner.shutdown());
    }

    #[test]
    fn un_hilo_que_hace_panico_no_cuelga_al_principal() {
        struct Explota;
        impl TickWorld for Explota {
            type Command = ();
            type Published = ();
            fn run_phase(&mut self, _phase: Phase, tick: u64, _commands: &[()]) {
                if tick == 1 {
                    panic!("pánico a propósito en el mundo de prueba");
                }
            }
            fn publish(&mut self, _tick: u64) {}
        }
        let mut runner = SimRunner::spawn(Explota).expect("hilo");
        // El tick 0 llega; el 1 mata el hilo. El principal no se queda colgado: el canal se
        // desconecta y next_timeout devuelve None.
        let first = runner.next_timeout(Duration::from_secs(5));
        assert!(first.is_some());
        while runner.next_timeout(Duration::from_secs(5)).is_some() {}
        assert!(!runner.is_running());
        let _ = runner.shutdown();
    }
}
