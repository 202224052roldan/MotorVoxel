//! Control en primera persona: teclado, ratón y cámara sobre la física de [`crate::player`].
//!
//! - **Teclas físicas** (`KeyCode`), así WASD está en el mismo sitio con cualquier
//!   distribución de teclado: W/S adelante y atrás, A/D a los lados, Espacio salta (o sube
//!   volando y nadando), Mayús izquierda corre, X permite avanzar despacio,
//!   Ctrl izquierdo o C bajan volando y F alterna el vuelo.
//! - **Ratón crudo** (`DeviceEvent::MouseMotion`): solo mueve la vista con el cursor
//!   capturado. Quien captura y suelta el cursor es la ventana; aquí solo se guarda el estado.
//! - **Cámara:** ojos interpolados entre los dos últimos pasos de física; `yaw` 0 mira a +X
//!   y positivo gira hacia +Z; `pitch` positivo mira hacia arriba.

use std::collections::HashSet;

use winit::keyboard::KeyCode;

use crate::player::{Clock, Input, Player, Terrain};

/// Radianes de giro por píxel de ratón (la sensibilidad de serie).
pub const MOUSE_SENSITIVITY: f64 = 0.0022;
/// Sensibilidad mínima del ratón: 0,2 × la de serie (el rango de la pantalla de ajustes).
pub const MIN_SENSITIVITY: f64 = MOUSE_SENSITIVITY * 0.2;
/// Sensibilidad máxima del ratón: 3 × la de serie.
pub const MAX_SENSITIVITY: f64 = MOUSE_SENSITIVITY * 3.0;
/// Tope de la mirada arriba y abajo (89°): nunca mira justo en vertical.
const PITCH_LIMIT: f64 = 1.553;

pub struct FirstPerson {
    pub player: Player,
    pub aim_distance: f32,
    pub perspective: crate::perspective::Perspective,
    clock: Clock,
    pub yaw: f64,
    pub pitch: f64,
    held: HashSet<KeyCode>,
    /// El cursor está capturado: el ratón mueve la vista y el teclado mueve al jugador.
    pub captured: bool,
    /// Radianes de giro por píxel de ratón; la fija la pantalla de ajustes en caliente.
    pub sensitivity: f64,
}

impl FirstPerson {
    /// Centro de los pies, delante del jugador y con espacio para caer al suelo.
    pub fn rabbit_position(&self, side: f64) -> [f64; 3] {
        let [x, y, z] = self.player.pos;
        let (s, c) = self.yaw.sin_cos();
        [x + 2.4 * c - side * s, y + 2., z + 2.4 * s + side * c]
    }

