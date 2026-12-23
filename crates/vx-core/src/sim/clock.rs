//! Reloj de tick: acumulador entero, tope de catch-up y marcapasos con deadline absoluto.
//!
//! Dos piezas distintas, las dos **puras** (no leen `Instant`, no duermen, se testean con
//! tiempos sintéticos):
//!
//! * [`Pacer`] — el marcapasos del hilo de simulación (spec §1.3): deadline **absoluto**
//!   `inicio + n · TICK_US` en vez de `sleep(periodo)`, para que el error no se acumule.
//!   Si va atrasado más de [`MAX_CATCH_UP_TICKS`] ticks, re-ancla y cuenta los perdidos.
//!   Es el reloj que usa el juego (variante D8-1(a): hilo dedicado).
//! * [`TickClock`] — el acumulador de «Fix Your Timestep!» (spec §1.2): recibe cuántos
//!   microsegundos han pasado y devuelve cuántos ticks toca ejecutar, cuánto se ha
//!   recortado y la fracción `alpha` del siguiente tick. Es la variante **monohilo**
//!   (D8-1(b)) para un bucle que tickea y renderiza en el mismo hilo; el juego **no** la
//!   usa: con la simulación en el hilo `vx-sim`, el `alpha` de presentación sale del
//!   deadline del último tick publicado ([`alpha_from_deadline`]).
//!
//! Los contadores son enteros (`u64`): nada de `f32` acumulado entre frames (AGENTS §9).

/// Ticks de simulación por segundo (spec §1.1: 20 tps como Minecraft).
pub const TICK_HZ: u32 = 20;
/// Duración de un tick en microsegundos (`1_000_000 / TICK_HZ`, exacto: 50 000).
pub const TICK_US: u64 = 1_000_000 / TICK_HZ as u64;
/// Tope de un frame: 250 ms (spec §1.2, el clamp anti-pestañeo de Fiedler). Un frame más
/// largo se recorta; el tiempo recortado se cuenta y **no** se recupera.
pub const MAX_FRAME_US: u64 = 250_000;
/// Tope de ticks que un mismo plan del marcapasos puede ejecutar (spec §1.2: `MAX_PASOS`
/// 2..3, nunca infinito).
///
/// Se eligen **3** porque el marcapasos solo puede recuperar lo que ya ha vencido: 3 ticks
/// son **150 ms** de tirón del sistema operativo (un pico de carga, un cambio de contexto
/// largo, un page fault) que se absorben sin perder ningún tick. El coste del peor caso es
/// el de 3 ticks seguidos en un solo plan (~3 × 2 ms = 6 ms con el presupuesto de tick de
/// §7.6) y ocurre una vez: no se arrastra al plan siguiente. Con 2 el tirón absorbido baja
/// a 100 ms; con 4+ el peor caso se acerca a un frame de 60 fps completo y la recuperación
/// realimenta el retraso (la espiral de §1.4). Lo que no cabe se descarta y se cuenta: el
/// mundo va más lento, no acumula deuda.
pub const MAX_CATCH_UP_TICKS: u32 = 3;

/// `alpha` de presentación a partir del deadline del último tick publicado (F8-P2).
///
/// El render interpola `previous → current` con la fracción de tiempo transcurrida desde
/// que **tocaba** el tick: `(ahora − deadline) / TICK_US`, recortada a `[0, 1]`. Todo
/// entero y `f32` solo al final, así que no acumula error. Si el hilo principal se atrasa
/// más de un tick satura en 1: quedarse en el último estado es mejor que extrapolar.
///
/// El deadline lo publica el runner en [`SimFrame::deadline_us`](super::SimFrame) y el
/// «ahora» sale del arranque del hilo de simulación, no de un acumulador aparte.
pub fn alpha_from_deadline(now_us: u64, deadline_us: u64) -> f32 {
    let delta_us = now_us.saturating_sub(deadline_us).min(TICK_US);
    delta_us as f32 / TICK_US as f32
}

/// Resultado de avanzar el reloj de un frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClockStep {
    /// Ticks que toca ejecutar en este frame (0..=MAX_CATCH_UP_TICKS).
    pub ticks: u32,
    /// Microsegundos descartados: el recorte del clamp de frame más los de catch-up.
    pub clipped_us: u64,
    /// Ticks descartados por el tope de catch-up (su tiempo va en `clipped_us`).
    pub clipped_ticks: u32,
    /// Fracción del siguiente tick, en `[0, 1)`, derivada del acumulador entero.
    pub alpha: f32,
}

