//! Niebla por bioma: el tono del horizonte (cielo, niebla y perspectiva aérea) y la
//! densidad de la niebla siguen al bioma en el que está la cámara.
//!
//! Es solo render y solo de cliente: no toca generación, simulación ni mallas. Cada perfil
//! cambia dos cosas de la [`AtmosphereConfig`]:
//!
//! * `horizon_color`: el cielo se funde con la niebla en el borde del streaming porque el
//!   shader toma el color de la niebla **del propio cielo**; al tintar el horizonte se
//!   tinta todo junto y la costura del borde sigue sin verse. La perspectiva aérea mezcla
//!   el horizonte con su tono pastel, así que también lo sigue.
//! * `fog_density`: un multiplicador (pantano y selva más densos, alta montaña más limpia).
//!   Se suma a las opciones del jugador (`--fog-scale`, tecla N): `--fog-off` sigue
//!   apagando la bruma y un `--fog-density` explícito manda sobre el bioma.
//!
//! El cenit no cambia: el cielo de arriba es el mismo en todo el mundo.
//!
//! **Muestreo.** Cinco columnas (la de la cámara y cuatro a [`SAMPLE_RADIUS`] bloques)
//! con el bioma de su superficie. Los colores se promedian y la densidad se mezcla en
//! escala geométrica. Si la cámara está [`UNDERGROUND_FULL`] bloques o más bajo el suelo,
//! se vuelve al perfil neutro: en una cueva no hay bioma de cielo que seguir.
//!
//! **Transición.** El perfil mostrado se acerca al muestreado con un filtro exponencial de
//! constante [`TAU_SECONDS`], que da la misma curva a 30, 60 o 144 fps. Las funciones de
//! muestreo son puras y deterministas; el filtro depende del tiempo de frame, que es
//! aceptable porque nada de esto entra en la simulación.
//!
//! Solo aplica a los mundos generados por biomas (`--vertical` y `--vertical-classic`).

use vx_core::gen::biome::{world_biome_at, BiomeId, ScenicBiome, WorldBiome, CAVE_TOP};
use vx_core::gen::WorldKind;
use vx_render::atmosphere::{AtmosphereConfig, MAX_FOG_DENSITY};

/// Distancia de las cuatro muestras laterales a la cámara, en bloques.
pub const SAMPLE_RADIUS: i32 = 24;
/// Peso de la muestra central; las cuatro laterales se reparten el resto.
pub const CENTER_WEIGHT: f32 = 0.4;
/// Bloques bajo la superficie a los que empieza a apagarse el perfil del bioma.
pub const UNDERGROUND_START: f32 = 8.0;
/// Bloques bajo la superficie a los que el perfil ya es el neutro.
pub const UNDERGROUND_FULL: f32 = 32.0;
/// Constante de tiempo de la transición, en segundos.
pub const TAU_SECONDS: f32 = 1.25;
/// Cambio mínimo (en color o en densidad relativa) que justifica reescribir el uniform.
pub const UPDATE_EPSILON: f32 = 1.0e-3;
/// Distancia que debe moverse la cámara para volver a muestrear el generador.
pub const RESAMPLE_DISTANCE: f32 = 2.0;

/// Perfil atmosférico de un bioma.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiomeFog {
    /// Color del horizonte (mismo espacio que [`AtmosphereConfig::horizon_color`]).
    pub horizon: [f32; 3],
    /// Multiplicador de la densidad de niebla (> 0).
    pub density: f32,
}

/// Perfil neutro: el horizonte por defecto y la densidad de siempre.
pub const NEUTRAL: BiomeFog = BiomeFog {
    horizon: [0.52, 0.68, 0.90],
    density: 1.0,
};

/// ¿El mundo se genera por biomas? Solo ahí tiene sentido seguir el bioma de la cámara.
pub fn supported(kind: WorldKind) -> bool {
    matches!(kind, WorldKind::VerticalBiomes | WorldKind::VerticalScenic)
}