    /// Jugador con los pies en `feet`, mirando según `yaw` y `pitch` (radianes).
    pub fn new(feet: [f64; 3], yaw: f64, pitch: f64) -> Self {
        Self {
            player: Player::new(feet),
            aim_distance: 1.,
            perspective: Default::default(),
            clock: Clock::default(),
            yaw,
            pitch: pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT),
            held: HashSet::new(),
            captured: false,
            sensitivity: MOUSE_SENSITIVITY,
        }
    }

    /// Tecla física pulsada o soltada. F alterna el vuelo (sin contar las repeticiones).
    pub fn key(&mut self, code: KeyCode, pressed: bool, repeat: bool) {
        if !pressed {
            self.held.remove(&code);
            return;
        }
        if code == KeyCode::F5 && !repeat {
            self.perspective.third = !self.perspective.third;
        }
        if code == KeyCode::KeyF && !repeat && self.captured {
            let flying = !self.player.flying;
            self.player.set_flying(flying);
        }
        self.held.insert(code);
    }

    /// ¿Es una tecla que usa el jugador? (Las demás siguen llegando al resto del juego.)
    pub fn uses(code: KeyCode) -> bool {
        matches!(
            code,
            KeyCode::KeyW
                | KeyCode::KeyA
                | KeyCode::KeyS
                | KeyCode::KeyD
                | KeyCode::F5
                | KeyCode::KeyC
                | KeyCode::KeyX
                | KeyCode::KeyF
                | KeyCode::Space
                | KeyCode::ShiftLeft
                | KeyCode::ControlLeft
        )
    }

    /// Movimiento crudo del ratón en píxeles.
    pub fn mouse(&mut self, dx: f64, dy: f64) {
        if !self.captured || !dx.is_finite() || !dy.is_finite() {
            return;
        }
        self.yaw = (self.yaw + dx * self.sensitivity).rem_euclid(std::f64::consts::TAU);
        self.pitch = (self.pitch - dy * self.sensitivity).clamp(-PITCH_LIMIT, PITCH_LIMIT);
    }

    /// Fija la sensibilidad del ratón (radianes por píxel) recortada al rango de los ajustes.
    /// Un valor no finito se ignora, para no dejar la vista girando sin control.
    pub fn set_sensitivity(&mut self, sensitivity: f64) {
        if sensitivity.is_finite() {
            self.sensitivity = sensitivity.clamp(MIN_SENSITIVITY, MAX_SENSITIVITY);
        }
    }

    /// Captura o suelta el cursor. Al soltarlo se olvidan las teclas mantenidas, para que el
    /// jugador no siga andando solo.
    pub fn set_captured(&mut self, captured: bool) {
        self.captured = captured;
        if !captured {
            self.held.clear();
        }
    }

    pub(crate) fn input(&self) -> Input {
        let axis = |plus: KeyCode, minus: KeyCode| {
            f64::from(u8::from(self.held.contains(&plus)))
                - f64::from(u8::from(self.held.contains(&minus)))
        };
        let forward = axis(KeyCode::KeyW, KeyCode::KeyS);
        let strafe = axis(KeyCode::KeyD, KeyCode::KeyA);
        // El paso de precisión es voluntario y mantiene la misma rapidez en diagonal.
        let precise = self.held.contains(&KeyCode::KeyX);
        let scale = if precise {
            0.2 / forward.hypot(strafe).max(1.)
        } else {
            1.
        };
        Input {
            forward: forward * scale,
            strafe: strafe * scale,
            yaw: self.yaw,
            jump: self.held.contains(&KeyCode::Space),
            descend: self.held.contains(&KeyCode::ControlLeft)
                || self.held.contains(&KeyCode::KeyC),
            sprint: !precise && self.held.contains(&KeyCode::ShiftLeft),
        }
    }

    /// Avanza la física `dt` segundos de tiempo real; devuelve los pasos dados.
    pub fn update(&mut self, dt: f64, terrain: &impl Terrain) -> u32 {
        let steps = self.clock.advance(dt);
        let input = self.input();
        for _ in 0..steps {
            self.player.step(&input, terrain);
        }
        steps
    }

    /// Ojo interpolado y dirección independiente de la posición. Redondear dos
    /// puntos del mundo a f32 antes de restarlos hace oscilar el rumbo lejos
    /// del origen, sobre todo cuando la mirada es casi vertical.
    pub fn view_ray(&self) -> ([f32; 3], [f32; 3]) {
        let eye = self.player.eye_lerp(self.clock.alpha());
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let dir = [cp * cy, sp, cp * sy];
        (eye.map(|v| v as f32), dir.map(|v| v as f32))
    }

    /// Ojo y punto de referencia para las pruebas de altura y sentido del giro.
    #[cfg(test)]
    fn view(&self) -> ([f32; 3], [f32; 3]) {
        let (eye, dir) = self.view_ray();
        (eye, [0, 1, 2].map(|k| eye[k] + dir[k]))
    }

    /// Coordenadas horizontales del bloque que ocupa el jugador.
    pub fn block_xz(&self) -> [i32; 2] {
        let [x, _, z] = self.player.pos;
        [x.floor() as i32, z.floor() as i32]
    }

    /// Línea corta de estado para el título de la ventana.
    pub fn status(&self) -> String {
        let p = &self.player;
        let state = if p.waiting {
            "esperando terreno"
        } else if p.flying {
            "volando"
        } else if p.in_water {
            "nadando"
        } else if p.on_ground {
            "en el suelo"
        } else {
            "en el aire"
        };
        format!("{:.1} {:.1} {:.1} · {state}", p.pos[0], p.pos[1], p.pos[2])
    }
}

