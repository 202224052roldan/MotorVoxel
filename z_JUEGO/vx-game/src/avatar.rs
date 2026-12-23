//! Integración de personajes. Los datos visuales no escriben en la simulación.
mod crowd;
mod wardrobe;
use crate::{
    first_person::FirstPerson, inventory::Item, perspective::clearance, stream::Streamer, App,
};
use glam::{Mat4, Quat, Vec3};
use std::{path::Path, sync::Arc, time::Instant};
use vx_character::{
    asset::{read_limited, Layer, Limits, Model, Skin},
    mesh::Outfit,
    motion::{Action, Animator, Motion},
};
use vx_render::{Camera, CharacterBatch, CharacterMesh, CharacterVertex, RenderBackend};
use wardrobe::Wardrobe;

pub struct Avatar {
    model: Model,
    skin: Option<Skin>,
    animator: Animator,
    previous_yaw: f32,
    target: Option<Vec3>,
    batches: Vec<CharacterBatch>,
    wardrobe: Wardrobe,
    crowd: crowd::Crowd,
}

fn arg<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.windows(2).find(|a| a[0] == key).map(|a| a[1].as_str())
}

fn batch(mesh: CharacterMesh, bones: usize) -> CharacterBatch {
    CharacterBatch {
        mesh: Arc::new(mesh),
        bones,
        matrices: Vec::new(),
    }
}

fn contact_shadow() -> CharacterBatch {
    let vertices = [[-5, 0, -4], [-5, 0, 4], [5, 0, 4], [5, 0, -4]].map(|v| CharacterVertex {
        position: [v[0] * 32, 0, v[2] * 32, 0],
        color: [15, 16, 26, 82],
        normal: [0, 1, 0, 0],
    });
    batch(
        CharacterMesh {
            vertices: vertices.to_vec(),
            indices: vec![0, 1, 2, 0, 2, 3],
        },
        1,
    )
}

impl Avatar {
    pub fn load(
        args: &[String],
        dir: Option<&Path>,
        play: &mut FirstPerson,
    ) -> Result<Self, String> {
        let limits = Limits::default();
        let data;
        let bytes = if let Some(path) = arg(args, "--modelo") {
            data = read_limited(Path::new(path), limits.bytes)?;
            &data[..]
        } else {
            include_bytes!("../../../crates/vx-character/assets/surveyor.json").as_slice()
        };
        let mut model = Model::parse(bytes, limits)?;
        for pair in args.windows(2).filter(|p| p[0] == "--prenda") {
            model.equip(&read_limited(Path::new(&pair[1]), limits.bytes)?)?;
        }
        let n = model.rig.bones().len();
        let skin = arg(args, "--skin")
            .map(|path| Skin::png(&read_limited(Path::new(path), limits.bytes)?, n, limits))
            .transpose()?;
        let wardrobe = Wardrobe::load(args, dir, play);
        let mut result = Self {
            animator: Animator::new(&model.rig),
            previous_yaw: play.yaw as f32,
            target: None,
            crowd: crowd::Crowd::new(args, &model, play),
            model,
            skin,
            wardrobe,
            batches: Vec::new(),
        };
        result.rebuild()?;
        Ok(result)
    }

    fn rebuild(&mut self) -> Result<(), String> {
        let mut batches = vec![contact_shadow()];
        let n = self.model.rig.bones().len();
        let layers = self.wardrobe.layers & !Layer::Tool.bit();
        for tool in [false, true] {
            let layers = layers | if tool { Layer::Tool.bit() } else { 0 };
            for hand_only in [false, true] {
                let outfit = Outfit {
                    grid: self.wardrobe.grid.unwrap_or(self.model.resolution),
                    layers,
                    hand_only,
                    skin: self.skin.as_ref(),
                };
                let mesh = if hand_only {
                    self.model.bake_arm(outfit)?
                } else {
                    self.model.bake(outfit)?
                };
                batches.push(batch(mesh, n));
            }
        }
        self.crowd.bake(&self.model, &mut batches)?;
        self.batches = batches;
        Ok(())
    }

    pub fn simulate(&mut self, play: &mut FirstPerson, world: &Streamer, dt: f64) {
        self.crowd.simulate(dt, world);
        if let Some(height) = self.wardrobe.pending {
            if play.player.try_resize(height, world) {
                self.wardrobe.pending = None;
            } else if !play.player.waiting {
                self.wardrobe.pending = None;
                eprintln!("[F12] no hay espacio para recuperar la altura {height}");
            }
        }
    }

    pub fn occupied(&self, origin: [i64; 3], shape: &vx_core::boxels::Shape) -> bool {
        self.crowd.bodies().any(|p| {
            crate::building::overlaps_body(p.pos, p.half_width(), p.body_height(), origin, shape)
        })
    }