/// Perfil de cada bioma. Los colores parten del horizonte neutro y se desplazan con
/// moderación hacia el carácter del bioma; las cuevas usan el neutro.
pub fn profile(biome: WorldBiome) -> BiomeFog {
    let (horizon, density) = match biome {
        WorldBiome::Classic(biome) => match biome {
            BiomeId::Meadow => ([0.54, 0.70, 0.91], 0.90),
            BiomeId::DeciduousForest => ([0.50, 0.67, 0.86], 1.10),
            BiomeId::Taiga => ([0.51, 0.65, 0.84], 1.20),
            BiomeId::Tundra => ([0.62, 0.71, 0.86], 1.05),
            BiomeId::Alpine => ([0.64, 0.73, 0.93], 0.70),
            BiomeId::Desert => ([0.76, 0.73, 0.70], 1.10),
            BiomeId::Badlands => ([0.74, 0.64, 0.64], 1.00),
            BiomeId::Savanna => ([0.70, 0.71, 0.74], 0.90),
            BiomeId::Jungle => ([0.46, 0.66, 0.72], 1.50),
            BiomeId::Swamp => ([0.42, 0.54, 0.50], 1.90),
            BiomeId::Coast => ([0.56, 0.72, 0.91], 0.95),
            BiomeId::Ocean => ([0.53, 0.70, 0.92], 0.90),
            BiomeId::CaveLimestone | BiomeId::DeepCavern => return NEUTRAL,
        },
        WorldBiome::Scenic(biome) => match biome {
            ScenicBiome::ArchCoast => ([0.58, 0.72, 0.92], 0.85),
            ScenicBiome::TerracedPlateaus => ([0.70, 0.66, 0.76], 0.85),
            ScenicBiome::SpireFields => ([0.60, 0.65, 0.88], 0.95),
            ScenicBiome::SeaStackCoast => ([0.55, 0.70, 0.89], 1.00),
            ScenicBiome::LakeBasins => ([0.52, 0.69, 0.87], 1.15),
            ScenicBiome::FloatingPillars => ([0.64, 0.66, 0.94], 0.75),
        },
    };
    BiomeFog { horizon, density }
}

