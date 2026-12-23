//! Selector de calidad gráfica: presets Bajo, Medio, Alto y Ultra, y Auto según la GPU.
//!
//! Un preset solo fija valores por defecto de opciones que ya existen (radio de streaming,
//! LOD, mejoras de luz de F7-P9, perspectiva aérea, luces por sección y oclusión de luces). Lo
//! que el jugador pasa a mano en la línea de órdenes manda siempre sobre el preset.
//!
//! Es solo cliente y solo render/carga: no toca la generación, la simulación ni los datos
//! guardados, así que no afecta al determinismo ni al multijugador.

use vx_render::atmosphere::{
    QUALITY_ALL, QUALITY_AMBIENT, QUALITY_DITHER, QUALITY_SUN_DISC, QUALITY_TONEMAP, QUALITY_TORCH,
};

/// Nombres que acepta `--graphics`.
pub const GRAPHICS_NAMES: &str = "bajo, medio, alto, ultra, auto";

/// Nivel de calidad gráfica.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphicsPreset {
    /// GPU integrada antigua (HD 4600 con OpenGL): menos radio, sin mejoras de luz.
    Low,
    /// GPU integrada moderna: el radio de siempre con las mejoras baratas.
    Medium,
    /// GPU dedicada (RX 5700): más radio y todas las mejoras.
    High,
    /// GPU dedicada sobrada: radio grande y luces que no atraviesan paredes.
    Ultra,
}

/// Lo que se pide con `--graphics`: un preset fijo o que lo elija la GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphicsChoice {
    /// Preset elegido por el jugador.
    Fixed(GraphicsPreset),
    /// Se elige al arrancar a partir del adaptador gráfico.
    Auto,
}

/// Valores que fija un preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresetSettings {
    /// Radio de streaming en columnas de 32 bloques.
    pub radius: i32,
    /// Radio de la configuración anterior cuando el LOD del preset no se aplica.
    pub radius_without_lod: Option<i32>,
    /// Radio del horizonte en bloques. Todos los presets activan el anillo intermedio.
    pub horizon_radius: Option<u32>,
    /// Mejoras de F7-P9 encendidas (`None` = ruta de P7 sin mejoras).
    pub quality_features: Option<u32>,
    /// Perspectiva aérea en los mundos verticales.
    pub aerial: bool,
    /// Luces dinámicas por sección (solo actúa si hay luces dinámicas).
    pub lights_per_section: u8,
    /// Oclusión de luces móviles de ADR-007 (solo actúa si hay luces dinámicas).
    pub light_occlusion: bool,
    /// Anillo exterior sin partición de AO (`--far-no-ao-radius`, PR #125): radio en columnas
    /// con AO completo; `None` = AO completo en todo el radio. Con la niebla normal la
    /// diferencia no se ve y ahorra un tercio de los triángulos (medido 2026-11-19).
    pub far_no_ao_radius: Option<u32>,
    /// Presupuesto de streaming por frame en milisegundos (`--stream-budget-ms`). Con vsync
    /// el juego aplica resultados solo 60 veces por segundo: con 2 ms el trabajo se acumula
    /// y el detalle se atrasa al volar con sprint (22 bloques/s).
    /// Las GPU dedicadas van sobradas de tiempo de frame; las integradas conservan 2 ms.
    pub stream_budget_ms: u8,
}

impl GraphicsPreset {
    /// Nombre corto para el log y la línea de órdenes.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Low => "bajo",
            Self::Medium => "medio",
            Self::High => "alto",
            Self::Ultra => "ultra",
        }
    }

    /// Valores del preset, incluidos los anillos del ADR-009 en mundos de biomas verticales.
    pub const fn settings(self) -> PresetSettings {
        match self {
            Self::Low => PresetSettings {
                radius: 4,
                radius_without_lod: None,
                horizon_radius: None,
                quality_features: None,
                aerial: false,
                lights_per_section: 4,
                light_occlusion: false,
                far_no_ao_radius: None,
                stream_budget_ms: 2,
            },
            Self::Medium => PresetSettings {
                radius: 6,
                radius_without_lod: None,
                horizon_radius: None,
                quality_features: Some(
                    QUALITY_AMBIENT
                        | QUALITY_TONEMAP
                        | QUALITY_DITHER
                        | QUALITY_SUN_DISC
                        | QUALITY_TORCH,
                ),
                aerial: true,
                lights_per_section: 8,
                light_occlusion: false,
                far_no_ao_radius: None,
                stream_budget_ms: 2,
            },
            Self::High => PresetSettings {
                radius: 8,
                radius_without_lod: None,
                horizon_radius: Some(4096),
                quality_features: Some(QUALITY_ALL),
                aerial: true,
                lights_per_section: 16,
                light_occlusion: false,
                far_no_ao_radius: Some(4),
                stream_budget_ms: 8,
            },
            Self::Ultra => PresetSettings {
                radius: 10,
                radius_without_lod: Some(12),
                horizon_radius: Some(8192),
                quality_features: Some(QUALITY_ALL),
                aerial: true,
                lights_per_section: 32,
                light_occlusion: true,
                far_no_ao_radius: Some(4),
                stream_budget_ms: 8,
            },
        }
    }

    /// Preset de Auto a partir del adaptador: tipo de dispositivo y backend tal como los
    /// escribe wgpu (`DiscreteGpu`, `IntegratedGpu`…; `Vulkan`, `Gl`…).
    ///
    /// Dedicada → Alto. Integrada con Vulkan, DX12 o Metal → Medio. Integrada con OpenGL
    /// (la HD 4600, donde O2 no compila y el tope de memoria es de 200 MB), CPU o
    /// desconocida → Bajo.
    pub fn auto_for(device_type: &str, backend: &str) -> Self {
        match device_type {
            "DiscreteGpu" => Self::High,
            "IntegratedGpu" | "VirtualGpu" if backend != "Gl" => Self::Medium,
            _ => Self::Low,
        }
    }
}