/// Acumulador entero de tiempo de simulación (spec §1.2), variante **monohilo** (D8-1(b)).
///
/// El estado es un `u64` de microsegundos y contadores enteros; no hay ningún `f32`
/// guardado. `alpha` se calcula al vuelo desde el acumulador:
/// `round(acumulador / TICK_US * 65536) / 65536`, así que el valor no deriva aunque el
/// reloj corra durante horas.
///
/// El juego **no usa** este reloj: con la simulación en el hilo `vx-sim`, el número de
/// ticks lo decide el [`Pacer`] y el `alpha` de presentación se calcula con
/// [`alpha_from_deadline`] a partir del deadline del último tick publicado. Se conserva
/// como acumulador puro para un bucle de un solo hilo (la otra variante de D8-1) y para
/// comparar ambas.
#[derive(Clone, Debug, Default)]
pub struct TickClock {
    accumulator_us: u64,
    ticks: u64,
    consumed_us: u64,
    clipped_us: u64,
    clipped_ticks: u64,
}

impl TickClock {
    /// Reloj a cero.
    pub fn new() -> Self {
        Self::default()
    }

    /// Avanza el reloj `elapsed_us` microsegundos y decide cuántos ticks toca.
    ///
    /// 1. El frame se recorta a [`MAX_FRAME_US`] (lo que sobra se cuenta en `clipped_us`).
    /// 2. Se ejecutan los ticks que quepan en el acumulador, como mucho
    ///    [`MAX_CATCH_UP_TICKS`]; los que sobran se **descartan** y se cuentan en
    ///    `clipped_ticks` (el mundo va más lento, no acumula deuda).
    /// 3. El acumulador se queda siempre con menos de un tick, así que `alpha` ∈ `[0, 1)`.
    pub fn advance(&mut self, elapsed_us: u64) -> ClockStep {
        let clamped_us = elapsed_us.min(MAX_FRAME_US);
        let clipped_frame_us = elapsed_us - clamped_us;
        self.clipped_us += clipped_frame_us;
        self.accumulator_us += clamped_us;

        let due_ticks = self.accumulator_us / TICK_US;
        let ticks = due_ticks.min(u64::from(MAX_CATCH_UP_TICKS));
        let clipped_ticks = due_ticks - ticks;
        // Se descuenta **todo** lo debido, no solo lo ejecutado: el resto se descarta y no
        // queda como deuda (si quedara, el frame siguiente volvería a saturar el tope).
        self.accumulator_us -= due_ticks * TICK_US;
        self.clipped_ticks += clipped_ticks;
        self.clipped_us += clipped_ticks * TICK_US;

        self.ticks += ticks;
        self.consumed_us += ticks * TICK_US;

        ClockStep {
            ticks: ticks as u32,
            clipped_us: clipped_frame_us + clipped_ticks * TICK_US,
            clipped_ticks: clipped_ticks as u32,
            alpha: self.alpha(),
        }
    }

    /// Fracción del siguiente tick en `[0, 1)`, derivada del acumulador entero (1/65536).
    pub fn alpha(&self) -> f32 {
        self.alpha_fixed() as f32 / 65_536.0
    }

    /// La misma fracción en punto fijo 1/65536 (0..=65535).
    pub fn alpha_fixed(&self) -> u16 {
        // El acumulador es siempre < TICK_US, así que la cuenta no desborda `u64`.
        ((self.accumulator_us * 65_536) / TICK_US) as u16
    }

    /// Ticks ejecutados desde el arranque.
    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    /// Microsegundos consumidos por ticks ejecutados (`ticks · TICK_US`).
    pub fn consumed_us(&self) -> u64 {
        self.consumed_us
    }

    /// Microsegundos descartados (clamp de frame + catch-up).
    pub fn clipped_us(&self) -> u64 {
        self.clipped_us
    }

    /// Ticks descartados por el tope de catch-up.
    pub fn clipped_ticks(&self) -> u64 {
        self.clipped_ticks
    }

    /// Microsegundos acumulados que aún no llegan a un tick.
    pub fn accumulator_us(&self) -> u64 {
        self.accumulator_us
    }

    /// Desvío relativo del reloj frente al tiempo real medido (§7.6):
    /// `(ticks · TICK_US − µs_reales) / µs_reales`. Positivo = el reloj va por delante.
    pub fn deviation(&self, real_us: u64) -> f64 {
        super::metrics::clock_deviation(self.ticks, real_us)
    }
}

