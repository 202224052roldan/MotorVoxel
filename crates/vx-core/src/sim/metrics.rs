//! Métricas por tick en un anillo de capacidad fija (spec §7.6).
//!
//! El runner mide con `Instant` (fuera del estado determinista) y publica un [`TickSample`]
//! por tick; el hilo principal lo guarda aquí para los percentiles del log. **Ninguna de
//! estas cuentas influye en la simulación**: son solo observación.
//!
//! El anillo **no asigna memoria** una vez creado: se escribe en un array de tamaño fijo y
//! los percentiles se calculan sobre una copia en pila, sin `Vec` ni ordenaciones que
//! reserven memoria (spec §1.4: nada de asignar en el tick).

use super::{Phase, TICK_US};

/// Nanosegundos en un milisegundo.
pub const NS_PER_MS: u64 = 1_000_000;

/// Muestras que guarda el anillo: a 20 Hz son 51,2 s de historia, suficiente para que un
/// p99 no lo mueva un frame suelto y barato de calcular en cada log.
pub const METRICS_CAPACITY: usize = 1_024;

/// Coste medido de un tick: total y desglose por fase.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TickSample {
    /// Nanosegundos del tick completo (ocho fases + publicación).
    pub total_ns: u64,
    /// Nanosegundos de cada fase, indexados por [`Phase::index`].
    pub phase_ns: [u64; Phase::COUNT],
    /// Retraso de arranque del tick: `elapsed_us − deadline_us` al empezar. Es la
    /// latencia del despertar del hilo: con `thread::sleep` en Windows es de décimas de
    /// ms. No afecta al desvío (el deadline es absoluto), pero sí a un `alpha` calculado
    /// desde el deadline.
    pub delay_us: u64,
}

/// Anillo de muestras y contadores acumulados del reloj.
#[derive(Clone, Debug)]
pub struct TickMetrics {
    samples: Box<[TickSample; METRICS_CAPACITY]>,
    /// Muestras válidas guardadas (hasta [`METRICS_CAPACITY`]).
    len: usize,
    /// Siguiente hueco a escribir.
    head: usize,
    ticks: u64,
    late_ticks: u64,
    reanchors: u64,
    /// Muestras perdidas porque la salida fusionó frames (el principal no drenaba).
    lost_ticks: u64,
}

impl Default for TickMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl TickMetrics {
    /// Anillo vacío. La única asignación es la del propio anillo (una vez).
    pub fn new() -> Self {
        Self {
            samples: Box::new([TickSample::default(); METRICS_CAPACITY]),
            len: 0,
            head: 0,
            ticks: 0,
            late_ticks: 0,
            reanchors: 0,
            lost_ticks: 0,
        }
    }

    /// Guarda una muestra; al llegar a [`METRICS_CAPACITY`] sobrescribe la más vieja.
    pub fn record(&mut self, sample: TickSample) {
        self.samples[self.head] = sample;
        self.head = (self.head + 1) % METRICS_CAPACITY;
        self.len = (self.len + 1).min(METRICS_CAPACITY);
    }

    /// Fija los contadores acumulados del reloj (son acumulados, no incrementos: el hilo
    /// de simulación ya los lleva y publicarlos así evita que se desincronicen).
    ///
    /// Son los del hilo que tickea: ticks ejecutados, ticks atrasados y re-anclajes del
    /// marcapasos. Los del render (si los hubiera) no se mezclan aquí.
    pub fn set_counters(&mut self, ticks: u64, late_ticks: u64, reanchors: u64) {
        self.ticks = ticks;
        self.late_ticks = late_ticks;
        self.reanchors = reanchors;
    }

    /// Muestras válidas (0..=[`METRICS_CAPACITY`]).
    pub fn len(&self) -> usize {
        self.len
    }