    pub fn render(
        &mut self,
        backend: &mut dyn RenderBackend,
        world: &Streamer,
        play: &FirstPerson,
        frame: Frame,
    ) {
        let start = Instant::now();
        for b in &mut self.batches {
            b.matrices.clear();
        }
        let p = &play.player;
        let h = p.height() as f32;
        let (eye, _) = play.view_ray();
        let eye = Vec3::from(eye);
        let feet = eye - Vec3::Y * p.eye_height() as f32;
        let yaw = play.yaw as f32;
        let delta = yaw - self.previous_yaw;
        self.previous_yaw = yaw;
        let orientation = Quat::from_rotation_y(-yaw);
        let body = play.perspective.show_body(p.body_height() as f32);
        let mut motion = Motion {
            height: h,
            speed: (p.vel[0].hypot(p.vel[2])) as f32,
            vertical: p.vel[1] as f32,
            grounded: p.on_ground || p.flying,
            swimming: p.in_water && !p.flying,
            crouching: p.crouching(),
            pitch: play.pitch as f32,
            turn: delta.sin() / frame.dt.max(0.001) * 0.18,
            target: self.target.map(|t| orientation.inverse() * (t - feet)),
            ground: [0.; 2],
        };
        if body && p.on_ground {
            for (i, side) in [-1., 1.].into_iter().enumerate() {
                let from = feet + orientation * Vec3::new(0., 0.16 * h, side * h / 12.);
                if let Some(hit) =
                    world.select_shape_within(from.to_array(), [0., -1., 0.], f64::from(h) * 0.36)
                {
                    motion.ground[i] = 0.16 * h - hit.distance as f32;
                }
            }
            self.batches[0].matrices.push(
                Mat4::from_scale_rotation_translation(
                    Vec3::splat(h / 32.),
                    orientation,
                    feet + Vec3::Y * 0.002,
                )
                .to_cols_array_2d(),
            );
        }
        self.animator
            .advance(frame.dt, motion, &self.model.rig, &self.model.clips, true);
        let index = 1 + usize::from(!body) + 2 * usize::from(frame.tool);
        let b = &mut self.batches[index];
        let scale = h / f32::from(self.model.resolution);
        if body {
            let root = Mat4::from_scale_rotation_translation(Vec3::splat(scale), orientation, feet);
            b.matrices.extend(
                self.animator
                    .palette
                    .iter()
                    .map(|m| (root * *m).to_cols_array_2d()),
            );
        } else if !b.mesh.indices.is_empty() {
            // Se retrae la mano hacia el ojo al acercarla a una pared.
            let camera = orientation * Quat::from_rotation_z(play.pitch as f32);
            let swing = self.animator.action_weight();
            let relative = Vec3::new(
                0.33 + 0.08 * swing,
                -0.19 + 0.07 * swing,
                0.22 - 0.08 * swing,
            ) * h;
            let arm = camera * relative;
            let len = arm.length();
            let open = clearance(world, eye, arm / len, len, 0.095 * h);
            let retract = (open / len).clamp(0., 1.);
            if open > play.perspective.near * 2. {
                let wrist = camera * Quat::from_rotation_z(1.16 - 0.6 * swing);
                let hand = Mat4::from_scale_rotation_translation(
                    Vec3::splat(scale * retract),
                    wrist,
                    eye + arm * retract,
                );
                b.matrices.resize(b.bones, hand.to_cols_array_2d());
                let rig = &self.model.rig;
                if let (Some(fore), Some(palm)) = (rig.index("fore_r"), rig.index("hand_r")) {
                    let offset =
                        Vec3::from(rig.bones()[fore].pivot) - Vec3::from(rig.bones()[palm].pivot);
                    b.matrices[fore] = (hand * Mat4::from_translation(offset)).to_cols_array_2d();
                }
            }
        }

        self.crowd.update(&self.model, &mut self.batches, &frame);
        backend.set_animated(&self.batches, frame.machines);
        self.crowd
            .record(start.elapsed().as_secs_f64() * 1000., &self.batches);
    }
}

pub struct Frame<'a> {
    pub machines: &'a [CharacterBatch],
    pub dt: f32,
    pub camera: &'a Camera,
    pub screen_height: u32,
    pub tool: bool,
}

impl App {
    pub fn interaction_ray(&self) -> ([f32; 3], [f32; 3]) {
        if let Some(play) = self.play.as_ref().filter(|_| self.avatar.is_some()) {
            return play.view_ray();
        }
        (
            self.last_camera.eye,
            crate::camera_forward(&self.last_camera, self.look).to_array(),
        )
    }
    pub fn animate_action(&mut self, action: Action, distance: Option<f64>) {
        let (eye, direction) = self.interaction_ray();
        if let Some(avatar) = self.avatar.as_mut() {
            avatar.animator.trigger(action);
            avatar.target = distance.map(|d| Vec3::from(eye) + Vec3::from(direction) * d as f32);
        }
    }
    pub fn greet(&mut self) {
        let (eye, dir) = self.interaction_ray();
        let Some(world) = &self.streamer else {
            return;
        };
        let reach = crate::building::REACH_BLOCKS;
        let limit = world
            .select_shape_within(eye, dir, reach)
            .map_or(reach, |h| h.distance);
        if let Some(distance) = self
            .avatar
            .as_mut()
            .and_then(|a| a.crowd.greet(eye, dir, limit))
        {
            self.animate_action(Action::Interact, Some(distance));
        }
    }

    pub fn holding_chisel(&self) -> bool {
        self.hotbar.selected_item() == Some(Item::chisel())
    }
}