/// Lo que toca hacer en este instante según el marcapasos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PacerPlan {
    /// Ticks que toca ejecutar ya (0..=MAX_CATCH_UP_TICKS).
    pub ticks: u32,
    /// Microsegundos hasta el siguiente deadline (0 = hay trabajo ahora mismo).
    pub sleep_us: u64,
    /// Ticks descartados por ir atrasado en esta llamada (re-anclaje).
    pub late_ticks: u32,
    /// Deadline del **primer** tick de este plan, en µs desde el arranque. El tick `k` de
    /// los concedidos vencía en `first_deadline_us + k · TICK_US`; el runner lo publica en
    /// [`SimFrame::deadline_us`](super::SimFrame::deadline_us) para calcular `alpha`. Si
    /// `ticks == 0` es el deadline del siguiente tick (todavía no ejecutado).
    pub first_deadline_us: u64,
}

/// Marcapasos del hilo de simulación: deadline **absoluto** `inicio + n · TICK_US`.
///
/// Es puro: recibe el «ahora» en microsegundos y devuelve qué hacer. El hilo real lo llama
/// con `Instant` **fuera** del estado determinista (el tick nunca ve el reloj).
///
/// Si el hilo se retrasa más de lo que el tope de catch-up puede recuperar, se re-ancla al
/// «ahora» (`deadline = ahora + TICK_US`) y cuenta los deadlines que se perdió: el mundo va
/// más lento pero no arrastra deuda (spec §1.3).
#[derive(Clone, Debug, Default)]
pub struct Pacer {
    next_deadline_us: u64,
    ticks: u64,
    late_ticks: u64,
    reanchors: u64,
}

impl Pacer {
    /// Marcapasos anclado en `start_us`: el primer tick vence un [`TICK_US`] después.
    pub fn new(start_us: u64) -> Self {
        Self {
            next_deadline_us: start_us + TICK_US,
            ticks: 0,
            late_ticks: 0,
            reanchors: 0,
        }
    }

    /// ¿Qué toca hacer en `now_us`?
    pub fn plan(&mut self, now_us: u64) -> PacerPlan {
        // Deadline del primer tick concedido: el runner lo necesita para publicar la hora a
        // la que tocaba cada tick (referencia de `alpha`).
        let first_deadline_us = self.next_deadline_us;
        let mut ticks = 0u32;
        while ticks < MAX_CATCH_UP_TICKS && self.next_deadline_us <= now_us {
            ticks += 1;
            self.next_deadline_us += TICK_US;
        }
        let mut late_ticks = 0u32;
        if self.next_deadline_us <= now_us {
            // Atrasado más allá del tope: se re-ancla y se cuentan los deadlines perdidos.
            // `+ 1` porque el deadline que ya venció y no se puede recuperar también cuenta.
            let behind_us = now_us - self.next_deadline_us;
            late_ticks = ((behind_us / TICK_US) + 1).min(u64::from(u32::MAX)) as u32;
            self.late_ticks += u64::from(late_ticks);
            self.reanchors += 1;
            self.next_deadline_us = now_us + TICK_US;
        }
        self.ticks += u64::from(ticks);
        PacerPlan {
            ticks,
            sleep_us: self.next_deadline_us.saturating_sub(now_us),
            late_ticks,
            first_deadline_us,
        }
    }

    /// Ticks concedidos por el marcapasos desde el arranque.
    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    /// Ticks atrasados acumulados (perdidos por re-anclaje).
    pub fn late_ticks(&self) -> u64 {
        self.late_ticks
    }

    /// Re-anclajes hechos (cada uno implica ticks atrasados).
    pub fn reanchors(&self) -> u64 {
        self.reanchors
    }

