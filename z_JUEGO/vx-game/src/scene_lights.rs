//! Fixtures de luces móviles de F7-P6 para el juego real (sin sistemas de entidades).
//!
//! Este módulo solo **describe** luces puntuales deterministas:
//! * antorcha en la mano, delante y debajo de la cámara (~0,4 derecha, −0,3 vertical),
//! * luces de estrés orbitando delante de la cámara (--lights N),
//! * fixture de proyectil de vida corta (radio 7, ciclo de 1,6 s),
//! * mob luminoso (radio 9) y orbes de colores.
//!
//! No hay entidades, física ni ticks: el estado es una función determinista de
//! (frame, semilla, cámara). Las luces no tocan bloques, mallas ni la rejilla (D4).

use glam::Vec3;
use vx_render::lights::{DynamicLight, LightError, LightId, LightKind};
use vx_render::Camera;

/// Paso de tiempo explícito de las órbitas. No se usa el reloj de pared: dos corridas con
/// la misma semilla, cámara y número de frame producen exactamente las mismas posiciones.
pub const LIGHT_DT: f32 = 1.0 / 60.0;

/// Id persistente de la antorcha de mano (coincide con LightId::HAND).
pub const HAND_LIGHT_ID: u32 = 1;
/// Radio de la antorcha (spec `6.4: 10–12).
pub const HAND_RADIUS: f32 = 11.0;
/// Intensidad lineal de la antorcha.
pub const HAND_INTENSITY: f32 = 1.15;
/// Color cálido lineal de la antorcha.
pub const HAND_COLOR: [f32; 3] = [1.0, 0.62, 0.28];
/// Desplazamiento frontal desde el ojo.
pub const HAND_FRONT: f32 = 1.4;
/// Desplazamiento a la derecha de la cámara.
pub const HAND_RIGHT: f32 = 0.4;
/// Desplazamiento vertical (negativo = debajo de la cámara).
pub const HAND_DOWN: f32 = -0.3;

/// Radio de la fixture de proyectil (spec `6.4: 6–8).
pub const PROJECTILE_RADIUS: f32 = 7.0;
/// Vida de la fixture de proyectil, en segundos de simulación.
pub const PROJECTILE_LIFE: f32 = 1.6;
/// Radio de la fixture de mob luminoso (spec `6.4: 8–10).
pub const MOB_RADIUS: f32 = 9.0;

/// Id base de las luces de estrés; los ids son estables entre frames (1000, 1001, ...).
pub const STRESS_ID_BASE: u32 = 1000;
/// Máximo de luces de estrés que acepta el CLI.
pub const MAX_STRESS_LIGHTS: u32 = 32;

/// Configuración de la escena de luces del juego.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneLightConfig {
    /// Antorcha en la mano (siempre adicional a stress).
    pub hand: bool,
    /// Número de luces de estrés (0..=32). No incluye la antorcha.
    pub stress: u32,
    /// Semilla explícita de fases de las órbitas.
    pub seed: u32,
}

impl Default for SceneLightConfig {
    fn default() -> Self {
        Self {
            hand: false,
            stress: 0,
            seed: 20261027,
        }
    }
}

/// Error de configuración de la escena.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneLightError {
    /// Demasiadas luces de estrés.
    Stress(u32),
}

impl std::fmt::Display for SceneLightError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stress(value) => {
                write!(f, "luces de estrés fuera de 0..=32: {value}")
            }
        }
    }
}

impl std::error::Error for SceneLightError {}

/// Generador de las luces del frame. Reutiliza el vector entre frames.
#[derive(Debug)]
pub struct SceneLights {
    config: SceneLightConfig,
    lights: Vec<DynamicLight>,
    dropped: u32,
}

impl SceneLights {
    /// Valida la configuración y crea el generador.
    pub fn new(config: SceneLightConfig) -> Result<Self, SceneLightError> {
        if config.stress > MAX_STRESS_LIGHTS {
            return Err(SceneLightError::Stress(config.stress));
        }
        Ok(Self {
            config,
            lights: Vec::with_capacity(config.stress as usize + usize::from(config.hand)),
            dropped: 0,
        })
    }

    /// Configuración actual.
    pub fn config(&self) -> SceneLightConfig {
        self.config
    }

    /// Enciende o apaga la antorcha de mano sin recrear la escena.
    pub fn set_hand(&mut self, hand: bool) {
        self.config.hand = hand;
    }

    /// Luces descartadas por validación (debe ser 0 con las fixtures).
    pub fn dropped(&self) -> u32 {
        self.dropped
    }