/// Punto de aparición: la columna con tierra seca (suelo por encima del nivel del mar) más
/// cercana a `center`, buscada en anillos de 8 en 8 bloques hasta 1024 de distancia. Devuelve
/// la columna y la altura del suelo. Si no hay tierra seca, flota en la superficie del mar.
pub fn spawn_point(kind: vx_core::gen::WorldKind, seed: u32, center: [i32; 2]) -> ([i32; 2], i32) {
    const STEP: i32 = 8;
    const RINGS: i32 = 128;
    let sea = kind.sea_level();
    let ground = |x: i32, z: i32| vx_core::gen::height_at(kind, x, z, seed);
    for ring in 0..=RINGS {
        // Recorre el borde del cuadrado de radio `r` en un orden fijo (determinista).
        let mut best: Option<([i32; 2], i32)> = None;
        for i in -ring..=ring {
            for [dx, dz] in [[i, -ring], [i, ring], [-ring, i], [ring, i]] {
                let (x, z) = (center[0] + dx * STEP, center[1] + dz * STEP);
                let h = ground(x, z);
                if h >= sea && best.is_none() {
                    best = Some(([x, z], h));
                }
            }
        }
        if let Some(found) = best {
            return found;
        }
    }
    (center, ground(center[0], center[1]).max(sea))
}

