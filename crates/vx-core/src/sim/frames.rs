//! Frames publicados y cola **acotada** con fusión (F8-P2).
//!
//! El hilo vx-sim publica un frame por tick, pero **no puede esperar** al hilo principal
//! (spec §1.3). Si el principal se atasca (ventana minimizada, un frame largo, un
//! breakpoint), un canal ilimitado crecería sin tope: cada frame lleva copias de capas de
//! 32 KiB. Por eso la salida es un [`sync_channel`] pequeño y, cuando está lleno, el
//! runner **fusiona** el frame nuevo con el que tenía pendiente en vez de bloquearse.
//!
//! La fusión es específica de cada mundo ([`Coalesce`] sobre el tipo publicado):
//!
//! * el frame fusionado conserva los metadatos del **más nuevo** (tick, coste, deadline,
//!   atrasados, re-anclajes) y suma [`SimFrame::ticks_merged`];
//! * el payload lo decide el mundo: para el agua gana el más nuevo en tick/hash/activo/
//!   pasos y las capas sucias se unen por coordenada (gana la copia más nueva).
//!
//! La cota de memoria es `capacidad del canal + 1` frames: el canal acotado más el que se
//! está fusionando. Un frame fusionado puede llevar más capas que uno normal (la unión por
//! coordenada de los ticks fusionados), pero como mucho **una copia por sección sucia**, así
//! que la memoria queda acotada por el número de secciones, no por el tiempo que el
//! principal esté parado. Al drenar, el espejo resultante es idéntico al de haber drenado
//! cada tick (lo cubren los tests).

use std::sync::mpsc::{SyncSender, TrySendError};

use super::Phase;

/// Frames que caben en el canal de salida, además del que se está fusionando.
///
/// Cota de memoria del camino de publicación: `FRAMES_BACKLOG + 1` frames. Con 8 sobra
/// para absorber el jitter normal del bucle de render (que a 60 fps drena cada 16 ms y el
/// tick publica cada 50 ms: nunca hay más de 1 en vuelo) sin retener MB de capas cuando el
/// principal se atasca.
pub const FRAMES_BACKLOG: usize = 8;

/// Fusión de dos publicaciones cuando el canal de salida está lleno.
///
/// Se implementa por tipo publicado porque solo el mundo sabe qué significa «quedarse con
/// lo más nuevo» para su estado (capas, hashes, contadores).
pub trait Coalesce {
    /// Mete `newer` dentro de `older` (que es más antiguo) sin perder lo que importa.
    fn coalesce(older: &mut Self, newer: Self);
}

/// Sin estado que fusionar.
impl Coalesce for () {
    fn coalesce(_older: &mut Self, _newer: Self) {}
}

/// Un entero: gana el más nuevo.
impl Coalesce for u64 {
    fn coalesce(older: &mut Self, newer: Self) {
        *older = newer;
    }
}

/// Un tick publicado al hilo principal.
///
/// Lleva lo que el mundo construye en la fase de publicación (`payload`) y lo que se midió
/// **fuera** del estado determinista: coste del tick, coste por fase, deadline del
/// marcapasos y contadores de atrasos.
pub struct SimFrame<P> {
    /// Número de tick (0 = primero).
    pub tick: u64,
    /// Nanosegundos del tick completo.
    pub tick_ns: u64,
    /// Nanosegundos por fase, indexados por [`Phase::index`].
    pub phase_ns: [u64; Phase::COUNT],
    /// Microsegundos desde el arranque del hilo medidos **al empezar** el tick (coherente
    /// con [`SimFrame::deadline_us`]; el desvío compara ambos, ver `sim_report`).
    pub elapsed_us: u64,
    /// Deadline que el [`Pacer`](super::Pacer) había fijado para este tick, en µs desde el
    /// arranque. Es la referencia de `alpha` para el render.
    pub deadline_us: u64,
    /// Ticks que el marcapasos dio por perdidos (acumulado).
    pub late_ticks: u64,
    /// Re-anclajes del marcapasos (acumulado).
    pub reanchors: u64,
    /// Ticks que se fusionaron en este frame por falta de hueco en el canal (0 = normal).
    /// Son muestras de métricas que se pierden: el principal las cuenta como perdidas.
    pub ticks_merged: u32,
    /// Lo que el mundo publica en la fase de publicación.
    pub payload: P,
}