    /// Número de luces del último frame (antorcha incluida si está activa).
    pub fn len(&self) -> usize {
        self.lights.len()
    }

    /// Recalcula las luces del frame frame para la cámara dada.
    ///
    /// frame es el contador de frames presentados, no el reloj: la escena es
    /// reproducible aunque el frame time varíe. Devuelve la lista completa del frame:
    /// antorcha (si procede) primero y después las de estrés en orden de índice.
    pub fn update(&mut self, frame: u64, camera: &Camera, look: Vec3) -> &[DynamicLight] {
        self.lights.clear();
        self.dropped = 0;
        let t = frame as f32 * LIGHT_DT;

        if self.config.hand {
            match hand_light(camera, look) {
                Ok(light) => self.lights.push(light),
                Err(_) => self.dropped = self.dropped.saturating_add(1),
            }
        }

        let (forward, _, _) = camera_basis(camera, look);
        let anchor = Vec3::from_array(camera.eye) + forward * 18.0;
        for index in 0..self.config.stress {
            match stress_light(index, t, self.config.seed, anchor) {
                Ok(light) => self.lights.push(light),
                Err(_) => self.dropped = self.dropped.saturating_add(1),
            }
        }
        &self.lights
    }
}

/// Base ortonormal de la cámara sin roll: (forward, right, up).
///
/// Usa el mismo rayo que la selección de bloques del juego. Si la dirección
/// es degenerada devuelve una base estable (no NaN, no pánico).
pub fn camera_basis(camera: &Camera, look: Vec3) -> (Vec3, Vec3, Vec3) {
    let mut forward = crate::camera_forward(camera, look);
    if forward.length_squared() < 1.0e-12 {
        forward = Vec3::NEG_Z;
    }
    let mut right = forward.cross(Vec3::Y).normalize_or_zero();
    if right.length_squared() < 1.0e-12 {
        right = Vec3::X;
    }
    let up = right.cross(forward);
    (forward, right, up)
}

/// Posición de la antorcha en la mano: delante, a la derecha y por debajo del ojo.
/// Nunca está en el ojo (eso quemaría la pared de enfrente y no iluminaría el suelo).
pub fn hand_light_position(camera: &Camera, look: Vec3) -> Vec3 {
    let (forward, right, up) = camera_basis(camera, look);
    Vec3::from_array(camera.eye) + forward * HAND_FRONT + right * HAND_RIGHT + up * HAND_DOWN
}

/// Antorcha en la mano como luz puntual válida.
pub fn hand_light(camera: &Camera, look: Vec3) -> Result<DynamicLight, LightError> {
    DynamicLight::new(
        LightId::new(HAND_LIGHT_ID).expect("id de antorcha no cero"),
        LightKind::Hand,
        hand_light_position(camera, look).to_array(),
        HAND_RADIUS,
        HAND_COLOR,
        HAND_INTENSITY,
    )
}

/// Fixture de proyectil: posición determinista de vida corta alrededor de un ancla.
///
/// No es una entidad: no tiene colisión, daño ni estado persistente. El ciclo de
/// PROJECTILE_LIFE segundos repite la misma trayectoria; el id es estable.
pub fn projectile_light(
    index: u32,
    t: f32,
    seed: u32,
    anchor: Vec3,
) -> Result<DynamicLight, LightError> {
    let phase = phase_of(index, seed);
    let cycle = ((t / PROJECTILE_LIFE) + phase).rem_euclid(1.0);
    let start = anchor + Vec3::new(-9.0, 1.5, 0.0);
    let velocity = Vec3::new(18.0, 2.5, 6.0);
    let position = start + velocity * cycle;
    DynamicLight::new(
        light_id(index),
        LightKind::Projectile,
        valid_position(position),
        PROJECTILE_RADIUS,
        [0.35, 0.75, 1.0],
        1.25,
    )
}

/// Fixture de mob luminoso: orbita el ancla a ras de suelo con radio 8–10.
pub fn mob_light(index: u32, t: f32, seed: u32, anchor: Vec3) -> Result<DynamicLight, LightError> {
    let phase = phase_of(index, seed) * std::f32::consts::TAU;
    let angle = t * 0.55 + phase;
    let position = anchor + Vec3::new(angle.cos() * 4.0, -2.5, angle.sin() * 4.0);
    DynamicLight::new(
        light_id(index),
        LightKind::Mob,
        valid_position(position),
        MOB_RADIUS,
        [0.45, 1.0, 0.40],
        0.95,
    )
}

