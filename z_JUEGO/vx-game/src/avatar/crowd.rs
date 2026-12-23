//! Banco reproducible de personajes. La carga de ensayo no escribe en el mundo.
use super::{
    arg, batch, Animator, CharacterBatch, FirstPerson, Frame, Layer, Mat4, Model, Motion, Outfit,
    Quat, Vec3,
};
use crate::player::{Clock, Input, Player, Terrain};
use std::time::Instant;
use vx_character::motion::Action;

struct Actor {
    feet: Vec3,
    height: f32,
    yaw: f32,
    animator: Animator,
    pending: f32,
    initialized: bool,
    physical: Option<Player>,
}
pub(super) struct Crowd {
    actors: Vec<Actor>,
    frame: usize,
    cpu_ms: Vec<f64>,
    animation_ms: Vec<f64>,
    keep: Vec<usize>,
    visible: usize,
    clock: Clock,
    demo: bool,
}

fn projected(camera: Mat4, center: Vec3, height: f32, screen_height: u32) -> Option<f32> {
    let p = camera * center.extend(1.);
    let r = height * 0.85;
    let margin = |axis: usize| r * (camera.row(axis).truncate().length() + 1.);
    if p.w + r <= 0.
        || p.x.abs() > p.w + margin(0)
        || p.y.abs() > p.w + margin(1)
        || p.z < -margin(2)
        || p.z > p.w + margin(2)
    {
        return None;
    }
    let pixels =
        0.5 * screen_height as f32 * camera.row(1).truncate().length() * height / p.w.max(0.01);
    (pixels >= 2.).then_some(pixels)
}

impl Crowd {
    pub fn new(args: &[String], model: &Model, play: &FirstPerson) -> Self {
        let demo =
            args.iter().any(|s| s == "--personajes") && arg(args, "--bench-personajes").is_none();
        let count = arg(args, "--bench-personajes")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(if demo { 5 } else { 0 });
        let cols = (count as f32).sqrt().ceil() as usize;
        let rot = Quat::from_rotation_y(-play.yaw as f32);
        let mut actors = Vec::with_capacity(count);
        for i in 0..count {
            let height = [0.25, 1., 2., 4., 7.][i % 5];
            let x = (i % cols) as f32 - (cols - 1) as f32 * 0.5;
            let physical = demo.then(|| {
                let start = Vec3::from(play.player.pos.map(|x| x as f32))
                    + rot * Vec3::new(5., 6., (i as f32 - 2.) * 2.1);
                Player::new(start.as_dvec3().to_array())
            });
            actors.push(Actor {
                physical,
                feet: Vec3::ZERO,
                height,
                yaw: play.yaw as f32 + std::f32::consts::PI + x * 0.04,
                animator: Animator::new(&model.rig),
                pending: 0.,
                initialized: false,
            });
        }
        Self {
            actors,
            frame: 0,
            cpu_ms: Vec::with_capacity(100),
            animation_ms: Vec::with_capacity(100),
            keep: Vec::new(),
            visible: 0,
            demo,
            clock: Clock::default(),
        }
    }