impl<P: Coalesce> SimFrame<P> {
    /// Fusiona `newer` en este frame (que es más antiguo).
    ///
    /// Los metadatos pasan a ser los del más nuevo; el coste del tick también (es el que
    /// se puede medir). Los ticks fusionados se suman para que el principal sepa cuántas
    /// muestras no le van a llegar.
    fn absorb(&mut self, newer: SimFrame<P>) {
        P::coalesce(&mut self.payload, newer.payload);
        self.tick = newer.tick;
        self.tick_ns = newer.tick_ns;
        self.phase_ns = newer.phase_ns;
        self.elapsed_us = newer.elapsed_us;
        self.deadline_us = newer.deadline_us;
        self.late_ticks = newer.late_ticks;
        self.reanchors = newer.reanchors;
        self.ticks_merged = self.ticks_merged.saturating_add(newer.ticks_merged + 1);
    }
}

/// Cola de salida acotada: canal acotado + **un** frame en fusión.
///
/// Nunca bloquea: si el canal está lleno se queda como mucho un frame pendiente y los
/// siguientes se fusionan en él. El runner lo posee en su propio hilo.
pub struct FrameOutbox<P> {
    pending: Option<SimFrame<P>>,
}

impl<P> Default for FrameOutbox<P> {
    fn default() -> Self {
        Self { pending: None }
    }
}

impl<P: Coalesce> FrameOutbox<P> {
    /// Cola vacía.
    pub fn new() -> Self {
        Self::default()
    }