/// Luz de estrés genérica: orbe de color orbitando delante de la cámara.
fn stress_light(index: u32, t: f32, seed: u32, anchor: Vec3) -> Result<DynamicLight, LightError> {
    match index % 5 {
        0 => mob_light(index, t, seed, anchor),
        3 => projectile_light(index, t, seed, anchor),
        _ => {
            let phase = phase_of(index, seed) * std::f32::consts::TAU;
            let speed = 0.45 + 0.08 * f32::from((index % 3) as u8);
            let angle = t * speed + phase;
            let orbit = 5.0 + (index % 4) as f32 * 1.8;
            let position = anchor
                + Vec3::new(
                    angle.cos() * orbit,
                    (t * 0.9 + phase).sin() * 2.5,
                    angle.sin() * orbit,
                );
            DynamicLight::new(
                light_id(index),
                LightKind::Stress,
                valid_position(position),
                [8.0, 10.0, 12.0][(index % 3) as usize],
                palette(index),
                1.0,
            )
        }
    }
}

fn light_id(index: u32) -> LightId {
    LightId::new(STRESS_ID_BASE + index).expect("id de fixture no cero")
}

/// Fase determinista en 0..1 a partir de índice y semilla.
fn phase_of(index: u32, seed: u32) -> f32 {
    let mut value = index.wrapping_mul(0x9E37_79B9) ^ seed.rotate_left(7);
    value ^= value >> 16;
    value = value.wrapping_mul(0x85EB_CA6B);
    value ^= value >> 13;
    (value & 0x00FF_FFFF) as f32 / 16_777_216.0
}

fn palette(index: u32) -> [f32; 3] {
    match index % 6 {
        0 => [1.0, 0.55, 0.22],
        1 => [0.35, 0.75, 1.0],
        2 => [0.55, 1.0, 0.45],
        3 => [1.0, 0.35, 0.75],
        4 => [0.85, 0.75, 1.0],
        _ => [1.0, 0.9, 0.45],
    }
}

