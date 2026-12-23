//! F7-P8: controlador de degradación por calidad (opt-in, determinista, solo CPU).
//!
//! Observa el frame p95 de cada ventana de reporte (≈1 s) y, si supera el umbral
//! durante N ventanas consecutivas, baja el tier de luces dinámicas por sección por
//! los escalones medidos en F7-P6 (32 → 16 → 8 → 4). Con histéresis simétrica: para
//! volver a subir exige M ventanas consecutivas bajo el umbral, con M ≥ N, de modo
//! que una señal ruidosa alrededor del umbral no oscile.
//!
//! Límites deliberados:
//!
//! * **Solo CPU y solo un número**: cambia el tier del selector de luces. No
//!   re-meshea, no cambia políticas de carga del streamer, no oculta triángulos y no
//!   toca la rejilla de luz (misma regla D4 de P6). El shader y el camino son los
//!   mismos para cualquier tier.
//! * **Sin readback por frame**: la entrada es el p95 que el hilo principal ya
//!   calcula para el log [stats], una vez por ventana de reporte.
//! * **Parámetros finitos y acotados**: umbral, ventanas y tiers se validan al
//!   construir; una muestra no finita o no positiva se ignora sin romper las rachas.
//! * **Apagado por defecto**: solo se construye con --auto-quality, que exige un
//!   umbral explícito (--quality-target-ms) porque ningún umbral está decidido: los
//!   valores del documento de P8 son una propuesta para el dueño, no una decisión.
//! * **La atmósfera no se degrada aquí**: en P7 el coste del cielo es por píxel y
//!   fijo (un triángulo de pantalla completa); la densidad de niebla k cambia la
//!   apariencia, no el coste medido. No hay un dial de calidad/coste medido para la
//!   atmósfera, así que el controlador no la toca en lugar de inventar uno.

/// Escalones de tier medidos en F7-P6 (§8.2), en orden de degradación.
pub const DEFAULT_TIERS: [u8; 4] = [32, 16, 8, 4];

/// Umbral mínimo aceptado en ms: por debajo de eso cualquier escena real lo supera.
pub const MIN_TARGET_MS: f32 = 0.5;
/// Umbral máximo aceptado en ms: por encima de un frame completo no hay señal útil.
pub const MAX_TARGET_MS: f32 = 1_000.0;

/// Configuración del controlador. Todos los campos se validan en
/// [QualityController::new].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualityConfig {
    /// Umbral de frame p95 en milisegundos. Es una **propuesta pendiente del dueño**:
    /// el CLI la exige explícita para no fijar una decisión que no se tomó.
    pub target_p95_ms: f32,
    /// Ventanas consecutivas por encima del umbral para bajar un escalón (N ≥ 1).
    pub degrade_windows: u32,
    /// Ventanas consecutivas bajo el umbral para subir un escalón (M ≥ N).
    pub recover_windows: u32,
    /// Escalones de tier en orden de degradación; el primero es el tier inicial.
    pub tiers: [u8; 4],
}

impl Default for QualityConfig {
    fn default() -> Self {
        Self {
            target_p95_ms: 8.0,
            degrade_windows: 3,
            recover_windows: 6,
            tiers: DEFAULT_TIERS,
        }
    }
}

/// Error de configuración del controlador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QualityError {
    /// Umbral no finito o fuera de MIN_TARGET_MS..=MAX_TARGET_MS.
    Target,
    /// Ventanas de degradación o recuperación en cero.
    Windows,
    /// La recuperación exige al menos tantas ventanas como la degradación (histéresis).
    Hysteresis,
    /// Los tiers deben estar en 1..=32, estrictamente descendentes y sin repetidos.
    Tiers,
}