    /// ¿Todavía no hay muestras?
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Percentil de `tick_ms` en milisegundos (0 si no hay muestras).
    ///
    /// `fraction` en `[0, 1]`; se usa el percentil por rango más cercano
    /// (`ceil(fracción · n) − 1`, acotado). Sin asignar memoria: copia en pila y
    /// `sort_unstable` sobre el trozo vivo.
    pub fn percentile_ms(&self, fraction: f64) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        let mut scratch = [0u64; METRICS_CAPACITY];
        for (index, slot) in scratch.iter_mut().enumerate().take(self.len) {
            *slot = self.samples[index].total_ns;
        }
        scratch[..self.len].sort_unstable();
        let rank = ((fraction.clamp(0.0, 1.0) * self.len as f64).ceil() as usize)
            .saturating_sub(1)
            .min(self.len - 1);
        scratch[rank] as f32 / NS_PER_MS as f32
    }

    /// El tick más caro de la ventana, en milisegundos.
    pub fn max_ms(&self) -> f32 {
        self.samples[..self.len]
            .iter()
            .map(|sample| sample.total_ns)
            .max()
            .unwrap_or(0) as f32
            / NS_PER_MS as f32
    }

    /// Suma `n` muestras perdidas por fusión de frames (el principal no drenaba).
    ///
    /// No entra en los percentiles (no hay muestra) pero se cuenta para que el log no
    /// aparente haber medido más ticks de los que llegaron.
    pub fn record_lost(&mut self, ticks: u64) {
        self.lost_ticks = self.lost_ticks.saturating_add(ticks);
    }

    /// Muestras perdidas acumuladas por fusión de frames.
    pub fn lost_ticks(&self) -> u64 {
        self.lost_ticks
    }

    /// Percentil del **retraso de arranque** del tick, en microsegundos redondeados.
    pub fn delay_percentile_us(&self, fraction: f64) -> u32 {
        if self.len == 0 {
            return 0;
        }
        let mut scratch = [0u64; METRICS_CAPACITY];
        for (slot, sample) in scratch.iter_mut().zip(self.samples[..self.len].iter()) {
            *slot = sample.delay_us;
        }
        scratch[..self.len].sort_unstable();
        let rank = ((fraction.clamp(0.0, 1.0) * self.len as f64).ceil() as usize)
            .saturating_sub(1)
            .min(self.len - 1);
        scratch[rank].min(u64::from(u32::MAX)) as u32
    }

    /// El retraso de arranque más alto de la ventana, en microsegundos.
    pub fn delay_max_us(&self) -> u32 {
        self.samples[..self.len]
            .iter()
            .map(|sample| sample.delay_us)
            .max()
            .unwrap_or(0)
            .min(u64::from(u32::MAX)) as u32
    }

    /// Media, en ms, de la **suma** de varias fases (p. ej. el coste total del agua:
    /// entradas + programados + publicación).
    pub fn phases_mean_ms(&self, phases: &[Phase]) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        let total: u64 = self.samples[..self.len]
            .iter()
            .map(|sample| sum_phases(sample, phases))
            .sum();
        total as f32 / (self.len as f32 * NS_PER_MS as f32)
    }

    /// Percentil, en ms, de la **suma** de varias fases.
    pub fn phases_percentile_ms(&self, phases: &[Phase], fraction: f64) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        let mut scratch = [0u64; METRICS_CAPACITY];
        for (slot, sample) in scratch.iter_mut().zip(self.samples[..self.len].iter()) {
            *slot = sum_phases(sample, phases);
        }
        scratch[..self.len].sort_unstable();
        let rank = ((fraction.clamp(0.0, 1.0) * self.len as f64).ceil() as usize)
            .saturating_sub(1)
            .min(self.len - 1);
        scratch[rank] as f32 / NS_PER_MS as f32
    }

    /// Percentil de una fase concreta en milisegundos (0 si no hay muestras).
    ///
    /// Igual que [`TickMetrics::percentile_ms`] pero sobre la columna de la fase: sirve
    /// para presupuestar sistemas concretos (p. ej. el p95 de los fluidos).
    pub fn phase_percentile_ms(&self, phase: Phase, fraction: f64) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        let index = phase.index();
        let mut scratch = [0u64; METRICS_CAPACITY];
        for (slot, sample) in scratch.iter_mut().zip(self.samples[..self.len].iter()) {
            *slot = sample.phase_ns[index];
        }
        scratch[..self.len].sort_unstable();
        let rank = ((fraction.clamp(0.0, 1.0) * self.len as f64).ceil() as usize)
            .saturating_sub(1)
            .min(self.len - 1);
        scratch[rank] as f32 / NS_PER_MS as f32
    }

    /// Media de una fase en milisegundos (0 si no hay muestras).
    pub fn phase_mean_ms(&self, phase: Phase) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        let index = phase.index();
        let total: u64 = self.samples[..self.len]
            .iter()
            .map(|sample| sample.phase_ns[index])
            .sum();
        total as f32 / (self.len as f32 * NS_PER_MS as f32)
    }

    /// Ticks contados por el reloj.
    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    /// Ticks que el marcapasos dio por perdidos (atrasados).
    pub fn late_ticks(&self) -> u64 {
        self.late_ticks
    }

    /// Re-anclajes del marcapasos (cada uno implica ticks atrasados).
    pub fn reanchors(&self) -> u64 {
        self.reanchors
    }
}

