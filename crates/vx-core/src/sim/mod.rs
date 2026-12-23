//! Reloj de simulación, fases del tick y publicación de resultados (F8-P2).
//!
//! F8-P2 separa el **tiempo** del **trabajo**: un tick fijo de 20 Hz corre en su propio
//! hilo con un reloj determinista y el render solo lee lo que se publica al final del tick.
//! Sigue un diseño de paso fijo (acumulador, clamp, tope de catch-up y deadline absoluto),
//! orden fijo de fases, doble buffer, command buffers y métricas, con las decisiones D8-1
//! (hilo dedicado para desacoplar el tick del frame) y D8-2 (un solo hilo por ahora).
//!
//! Reglas que este módulo hace cumplir:
//!
//! * **El estado determinista no lee el reloj.** [`run_tick`] recorre [`Phase::ALL`] y llama a
//!   [`TickWorld`]; no toca `Instant` ni duerme. El hilo real ([`SimRunner`]) es el único
//!   que mide tiempo, y lo mide fuera de la simulación (para dormir, para publicar el
//!   deadline del tick y para las métricas).
//! * **Nada de `f32` acumulado.** [`TickClock`] y [`Pacer`] trabajan en microsegundos
//!   enteros; `alpha` se deriva de enteros ([`alpha_from_deadline`], 1/65536 en
//!   [`TickClock`]) y solo se convierte a `f32` al leerla.
//! * **Catch-up con tope.** Lo que no cabe en [`MAX_CATCH_UP_TICKS`] se descarta y se cuenta:
//!   el mundo va más lento, no acumula deuda (spec §1.3–1.4).
//! * **Un solo sitio con el orden de fases.** [`run_tick`] es la única función que recorre
//!   [`Phase::ALL`]; cambiar el orden es un cambio de especificación y debe romper el golden
//!   run a propósito (§7.2).
//! * **Salida acotada.** El canal del runner es pequeño y fusiona frames cuando el hilo
//!   principal no drena ([`FrameOutbox`]): ni el tick espera al principal ni la memoria
//!   crece sin tope.
//! * **Sin `unsafe` y sin dependencias**: solo `std` (vx-core tiene cero dependencias).
//!
//! Solo implementa el reloj y el esqueleto de fases de P2: scheduler, anclas, updates de
//! bloque, agricultura e IA llegan en P3+ y se enchufan en la fase que les toca.

pub mod behavior;
pub mod blocks;
pub mod body;
pub mod cascade;
mod clock;
pub mod daytime;
pub mod degrade;
pub mod dormant;
mod frames;
pub mod machines;
mod metrics;
pub mod plants;
mod runner;
pub mod schedule;
mod snapshot;
pub mod synthetic;
pub mod weather;

pub use cascade::{
    is_gravity_block, BlockView, Cascade, CascadeStats, CascadeWorld, Gravity, NeighborRule,
    RuleChange, MAX_CHANGES_PER_TICK, MAX_SECTIONS_PER_TICK, NEIGHBOR_OFFSETS,
};
pub use clock::{
    alpha_from_deadline, ClockStep, Pacer, PacerPlan, TickClock, MAX_CATCH_UP_TICKS, MAX_FRAME_US,
    TICK_HZ, TICK_US,
};
pub use dormant::{
    advance as advance_dormant, furnace_period, furnace_period_in_range, DeadlineSystem,
    DormantReport, FurnaceEvent, FurnaceSystem, SyntheticFurnace, FURNACE_EVENT_KIND,
    MAX_DORMANT_TICKS, MAX_FURNACE_PERIOD_TICKS, MIN_FURNACE_PERIOD_TICKS,
};
pub use frames::{Coalesce, FrameOutbox, SimFrame, FRAMES_BACKLOG};
pub use metrics::{clock_deviation, TickMetrics, TickSample, METRICS_CAPACITY, NS_PER_MS};
pub use runner::SimRunner;
pub use snapshot::{lerp_fixed, Snapshot, FIXED_ONE};