impl std::fmt::Display for QualityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Target => write!(
                f,
                "el umbral p95 debe ser finito y estar entre {MIN_TARGET_MS} y {MAX_TARGET_MS} ms"
            ),
            Self::Windows => {
                write!(
                    f,
                    "las ventanas de degradación y recuperación deben ser ≥ 1"
                )
            }
            Self::Hysteresis => write!(
                f,
                "la recuperación exige al menos tantas ventanas como la degradación (histéresis)"
            ),
            Self::Tiers => {
                write!(
                    f,
                    "los tiers deben estar en 1..=32 y ser estrictamente descendentes"
                )
            }
        }
    }
}

impl std::error::Error for QualityError {}

/// Controlador incremental de tier. El estado son dos rachas y un índice de escalón;
/// la salida es el nuevo tier solo cuando cambia, para que el llamante suba un
/// uniforme y registre un log por cambio real.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualityController {
    config: QualityConfig,
    tier_index: usize,
    over_streak: u32,
    under_streak: u32,
    changes: u64,
}

impl QualityController {
    /// Construye el controlador validando toda la configuración.
    pub fn new(config: QualityConfig) -> Result<Self, QualityError> {
        if !config.target_p95_ms.is_finite()
            || !(MIN_TARGET_MS..=MAX_TARGET_MS).contains(&config.target_p95_ms)
        {
            return Err(QualityError::Target);
        }
        if config.degrade_windows == 0 || config.recover_windows == 0 {
            return Err(QualityError::Windows);
        }
        if config.recover_windows < config.degrade_windows {
            return Err(QualityError::Hysteresis);
        }
        let descending =
            config
                .tiers
                .iter()
                .zip(config.tiers.iter().skip(1))
                .all(|(higher, lower)| {
                    (1..=32).contains(higher) && (1..=32).contains(lower) && higher > lower
                });
        if !descending {
            return Err(QualityError::Tiers);
        }
        Ok(Self {
            config,
            tier_index: 0,
            over_streak: 0,
            under_streak: 0,
            changes: 0,
        })
    }

    /// Configuración vigente.
    pub fn config(&self) -> QualityConfig {
        self.config
    }

    /// Tier actual (el de la posición del índice de escalones).
    pub fn tier(&self) -> u8 {
        self.config.tiers[self.tier_index]
    }