    pub fn simulate(&mut self, dt: f64, world: &impl Terrain) {
        if !self.demo {
            return;
        }
        for _ in 0..self.clock.advance(dt) {
            for a in &mut self.actors {
                if let Some(p) = &mut a.physical {
                    if p.height() != f64::from(a.height)
                        && !p.try_resize(f64::from(a.height), world)
                    {
                        continue;
                    }
                    p.step(&Input::default(), world);
                    a.feet = Vec3::from(p.pos.map(|v| v as f32));
                }
            }
        }
    }
    pub fn bodies(&self) -> impl Iterator<Item = &Player> {
        self.actors
            .iter()
            .filter_map(|a| a.physical.as_ref())
            .filter(|p| !p.waiting)
    }
    pub fn greet(&mut self, eye: [f32; 3], dir: [f32; 3], limit: f64) -> Option<f64> {
        let (idx, distance) = self
            .actors
            .iter()
            .enumerate()
            .filter_map(|(i, a)| {
                let p = a.physical.as_ref().filter(|p| !p.waiting)?;
                ray_hit(p, eye, dir, limit).map(|d| (i, d))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        self.actors[idx].animator.trigger(Action::Use);
        Some(distance)
    }

    pub fn bake(&mut self, model: &Model, batches: &mut Vec<CharacterBatch>) -> Result<(), String> {
        if self.actors.is_empty() {
            return Ok(());
        }
        let n = model.rig.bones().len();
        let light = 4095 & !(Layer::Hat.bit() | Layer::Pack.bit() | Layer::Armor.bit());
        for (grid, layers) in [(96, 8191), (48, light), (24, 4095), (12, light)] {
            let start = Instant::now();
            let mut mesh = model.bake(Outfit {
                grid,
                layers,
                skin: None,
                hand_only: false,
            })?;
            let mut bones = n;
            if grid <= 24 {
                // Manos, pies y segmentos distales se fijan al padre proximal.
                self.keep = (0..n)
                    .filter(|&i| {
                        !matches!(
                            model.rig.bones()[i].name.as_str(),
                            "fore_l"
                                | "hand_l"
                                | "fore_r"
                                | "hand_r"
                                | "shin_l"
                                | "foot_l"
                                | "shin_r"
                                | "foot_r"
                        ) || i == 0
                    })
                    .collect();
                for v in &mut mesh.vertices {
                    let from = v.position[3] as usize;
                    let mut to = from;
                    while !self.keep.contains(&to) {
                        to = model.rig.bones()[to].parent.unwrap_or(0);
                    }
                    for axis in 0..3 {
                        let offset =
                            model.rig.bones()[from].pivot[axis] - model.rig.bones()[to].pivot[axis];
                        v.position[axis] =
                            (f32::from(v.position[axis]) + offset * 32.).round() as i16;
                    }
                    v.position[3] =
                        self.keep.binary_search(&to).map_err(|_| "LOD inválido")? as i16;
                }
                bones = self.keep.len();
            }
            println!(
                "[F12] rejilla {grid} huesos {bones} caras {} horneado {:.3} ms",
                mesh.indices.len() / 6,
                start.elapsed().as_secs_f64() * 1000.
            );
            batches.push(batch(mesh, bones));
        }
        Ok(())
    }

    // Una sola vez, reparte la escena de ensayo en el área libre de la manga.
    // Se conservan las posiciones de mundo para que al girar se pueda medir el descarte.
    fn arrange(&mut self, camera: &vx_render::Camera, matrix: Mat4) {
        let cols = (self.actors.len() as f32).sqrt().ceil() as usize;
        let rows = self.actors.len().div_ceil(cols);
        let forward = matrix.row(3).truncate().normalize();
        let x = matrix.row(0).truncate();
        let y = matrix.row(1).truncate();
        for (i, a) in self.actors.iter_mut().enumerate() {
            let u = ((i % cols) as f32 + 0.5) / cols as f32;
            let v = ((i / cols) as f32 + 0.5) / rows as f32;
            let ray = forward
                + x * ((1.29 * u - 0.97) / x.length_squared())
                + y * ((0.94 - 1.88 * v) / y.length_squared());
            let depth = a.height * y.length() * rows as f32 * (0.63 + 0.14 * (i % 3) as f32);
            a.feet = Vec3::from(camera.eye) + ray * depth - Vec3::Y * (0.5 * a.height);
        }
    }

    pub fn update(&mut self, model: &Model, batches: &mut [CharacterBatch], frame: &Frame) {
        if self.actors.is_empty() {
            return;
        }
        let start = Instant::now();
        self.visible = 0;
        let matrix = Mat4::from_cols_array_2d(&frame.camera.view_proj);
        if self.frame == 0 && !self.demo {
            self.arrange(frame.camera, matrix);
        }
        for (i, a) in self.actors.iter_mut().enumerate() {
            if a.physical.as_ref().is_some_and(|p| p.waiting) {
                continue;
            }
            let Some(px) = projected(
                matrix,
                a.feet + Vec3::Y * a.height * 0.5,
                a.height,
                frame.screen_height,
            ) else {
                continue;
            };
            self.visible += 1;
            if a.physical.as_ref().is_some_and(|p| p.on_ground) {
                batches[0].matrices.push(
                    Mat4::from_scale_rotation_translation(
                        Vec3::splat(a.height / 32.),
                        Quat::from_rotation_y(-a.yaw),
                        a.feet + Vec3::Y * 0.002,
                    )
                    .to_cols_array_2d(),
                );
            }
            let level = if px > 70. {
                i % 2
            } else if px > 30. {
                1 + i % 2
            } else {
                2 + i % 2
            };
            let interval = if level <= 1 {
                1
            } else if level == 2 {
                2
            } else {
                4
            };
            a.pending += frame.dt;
            if !a.initialized || (self.frame + i).is_multiple_of(interval) {
                a.initialized = true;
                let m = Motion {
                    height: a.height,
                    speed: if self.demo {
                        0.
                    } else if i % 3 == 0 {
                        5.5
                    } else {
                        2.8
                    },
                    grounded: a.physical.is_none_or(|p| p.on_ground),
                    swimming: a.physical.is_some_and(|p| p.in_water),
                    vertical: a.physical.map_or(0., |p| p.vel[1] as f32),
                    ..Motion::default()
                };
                a.animator
                    .advance(a.pending, m, &model.rig, &model.clips, level <= 1);
                a.pending = 0.;
            }
            let b = &mut batches[5 + level];
            let root = Mat4::from_scale_rotation_translation(
                Vec3::splat(a.height / f32::from(model.resolution)),
                Quat::from_rotation_y(-a.yaw),
                a.feet,
            );
            for j in 0..b.bones {
                let index = if level <= 1 { j } else { self.keep[j] };
                b.matrices
                    .push((root * a.animator.palette[index]).to_cols_array_2d());
            }
        }
        if !self.demo {
            self.animation_ms
                .push(start.elapsed().as_secs_f64() * 1000.);
        }
    }

    pub fn record(&mut self, ms: f64, batches: &[CharacterBatch]) {
        if self.actors.is_empty() {
            return;
        }
        self.frame += 1;
        if self.demo {
            return;
        }
        self.cpu_ms.push(ms);
        if !self.frame.is_multiple_of(100) {
            return;
        }
        let mut geometry = 0;
        let mut matrices = 0;
        let mut triangles = 0;
        let mut groups = 0;
        for b in batches {
            if b.matrices.is_empty() || b.mesh.indices.is_empty() {
                continue;
            }
            geometry += b.mesh.vertices.len() * 16 + b.mesh.indices.len() * 4;
            matrices += b.matrices.len() * 64;
            triangles += b.mesh.indices.len() / 3 * b.matrices.len() / b.bones;
            groups += 1;
        }
        self.cpu_ms.sort_by(f64::total_cmp);
        self.animation_ms.sort_by(f64::total_cmp);
        let mean = self.animation_ms.iter().sum::<f64>() / 100.;
        println!(
            "[F12] cuadro {} total {} visibles {} animación media {:.4} ms p99 {:.4} máx {:.4} CPU personajes p50/p95/p99 {:.4}/{:.4}/{:.4} ms grupos {} tris {} mallas {} B paletas {} B",
            self.frame, self.actors.len(), self.visible, mean, self.animation_ms[98], self.animation_ms[99],
            self.cpu_ms[49], self.cpu_ms[94], self.cpu_ms[98], groups, triangles, geometry, matrices
        );
        self.cpu_ms.clear();
        self.animation_ms.clear();
    }
}
fn ray_hit(p: &Player, eye: [f32; 3], direction: [f32; 3], limit: f64) -> Option<f64> {
    let mut near = 0.0f64;
    let mut far = limit;
    for axis in 0..3 {
        let d = f64::from(direction[axis]);
        let o = f64::from(eye[axis]) - p.pos[axis];
        let (lo, hi) = if axis == 1 {
            (0., p.body_height())
        } else {
            (-p.half_width(), p.half_width())
        };
        if d.abs() < 1e-9 {
            if o < lo || o > hi {
                return None;
            }
        } else {
            let (a, b) = ((lo - o) / d, (hi - o) / d);
            near = near.max(a.min(b));
            far = far.min(a.max(b));
            if near > far {
                return None;
            }
        }
    }
    Some(near)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn f12_hit_volume_follows_size_and_reach() {
        struct Empty;
        impl Terrain for Empty {
            fn cell(&self, _: [i32; 3]) -> crate::player::Cell {
                crate::player::Cell::Air
            }
        }
        for h in [0.25, 1., 2., 4., 7.] {
            let mut p = Player::new([4., 0., 0.]);
            assert!(p.try_resize(h, &Empty));
            let eye = [0., p.eye_height() as f32, 0.];
            let ray = Vec3::X.to_array();
            let hit = ray_hit(&p, eye, ray, 7.).unwrap();
            assert!((hit - (4. - h / 6.)).abs() < 1e-6);
            assert!(ray_hit(&p, eye, ray, hit - 0.01).is_none());
            assert!(ray_hit(&p, [0., h as f32 + 0.01, 0.], ray, 7.).is_none());
        }
    }

    #[test]
    fn projected_size_and_frustum() {
        let camera = crate::perspective_rh(1.3, 1.77, 0.04, 500.);
        let size = |pos, h| projected(camera, pos, h, 720);
        assert!(size(Vec3::Z * 10., 1.).is_none());
        assert!(size(Vec3::new(50., 0., -8.), 1.).is_none());
        assert!(size(-Vec3::Z * 15., 7.) > size(-Vec3::Z * 4., 0.25));
    }
}