/// Suma de los nanosegundos de un conjunto de fases en una muestra.
fn sum_phases(sample: &TickSample, phases: &[Phase]) -> u64 {
    phases
        .iter()
        .map(|phase| sample.phase_ns[phase.index()])
        .sum()
}

/// Desvío relativo del reloj frente al tiempo real: `(ticks · TICK_US − real_us) / real_us`.
///
/// Positivo = se han ejecutado más ticks de los que tocan (el reloj va por delante).
/// Es la métrica de aceptación de F8-P2: tiene que quedar por debajo del 0,1 %.
pub fn clock_deviation(ticks: u64, real_us: u64) -> f64 {
    if real_us == 0 {
        return 0.0;
    }
    (ticks.saturating_mul(TICK_US) as f64 - real_us as f64) / real_us as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(ms: u64) -> TickSample {
        TickSample {
            total_ns: ms * NS_PER_MS,
            phase_ns: [0; Phase::COUNT],
            delay_us: 0,
        }
    }

    #[test]
    fn el_anillo_se_llena_y_sobrescribe_lo_mas_viejo() {
        let mut metrics = TickMetrics::new();
        assert!(metrics.is_empty());
        assert_eq!(metrics.percentile_ms(0.95), 0.0);
        assert_eq!(metrics.max_ms(), 0.0);

        for value in 0..METRICS_CAPACITY as u64 + 10 {
            metrics.record(sample(value));
        }
        assert_eq!(metrics.len(), METRICS_CAPACITY);
        // La ventana conserva las últimas CAP muestras: de 10 a CAP+9.
        assert_eq!(metrics.percentile_ms(0.0), 10.0);
        assert_eq!(metrics.max_ms(), (METRICS_CAPACITY as u64 + 9) as f32);
    }

    #[test]
    fn los_percentiles_son_los_del_rango_mas_cercano() {
        let mut metrics = TickMetrics::new();
        for value in 1..=100u64 {
            metrics.record(sample(value));
        }
        assert_eq!(metrics.percentile_ms(0.50), 50.0);
        assert_eq!(metrics.percentile_ms(0.95), 95.0);
        assert_eq!(metrics.percentile_ms(0.99), 99.0);
        assert_eq!(metrics.max_ms(), 100.0);
        assert_eq!(metrics.percentile_ms(0.0), 1.0);
        assert_eq!(metrics.percentile_ms(1.0), 100.0);
    }

    #[test]
    fn la_media_por_fase_solo_mira_su_fase() {
        let mut metrics = TickMetrics::new();
        for value in 1..=4u64 {
            metrics.record(TickSample {
                total_ns: value * NS_PER_MS,
                phase_ns: {
                    let mut phases = [0u64; Phase::COUNT];
                    phases[Phase::Scheduled.index()] = value * 2 * NS_PER_MS;
                    phases
                },
                delay_us: 0,
            });
        }
        // 2 (1+2+3+4)/4 = 5 ms de media en la fase programados.
        assert_eq!(metrics.phase_mean_ms(Phase::Scheduled), 5.0);
        assert_eq!(metrics.phase_mean_ms(Phase::Entities), 0.0);
        // Percentil por fase: valores 2, 4, 6, 8 ms -> el p95 es el máximo (8 ms).
        assert_eq!(metrics.phase_percentile_ms(Phase::Scheduled, 0.95), 8.0);
        assert_eq!(metrics.phase_percentile_ms(Phase::Scheduled, 0.0), 2.0);
        assert_eq!(metrics.phase_percentile_ms(Phase::Scheduled, 1.0), 8.0);
    }

    #[test]
    fn las_muestras_perdidas_por_fusion_se_cuentan() {
        let mut metrics = TickMetrics::new();
        assert_eq!(metrics.lost_ticks(), 0);
        metrics.record_lost(3);
        metrics.record_lost(2);
        assert_eq!(metrics.lost_ticks(), 5);
        // No se confunden con ticks medidos.
        assert_eq!(metrics.len(), 0);
        assert_eq!(metrics.ticks(), 0);
    }

    /// El retraso de arranque se mide aparte de las fases y de los percentiles del tick.
    #[test]
    fn el_retraso_de_arranque_tiene_sus_propios_percentiles() {
        let mut metrics = TickMetrics::new();
        for (index, delay) in [0u64, 100, 200, 800].into_iter().enumerate() {
            metrics.record(TickSample {
                total_ns: (index as u64 + 1) * NS_PER_MS,
                phase_ns: [0; Phase::COUNT],
                delay_us: delay,
            });
        }
        assert_eq!(metrics.delay_percentile_us(0.0), 0);
        assert_eq!(metrics.delay_percentile_us(0.5), 100);
        assert_eq!(metrics.delay_percentile_us(0.95), 800);
        assert_eq!(metrics.delay_max_us(), 800);
        // Sin muestras no se inventa nada.
        assert_eq!(TickMetrics::new().delay_percentile_us(0.95), 0);
        assert_eq!(TickMetrics::new().delay_max_us(), 0);
    }

    /// La suma de fases (coste total del agua) tiene media y percentil propios.
    #[test]
    fn la_suma_de_fases_tiene_media_y_percentil() {
        let mut metrics = TickMetrics::new();
        for value in 1..=4u64 {
            let mut phases = [0u64; Phase::COUNT];
            phases[Phase::Inputs.index()] = value * NS_PER_MS;
            phases[Phase::Scheduled.index()] = value * 2 * NS_PER_MS;
            phases[Phase::Publish.index()] = value * 3 * NS_PER_MS;
            phases[Phase::Entities.index()] = 100 * NS_PER_MS; // no entra en la suma
            metrics.record(TickSample {
                total_ns: value * NS_PER_MS,
                phase_ns: phases,
                delay_us: 0,
            });
        }
        let water = [Phase::Inputs, Phase::Scheduled, Phase::Publish];
        // (1+2+3)·1..4 = 6,12,18,24 -> media 15 ms; p95 = 24 ms.
        assert_eq!(metrics.phases_mean_ms(&water), 15.0);
        assert_eq!(metrics.phases_percentile_ms(&water, 0.95), 24.0);
        assert_eq!(metrics.phases_percentile_ms(&water, 0.0), 6.0);
        // Una fase que no está en la lista no cuenta.
        assert_eq!(metrics.phases_mean_ms(&[Phase::Inputs]), 2.5);
    }

    #[test]
    fn el_desvio_del_reloj_se_mide_en_relativo() {
        // 12 000 ticks = 600 s exactos: desvío 0.
        assert_eq!(clock_deviation(12_000, 600_000_000), 0.0);
        // Un tick de más sobre 600 s = +1/12000.
        let above = clock_deviation(12_001, 600_000_000);
        assert!((above - 1.0 / 12_000.0).abs() < 1e-12);
        // Sin tiempo real no se divide por cero.
        assert_eq!(clock_deviation(5, 0), 0.0);
    }

    #[test]
    fn los_contadores_son_acumulados_y_no_se_suman_solos() {
        let mut metrics = TickMetrics::new();
        metrics.set_counters(10, 2, 1);
        metrics.set_counters(20, 3, 4);
        assert_eq!(metrics.ticks(), 20);
        assert_eq!(metrics.late_ticks(), 3);
        assert_eq!(metrics.reanchors(), 4);
    }
}