    /// Entrega `frame` si hay hueco; si no, lo fusiona con lo pendiente.
    ///
    /// Devuelve `false` solo si el receptor ya no existe (el hilo principal se fue).
    pub fn offer(&mut self, frame: SimFrame<P>, tx: &SyncSender<SimFrame<P>>) -> bool {
        // 1) Lo pendiente se intenta entregar tal cual: así se conserva el detalle si el
        //    principal ya drenó entre dos ticks.
        if let Some(pending) = self.pending.take() {
            match tx.try_send(pending) {
                Ok(()) => {}
                Err(TrySendError::Full(returned)) => self.pending = Some(returned),
                Err(TrySendError::Disconnected(_)) => return false,
            }
        }
        // 2) El frame nuevo; si sigue habiendo uno pendiente, se fusionan.
        let mut frame = frame;
        if let Some(mut older) = self.pending.take() {
            older.absorb(frame);
            frame = older;
        }
        match tx.try_send(frame) {
            Ok(()) => true,
            Err(TrySendError::Full(returned)) => {
                self.pending = Some(returned);
                true
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// Intenta entregar lo pendiente (se usa al cerrar y en los tests).
    ///
    /// Devuelve `true` si no queda nada pendiente.
    pub fn flush(&mut self, tx: &SyncSender<SimFrame<P>>) -> bool {
        let Some(frame) = self.pending.take() else {
            return true;
        };
        match tx.try_send(frame) {
            Ok(()) => true,
            Err(TrySendError::Full(returned)) => {
                self.pending = Some(returned);
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// Frames pendientes de entregar (0 o 1): la mitad «+1» de la cota de memoria.
    pub fn pending_frames(&self) -> usize {
        usize::from(self.pending.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::mpsc;

    /// Payload de prueba que imita al del agua: hash y capas por coordenada.
    #[derive(Debug, Default, PartialEq, Eq)]
    struct Layers {
        hash: u64,
        layers: BTreeMap<u8, u64>,
    }

    impl Coalesce for Layers {
        fn coalesce(older: &mut Self, newer: Self) {
            older.hash = newer.hash;
            older.layers.extend(newer.layers);
            // BTreeMap: orden estable por coordenada, gana la copia más nueva (extend).
        }
    }

    fn frame(tick: u64, layers: &[(u8, u64)], hash: u64) -> SimFrame<Layers> {
        SimFrame {
            tick,
            tick_ns: tick,
            phase_ns: [0; Phase::COUNT],
            elapsed_us: tick * 50_000,
            deadline_us: (tick + 1) * 50_000,
            late_ticks: 0,
            reanchors: 0,
            ticks_merged: 0,
            payload: Layers {
                hash,
                layers: layers.iter().copied().collect(),
            },
        }
    }

    /// Aplica frames como el hilo principal: el payload manda.
    fn apply(frames: &[SimFrame<Layers>]) -> Layers {
        let mut state = Layers::default();
        for frame in frames {
            state.hash = frame.payload.hash;
            state
                .layers
                .extend(frame.payload.layers.iter().map(|(k, v)| (*k, *v)));
        }
        state
    }

    /// Sin drenar 250 ticks, la memoria pendiente queda acotada y el estado final es el
    /// mismo que drenando cada tick.
    #[test]
    fn sin_drenar_la_cola_queda_acotada_y_el_estado_final_es_el_mismo() {
        // La misma cota que usa el runner en producción.
        const CAPACITY: usize = FRAMES_BACKLOG;
        const TICKS: u64 = 250;
        let (tx, rx) = mpsc::sync_channel(CAPACITY);
        let mut outbox = FrameOutbox::new();
        let mut produced = Vec::new();
        for tick in 0..TICKS {
            // Dos capas cambiantes por tick, con valores distintos: si se perdiera una
            // copia más nueva el estado final cambiaría.
            let layers = [(tick as u8 % 7, tick), ((tick as u8 % 5) + 10, tick * 2)];
            // Referencia (un frame por tick) y frame que entra en la cola acotada.
            produced.push(frame(tick, &layers, tick));
            let next = frame(tick, &layers, tick);
            assert!(outbox.offer(next, &tx), "el receptor sigue vivo");
        }
        // Nadie drenó: el canal tiene como mucho CAPACITY frames y el outbox uno.
        let mut delivered = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            delivered.push(frame);
        }
        assert!(
            delivered.len() <= CAPACITY,
            "canal acotado: {}",
            delivered.len()
        );
        assert!(outbox.pending_frames() <= 1);
        assert!(delivered.len() + outbox.pending_frames() <= CAPACITY + 1);
        // Al drenar el pendiente, el total de ticks representados es el de la corrida.
        assert!(outbox.flush(&tx));
        while let Ok(frame) = rx.try_recv() {
            delivered.push(frame);
        }
        let represented: u64 = delivered
            .iter()
            .map(|frame| u64::from(frame.ticks_merged) + 1)
            .sum();
        assert_eq!(represented, TICKS, "no se pierde ningún tick del guion");
        // El estado final (capas + hash) es idéntico al de haber drenado cada tick.
        assert_eq!(apply(&delivered), apply(&produced));
        // Y el último frame entregado es el último tick producido.
        assert_eq!(delivered.last().map(|frame| frame.tick), Some(TICKS - 1));
    }

    /// Con hueco, lo pendiente se entrega tal cual (sin fusionar) y luego entra el nuevo.
    #[test]
    fn con_hueco_lo_pendiente_se_entrega_sin_fusionar() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut outbox = FrameOutbox::new();
        // Primero se llena el canal.
        assert!(outbox.offer(frame(0, &[(0, 0)], 0), &tx));
        // El siguiente no cabe: queda pendiente, sin fusionar todavía.
        assert!(outbox.offer(frame(1, &[(0, 1)], 1), &tx));
        assert_eq!(outbox.pending_frames(), 1);
        // El principal drena el primero.
        let first = rx.try_recv().expect("frame 0");
        assert_eq!(first.tick, 0);
        // El siguiente offer entrega el pendiente tal cual (aprovecha el hueco) y el
        // frame nuevo se queda pendiente: no hay fusión si no hace falta.
        assert!(outbox.offer(frame(2, &[(0, 2)], 2), &tx));
        assert_eq!(outbox.pending_frames(), 1);
        let second = rx.try_recv().expect("frame 1");
        assert_eq!(second.tick, 1);
        assert_eq!(second.ticks_merged, 0, "no hubo fusión");
        assert!(outbox.flush(&tx), "el frame 2 termina de entregarse");
        let third = rx.try_recv().expect("frame 2");
        assert_eq!(third.tick, 2);
        assert_eq!(third.ticks_merged, 0);
    }

    /// Si el receptor desaparece, la cola deja de aceptar frames (sin bloquearse).
    #[test]
    fn sin_receptor_la_cola_no_bloquea_y_devuelve_false() {
        let (tx, rx) = mpsc::sync_channel(1);
        drop(rx);
        let mut outbox = FrameOutbox::new();
        assert!(!outbox.offer(frame(0, &[], 0), &tx));
    }

    /// Un frame fusionado suma los ticks que representa y conserva los metadatos del más
    /// nuevo.
    #[test]
    fn un_frame_fusionado_cuenta_los_ticks_y_guarda_lo_mas_nuevo() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut outbox = FrameOutbox::new();
        assert!(outbox.offer(frame(0, &[(0, 0)], 0), &tx));
        // A partir de aquí el canal está lleno: los siguientes se fusionan en el pendiente.
        for tick in 1..=3 {
            assert!(outbox.offer(frame(tick, &[(0, tick)], tick), &tx));
        }
        let first = rx.try_recv().expect("frame 0");
        assert_eq!(first.tick, 0);
        // El pendiente se entrega al hacer hueco.
        assert!(outbox.flush(&tx));
        let merged = rx.try_recv().expect("frame fusionado");
        assert_eq!(merged.tick, 3, "metadatos del más nuevo");
        assert_eq!(merged.ticks_merged, 2, "los ticks 1..=2 se fusionaron");
        assert_eq!(merged.payload.hash, 3);
        assert_eq!(merged.payload.layers.get(&0), Some(&3));
    }
}