    /// Número de cambios de tier aplicados desde el arranque.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Avanza una ventana con el frame p95 medido y devuelve el nuevo tier **solo si
    /// cambió**.
    ///
    /// Una muestra no finita o no positiva no avanza ninguna racha: no puede degradar
    /// por un error de medición ni recuperarse por uno. Las rachas se reinician al
    /// cambiar de tier para exigir de nuevo la racha completa antes del siguiente
    /// escalón (sin carreras acumuladas).
    pub fn on_window(&mut self, frame_p95_ms: f32) -> Option<u8> {
        if !frame_p95_ms.is_finite() || frame_p95_ms <= 0.0 {
            return None;
        }
        if frame_p95_ms > self.config.target_p95_ms {
            self.under_streak = 0;
            self.over_streak = self.over_streak.saturating_add(1);
            if self.over_streak >= self.config.degrade_windows
                && self.tier_index + 1 < self.config.tiers.len()
            {
                self.tier_index += 1;
                self.over_streak = 0;
                self.under_streak = 0;
                self.changes = self.changes.saturating_add(1);
                return Some(self.config.tiers[self.tier_index]);
            }
        } else {
            self.over_streak = 0;
            self.under_streak = self.under_streak.saturating_add(1);
            if self.under_streak >= self.config.recover_windows && self.tier_index > 0 {
                self.tier_index -= 1;
                self.over_streak = 0;
                self.under_streak = 0;
                self.changes = self.changes.saturating_add(1);
                return Some(self.config.tiers[self.tier_index]);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Oráculo independiente: recalcula el tier desde cero recorriendo toda la
    /// historia de ventanas con las mismas reglas, escrito de otra forma (contadores
    /// locales y decisión explícita por rama). No comparte código con
    /// [QualityController::on_window].
    fn oracle_tier(config: &QualityConfig, windows: &[f32]) -> u8 {
        let mut tier_index = 0usize;
        let mut over = 0u32;
        let mut under = 0u32;
        for &window in windows {
            if !(window.is_finite() && window > 0.0) {
                continue;
            }
            if window > config.target_p95_ms {
                over += 1;
                under = 0;
                if over >= config.degrade_windows && tier_index + 1 < config.tiers.len() {
                    tier_index += 1;
                    over = 0;
                    under = 0;
                }
            } else {
                under += 1;
                over = 0;
                if under >= config.recover_windows && tier_index > 0 {
                    tier_index -= 1;
                    over = 0;
                    under = 0;
                }
            }
        }
        config.tiers[tier_index]
    }

    fn config() -> QualityConfig {
        QualityConfig {
            target_p95_ms: 4.0,
            degrade_windows: 2,
            recover_windows: 3,
            tiers: DEFAULT_TIERS,
        }
    }

    #[test]
    fn la_configuracion_invalida_se_rechaza_sin_panico() {
        let base = config();
        for target in [
            0.0,
            -1.0,
            f32::NAN,
            f32::INFINITY,
            MIN_TARGET_MS / 2.0,
            MAX_TARGET_MS * 2.0,
        ] {
            let mut bad = base;
            bad.target_p95_ms = target;
            assert_eq!(
                QualityController::new(bad),
                Err(QualityError::Target),
                "{target:?}"
            );
        }
        let mut bad = base;
        bad.degrade_windows = 0;
        assert_eq!(QualityController::new(bad), Err(QualityError::Windows));
        let mut bad = base;
        bad.recover_windows = 0;
        assert_eq!(QualityController::new(bad), Err(QualityError::Windows));
        let mut bad = base;
        bad.recover_windows = bad.degrade_windows - 1;
        assert_eq!(QualityController::new(bad), Err(QualityError::Hysteresis));
        for tiers in [
            [8, 8, 4, 2],
            [4, 8, 16, 32],
            [32, 16, 0, 4],
            [32, 16, 33, 4],
            [32, 16, 16, 4],
        ] {
            let mut bad = base;
            bad.tiers = tiers;
            assert_eq!(
                QualityController::new(bad),
                Err(QualityError::Tiers),
                "{tiers:?}"
            );
        }
        assert!(QualityController::new(base).is_ok());
        assert!(QualityController::new(QualityConfig::default()).is_ok());
    }

    #[test]
    fn el_oraculo_independiente_coincide_en_secuencias_semilladas() {
        let config = config();
        // LCG sin dependencias: misma semilla, misma secuencia, en cualquier plataforma.
        let next = |state: &mut u64| -> f32 {
            *state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((*state >> 33) % 10_000) as f32 / 1_000.0
        };
        for length in [1usize, 2, 5, 17, 64, 200] {
            for seed_offset in 0..8u64 {
                let mut state =
                    0x2545_F491_4F6C_DD1Du64 ^ seed_offset.wrapping_mul(0x9E37_79B9_7F4A_7C15);
                let windows: Vec<f32> = (0..length).map(|_| next(&mut state)).collect();
                let mut controller = QualityController::new(config).expect("config válida");
                for &window in &windows {
                    let _ = controller.on_window(window);
                }
                assert_eq!(
                    controller.tier(),
                    oracle_tier(&config, &windows),
                    "secuencia {seed_offset} de {length} ventanas: {windows:?}"
                );
                // El mismo input produce el mismo output (determinismo).
                let mut replay = QualityController::new(config).expect("config válida");
                for &window in &windows {
                    let _ = replay.on_window(window);
                }
                assert_eq!(replay.tier(), controller.tier());
                assert_eq!(replay.changes(), controller.changes());
            }
        }
    }

    #[test]
    fn los_limites_se_respetan_y_un_pico_unico_no_degrada() {
        let mut controller = QualityController::new(config()).expect("config válida");
        // Un pico aislado por encima del umbral no cambia el tier (N = 2).
        assert_eq!(controller.on_window(100.0), None);
        assert_eq!(controller.tier(), 32);
        // Dos ventanas seguidas bajan un escalón.
        assert_eq!(controller.on_window(100.0), Some(16));
        assert_eq!(controller.tier(), 16);
        // El suelo es el último escalón: nunca baja de 4.
        for _ in 0..12 {
            controller.on_window(100.0);
        }
        assert_eq!(controller.tier(), 4);
        assert_eq!(controller.changes(), 3, "tres escalones hasta el suelo");
        // Una ventana buena no recupera (M = 3).
        assert_eq!(controller.on_window(1.0), None);
        assert_eq!(controller.tier(), 4);
        // Tres ventanas buenas suben un escalón, sin pasar del inicial; la racha se
        // reinicia en cada cambio.
        assert_eq!(controller.on_window(1.0), None);
        assert_eq!(controller.on_window(1.0), Some(8));
        assert_eq!(controller.on_window(1.0), None);
        assert_eq!(controller.on_window(1.0), None);
        assert_eq!(controller.on_window(1.0), Some(16));
        assert_eq!(controller.on_window(1.0), None);
        assert_eq!(controller.on_window(1.0), None);
        assert_eq!(controller.on_window(1.0), Some(32));
        assert_eq!(controller.tier(), 32);
        assert_eq!(controller.changes(), 6, "tres bajadas y tres subidas");
        for _ in 0..10 {
            assert_eq!(
                controller.on_window(1.0),
                None,
                "el techo es el tier inicial"
            );
        }
    }

    #[test]
    fn las_muestras_no_finitas_no_mueven_ninguna_racha() {
        let mut controller = QualityController::new(config()).expect("config válida");
        for sample in [0.0, -5.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(controller.on_window(sample), None, "{sample:?}");
            assert_eq!(controller.over_streak, 0);
            assert_eq!(controller.under_streak, 0);
        }
        // La racha previa se conserva: NaN entre dos picos no rompe la cuenta.
        assert_eq!(controller.on_window(100.0), None);
        assert_eq!(controller.on_window(f32::NAN), None);
        assert_eq!(controller.over_streak, 1);
        assert_eq!(controller.on_window(100.0), Some(16));
    }

    #[test]
    fn una_senal_alternante_no_oscila_con_histeresis() {
        // N = 2 y M = 3: alternar justo alrededor del umbral no puede cambiar el tier
        // porque ninguna racha llega a su límite antes de que la contraria la reinicie.
        let mut controller = QualityController::new(config()).expect("config válida");
        for index in 0..60 {
            let window = if index % 2 == 0 { 5.0 } else { 3.0 };
            assert_eq!(controller.on_window(window), None, "ventana {index}");
            assert_eq!(controller.tier(), 32);
        }
        // Con N = M = 1 la histéresis desaparece: la configuración es válida y el
        // comportamiento es el esperado de un controlador sin margen.
        let mut eager = QualityController::new(QualityConfig {
            target_p95_ms: 4.0,
            degrade_windows: 1,
            recover_windows: 1,
            tiers: DEFAULT_TIERS,
        })
        .expect("config válida");
        assert_eq!(eager.on_window(5.0), Some(16));
        assert_eq!(eager.on_window(3.0), Some(32));
        assert_eq!(eager.changes(), 2);
    }

    #[test]
    fn las_rachas_se_reinician_al_cambiar_de_escalon() {
        let mut controller = QualityController::new(config()).expect("config válida");
        assert_eq!(controller.on_window(100.0), None);
        assert_eq!(controller.on_window(100.0), Some(16));
        // Tras bajar, la racha de sobre-umbral vuelve a cero: una ventana más no baja otro.
        assert_eq!(controller.on_window(100.0), None);
        assert_eq!(controller.tier(), 16);
        // Y la racha de recuperación tampoco arrastra ventanas anteriores: desde el
        // escalón 16 la subida devuelve el tier inicial 32, no el escalón 8.
        assert_eq!(controller.on_window(1.0), None);
        assert_eq!(controller.on_window(1.0), None);
        assert_eq!(controller.on_window(1.0), Some(32));
        assert_eq!(controller.tier(), 32);
    }
}