/// Rumbo de aparición: busca tierra en la vista y despeja el primer plano cerca del jugador.
pub fn spawn_yaw(kind: vx_core::gen::WorldKind, seed: u32, column: [i32; 2]) -> f64 {
    use std::cmp::Reverse;
    use vx_core::gen::height_at;

    const HEADINGS: usize = 16;
    const NEAR: [i32; 2] = [8, 16];
    const FAR: [i32; 3] = [64, 128, 256];
    let yaw = |index: usize| (index as f64) * std::f64::consts::TAU / HEADINGS as f64;
    let ground = height_at(kind, column[0], column[1], seed);
    let sea = kind.sea_level();
    let rays: [(bool, usize, i32); HEADINGS] = std::array::from_fn(|index| {
        let (sin, cos) = yaw(index).sin_cos();
        let height = |distance: i32| {
            let distance = f64::from(distance);
            let x = column[0] + (cos * distance).round() as i32;
            let z = column[1] + (sin * distance).round() as i32;
            height_at(kind, x, z, seed)
        };
        let [near, middle] = NEAR.map(height);
        let dry = FAR.into_iter().filter(|&d| height(d) >= sea).count();
        // Una subida de más de un bloque por cada dos tapa gran parte del primer plano.
        let clear = near - ground <= NEAR[0] / 2 && middle - ground <= NEAR[1] / 2;
        (clear, dry, middle)
    });

    (0..HEADINGS)
        .max_by_key(|&index| {
            let view = [
                rays[(index + HEADINGS - 1) % HEADINGS],
                rays[index],
                rays[(index + 1) % HEADINGS],
            ];
            let clear = view.iter().filter(|ray| ray.0).count();
            let dry = view.iter().map(|ray| ray.1).sum::<usize>();
            // El propio rumbo debe tener tierra seca delante: en una costa con rampa, los rumbos
            // vecinos con tierra no bastan si el elegido mira al mar.
            (
                rays[index].1 > 0,
                dry > 0,
                clear,
                dry,
                Reverse(rays[index].2),
                Reverse(index),
            )
        })
        .map_or(0.0, yaw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::Cell;

    struct Floor;
    impl Terrain for Floor {
        fn cell(&self, cell: [i32; 3]) -> Cell {
            if cell[1] < 10 {
                Cell::Solid
            } else {
                Cell::Air
            }
        }
    }

    #[test]
    fn camara_lejana_conserva_el_rumbo_al_avanzar_y_caer() {
        use glam::Vec3;
        use vx_render::horizon::Depth;

        // Coordenadas de la grabación. El ratón no cambia entre fotogramas.
        let error_deg = |a: Vec3, b: Vec3| a.cross(b).length().atan2(a.dot(b)).to_degrees();
        let mut max_roll = 0.0_f32;
        let mut max_aim = 0.0_f32;
        for (flying, moving, pitch) in [
            (true, true, -0.12),
            (false, true, -PITCH_LIMIT),
            (false, false, -PITCH_LIMIT),
        ] {
            let mut fp = FirstPerson::new([-24263.7, 408.6, 22049.1], 1.37, pitch);
            fp.set_captured(true);
            fp.player.set_flying(flying);
            fp.key(KeyCode::KeyW, moving, false);
            let (sy, cy) = fp.yaw.sin_cos();
            let (sp, cp) = pitch.sin_cos();
            let forward = Vec3::new((cp * cy) as f32, sp as f32, (cp * sy) as f32);
            let right = forward.cross(Vec3::Y).normalize();
            for i in 0..120 {
                fp.update(if i % 2 == 0 { 0.011 } else { 0.022 }, &Floor);
                for depth in [Depth::Standard, Depth::Reverse] {
                    let (camera, look) = crate::player_camera(&fp, 16.0 / 9.0, 4096.0, depth, 80.0);
                    let m = depth
                        .perspective(camera, crate::camera_near(depth), 4096.0)
                        .view_proj;
                    let screen_right = Vec3::new(m[0][0], m[1][0], m[2][0]).normalize();
                    let aim = crate::scene_lights::camera_basis(&camera, look).0;
                    assert!(screen_right.is_finite() && aim.is_finite());
                    max_roll = max_roll.max(error_deg(right, screen_right));
                    max_aim = max_aim.max(error_deg(forward, aim));
                }
            }
            assert_eq!(fp.player.pos[2] > 22050.0, moving);
            assert!(flying || fp.player.pos[1] < 400.0);
        }
        println!("Error máximo en grados, eje horizontal {max_roll}, mira {max_aim}");
        assert!(max_roll < 0.0001 && max_aim < 0.0001);
    }

    #[test]
    fn wasd_mueve_segun_la_mirada_y_al_soltar_el_raton_se_para() {
        let mut fp = FirstPerson::new([0.5, 10.0, 0.5], 0.0, 0.0);
        fp.set_captured(true);
        fp.key(KeyCode::KeyW, true, false);
        // Un segundo a 60 fps (un solo `update` largo se corta a 0,25 s por los tirones).
        for _ in 0..60 {
            fp.update(1.0 / 60.0, &Floor);
        }
        assert!(fp.player.pos[0] > 3.0, "{:?}", fp.player.pos);
        fp.set_captured(false);
        let x = fp.player.pos[0];
        for _ in 0..60 {
            fp.update(1.0 / 60.0, &Floor);
        }
        assert!(
            fp.player.pos[0] - x < 0.5,
            "sin teclas mantenidas se detiene"
        );
    }

    #[test]
    fn el_raton_solo_gira_con_el_cursor_capturado_y_el_pitch_tiene_tope() {
        let mut fp = FirstPerson::new([0.5, 10.0, 0.5], 0.0, 0.0);
        fp.mouse(100.0, 0.0);
        assert_eq!(fp.yaw, 0.0);
        fp.set_captured(true);
        fp.mouse(100.0, 0.0);
        assert!((fp.yaw - 100.0 * MOUSE_SENSITIVITY).abs() < 1.0e-12);
        fp.mouse(0.0, -100_000.0);
        assert_eq!(fp.pitch, PITCH_LIMIT);
        let (eye, look) = fp.view();
        assert!(look[1] > eye[1], "mira hacia arriba");
    }

    #[test]
    fn la_sensibilidad_ajusta_el_giro_y_se_recorta_al_rango() {
        let mut fp = FirstPerson::new([0.5, 10.0, 0.5], 0.0, 0.0);
        fp.set_captured(true);
        fp.set_sensitivity(MOUSE_SENSITIVITY * 2.0);
        fp.mouse(100.0, 0.0);
        assert!((fp.yaw - 200.0 * MOUSE_SENSITIVITY).abs() < 1.0e-12);
        // Fuera del rango se queda en el tope; lo no finito se ignora.
        fp.set_sensitivity(0.0);
        assert_eq!(fp.sensitivity, MIN_SENSITIVITY);
        fp.set_sensitivity(f64::INFINITY);
        assert_eq!(fp.sensitivity, MIN_SENSITIVITY);
        fp.set_sensitivity(f64::MAX);
        assert_eq!(fp.sensitivity, MAX_SENSITIVITY);
    }

    #[test]
    fn f_alterna_el_vuelo_sin_contar_repeticiones() {
        let mut fp = FirstPerson::new([0.5, 10.0, 0.5], 0.0, 0.0);
        fp.set_captured(true);
        fp.key(KeyCode::KeyF, true, false);
        assert!(fp.player.flying);
        fp.key(KeyCode::KeyF, true, true);
        assert!(fp.player.flying, "la repetición no lo apaga");
        fp.key(KeyCode::KeyF, false, false);
        fp.key(KeyCode::KeyF, true, false);
        assert!(!fp.player.flying);
    }

    #[test]
    fn aparece_en_tierra_seca() {
        use vx_core::gen::WorldKind;
        let kind = WorldKind::VerticalScenic;
        let ([x, z], ground) = spawn_point(kind, 20261027, [0, 0]);
        assert!(ground >= kind.sea_level(), "suelo {ground} en {x} {z}");
        assert_eq!(ground, vx_core::gen::height_at(kind, x, z, 20261027));
        // Determinista: la misma semilla da el mismo sitio.
        assert_eq!(spawn_point(kind, 20261027, [0, 0]), ([x, z], ground));
    }

    #[test]
    fn la_aparicion_por_defecto_muestra_tierra_con_el_primer_plano_despejado() {
        use vx_core::gen::{height_at, WorldKind};

        let kind = WorldKind::VerticalScenic;
        let seed = 20261027;
        let ([x, z], ground) = spawn_point(kind, seed, [0, 0]);
        let (sin, cos) = spawn_yaw(kind, seed, [x, z]).sin_cos();
        let height = |distance: f64| {
            height_at(
                kind,
                x + (cos * distance).round() as i32,
                z + (sin * distance).round() as i32,
                seed,
            )
        };
        assert!(height(8.0) <= ground + 4);
        assert!(height(256.0) >= kind.sea_level());
    }

    #[test]
    fn f12_precision_movement_is_optional_and_normalizes_diagonals() {
        let mut fp = FirstPerson::new([0.5, 10., 0.5], 0., 0.);
        fp.set_captured(true);
        assert!(FirstPerson::uses(KeyCode::KeyX));
        fp.key(KeyCode::KeyW, true, false);
        fp.key(KeyCode::KeyX, true, false);
        assert_eq!(fp.input().forward, 0.2);
        fp.key(KeyCode::KeyD, true, false);
        fp.key(KeyCode::ShiftLeft, true, false);
        let slow = fp.input();
        assert!(!slow.sprint);
        assert!((slow.forward.hypot(slow.strafe) - 0.2).abs() < 1e-12);
        fp.key(KeyCode::KeyX, false, false);
        assert_eq!(fp.input().forward, 1.);
        assert!(fp.input().sprint);
        fp.key(KeyCode::KeyX, true, false);
        fp.set_captured(false);
        assert_eq!(fp.input(), Input::default());
    }

    #[test]
    fn los_ojos_estan_a_la_altura_de_la_cabeza() {
        let mut fp = FirstPerson::new([0.5, 10.0, 0.5], 0.0, 0.0);
        fp.update(0.5, &Floor);
        let (eye, _) = fp.view();
        assert!((eye[1] - (10.0 + crate::player::EYE_HEIGHT as f32)).abs() < 1.0e-3);
    }
}