/// Evita propagar coordenadas no finitas a la GPU; la validación de la luz las rechaza
/// igualmente, pero esto mantiene la fixture determinista ante cámaras degeneradas.
fn valid_position(value: Vec3) -> [f32; 3] {
    let value = if value.is_finite() { value } else { Vec3::ZERO };
    value.to_array()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_camera(eye: [f32; 3], look: [f32; 3]) -> (Camera, Vec3) {
        (
            Camera {
                view_proj: Camera::identity().view_proj,
                eye,
            },
            Vec3::from_array(look),
        )
    }

    #[test]
    fn la_antorcha_va_delante_derecha_y_debajo_y_nunca_en_el_ojo() {
        let (camera, look) = test_camera([0.0, 2.0, 0.0], [0.0, 2.0, -4.0]);
        let light = hand_light(&camera, look).expect("antorcha válida");
        assert_eq!(light.kind, LightKind::Hand);
        assert_eq!(light.id, LightId::HAND);
        let position = Vec3::from_array(light.position);
        let eye = Vec3::from_array(camera.eye);
        let (forward, right, up) = camera_basis(&camera, look);
        let offset = position - eye;
        assert!((offset.dot(forward) - HAND_FRONT).abs() < 1e-4);
        assert!((offset.dot(right) - HAND_RIGHT).abs() < 1e-4);
        assert!((offset.dot(up) - HAND_DOWN).abs() < 1e-4);
        assert!(
            offset.length() > 1.0,
            "la antorcha no puede estar en el ojo"
        );
        assert!((10.0..=12.0).contains(&light.radius));
        assert!((0.0..=16.0).contains(&light.intensity));
        assert!(light.color.iter().all(|value| value.is_finite()));

        // Basis real con cámara girada: los desplazamientos siguen la orientación.
        let (rotated, rotated_look) = test_camera([10.0, 3.0, 5.0], [14.0, 3.0, 5.0]);
        let rotated_light = hand_light(&rotated, rotated_look).expect("antorcha girada");
        let (forward2, right2, up2) = camera_basis(&rotated, rotated_look);
        let offset2 = Vec3::from_array(rotated_light.position) - Vec3::from_array(rotated.eye);
        assert!((offset2.dot(forward2) - HAND_FRONT).abs() < 1e-4);
        assert!((offset2.dot(right2) - HAND_RIGHT).abs() < 1e-4);
        assert!((offset2.dot(up2) - HAND_DOWN).abs() < 1e-4);
    }

    #[test]
    fn la_camara_degenerada_no_produce_nan() {
        let (camera, look) = test_camera([1.0, 2.0, 3.0], [1.0, 2.0, 3.0]);
        let light = hand_light(&camera, look).expect("antorcha con fallback");
        assert!(light.position.iter().all(|value| value.is_finite()));
        assert!(light.position != camera.eye);
    }

    #[test]
    fn la_escena_es_determinista_y_las_orbits_se_mueven() {
        let (camera, look) = test_camera([40.0, 75.0, 0.0], [20.0, 45.0, 5.0]);
        let config = SceneLightConfig {
            hand: true,
            stress: 16,
            seed: 7,
        };
        let mut first = SceneLights::new(config).expect("config");
        let mut second = SceneLights::new(config).expect("config");
        let a = first.update(100, &camera, look).to_vec();
        let b = second.update(100, &camera, look).to_vec();
        assert_eq!(a, b, "misma entrada y semilla deben dar las mismas luces");
        assert_eq!(a.len(), 17, "antorcha + 16 de estrés");
        assert_eq!(a[0].id, LightId::HAND);
        assert_eq!(first.dropped(), 0);

        let later = first.update(160, &camera, look).to_vec();
        assert_eq!(later.len(), 17);
        assert_ne!(
            a.iter().map(|light| light.position).collect::<Vec<_>>(),
            later.iter().map(|light| light.position).collect::<Vec<_>>(),
            "las órbitas deben moverse con el frame"
        );
        // IDs persistentes y únicos.
        let mut ids: Vec<u32> = later.iter().map(|light| light.id.get()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), later.len());

        // Radios de las fixtures por tipo.
        for light in &later {
            match light.kind {
                LightKind::Hand => assert!((10.0..=12.0).contains(&light.radius)),
                LightKind::Projectile => assert!((6.0..=8.0).contains(&light.radius)),
                LightKind::Mob => assert!((8.0..=10.0).contains(&light.radius)),
                _ => assert!(light.radius >= 1.0),
            }
            assert!(light.position.iter().all(|value| value.is_finite()));
            assert!(light.intensity > 0.0 && light.intensity <= 16.0);
        }
    }

    #[test]
    fn la_antorcha_de_mano_se_enciende_y_apaga_en_caliente() {
        let (camera, look) = test_camera([0.0, 2.0, 0.0], [0.0, 2.0, -4.0]);
        let mut scene = SceneLights::new(SceneLightConfig {
            hand: false,
            stress: 0,
            seed: 1,
        })
        .expect("config");
        assert!(scene.update(0, &camera, look).is_empty());
        scene.set_hand(true);
        let lights = scene.update(1, &camera, look);
        assert_eq!(lights.len(), 1);
        assert_eq!(lights[0].kind, LightKind::Hand);
        scene.set_hand(false);
        assert!(scene.update(2, &camera, look).is_empty());
    }

    #[test]
    fn cero_luces_y_configuracion_invalida() {
        let (camera, look) = test_camera([0.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
        let mut none = SceneLights::new(SceneLightConfig::default()).expect("config");
        assert!(none.update(0, &camera, look).is_empty());
        assert!(SceneLights::new(SceneLightConfig {
            stress: 33,
            ..SceneLightConfig::default()
        })
        .is_err());
        let mut max = SceneLights::new(SceneLightConfig {
            hand: true,
            stress: 32,
            ..SceneLightConfig::default()
        })
        .expect("config máxima");
        assert_eq!(max.update(0, &camera, look).len(), 33);
    }

    #[test]
    fn proyectil_y_mob_tienen_sus_radios_y_se_mueven() {
        let anchor = Vec3::new(0.0, 70.0, 0.0);
        let projectile_a = projectile_light(3, 0.0, 9, anchor).expect("proyectil");
        let projectile_b = projectile_light(3, 0.5, 9, anchor).expect("proyectil");
        assert_eq!(projectile_a.kind, LightKind::Projectile);
        assert!((6.0..=8.0).contains(&projectile_a.radius));
        assert_ne!(
            projectile_a.position, projectile_b.position,
            "el proyectil se mueve"
        );
        let mob = mob_light(0, 0.0, 9, anchor).expect("mob");
        assert_eq!(mob.kind, LightKind::Mob);
        assert!((8.0..=10.0).contains(&mob.radius));
        assert!((mob.position[1] - (anchor.y - 2.5)).abs() < 1e-3);
    }
}