    /// Deadline del siguiente tick, en microsegundos desde el arranque.
    pub fn next_deadline_us(&self) -> u64 {
        self.next_deadline_us
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SplitMix64 con semilla explícita: nada de `thread_rng` (AGENTS §9).
    struct SplitMix64(u64);

    impl SplitMix64 {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn between(&mut self, lo: i64, hi: i64) -> i64 {
            let span = (hi - lo + 1) as u64;
            lo + (self.next() % span) as i64
        }
    }

    /// 10 minutos simulados a ~60 fps con jitter determinista: el reloj tiene que dar
    /// 12 000 ticks (±1) y un desvío < 0,1 % (aceptación de F8-P2).
    #[test]
    fn diez_minutos_a_sesenta_fps_dan_doce_mil_ticks_sin_desvio() {
        const FRAMES: u64 = 36_000;
        const TOTAL_US: u64 = 600 * 1_000_000;
        let mut rng = SplitMix64::new(0xF82C_10C4);
        let mut frames = Vec::with_capacity(FRAMES as usize);
        let mut previous = 0u64;
        for index in 1..=FRAMES {
            // Objetivo monótono con jitter de ±3 ms: la suma sigue siendo 600 s salvo el
            // jitter de los extremos, así que el desvío esperado es del orden de 1e-5.
            let base = (index * TOTAL_US / FRAMES) as i64;
            let target = (base + rng.between(-3_000, 3_000)).max(previous as i64 + 1);
            let elapsed = target as u64 - previous;
            assert!(
                elapsed > 0 && elapsed < MAX_FRAME_US,
                "frame {index}: {elapsed} µs"
            );
            frames.push(elapsed);
            previous = target as u64;
        }

        let mut clock = TickClock::new();
        let mut ticks = 0u64;
        for &elapsed in &frames {
            let step = clock.advance(elapsed);
            assert!(step.clipped_ticks == 0, "ningún frame debe recortarse");
            assert!((0.0..1.0).contains(&step.alpha), "alpha fuera de [0,1)");
            ticks += u64::from(step.ticks);
        }
        let real_us: u64 = frames.iter().sum();
        assert!(ticks.abs_diff(12_000) <= 1, "ticks = {ticks}");
        assert_eq!(ticks, clock.ticks());
        assert!(
            clock.deviation(real_us).abs() < 0.001,
            "desvío = {}",
            clock.deviation(real_us)
        );
        assert_eq!(clock.clipped_ticks(), 0);
        assert_eq!(clock.consumed_us(), ticks * TICK_US);
        assert!(clock.accumulator_us() < TICK_US);
    }

    /// El mismo guion de frames produce los mismos ticks y los mismos contadores.
    #[test]
    fn el_mismo_guion_da_el_mismo_reloj() {
        let frames: Vec<u64> = {
            let mut rng = SplitMix64::new(7);
            (0..1_000)
                .map(|_| rng.between(8_000, 24_000) as u64)
                .collect()
        };
        let mut first = TickClock::new();
        let mut second = TickClock::new();
        for &elapsed in &frames {
            first.advance(elapsed);
            second.advance(elapsed);
        }
        assert_eq!(first.ticks(), second.ticks());
        assert_eq!(first.consumed_us(), second.consumed_us());
        assert_eq!(first.clipped_us(), second.clipped_us());
        assert_eq!(first.clipped_ticks(), second.clipped_ticks());
        assert_eq!(first.alpha_fixed(), second.alpha_fixed());
    }

    /// Un frame de 1 s se recorta: como mucho MAX_CATCH_UP_TICKS ticks y todo el tiempo
    /// descartado queda contado (ni se pierde ni se recupera después).
    #[test]
    fn un_frame_de_un_segundo_se_recorta_y_se_cuenta() {
        let mut clock = TickClock::new();
        let step = clock.advance(1_000_000);
        assert_eq!(step.ticks, MAX_CATCH_UP_TICKS);
        assert!(
            step.clipped_ticks > 0,
            "el tope de catch-up tiene que recortar"
        );
        assert!(step.clipped_us > 0);
        assert_eq!(
            u64::from(step.ticks) * TICK_US + step.clipped_us,
            1_000_000,
            "todo el tiempo del frame tiene que estar contado"
        );
        assert!(step.alpha < 1.0);
        // El frame siguiente vuelve a la normalidad: no arrastra deuda.
        let step = clock.advance(16_667);
        assert_eq!(step.ticks, 0);
        // Recortes: de los 5 ticks que caben en el clamp de 250 ms se ejecutaron 3, así
        // que 2 se descartaron (no se quedaron como deuda).
        assert_eq!(
            clock.clipped_ticks(),
            MAX_FRAME_US / TICK_US - u64::from(MAX_CATCH_UP_TICKS)
        );
        // 750 ms del clamp de frame + los ticks descartados por el tope, todo contado.
        assert_eq!(
            clock.clipped_us(),
            1_000_000 - u64::from(MAX_CATCH_UP_TICKS) * TICK_US
        );
    }

    /// `alpha` está siempre en [0, 1) y se acerca a 1 antes del siguiente tick.
    #[test]
    fn alpha_esta_siempre_en_rango() {
        let mut clock = TickClock::new();
        assert_eq!(clock.alpha(), 0.0);
        clock.advance(25_000);
        assert!(
            (clock.alpha() - 0.5).abs() < 0.001,
            "alpha = {}",
            clock.alpha()
        );
        clock.advance(24_999);
        assert!(clock.alpha() < 1.0);
        assert_eq!(clock.ticks(), 0);
        clock.advance(1);
        assert_eq!(clock.ticks(), 1);
        assert_eq!(clock.alpha(), 0.0);
    }

    /// El marcapasos va por deadline absoluto: un tick por periodo, sin deriva.
    #[test]
    fn el_marcapasos_va_por_deadline_absoluto() {
        let mut pacer = Pacer::new(0);
        assert_eq!(pacer.next_deadline_us(), TICK_US);
        let plan = pacer.plan(0);
        assert_eq!(plan.ticks, 0);
        assert_eq!(plan.sleep_us, TICK_US);
        assert_eq!(plan.late_ticks, 0);

        // Un tick exacto: se ejecuta y el marcapasos queda a la espera del siguiente.
        let plan = pacer.plan(TICK_US);
        assert_eq!(plan.ticks, 1);
        assert_eq!(
            plan.sleep_us, TICK_US,
            "ya hay que esperar al deadline siguiente"
        );
        assert_eq!(pacer.next_deadline_us(), 2 * TICK_US);
        assert_eq!(
            plan.first_deadline_us, TICK_US,
            "deadline del tick concedido"
        );

        // Llegar 10 µs tarde no pierde nada: el deadline sigue siendo absoluto.
        let plan = pacer.plan(2 * TICK_US + 10);
        assert_eq!(plan.ticks, 1);
        assert_eq!(plan.sleep_us, TICK_US - 10);
        assert_eq!(plan.first_deadline_us, 2 * TICK_US);
        assert_eq!(pacer.next_deadline_us(), 3 * TICK_US);
    }

    /// Atrasarse mucho re-ancla y cuenta los ticks perdidos, sin acumular deuda.
    #[test]
    fn el_marcapasos_reancla_y_cuenta_los_ticks_atrasados() {
        let mut pacer = Pacer::new(0);
        pacer.plan(TICK_US); // un tick normal, deadline = 100 000
        let plan = pacer.plan(1_000_000);
        assert_eq!(plan.ticks, MAX_CATCH_UP_TICKS, "tope de catch-up");
        assert_eq!(
            plan.first_deadline_us, 100_000,
            "el primer tick concedido vencía en el deadline viejo"
        );
        assert_eq!(
            plan.late_ticks, 16,
            "1 000 000 − 250 000 en periodos de 50 000, +1"
        );
        assert_eq!(plan.sleep_us, TICK_US, "re-anclado a ahora + TICK_US");
        assert_eq!(pacer.next_deadline_us(), 1_050_000);
        assert_eq!(pacer.late_ticks(), 16);
        assert_eq!(pacer.reanchors(), 1);
        // Ya no arrastra deuda: el siguiente plan es un tick normal.
        let plan = pacer.plan(1_050_000);
        assert_eq!(plan.ticks, 1);
        assert_eq!(plan.late_ticks, 0);
    }

    /// `alpha` de presentación: sale del deadline del último tick publicado, entero y
    /// saturado, sin acumulador propio que pueda desviarse.
    #[test]
    fn alpha_desde_el_deadline_del_tick_publicado() {
        // Justo al publicar: alpha 0.
        assert_eq!(alpha_from_deadline(1_000_000, 1_000_000), 0.0);
        // Medio tick después: 0,5.
        assert!((alpha_from_deadline(1_025_000, 1_000_000) - 0.5).abs() < 1e-6);
        // Un tick después: satura en 1 (no extrapola).
        assert_eq!(alpha_from_deadline(1_050_000, 1_000_000), 1.0);
        assert_eq!(alpha_from_deadline(9_000_000, 1_000_000), 1.0);
        // Si el «ahora» va por detrás del deadline (relojes desordenados) no baja de 0.
        assert_eq!(alpha_from_deadline(900_000, 1_000_000), 0.0);
        // Es monótona dentro del tick.
        let mut previous = 0.0;
        for delta in [0u64, 10_000, 25_000, 49_999, 50_000] {
            let alpha = alpha_from_deadline(1_000_000 + delta, 1_000_000);
            assert!(alpha >= previous, "alpha monótona en el tick");
            assert!((0.0..=1.0).contains(&alpha));
            previous = alpha;
        }
    }

    /// El plan del marcapasos es reproducible con los mismos «ahoras» (sin dormir).
    #[test]
    fn el_marcapasos_es_reproducible() {
        let nows = [0u64, 50_000, 99_000, 400_000, 400_001, 2_000_000, 2_050_000];
        let mut first = Pacer::new(0);
        let mut second = Pacer::new(0);
        for &now in &nows {
            assert_eq!(first.plan(now), second.plan(now));
        }
        assert_eq!(first.ticks(), second.ticks());
        assert_eq!(first.late_ticks(), second.late_ticks());
    }
}