/// Las ocho fases de un tick, **en el orden en que se ejecutan** (spec §5.5).
///
/// El orden es especificación: se aplica en un solo sitio ([`run_tick`]) y aquí solo se
/// declara. Las fases que todavía no tienen sistemas (P3+) se ejecutan vacías para que el
/// orden observable no cambie cuando se rellenen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Phase {
    /// 1. Entradas: comandos de este tick (incluidas las fuentes de agua vertidas).
    Inputs,
    /// 2. Scheduled: eventos con hora (fluidos, crecimiento, redstone).
    Scheduled,
    /// 3. Random ticks: ambiente (hierba, hielo, fuego).
    RandomTicks,
    /// 4. Bloques: propagación de updates con tope y profundidad.
    Blocks,
    /// 5. Entidades: IA, decisión, movimiento y colisión.
    Entities,
    /// 6. Interacción: daño, comer, matar.
    Interaction,
    /// 7. Luz y clima: solo secciones sucias y clima por región.
    LightWeather,
    /// 8. Publicación: se construye lo que se envía al hilo principal.
    Publish,
}

impl Phase {
    /// Las ocho fases en orden. **Esta lista es la especificación del orden.**
    pub const ALL: [Phase; 8] = [
        Phase::Inputs,
        Phase::Scheduled,
        Phase::RandomTicks,
        Phase::Blocks,
        Phase::Entities,
        Phase::Interaction,
        Phase::LightWeather,
        Phase::Publish,
    ];

    /// Número de fases (tamaño de los arrays de métricas por fase).
    pub const COUNT: usize = Phase::ALL.len();

    /// Índice estable 0..8, para arrays de métricas y contadores.
    pub const fn index(self) -> usize {
        match self {
            Phase::Inputs => 0,
            Phase::Scheduled => 1,
            Phase::RandomTicks => 2,
            Phase::Blocks => 3,
            Phase::Entities => 4,
            Phase::Interaction => 5,
            Phase::LightWeather => 6,
            Phase::Publish => 7,
        }
    }

    /// Nombre en español para los logs (identificador en inglés, texto en español).
    pub const fn name(self) -> &'static str {
        match self {
            Phase::Inputs => "entradas",
            Phase::Scheduled => "programados",
            Phase::RandomTicks => "ticks aleatorios",
            Phase::Blocks => "bloques",
            Phase::Entities => "entidades",
            Phase::Interaction => "interacción",
            Phase::LightWeather => "luz y clima",
            Phase::Publish => "publicación",
        }
    }
}

/// El mundo que tickea: una función por fase y una publicación al final del tick.
///
/// El runner posee el mundo (`W: Send + 'static`) y solo lo toca en [`run_tick`], así que
/// toda la simulación es determinista: no hay reloj de pared, ni hilos, ni canales dentro
/// de estas dos funciones.
pub trait TickWorld: Send + 'static {
    /// Comandos que llegan desde el hilo principal (entradas del siguiente tick).
    type Command: Send + 'static;
    /// Lo que se publica al hilo principal al final de cada tick. Tiene que saber fusionarse
    /// consigo mismo para que la salida pueda ser acotada ([`Coalesce`]).
    type Published: Coalesce + Send + 'static;

    /// Ejecuta una fase. En [`Phase::Inputs`] recibe los comandos de este tick, **en orden
    /// de llegada**, y solo en esa fase; en las demás la lista va vacía.
    fn run_phase(&mut self, phase: Phase, tick: u64, commands: &[Self::Command]);

    /// Construye lo que se publica al hilo principal. Se llama **una vez** al final del
    /// tick, dentro de la ventana de [`Phase::Publish`] (después de `run_phase(Publish)`).
    fn publish(&mut self, tick: u64) -> Self::Published;
}

/// Observador de fases para medir sin meter el reloj dentro del tick.
///
/// Las métricas necesitan `Instant`, y `Instant` no puede entrar en la función de tick
/// (§5.2: reloj de pared dentro del tick ⇒ desync). Por eso la medición se inyecta como
/// este trait: [`run_tick`] solo avisa «empieza/termina la fase» y quien mide (el runner)
/// lee el reloj en sus propias funciones.
pub trait TickObserver {
    /// La fase va a empezar.
    fn phase_started(&mut self, _phase: Phase) {}
    /// La fase ha terminado.
    fn phase_finished(&mut self, _phase: Phase) {}
}

