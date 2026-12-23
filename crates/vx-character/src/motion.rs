//! La animación recibe el desplazamiento efectivo del controlador y jamás lo escribe.
use super::{Clip, Joint, Skeleton};
use glam::{Mat4, Quat, Vec3};

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum State {
    #[default]
    Idle,
    Walk,
    Run,
    Jump,
    Fall,
    Land,
    Swim,
    Crouch,
    Turn,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Place,
    Micro,
    Break,
    Chisel,
    Pickup,
    Use,
    Interact,
}

impl Action {
    fn clip(self) -> (&'static str, f32) {
        match self {
            Self::Place => ("place", 0.34),
            Self::Micro => ("place", 0.24),
            Self::Break => ("chisel", 0.46),
            Self::Chisel => ("chisel", 0.28),
            Self::Pickup => ("pickup", 0.44),
            Self::Use => ("place", 0.42),
            Self::Interact => ("pickup", 0.32),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Motion {
    pub height: f32,
    pub speed: f32,
    pub vertical: f32,
    pub grounded: bool,
    pub swimming: bool,
    pub crouching: bool,
    pub turn: f32,
    pub pitch: f32,
    /// Diferencia entre suelo y base, en bloques, izquierda y derecha.
    pub ground: [f32; 2],
    /// Dirección al punto de interacción, relativa a los pies y en ejes del modelo.
    pub target: Option<Vec3>,
}
impl Default for Motion {
    fn default() -> Self {
        Self {
            height: 1.8,
            speed: 0.,
            vertical: 0.,
            grounded: true,
            swimming: false,
            crouching: false,
            turn: 0.,
            pitch: 0.,
            ground: [0.; 2],
            target: None,
        }
    }
}

impl Motion {
    fn state(self) -> State {
        if self.swimming {
            State::Swim
        } else if self.crouching {
            State::Crouch
        } else if !self.grounded {
            if self.vertical > 0. {
                State::Jump
            } else {
                State::Fall
            }
        } else if self.speed > 4.55 {
            State::Run
        } else if self.speed > 0.03 {
            State::Walk
        } else if self.turn.abs() > 0.1 {
            State::Turn
        } else {
            State::Idle
        }
    }
}

/// Solución en el plano de flexión. Se conserva la longitud de ambos segmentos.
fn bend(a: f32, b: f32, delta: Vec3) -> (f32, f32) {
    let d = delta
        .x
        .hypot(delta.y)
        .clamp((a - b).abs() + 1e-4, a + b - 1e-4);
    let angle = |x: f32| x.clamp(-1., 1.).acos();
    (
        delta.x.atan2(-delta.y) + angle((a * a + d * d - b * b) / (2. * a * d)),
        -angle((d * d - a * a - b * b) / (2. * a * b)),
    )
}

#[derive(Debug, Clone)]
pub struct Animator {
    pub state: State,
    phase: f32,
    elapsed: f32,
    fade: f32,
    landing: f32,
    action: Option<(Action, f32)>,
    base: Vec<Joint>,
    previous: Vec<Joint>,
    pose: Vec<Joint>,
    pub palette: Vec<Mat4>,
    human: bool,
}
impl Animator {
    pub fn new(rig: &Skeleton) -> Self {
        let n = rig.bones().len();
        let human = [
            "root", "hips", "chest", "head", "arm_l", "fore_l", "hand_l", "arm_r", "fore_r",
            "hand_r", "thigh_l", "shin_l", "foot_l", "thigh_r", "shin_r", "foot_r",
        ]
        .iter()
        .enumerate()
        .all(|(i, name)| rig.index(name) == Some(i));
        Self {
            state: State::Idle,
            phase: 0.,
            elapsed: 0.,
            fade: 1.,
            landing: 0.,
            action: None,
            base: vec![Joint::default(); n],
            previous: vec![Joint::default(); n],
            pose: vec![Joint::default(); n],
            palette: vec![Mat4::IDENTITY; n],
            human,
        }
    }

    pub fn trigger(&mut self, action: Action) {
        self.action = Some((action, 0.));
    }
    pub fn action_weight(&self) -> f32 {
        self.action
            .map_or(0., |(_, t)| (t * 5.).min((1. - t) * 4.).clamp(0., 1.))
    }

    pub fn advance(&mut self, dt: f32, m: Motion, rig: &Skeleton, clips: &[Clip], detail: bool) {
        let dt = dt.clamp(0., 0.1);
        self.elapsed = (self.elapsed + dt) % 32.;
        let mut state = m.state();
        if m.grounded && matches!(self.state, State::Jump | State::Fall) {
            self.landing = 0.16;
        }
        self.landing = (self.landing - dt).max(0.);
        if self.landing > 0. && m.grounded && !m.swimming && !m.crouching {
            state = State::Land;
        }
        if state != self.state {
            self.previous.copy_from_slice(&self.base);
            self.state = state;
            self.fade = 0.;
        }
        let airborne = matches!(state, State::Jump | State::Fall | State::Land);
        self.fade = (self.fade + dt / if airborne { 0.1 } else { 0.2 }).min(1.);
        // Con 0,25 bloques una zancada a escala daría 16 ciclos por segundo
        // al caminar. Limitamos solo la cadencia visual, sin alterar la física.
        let stride = m.height.max(1.6) * 1.06;
        let cadence = (m.speed / stride).min(3.4);
        let rate = match state {
            State::Swim => (0.65 + cadence * 0.4).min(1.3),
            State::Turn => 1.25,
            _ => cadence,
        };
        self.phase = (self.phase + dt * rate).fract();
        let phase = self.phase;
        self.pose.fill(Joint::default());
        let sample = |pose: &mut [Joint], name: &str, t: f32, w: f32| {
            if let Some(c) = clips.iter().find(|c| c.name == name) {
                c.sample(t * c.duration, w, pose);
            }
        };
        match state {
            State::Walk | State::Run | State::Crouch | State::Turn => {
                let weight = if state == State::Turn {
                    0.35
                } else {
                    (m.speed / 2.).min(1.)
                };
                sample(&mut self.pose, "walk", phase, weight);
                sample(
                    &mut self.pose,
                    "run",
                    phase,
                    ((m.speed - 4.) / 1.6).clamp(0., 1.),
                );
            }
            State::Swim => sample(&mut self.pose, "swim", phase, 1.),
            State::Jump => sample(&mut self.pose, "jump", self.fade, 1.),
            State::Fall => sample(&mut self.pose, "fall", self.fade, 1.),
            State::Land => sample(&mut self.pose, "land", 1. - self.landing / 0.16, 1.),
            State::Idle => sample(&mut self.pose, "idle", self.elapsed.fract(), 1.),
        }
        if self.human {
            // La caja de postura se reduce a la mitad, con un mínimo físico de 0,25.
            let low = ((1. - 0.25 / m.height.max(0.25)) * 2.).min(1.);
            match state {
                State::Crouch => {
                    self.pose[1].translation.y -= 17. * low;
                    self.pose[1].translation.x -= 5. * low;
                    self.pose[2].rotation *= Quat::from_rotation_z(-0.96 * low);
                    self.pose[3].rotation *= Quat::from_rotation_z(0.31 * low);
                }
                State::Swim => {
                    self.pose[1].translation.y -= 10. * low;
                    // La altura mínima de colisión limita el descenso de la
                    // cadera, pero hasta el nadador más pequeño se tumba.
                    self.pose[1].rotation *= Quat::from_rotation_z(-1.38);
                    self.pose[3].rotation *= Quat::from_rotation_z(0.72);
                }
                State::Land => {
                    self.pose[1].translation.y -= self.landing * 16.;
                    self.pose[2].rotation *= Quat::from_rotation_z(-self.landing * 0.53);
                }
                _ => {}
            }
            if state == State::Turn {
                self.pose[1].rotation = Quat::from_rotation_y(m.turn.clamp(-0.3, 0.3));
            }
        }
        if self.fade < 1. {
            for (p, &prev) in self.pose.iter_mut().zip(&self.previous) {
                *p = prev.blend(*p, self.fade);
            }
        }
        // Separar la base evita acumular la IK y los aditivos en cambios rápidos.
        self.base.copy_from_slice(&self.pose);
        if let Some((action, mut t)) = self.action {
            let (name, duration) = action.clip();
            t += dt / duration;
            self.action = (t < 1.).then_some((action, t));
            let w = self.action_weight();
            sample(&mut self.pose, name, t, w);
            if self.human && detail {
                if let Some(target) = m.target {
                    let d = target * (48. / m.height) - Vec3::new(0., 34., 9.);
                    let (upper, elbow) = bend(7., 6., Vec3::new(-d.x, d.y, 0.));
                    let reach = w * (1. - (t - 0.65).abs() * 3.).max(0.);
                    self.pose[7].rotation = self.pose[7]
                        .rotation
                        .slerp(Quat::from_rotation_z(-upper), reach);
                    self.pose[8].rotation = self.pose[8]
                        .rotation
                        .slerp(Quat::from_rotation_z(-elbow), reach);
                }
            }
        }
        if self.human {
            if detail {
                self.pose[3].rotation *= Quat::from_rotation_z(m.pitch.clamp(-0.7, 0.7));
                self.pose[3].rotation *= Quat::from_rotation_y(m.turn.clamp(-0.65, 0.65));
                if state == State::Idle {
                    self.pose[2].translation.y +=
                        (self.elapsed * std::f32::consts::TAU / 4.).sin() * 0.14;
                }
            }
            if m.grounded && !m.swimming {
                if detail && !m.crouching {
                    let low = m.ground[0].min(m.ground[1]);
                    self.pose[1].translation.y += (low * 48. / m.height).clamp(-5., 0.);
                }
                for (side, hip) in [10, 13].into_iter().enumerate() {
                    let dy = if detail {
                        (m.ground[side] * 48. / m.height).clamp(-5., 6.)
                    } else {
                        0.
                    };
                    let drop = -self.pose[1].translation.y;
                    if dy.abs() + drop.abs() < 0.01 {
                        continue;
                    }
                    let angle = self.pose[hip].rotation.to_scaled_axis().z;
                    let (upper, knee) = bend(
                        10.,
                        9.,
                        Vec3::new(
                            13. * angle.sin() - self.pose[1].translation.x,
                            -19. + drop + dy,
                            0.,
                        ),
                    );
                    self.pose[hip].rotation = Quat::from_rotation_z(upper);
                    self.pose[hip + 1].rotation = Quat::from_rotation_z(knee);
                    self.pose[hip + 2].rotation = Quat::from_rotation_z(-upper - knee);
                }
            }
        }
        rig.forward(Mat4::IDENTITY, &self.pose, &mut self.palette);
    }
}

pub fn default_clips() -> Vec<Clip> {
    serde_json_core::from_str(include_str!("../assets/clips.json"))
        .expect("clips integrados verificados en pruebas")
        .0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn f12_lower_posture_and_uneven_ground() {
        let rig = Skeleton::new(serde_json_core::from_str(crate::HUMANOID).unwrap().0, 32).unwrap();
        let mut anim = Animator::new(&rig);
        let clips = default_clips();
        let mut m = Motion {
            height: 2.,
            ground: [-0.125, 0.125],
            ..Motion::default()
        };
        anim.advance(0.05, m, &rig, &clips, true);
        assert!(anim.palette[12].w_axis.y.abs() < 0.01);
        assert!((anim.palette[15].w_axis.y - 6.).abs() < 0.01);
        m.ground = [0.; 2];
        m.crouching = true;
        for _ in 0..8 {
            anim.advance(0.05, m, &rig, &clips, true);
        }
        assert!((anim.palette[12].w_axis.y - 3.).abs() < 0.01);
        let eyes = anim.palette[3].transform_point3(Vec3::Y * 7.2);
        assert!((eyes.y - 21.6).abs() < 2.);
    }

    #[test]
    fn small_characters_swim_horizontally_and_keep_a_readable_cadence() {
        let rig = Skeleton::new(serde_json_core::from_str(crate::HUMANOID).unwrap().0, 32).unwrap();
        let clips = default_clips();
        let animate = |height, speed, swimming| {
            let mut anim = Animator::new(&rig);
            let motion = Motion {
                height,
                speed,
                swimming,
                grounded: !swimming,
                ..Motion::default()
            };
            for _ in 0..15 {
                anim.advance(1. / 60., motion, &rig, &clips, true);
            }
            anim
        };
        for height in [0.25, 0.375, 1., 1.8, 2., 4., 7.] {
            let swim = animate(height, 2.6, true);
            let torso = swim.palette[3].w_axis - swim.palette[1].w_axis;
            assert!(torso.x > 13. && torso.y.abs() < 3., "{height}: {torso:?}");
            assert!((0.65..=1.31).contains(&(swim.phase * 4.)));
            let walk = animate(height, 4.3, false).phase * 4.;
            let run = animate(height, 5.6, false).phase * 4.;
            assert!(
                walk > 0. && walk < run && run < 3.5,
                "{height}: {walk}, {run}"
            );
            if height >= 1.8 {
                assert!((walk - 4.3 / (height * 1.06)).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn locomotion_and_terrain() {
        let rig = Skeleton::new(serde_json_core::from_str(crate::HUMANOID).unwrap().0, 32).unwrap();
        let clips = default_clips();
        assert!(clips.iter().all(|c| c.validate(&rig)));
        for height in [0.25, 1., 2., 4., 7.] {
            let mut anim = Animator::new(&rig);
            let mut m = Motion {
                height,
                ground: [height / 8., 0.],
                ..Motion::default()
            };
            anim.advance(0.05, m, &rig, &clips, true);
            assert!((anim.palette[12].w_axis.y - 9.).abs() < 0.01);
            assert!((anim.palette[15].w_axis.y - 3.).abs() < 0.01);
            for (speed, expected) in [(3., State::Walk), (5., State::Run)] {
                m.speed = speed;
                anim.advance(0.05, m, &rig, &clips, true);
                assert_eq!(anim.state, expected);
            }
            m.grounded = false;
            m.vertical = 1.;
            anim.trigger(Action::Chisel);
            for state in [
                State::Jump,
                State::Fall,
                State::Land,
                State::Swim,
                State::Crouch,
            ] {
                anim.advance(0.05, m, &rig, &clips, true);
                assert_eq!(anim.state, state);
                assert!(anim.palette.iter().all(|x| x.is_finite()));
                match state {
                    State::Jump => m.vertical = -1.,
                    State::Fall => m.grounded = true,
                    State::Land => m.swimming = true,
                    State::Swim => {
                        m.swimming = false;
                        m.crouching = true;
                    }
                    _ => (),
                }
            }
        }
    }
}