/// Interpreta el valor de `--graphics`.
pub fn parse_choice(name: &str) -> Option<GraphicsChoice> {
    Some(match name {
        "bajo" => GraphicsChoice::Fixed(GraphicsPreset::Low),
        "medio" => GraphicsChoice::Fixed(GraphicsPreset::Medium),
        "alto" => GraphicsChoice::Fixed(GraphicsPreset::High),
        "ultra" => GraphicsChoice::Fixed(GraphicsPreset::Ultra),
        "auto" => GraphicsChoice::Auto,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn los_presets_crecen_de_bajo_a_ultra() {
        let all = [
            GraphicsPreset::Low,
            GraphicsPreset::Medium,
            GraphicsPreset::High,
            GraphicsPreset::Ultra,
        ];
        for pair in all.windows(2) {
            let (a, b) = (pair[0].settings(), pair[1].settings());
            assert!(a.radius < b.radius, "{:?} < {:?}", pair[0], pair[1]);
            assert!(a.lights_per_section < b.lights_per_section);
        }
        // Medio conserva el radio de siempre.
        assert_eq!(GraphicsPreset::Medium.settings().radius, 6);
        assert_eq!(GraphicsPreset::Low.settings().quality_features, None);
        assert!(!GraphicsPreset::Low.settings().aerial);
        assert!(GraphicsPreset::Ultra.settings().light_occlusion);
        assert!(!GraphicsPreset::High.settings().light_occlusion);
        // Las integradas (HD 4600) conservan el presupuesto de siempre; las dedicadas lo
        // suben para que el LOD no se atrase con vsync.
        assert_eq!(GraphicsPreset::Low.settings().stream_budget_ms, 2);
        assert_eq!(GraphicsPreset::Medium.settings().stream_budget_ms, 2);
        assert_eq!(GraphicsPreset::High.settings().stream_budget_ms, 8);
        assert_eq!(GraphicsPreset::Ultra.settings().stream_budget_ms, 8);
    }

    #[test]
    fn auto_elige_por_tipo_de_gpu_y_backend() {
        assert_eq!(
            GraphicsPreset::auto_for("DiscreteGpu", "Vulkan"),
            GraphicsPreset::High
        );
        assert_eq!(
            GraphicsPreset::auto_for("DiscreteGpu", "Gl"),
            GraphicsPreset::High
        );
        assert_eq!(
            GraphicsPreset::auto_for("IntegratedGpu", "Vulkan"),
            GraphicsPreset::Medium
        );
        assert_eq!(
            GraphicsPreset::auto_for("IntegratedGpu", "Gl"),
            GraphicsPreset::Low
        );
        assert_eq!(
            GraphicsPreset::auto_for("Cpu", "Vulkan"),
            GraphicsPreset::Low
        );
        assert_eq!(
            GraphicsPreset::auto_for("Other", "Dx12"),
            GraphicsPreset::Low
        );
    }

    #[test]
    fn los_nombres_se_validan() {
        assert_eq!(
            parse_choice("alto"),
            Some(GraphicsChoice::Fixed(GraphicsPreset::High))
        );
        assert_eq!(parse_choice("auto"), Some(GraphicsChoice::Auto));
        assert_eq!(parse_choice("Alto"), None);
        assert_eq!(parse_choice("high"), None);
        for preset in [
            GraphicsPreset::Low,
            GraphicsPreset::Medium,
            GraphicsPreset::High,
            GraphicsPreset::Ultra,
        ] {
            assert_eq!(
                parse_choice(preset.name()),
                Some(GraphicsChoice::Fixed(preset))
            );
        }
    }
}