/// Observador que no mide nada: el camino de los tests y del tick puro.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoObserver;

impl TickObserver for NoObserver {}

/// Ejecuta **un tick completo**: las ocho fases en el orden de [`Phase::ALL`] y, dentro de la
/// fase de publicación, [`TickWorld::publish`].
///
/// Es el único sitio donde se aplica el orden de fases.
pub fn run_tick<W: TickWorld, O: TickObserver>(
    world: &mut W,
    tick: u64,
    commands: &[W::Command],
    observer: &mut O,
) -> W::Published {
    let mut published = None;
    for phase in Phase::ALL {
        observer.phase_started(phase);
        world.run_phase(phase, tick, commands);
        if phase == Phase::Publish {
            published = Some(world.publish(tick));
        }
        observer.phase_finished(phase);
    }
    match published {
        Some(published) => published,
        // Inalcanzable: Phase::ALL siempre contiene Phase::Publish. Se deja explícito (sin
        // `unwrap`/`expect`) para que un cambio futuro de ALL no haga pánico.
        None => world.publish(tick),
    }
}

/// Tick puro sin medición: el que usan los tests y cualquier consumidor que no quiera
/// métricas. Misma semántica que [`run_tick`].
pub fn tick<W: TickWorld>(world: &mut W, tick: u64, commands: &[W::Command]) -> W::Published {
    run_tick(world, tick, commands, &mut NoObserver)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mundo de prueba que apunta la secuencia de fases y cuántas veces se publica.
    #[derive(Default)]
    struct PhaseLog {
        phases: Vec<Phase>,
        publishes: u64,
    }

    impl TickWorld for PhaseLog {
        type Command = ();
        type Published = u64;

        fn run_phase(&mut self, phase: Phase, _tick: u64, _commands: &[()]) {
            self.phases.push(phase);
        }

        fn publish(&mut self, _tick: u64) -> u64 {
            self.publishes += 1;
            self.publishes
        }
    }

    /// El orden de fases es especificación: cada tick recorre `Phase::ALL` exactamente.
    #[test]
    fn el_orden_de_fases_es_phase_all_en_cada_tick() {
        let mut world = PhaseLog::default();
        for tick in 0..3 {
            let published = run_one(&mut world, tick);
            assert_eq!(published, tick + 1, "publish se llama una vez por tick");
        }
        let expected: Vec<Phase> = (0..3).flat_map(|_| Phase::ALL).collect();
        assert_eq!(world.phases, expected);
        assert_eq!(world.publishes, 3);
    }

    /// Las ocho fases tienen índice y nombre propios (el nombre es el que sale en los logs).
    #[test]
    fn las_ocho_fases_tienen_indice_y_nombre_unicos() {
        assert_eq!(Phase::COUNT, 8);
        let mut indexes: Vec<usize> = Phase::ALL.iter().map(|phase| phase.index()).collect();
        indexes.sort_unstable();
        assert_eq!(indexes, (0..8).collect::<Vec<_>>());
        let mut names: Vec<&str> = Phase::ALL.iter().map(|phase| phase.name()).collect();
        assert!(names.iter().all(|name| !name.is_empty()));
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 8, "ningún nombre repetido");
    }

    /// El observador ve la misma secuencia que recorre run_tick (las métricas no cambian
    /// lo que se ejecuta).
    #[test]
    fn el_observador_ve_la_misma_secuencia_de_fases() {
        #[derive(Default)]
        struct Observer {
            phases: Vec<Phase>,
        }
        impl TickObserver for Observer {
            fn phase_finished(&mut self, phase: Phase) {
                self.phases.push(phase);
            }
        }

        let mut world = PhaseLog::default();
        let mut observer = Observer::default();
        run_tick(&mut world, 0, &[], &mut observer);
        assert_eq!(observer.phases, Phase::ALL);
    }

    /// Atajo del mundo sin comandos, para los tests de orden. (Se llama por ruta completa
    /// porque el parámetro se llama igual que la función tick y la taparía.)
    fn run_one(world: &mut PhaseLog, tick: u64) -> u64 {
        crate::sim::tick(world, tick, &[])
    }
}
