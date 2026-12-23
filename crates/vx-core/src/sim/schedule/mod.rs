//! Scheduler y anclas de simulación (F8-P3): niveles L0–L3 con histéresis, buckets y cola
//! de eventos (spec §2.2–2.6 y ADR-003 §3).
//!
//! Piezas:
//!
//! * [`Anchor`]/[`AnchorSet`] — lo que exige datos reales en una zona (jugador, máquina),
//!   en punto fijo y ordenados por id ([`anchor`]).
//! * [`Level`] — L0..L3 con umbrales de entrada y salida (histéresis) y su periodo
//!   ([`levels`], donde viven **todas** las constantes).
//! * [`Scheduler`] — mantiene las entidades, recalcula niveles escalonado y devuelve cada
//!   tick las que tocan, en orden de id, con buckets [`bucket_of`] estables ([`scheduler`]).
//! * [`EventQueue`] — eventos con hora `(tick, seq)` y tope por tick ([`events`]).
//!
//! P3 lo integra en el streamer (anclas) y en el hilo de simulación (entidades sintéticas de
//! [`crate::sim::synthetic`]) y lo mide en el banco. Las entidades reales llegan en F10.

pub mod anchor;
pub mod events;
pub mod levels;
pub mod scheduler;

pub use anchor::{column_of_fixed, fixed_of_column, Anchor, AnchorKind, AnchorSet};
pub use events::{EventQueue, EVENTS_PER_TICK_CAP};
pub use levels::{
    Level, L0_ENTER_BLOCKS, L0_LEAVE_BLOCKS, L1_ENTER_BLOCKS, L1_LEAVE_BLOCKS, L2_ENTER_BLOCKS,
    L2_LEAVE_BLOCKS, LEVEL_COUNT, LEVEL_PERIODS, RELEVEL_PERIOD,
};
pub use scheduler::{bucket_of, Entity, Scheduler};

#[cfg(test)]
mod tests;
