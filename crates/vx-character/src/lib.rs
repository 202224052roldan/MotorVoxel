//! Animación de segmentos rígidos. +X al frente, +Y arriba y +Z a la derecha.
//! La pose se expresa en unidades del modelo. El mundo solo proporciona entradas.
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Bone {
    pub name: String,
    pub parent: Option<usize>,
    /// Pivote absoluto de reposo en la cuadrícula del modelo.
    pub pivot: [f32; 3],
}

#[derive(Clone, Debug)]
pub struct Skeleton {
    bones: Vec<Bone>,
    offsets: Vec<Vec3>,
}

impl Skeleton {
    /// Valida orden topológico y nombres una vez, fuera del bucle de animación.
    pub fn new(bones: Vec<Bone>, limit: usize) -> Result<Self, &'static str> {
        if bones.is_empty() || bones.len() > limit.min(256) {
            return Err("cantidad de huesos fuera de límite");
        }
        let mut offsets = Vec::with_capacity(bones.len());
        for (i, b) in bones.iter().enumerate() {
            if b.name.is_empty()
                || b.name.len() > 64
                || bones[..i].iter().any(|p| p.name == b.name)
                || !b.pivot.iter().all(|p| p.is_finite() && p.abs() <= 4096.)
            {
                return Err("nombre o pivote inválido");
            }
            let origin = match b.parent {
                Some(p) if p < i => Vec3::from(bones[p].pivot),
                None if i == 0 => Vec3::ZERO,
                _ => return Err("padre inválido o ciclo"),
            };
            offsets.push(Vec3::from(b.pivot) - origin);
        }
        Ok(Self { bones, offsets })
    }
    pub fn bones(&self) -> &[Bone] {
        &self.bones
    }
    pub fn index(&self, name: &str) -> Option<usize> {
        self.bones.iter().position(|b| b.name == name)
    }
    /// Vértices ya relativos al pivote. La inversa del reposo se aplica al hornear.
    pub fn forward(&self, model: Mat4, pose: &[Joint], out: &mut [Mat4]) {
        for (i, b) in self.bones.iter().enumerate() {
            let parent = b.parent.map_or(model, |p| out[p]);
            out[i] = parent
                * Mat4::from_rotation_translation(
                    pose[i].rotation,
                    self.offsets[i] + pose[i].translation,
                );
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Joint {
    pub rotation: Quat,
    pub translation: Vec3,
}
impl Joint {
    pub fn blend(self, to: Self, weight: f32) -> Self {
        let w = weight.clamp(0., 1.);
        Self {
            rotation: self.rotation.slerp(to.rotation, w),
            translation: self.translation.lerp(to.translation, w),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Key {
    pub time: f32,
    pub rotation: [f32; 4],
    #[serde(default)]
    pub translation: [f32; 3],
}
impl Key {
    fn joint(&self) -> Joint {
        Joint {
            rotation: Quat::from_array(self.rotation).normalize(),
            translation: self.translation.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Track {
    pub bone: usize,
    #[serde(default)]
    pub step: bool,
    pub keys: Vec<Key>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Clip {
    pub name: String,
    pub duration: f32,
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub events: Vec<(f32, String)>,
}

impl Clip {
    pub fn validate(&self, rig: &Skeleton) -> bool {
        self.duration.is_finite()
            && self.duration > 0.
            && self.duration <= 600.
            && self
                .events
                .iter()
                .all(|(t, _)| (0.0..=self.duration).contains(t))
            && self.tracks.len() <= rig.bones.len()
            && self.tracks.iter().enumerate().all(|(i, t)| {
                t.bone < rig.bones.len()
                    && !self.tracks[..i].iter().any(|p| p.bone == t.bone)
                    && !t.keys.is_empty()
                    && t.keys.len() <= 4096
                    && t.keys.windows(2).all(|p| p[0].time < p[1].time)
                    && t.keys.iter().all(|k| {
                        (0.0..=self.duration).contains(&k.time)
                            && (0.99..=1.01)
                                .contains(&Quat::from_array(k.rotation).length_squared())
                            && k.translation
                                .iter()
                                .all(|v| v.is_finite() && v.abs() <= 4096.)
                    })
            })
    }
    /// El tiempo está en segundos. Una máscara de pistas deja intactos los demás huesos.
    pub fn sample(&self, time: f32, weight: f32, pose: &mut [Joint]) {
        for track in &self.tracks {
            let keys = &track.keys;
            let i = keys.partition_point(|k| k.time <= time);
            let a = &keys[i.saturating_sub(1)];
            let sample = if i == 0 || i == keys.len() || track.step {
                a.joint()
            } else {
                let b = &keys[i];
                a.joint()
                    .blend(b.joint(), (time - a.time) / (b.time - a.time))
            };
            let joint = &mut pose[track.bone];
            *joint = joint.blend(sample, weight);
        }
    }
    pub fn crossed(&self, from: f32, to: f32) -> impl Iterator<Item = &str> {
        self.events
            .iter()
            .filter(move |(t, _)| {
                if from <= to {
                    *t > from && *t <= to
                } else {
                    *t > from || *t <= to
                }
            })
            .map(|(_, s)| s.as_str())
    }
}

pub const HUMANOID: &str = include_str!("../assets/rig.json");

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hierarchy_and_extra_bone() {
        let mut bones: Vec<Bone> = serde_json_core::from_str(HUMANOID).unwrap().0;
        assert_eq!(bones.len(), 16);
        bones.push(Bone {
            name: "extra".into(),
            parent: Some(9),
            pivot: [0., 20., 9.],
        });
        let rig = Skeleton::new(bones.clone(), 32).unwrap();
        let mut palette = [Mat4::IDENTITY; 17];
        let mut pose = [Joint::default(); 17];
        pose[7].rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        rig.forward(Mat4::IDENTITY, &pose, &mut palette);
        assert!(palette[16]
            .transform_point3(Vec3::ZERO)
            .abs_diff_eq(Vec3::new(14., 34., 9.), 1e-4));
        bones[7].parent = Some(9);
        assert!(Skeleton::new(bones, 32).is_err());
    }
    #[test]
    fn masked_crossfade_and_wrap() {
        let key = |time: f32| Key {
            time,
            rotation: Quat::from_rotation_z(time).to_array(),
            translation: [time, 0., 0.],
        };
        let mut clip = Clip {
            name: "uso".into(),
            duration: 1.,
            tracks: vec![Track {
                bone: 1,
                step: false,
                keys: vec![key(0.), key(1.)],
            }],
            events: vec![(0.1, "a".into()), (0.9, "b".into())],
        };
        let rig = Skeleton::new(serde_json_core::from_str(HUMANOID).unwrap().0, 32).unwrap();
        assert!(clip.validate(&rig));
        let mut pose = [Joint::default(); 16];
        clip.sample(0.5, 0.5, &mut pose);
        assert_eq!(pose[0].translation, Vec3::ZERO);
        assert_eq!(pose[1].translation.x, 0.25);
        assert!(pose[1]
            .rotation
            .abs_diff_eq(Quat::from_rotation_z(0.25), 1e-5));
        assert_eq!(clip.crossed(0.8, 0.12).count(), 2);
        clip.tracks[0].keys[1].time = 0.;
        assert!(!clip.validate(&rig));
    }
}
pub mod asset;
pub mod mesh;
pub mod motion;