/// Bioma de la superficie de una columna (la altura sale del DEM del generador).
///
/// Se clasifica como mucho a `CAVE_TOP`: el suelo de un valle hondo o de una cuenca puede
/// quedar por debajo y el generador llamaría «cueva» a esa altura, pero es superficie a
/// cielo abierto (con esa cota el clima la clasifica como agua, que es lo que hay).
fn surface_biome(kind: WorldKind, seed: u32, x: i32, z: i32) -> (WorldBiome, i32) {
    let surface = vx_core::gen::surface_height(kind, x, z, seed);
    let classify = surface.max(CAVE_TOP);
    (world_biome_at(kind, seed, x, classify, z), surface)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Mezcla `a` hacia `b` (t = 0 → a, t = 1 → b): color lineal y densidad geométrica.
pub fn blend(a: BiomeFog, b: BiomeFog, t: f32) -> BiomeFog {
    let t = t.clamp(0.0, 1.0);
    let horizon = std::array::from_fn(|c| a.horizon[c] + (b.horizon[c] - a.horizon[c]) * t);
    let density = (a.density.ln() + (b.density.ln() - a.density.ln()) * t).exp();
    BiomeFog { horizon, density }
}

/// Perfil objetivo en la posición del ojo. Pura y determinista: misma semilla y misma
/// posición, mismo resultado.
pub fn sample(kind: WorldKind, seed: u32, eye: [f32; 3]) -> BiomeFog {
    if !supported(kind) {
        return NEUTRAL;
    }
    let [x, z] = [eye[0].floor() as i32, eye[2].floor() as i32];
    let offsets = [
        (0, 0, CENTER_WEIGHT),
        (SAMPLE_RADIUS, 0, (1.0 - CENTER_WEIGHT) / 4.0),
        (-SAMPLE_RADIUS, 0, (1.0 - CENTER_WEIGHT) / 4.0),
        (0, SAMPLE_RADIUS, (1.0 - CENTER_WEIGHT) / 4.0),
        (0, -SAMPLE_RADIUS, (1.0 - CENTER_WEIGHT) / 4.0),
    ];
    let mut horizon = [0.0f32; 3];
    let mut log_density = 0.0f32;
    let mut center_surface = 0;
    for (dx, dz, weight) in offsets {
        let (biome, surface) = surface_biome(kind, seed, x + dx, z + dz);
        if dx == 0 && dz == 0 {
            center_surface = surface;
        }
        let fog = profile(biome);
        for (sum, value) in horizon.iter_mut().zip(fog.horizon) {
            *sum += value * weight;
        }
        log_density += fog.density.ln() * weight;
    }
    let surface_fog = BiomeFog {
        horizon,
        density: log_density.exp(),
    };
    let depth = center_surface as f32 - eye[1];
    let underground = smoothstep(UNDERGROUND_START, UNDERGROUND_FULL, depth);
    blend(surface_fog, NEUTRAL, underground)
}

/// Aplica el perfil a una configuración ya construida con las opciones del jugador.
///
/// `explicit_density` = el jugador fijó `--fog-density`: entonces el bioma no cambia la
/// densidad (solo el color). La densidad se recorta al máximo admitido.
pub fn apply(config: AtmosphereConfig, fog: BiomeFog, explicit_density: bool) -> AtmosphereConfig {
    let mut config = config;
    config.horizon_color = fog.horizon;
    if !explicit_density {
        config.fog_density = (config.fog_density * fog.density).min(MAX_FOG_DENSITY);
    }
    config
}

/// Estado de la transición en el cliente.
#[derive(Clone, Debug)]
pub struct BiomeFogState {
    kind: WorldKind,
    seed: u32,
    /// Perfil mostrado ahora mismo.
    current: BiomeFog,
    /// Perfil que se escribió por última vez en el backend.
    applied: Option<BiomeFog>,
    /// Último perfil muestreado y dónde.
    target: BiomeFog,
    sampled_at: Option<[f32; 3]>,
}

impl BiomeFogState {
    /// Arranca ya en el perfil del punto de partida (sin transición inicial).
    pub fn new(kind: WorldKind, seed: u32, eye: [f32; 3]) -> Self {
        let target = sample(kind, seed, eye);
        Self {
            kind,
            seed,
            current: target,
            applied: None,
            target,
            sampled_at: Some(eye),
        }
    }

    /// Perfil mostrado.
    pub fn current(&self) -> BiomeFog {
        self.current
    }

    /// Avanza la transición `dt` segundos con la cámara en `eye`. Devuelve el perfil
    /// cuando cambió lo bastante como para reescribir el uniform (o la primera vez).
    pub fn update(&mut self, eye: [f32; 3], dt: f32) -> Option<BiomeFog> {
        let moved = self.sampled_at.is_none_or(|last| {
            let d2: f32 = (0..3).map(|i| (eye[i] - last[i]).powi(2)).sum();
            d2 >= RESAMPLE_DISTANCE * RESAMPLE_DISTANCE
        });
        if moved {
            self.target = sample(self.kind, self.seed, eye);
            self.sampled_at = Some(eye);
        }
        let dt = if dt.is_finite() {
            dt.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let alpha = 1.0 - (-dt / TAU_SECONDS).exp();
        self.current = blend(self.current, self.target, alpha);
        let changed = self
            .applied
            .is_none_or(|applied| differs(applied, self.current));
        if changed {
            self.applied = Some(self.current);
            Some(self.current)
        } else {
            None
        }
    }
}

fn differs(a: BiomeFog, b: BiomeFog) -> bool {
    let color = (0..3).any(|c| (a.horizon[c] - b.horizon[c]).abs() > UPDATE_EPSILON);
    let density = (a.density / b.density - 1.0).abs() > UPDATE_EPSILON;
    color || density
}

/// Nombre corto del bioma para el log.
pub fn biome_name(biome: WorldBiome) -> String {
    match biome {
        WorldBiome::Classic(biome) => format!("{biome:?}"),
        WorldBiome::Scenic(biome) => format!("{biome:?}"),
    }
}

/// Bioma de la superficie bajo la cámara (para el log).
pub fn biome_under(kind: WorldKind, seed: u32, eye: [f32; 3]) -> WorldBiome {
    surface_biome(kind, seed, eye[0].floor() as i32, eye[2].floor() as i32).0
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: u32 = 20261027;

    #[test]
    fn el_perfil_neutro_no_cambia_la_configuracion() {
        let base = AtmosphereConfig::default();
        let applied = apply(base, NEUTRAL, false);
        assert_eq!(applied, base);
    }

    #[test]
    fn todos_los_perfiles_son_validos() {
        let biomes = WorldBiome::catalog(WorldKind::VerticalScenic);
        for biome in biomes {
            let fog = profile(biome);
            assert!(fog.density > 0.0 && fog.density.is_finite(), "{biome:?}");
            assert!(
                fog.horizon.iter().all(|c| (0.0..=1.0).contains(c)),
                "{biome:?}"
            );
            // Con la densidad máxima del juego sigue siendo una configuración válida.
            let config = AtmosphereConfig::for_stream_radius(4).expect("radio");
            let config = config.with_fog_scale(4.0).expect("escala");
            assert!(apply(config, fog, false).uniform().is_ok(), "{biome:?}");
        }
    }

    #[test]
    fn el_pantano_es_mas_denso_y_la_montana_mas_limpia() {
        let swamp = profile(WorldBiome::Classic(BiomeId::Swamp));
        let alpine = profile(WorldBiome::Classic(BiomeId::Alpine));
        assert!(swamp.density > 1.5 && alpine.density < 1.0);
        let base = AtmosphereConfig::for_stream_radius(6).expect("radio");
        assert!(apply(base, swamp, false).fog_density > base.fog_density);
        assert!(apply(base, alpine, false).fog_density < base.fog_density);
        // Con --fog-density explícita el bioma solo cambia el color.
        assert_eq!(apply(base, swamp, true).fog_density, base.fog_density);
        assert_eq!(apply(base, swamp, true).horizon_color, swamp.horizon);
        // --fog-off (densidad 0) sigue sin bruma en cualquier bioma.
        let off = base.with_fog_scale(0.0).expect("sin niebla");
        assert_eq!(apply(off, swamp, false).fog_density, 0.0);
    }

    #[test]
    fn el_muestreo_es_determinista_y_solo_en_mundos_de_biomas() {
        let eye = [1234.5, 500.0, -987.25];
        let a = sample(WorldKind::VerticalScenic, SEED, eye);
        let b = sample(WorldKind::VerticalScenic, SEED, eye);
        assert_eq!(a, b);
        assert_eq!(sample(WorldKind::Plain, SEED, eye), NEUTRAL);
        assert_eq!(sample(WorldKind::Vertical, SEED, eye), NEUTRAL);
    }

    #[test]
    fn la_superficie_nunca_se_clasifica_como_cueva() {
        // Valles y cuencas bajan de y = 320; siguen siendo superficie a cielo abierto.
        for kind in [WorldKind::VerticalBiomes, WorldKind::VerticalScenic] {
            let mut low = 0;
            let started = std::time::Instant::now();
            for i in 0..400 {
                let (x, z) = (i * 211 - 40_000, i * 157 - 30_000);
                let (biome, surface) = surface_biome(kind, SEED, x, z);
                low += usize::from(surface < CAVE_TOP);
                assert!(
                    !matches!(
                        biome,
                        WorldBiome::Classic(BiomeId::CaveLimestone | BiomeId::DeepCavern)
                    ),
                    "{kind:?} ({x}, {z}) suelo {surface}: {biome:?}"
                );
            }
            println!(
                "[biome_fog] {kind:?}: {low} de 400 columnas con suelo bajo y = 320 | {:.1} µs por columna (un muestreo son 5)",
                started.elapsed().as_secs_f64() * 1.0e6 / 400.0
            );
        }
    }

    #[test]
    fn bajo_tierra_vuelve_al_perfil_neutro() {
        // Busca una columna cuyo bioma no sea neutro y baja la cámara bajo su suelo.
        let kind = WorldKind::VerticalBiomes;
        let (x, z, surface) = (0..200)
            .map(|i| (i * 97, i * 61))
            .find_map(|(x, z)| {
                let (biome, surface) = surface_biome(kind, SEED, x, z);
                (profile(biome) != NEUTRAL).then_some((x as f32, z as f32, surface as f32))
            })
            .expect("alguna columna con bioma de superficie");
        let above = sample(kind, SEED, [x, surface + 2.0, z]);
        let deep = sample(kind, SEED, [x, surface - UNDERGROUND_FULL - 1.0, z]);
        assert_ne!(above, NEUTRAL);
        assert_eq!(deep, NEUTRAL);
    }

    #[test]
    fn la_transicion_no_depende_de_los_fps() {
        // Un segundo a 30 fps y a 144 fps acaba en el mismo punto de la curva.
        let swamp = profile(WorldBiome::Classic(BiomeId::Swamp));
        let step = |frames: usize| {
            let mut fog = NEUTRAL;
            let dt = 1.0 / frames as f32;
            for _ in 0..frames {
                fog = blend(fog, swamp, 1.0 - (-dt / TAU_SECONDS).exp());
            }
            fog
        };
        let (slow, fast) = (step(30), step(144));
        for c in 0..3 {
            assert!((slow.horizon[c] - fast.horizon[c]).abs() < 1.0e-4);
        }
        assert!((slow.density - fast.density).abs() < 1.0e-4);
        // Y a mitad de camino: ni salto ni parada.
        assert!(slow.density > 1.0 && slow.density < swamp.density);
    }

    #[test]
    fn el_estado_solo_reescribe_cuando_cambia() {
        let kind = WorldKind::VerticalScenic;
        let eye = [100.0, 600.0, 100.0];
        let mut state = BiomeFogState::new(kind, SEED, eye);
        assert!(
            state.update(eye, 0.016).is_some(),
            "la primera vez se escribe"
        );
        assert!(state.update(eye, 0.016).is_none(), "quieto no se reescribe");
        // Un salto a otro bioma se reescribe mientras dura la transición.
        let far = [eye[0] + 5000.0, eye[1], eye[2] + 5000.0];
        if sample(kind, SEED, far) != state.current() {
            assert!(state.update(far, 0.1).is_some());
        }
    }
}
