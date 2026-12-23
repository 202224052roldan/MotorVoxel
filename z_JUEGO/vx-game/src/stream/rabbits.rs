//! El hilo de simulación publica dos poses consecutivas. El dibujo interpola sin mover el cuerpo.
use super::{BodyCommand, Streamer};
use vx_core::light::LightStore;
use vx_core::sim::body::{Body, State, MICRO};
use vx_core::sim::FIXED_ONE;
use vx_render::{aabb_culled, frustum_planes, AnimalModel, Camera, RabbitInstance, RenderBackend};

const WIDTH: i32 = 3 * MICRO;
const JUVENILE_WIDTH: i32 = 2 * MICRO;
const SIZE: [i32; 3] = [WIDTH, 4 * MICRO, WIDTH];

/// Cajas sin cola ni puntas de las orejas. El apoyo se mantiene al cambiar de edad.
pub(super) fn size(model: AnimalModel, young: bool) -> [i32; 3] {
    match (model, young) {
        (AnimalModel::Rabbit, false) => SIZE,
        (AnimalModel::Rabbit, true) => [JUVENILE_WIDTH, 3 * MICRO, JUVENILE_WIDTH],
        (AnimalModel::Wolf, false) => [6 * MICRO, 8 * MICRO, 6 * MICRO],
        (AnimalModel::Wolf, true) => [4 * MICRO, 5 * MICRO, 4 * MICRO],
        (AnimalModel::Lynx, false) => [4 * MICRO, 6 * MICRO, 4 * MICRO],
        (AnimalModel::Lynx, true) => [3 * MICRO, 4 * MICRO, 3 * MICRO],
    }
}
const SCALE: f64 = FIXED_ONE as f64;
const SWIM_ENTER: u8 = 45;
const SWIM_EXIT: u8 = 40;
const SWIM_IDLE_STEP: u16 = 18;
const SWIM_IDLE_STRENGTH: u8 = 96;
const SWIM_STRENGTH_STEP: u8 = 32;
const GRAZE_ENTER: u8 = 64;
const GRAZE_EXIT: u8 = 85;
const LAND_DECAY: u8 = 58;
const STRIKE_TICKS: u8 = 6;
const STRIKE_COOLDOWN: u8 = 2;
/// Factor 2^18 exacto en f32 para empaquetar poses y escala en la parte fraccionaria del pelaje.
const PACK_SCALE: f32 = 262_144.0;

fn quantize(value: f32, max: u32) -> u32 {
    (value.clamp(0., 1.) * max as f32).round() as u32
}

/// Empaqueta el pelaje entero (0..=2) junto a 18 bits de pose y escala juvenil.
/// Con todos los pesos en cero devuelve exactamente `f32::from(coat)`.
fn pack_coat(coat: u8, graze: f32, strike: f32, land: f32, juvenile: f32) -> f32 {
    let packed = quantize(graze, 31)
        | (quantize(strike, 31) << 5)
        | (quantize(land, 31) << 10)
        | (quantize(juvenile, 7) << 15);
    f32::from(coat) + packed as f32 / PACK_SCALE
}

pub(super) fn coat_for(seed: u32, id: u64) -> u8 {
    coat_index(seed, id, 3)
}

pub(super) fn coat_index(seed: u32, id: u64, layers: u64) -> u8 {
    // Mezcla entera estable. El orden de aparición no elige el pelaje.
    let mut x = id ^ (u64::from(seed) << 32);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((x ^ (x >> 31)) % layers) as u8
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    alert: u8,
    min: [i32; 3],
    heading: [i32; 2],
    stride: u16,
    strength: u8,
    vertical: i32,
    air: bool,
    swim: u8,
    graze: u8,
    inspect: u8,
    strike: u8,
    land: u8,
    juvenile: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Rabbit {
    pub(super) model: AnimalModel,
    pub(super) alert: bool,
    pub(super) sniffing: bool,
    coat: u8,
    clock: u16,
    visible: bool,
    grazing: bool,
    attacking: bool,
    juvenile: bool,
    strike_cooldown: u8,
    previous: Key,
    current: Key,
}

impl Rabbit {
    pub(super) fn new(id: u64, body: Body, coat: u8, heading: [i32; 2]) -> Self {
        let key = Key {
            alert: 0,
            min: body.feet(),
            heading,
            stride: 0,
            strength: 0,
            vertical: 0,
            air: false,
            swim: 0,
            graze: 0,
            inspect: 0,
            strike: 0,
            land: 0,
            juvenile: false,
        };
        Self {
            model: AnimalModel::Rabbit,
            alert: false,
            sniffing: false,
            coat,
            clock: (id % 200) as u16,
            visible: false,
            grazing: false,
            attacking: false,
            juvenile: false,
            strike_cooldown: 0,
            previous: key,
            current: key,
        }
    }

    pub(super) fn visible(&self) -> bool {
        self.visible
    }

    /// Señala la actividad visual del tick antes de `advance`: pastoreo y golpe defensivo.
    pub(super) fn set_activity(&mut self, grazing: bool, attacking: bool) {
        self.grazing = grazing;
        self.attacking = attacking;
    }

    /// Selecciona las proporciones de cría manteniendo el centro de los pies.
    pub(super) fn set_juvenile(&mut self, juvenile: bool) {
        self.juvenile = juvenile;
    }

    pub(super) fn advance(&mut self, body: &Body) {
        let was_visible = self.visible;
        self.visible = matches!(body.state(), State::Grounded | State::Airborne);
        if !self.visible {
            return;
        }
        self.clock = (self.clock + 1) % 200;
        self.previous = self.current;
        let key = &mut self.current;
        let [x, y, z] = body.feet();
        key.alert = if self.alert {
            key.alert.saturating_add(48)
        } else {
            key.alert.saturating_sub(48)
        };
        let (dx, dz) = (x - key.min[0], z - key.min[2]);
        key.min = [x, y, z];
        key.vertical = body.velocity()[1];
        key.air = body.state() == State::Airborne;
        key.juvenile = self.juvenile;
        let swimming = body.swimming();
        if swimming {
            key.swim = key.swim.saturating_add(SWIM_ENTER);
        } else {
            key.swim = key.swim.saturating_sub(SWIM_EXIT);
        }
        // Compresión elástica solo al aterrizar en seco tras un salto o caída real.
        if self.previous.air && !key.air && !swimming && self.previous.swim < 64 {
            let fall = (-self.previous.vertical).max(0);
            key.land = (150 + (fall * 105 / 2048).min(105)) as u8;
        } else if key.air || swimming {
            key.land = 0;
        } else {
            key.land = key.land.saturating_sub(LAND_DECAY);
        }
        // Golpe defensivo corto únicamente al recibir la señal explícita `attacking`.
        if swimming {
            key.strike = 0;
            self.strike_cooldown = 0;
        } else if key.strike > 0 {
            if key.strike < STRIKE_TICKS {
                key.strike += 1;
            } else {
                key.strike = 0;
                self.strike_cooldown = STRIKE_COOLDOWN;
            }
        } else if self.strike_cooldown > 0 {
            self.strike_cooldown -= 1;
        } else if self.attacking {
            key.strike = 1;
        }
        let grounded = !key.air && !swimming && key.strike == 0;
        let curious = grounded && self.sniffing && !self.grazing && !self.alert;
        key.inspect = if curious && self.model != AnimalModel::Rabbit {
            key.inspect.saturating_add(48)
        } else {
            key.inspect.saturating_sub(64)
        };
        if self.grazing && grounded {
            key.graze = key.graze.saturating_add(GRAZE_ENTER);
        } else if curious && self.model == AnimalModel::Rabbit {
            // Dos olfateos cortos por segundo. El hocico no llega a la postura de comer.
            let pulse = 145 + 13 * (self.clock % 10).abs_diff(5) as u8;
            key.graze = pulse.clamp(
                key.graze.saturating_sub(GRAZE_EXIT),
                key.graze.saturating_add(GRAZE_ENTER),
            );
        } else {
            key.graze = key.graze.saturating_sub(GRAZE_EXIT);
        }
        if [dx, dz] != [0, 0] {
            key.heading = [dx, dz];
            // El paso depende del trayecto realmente recorrido. Acotar la cadencia a 5 Hz.
            let distance = (dx * dx + dz * dz).isqrt().min(FIXED_ONE / 4) as u16;
            let step = if swimming {
                SWIM_IDLE_STEP + (distance / 2).min(22)
            } else if key.juvenile {
                (distance * 5 / 4).min((FIXED_ONE / 4) as u16)
            } else {
                distance
            };
            key.stride = key.stride.wrapping_add(step);
            key.strength = if self.model != AnimalModel::Rabbit && !swimming {
                ((distance * 4).min(255) as u8).clamp(
                    key.strength.saturating_sub(64),
                    key.strength.saturating_add(64),
                )
            } else {
                key.strength.saturating_add(if swimming { 70 } else { 90 })
            };
        } else if swimming {
            // Al parar, aproximarse a una brazada suave sin congelar las patas.
            key.stride = key.stride.wrapping_add(SWIM_IDLE_STEP);
            key.strength = SWIM_IDLE_STRENGTH.clamp(
                key.strength.saturating_sub(SWIM_STRENGTH_STEP),
                key.strength.saturating_add(SWIM_STRENGTH_STEP),
            );
        } else {
            key.strength = key.strength.saturating_sub(85);
        }
        if !was_visible {
            // En el primer tick visible fijar centrado y escala sin transición desde adulto.
            self.previous.juvenile = self.current.juvenile;
        }
    }

    fn base(&self, alpha: f32) -> [f32; 3] {
        std::array::from_fn(|i| {
            let a = f64::from(self.previous.min[i]);
            let b = f64::from(self.current.min[i]);
            ((a + f64::from(alpha) * (b - a)) / SCALE) as f32
        })
    }

    fn instance(&self, base: [f32; 3], alpha: f32, light: [f32; 2]) -> RabbitInstance {
        use std::f32::consts::{PI, TAU};
        let (a, b) = (self.previous, self.current);
        let lerp = |x: f32, y: f32| x + (y - x) * alpha;
        let yaw = |k: Key| (k.heading[1] as f32).atan2(k.heading[0] as f32);
        let from = yaw(a);
        let turn = (yaw(b) - from + PI).rem_euclid(TAU) - PI;
        let t = (f32::from(self.clock) - 1. + alpha) * TAU / 200.;
        let phase =
            (f32::from(a.stride % 256) + alpha * f32::from(b.stride.wrapping_sub(a.stride))) * TAU
                / 256.;
        let stride = lerp(f32::from(a.strength), f32::from(b.strength)) / 255.;
        let air = lerp(f32::from(a.air), f32::from(b.air));
        let swim = lerp(f32::from(a.swim), f32::from(b.swim)) / 255.;
        let dry = 1. - swim;
        let jump_air = air * dry;
        let graze = lerp(f32::from(a.graze), f32::from(b.graze)) / 255. * dry;
        let land = lerp(f32::from(a.land), f32::from(b.land)) / 255. * dry;
        let juvenile = lerp(f32::from(a.juvenile), f32::from(b.juvenile));
        let strike = if b.strike == 0 || swim >= 1. {
            0.
        } else {
            let from_strike = if a.strike >= STRIKE_TICKS {
                0.
            } else {
                f32::from(a.strike)
            };
            lerp(from_strike, f32::from(b.strike)) / f32::from(STRIKE_TICKS)
        };
        let vel_norm = (lerp(a.vertical as f32, b.vertical as f32) / 2048.).clamp(-1., 1.);
        if self.model != AnimalModel::Rabbit {
            let alert = lerp(f32::from(a.alert), f32::from(b.alert)) / 255.;
            // La comida y la inspección se excluyen. El bit 23 identifica el gesto
            // incluso durante la salida. Los 24 bits caben exactamente en un f32.
            let inspect = lerp(f32::from(a.inspect), f32::from(b.inspect)) / 255. * dry;
            let inspecting = graze == 0. && inspect > 0.;
            let gesture = if inspecting { inspect } else { graze };
            let bits = quantize(strike, 31)
                | (quantize(alert, 31) << 5)
                | (quantize(gesture, 31) << 10)
                | (quantize(land, 31) << 15)
                | (u32::from(b.juvenile) << 20)
                | (u32::from(self.coat & 3) << 21)
                | (u32::from(inspecting) << 23);
            return RabbitInstance {
                base_yaw: [base[0], base[1], base[2], from + alpha * turn],
                motion: [phase, stride, if swim > 0. { -swim } else { air }, t],
                light_coat_pitch: [light[0], light[1], bits as f32, vel_norm],
            };
        }
        let pitch = vel_norm * (0.34 * dry + 0.19 * 0.35 * swim);
        let jump_swing = 0.45 + 0.50 * vel_norm;
        let dry_calm = 1. - graze.max(if strike > 0. { 1. } else { 0. });
        let stride_eff = stride * (dry_calm * dry + swim);
        let swing = phase.sin() * stride_eff * (1. - jump_air) + jump_air * jump_swing;
        let arc = (0.5 - 0.5 * phase.cos()).powf(1.35);
        let hop = arc * 2.8 * stride * dry_calm * (1. - air);
        // La parte negativa de motion.y comunica el peso de nado (0..1) sin sumar altura.
        let motion_y = if swim > 0. { -swim } else { hop };
        let idle_breath = (5. * t).sin();
        let chew_gate = (0.5 + 0.5 * (4. * t).sin()).clamp(0.25, 1.);
        let nibble = (32. * t).sin() * chew_gate;
        let breath = idle_breath + (nibble - idle_breath) * graze;
        let ear = (2. * t).sin() * 0.035 + (9. * t).sin() * 0.11 * t.cos().max(0.).powi(10);
        let coat = pack_coat(self.coat, graze, strike, land, juvenile);
        RabbitInstance {
            base_yaw: [base[0], base[1], base[2], from + alpha * turn],
            motion: [swing, motion_y, breath, ear],
            light_coat_pitch: [light[0], light[1], coat, pitch],
        }
    }
}

#[derive(Default)]
pub(super) struct RabbitView {
    poses: Vec<Rabbit>,
    visible: Vec<RabbitInstance>,
    wolves: Vec<RabbitInstance>,
    lynxes: Vec<RabbitInstance>,
}

impl RabbitView {
    pub(super) fn visible_count(&self) -> usize {
        self.visible.len() + self.wolves.len() + self.lynxes.len()
    }

    pub(super) fn receive(&mut self, poses: Vec<Rabbit>) {
        self.poses = poses;
    }

    fn prepare(&mut self, camera: &Camera, light: &LightStore, alpha: f32) {
        self.visible.clear();
        self.wolves.clear();
        self.lynxes.clear();
        let planes = frustum_planes(&camera.view_proj);
        // Solo se comparte la instantánea durante este fotograma. Cada
        // individuo conserva su muestra exacta y el siguiente frame la renueva.
        let mut last_coord = None;
        let mut snapshot = None;
        for rabbit in &self.poses {
            let base @ [x, y, z] = rabbit.base(alpha);
            let r = match rabbit.model {
                AnimalModel::Rabbit => 0.42,
                AnimalModel::Wolf => 1.18,
                AnimalModel::Lynx => 0.83,
            };
            if aabb_culled(&planes, [x - r, y - 0.2, z - r], [x + r, y + 1.55, z + r]) {
                continue;
            }
            let eye_height =
                size(rabbit.model, rabbit.current.juvenile)[1] as f32 / (FIXED_ONE as f32 * 2.);
            let cell = [x, y + eye_height, z].map(|v| v.floor() as i32);
            let [lx, ly, lz] = cell.map(|v| v.rem_euclid(32) as usize);
            let coord = cell.map(|v| v.div_euclid(32));
            if last_coord != Some(coord) {
                snapshot = light.snapshot(coord);
                last_coord = Some(coord);
            }
            let levels = snapshot
                .as_ref()
                .and_then(|s| s.light().get(lx, ly, lz).ok())
                .map_or([1., 0.], |l| {
                    [f32::from(l.sky()) / 15., f32::from(l.block()) / 15.]
                });
            let list = match rabbit.model {
                AnimalModel::Rabbit => &mut self.visible,
                AnimalModel::Wolf => &mut self.wolves,
                AnimalModel::Lynx => &mut self.lynxes,
            };
            list.push(rabbit.instance(base, alpha, levels));
        }
    }
}

impl Streamer {
    pub(crate) fn spawn_rabbit(
        &mut self,
        id: u64,
        coat: Option<u8>,
        feet: [f64; 3],
        yaw: f64,
    ) -> Result<(), String> {
        let mut min = [0; 3];
        for i in 0..3 {
            let v = (feet[i] * SCALE).round() - if i == 1 { 0. } else { f64::from(WIDTH / 2) };
            if !(f64::from(i32::MIN)..=f64::from(i32::MAX - SIZE[i])).contains(&v) {
                return Err("Posición fuera del mundo".into());
            }
            min[i] = v as i32;
        }
        let body = Body::new(min, SIZE).ok_or("Tamaño de conejo inválido")?;
        let heading = [yaw.cos(), yaw.sin()].map(|v| (v * 65536.).round() as i32);
        let coat = coat.unwrap_or_else(|| coat_for(self.world_key().seed(), id));
        self.send_body(BodyCommand::Rabbit(id, body, coat, heading))
    }

    pub(crate) fn sync_rabbits(&mut self, backend: &mut dyn RenderBackend, camera: &Camera) {
        let Some(host) = self.sim.as_mut() else {
            return;
        };
        let alpha = host.alpha();
        let v = &mut host.rabbits;
        if v.poses.is_empty() && v.visible.is_empty() && v.wolves.is_empty() && v.lynxes.is_empty()
        {
            return;
        }
        v.prepare(camera, &self.light, alpha);
        backend.set_animals(AnimalModel::Rabbit, &v.visible);
        backend.set_animals(AnimalModel::Wolf, &v.wolves);
        backend.set_animals(AnimalModel::Lynx, &v.lynxes);
    }

    pub(crate) fn predators_visible(&self) -> [usize; 2] {
        self.sim
            .as_ref()
            .map_or([0, 0], |s| [s.rabbits.wolves.len(), s.rabbits.lynxes.len()])
    }

    pub(crate) fn rabbit_counts(&self) -> (usize, usize) {
        self.sim.as_ref().map_or((0, 0), |s| {
            (
                s.rabbits
                    .poses
                    .iter()
                    .filter(|p| p.model == AnimalModel::Rabbit)
                    .count(),
                s.rabbits.visible.len(),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::blocks::BlockCommand;
    use crate::stream::simulation::{Simulation, SimulationCommand as Command, SimulationOutput};
    use std::sync::Arc;
    use vx_core::light::LightSection;
    use vx_core::sim::{tick, Coalesce};
    use vx_core::{Section, AIR, STONE};

    fn spawn(id: u64, x: i32) -> Command {
        let body = Body::new([x, FIXED_ONE, 32], SIZE).unwrap();
        Command::Body(BodyCommand::Rabbit(id, body, coat_for(12, id), [1, 0]))
    }

    fn floor() -> Command {
        Command::Blocks(BlockCommand::Load {
            coord: [0; 3],
            base: Arc::new(Section::from_fn(|_, y, _| if y == 0 { STONE } else { AIR })),
            generated: None,
            player: None,
        })
    }

    #[test]
    fn conejo_reposo_paso_salto_y_reemplazo_sin_fantasma() {
        let mut world = Simulation::new();
        assert!(tick(&mut world, 0, &[spawn(7, 32)]).rabbits.is_empty());
        let rest = tick(&mut world, 1, &[floor()]).rabbits[0];
        assert_eq!(rest.previous.min, rest.current.min);
        assert!(!rest.current.air);
        let walk = Command::Body(BodyCommand::Walk(7, [2 * FIXED_ONE, 0]));
        let mut frame = tick(&mut world, 2, &[walk]);
        let moving = frame.rabbits[0];
        let middle = moving.base(0.5);
        assert_eq!(middle[0], (moving.base(0.)[0] + moving.base(1.)[0]) * 0.5);
        assert!(middle[0] > rest.base(1.)[0]);
        assert!(moving.instance(middle, 0.5, [1., 0.]).motion[0] > 0.);
        let jump = Command::Body(BodyCommand::Jump(7, 256));
        let next = tick(&mut world, 3, &[jump]);
        let airborne = next.rabbits[0];
        assert!(airborne.current.air && airborne.current.vertical > 0);
        assert_eq!(airborne.base(0.), moving.base(1.));
        SimulationOutput::coalesce(&mut frame, next);
        assert_eq!(frame.rabbits[0], airborne);
        let replacement = Command::Body(BodyCommand::Spawn(7, Body::new([256; 3], SIZE).unwrap()));
        SimulationOutput::coalesce(&mut frame, tick(&mut world, 4, &[replacement]));
        assert!(frame.rabbits.is_empty());
        assert_eq!(frame.bodies.len(), 1);
        let remove = Command::Body(BodyCommand::Remove(7));
        assert!(tick(&mut world, 5, &[spawn(7, 32), remove])
            .rabbits
            .is_empty());
    }

    #[test]
    fn seleccion_estable_luz_local_y_recorte_antes_de_subir() {
        let coats: Vec<_> = (0..256).map(|id| coat_for(42, id)).collect();
        for layer in 0..3 {
            assert!(coats.contains(&layer));
        }
        for id in (0..256).rev() {
            assert_eq!(coat_for(42, id), coats[id as usize]);
        }
        let mut world = Simulation::new();
        let frame = tick(&mut world, 0, &[floor(), spawn(2, 32), spawn(3, 1600)]);
        let mut view = RabbitView::default();
        view.receive(frame.rabbits);
        let mut light = LightStore::new();
        light.insert([0; 3], LightSection::dark()).unwrap();
        view.prepare(&Camera::identity(), &light, 1.);
        assert_eq!(view.poses.len(), 2);
        assert_eq!(view.visible.len(), 1);
        assert_eq!(
            view.visible[0].light_coat_pitch,
            [0., 0., f32::from(coat_for(12, 2)), 0.]
        );
        view.receive(vec![]);
        view.prepare(&Camera::identity(), &light, 1.);
        assert!(view.visible.is_empty());
    }

    #[test]
    fn pose_de_nado_transiciona_suave_y_rema_en_reposo() {
        use vx_core::sim::body::{Cell, Terrain};

        struct Dry;
        impl Terrain for Dry {
            fn cell(&mut self, [_, y, _]: [i32; 3]) -> Option<Cell<'_>> {
                Some(if y <= 0 { Cell::Solid } else { Cell::Air })
            }
        }

        struct Water;
        impl Terrain for Water {
            fn cell(&mut self, [_, y, _]: [i32; 3]) -> Option<Cell<'_>> {
                Some(match y {
                    ..=0 => Cell::Solid,
                    1 => Cell::Water,
                    _ => Cell::Air,
                })
            }
        }

        assert_eq!(std::mem::size_of::<RabbitInstance>(), 48);

        let mut dry = Dry;
        let mut water = Water;
        let mut body = Body::new([0, FIXED_ONE, 0], SIZE).unwrap();
        body.step(&mut dry);
        assert_eq!(body.state(), State::Grounded);

        let mut rabbit = Rabbit::new(5, body, 1, [1, 0]);
        rabbit.advance(&body);
        let dry_inst = rabbit.instance(rabbit.base(1.), 1., [1., 0.]);
        assert!(dry_inst.motion[1] >= 0.);

        // Entrada suave al agua en movimiento (cuerpo Airborne flotando).
        body.walk([FIXED_ONE, 0]);
        body.step_swimmer(&mut water);
        body.step_swimmer(&mut water);
        assert_eq!(body.state(), State::Airborne);
        rabbit.advance(&body);
        let enter_start = rabbit.instance(rabbit.base(0.), 0., [1., 0.]).motion[1];
        let enter_mid = rabbit.instance(rabbit.base(0.5), 0.5, [1., 0.]).motion[1];
        let enter_end = rabbit.instance(rabbit.base(1.), 1., [1., 0.]).motion[1];
        assert!(enter_mid < enter_start && enter_end < enter_mid && enter_end > -1.);

        let mut min_swing = f32::INFINITY;
        let mut max_swing = f32::NEG_INFINITY;
        for _ in 0..16 {
            body.step_swimmer(&mut water);
            rabbit.advance(&body);
            let inst = rabbit.instance(rabbit.base(1.), 1., [1., 0.]);
            min_swing = min_swing.min(inst.motion[0]);
            max_swing = max_swing.max(inst.motion[0]);
        }
        let swimming = rabbit.instance(rabbit.base(1.), 1., [1., 0.]);
        assert_eq!(swimming.motion[1], -1.);
        assert!(
            min_swing < -0.5 && max_swing > 0.5,
            "el remo activo debe oscilar en ambos sentidos: [{min_swing}, {max_swing}]"
        );

        // Al parar en el agua, el remo se suaviza pero sigue oscilando.
        body.walk([0, 0]);
        for _ in 0..8 {
            body.step_swimmer(&mut water);
            rabbit.advance(&body);
        }
        let mut idle_min = f32::INFINITY;
        let mut idle_max = f32::NEG_INFINITY;
        for _ in 0..16 {
            body.step_swimmer(&mut water);
            rabbit.advance(&body);
            let inst = rabbit.instance(rabbit.base(1.), 1., [1., 0.]);
            assert_eq!(inst.motion[1], -1.);
            idle_min = idle_min.min(inst.motion[0]);
            idle_max = idle_max.max(inst.motion[0]);
        }
        assert!(
            idle_min < -0.25 && idle_max > 0.25,
            "en reposo en el agua debe seguir remando leve: [{idle_min}, {idle_max}]"
        );
        assert!(
            idle_max < max_swing,
            "el remo en reposo ({idle_max}) debe ser más suave que nadando ({max_swing})"
        );

        // Salida suave de vuelta a tierra firme.
        body.step(&mut dry);
        rabbit.advance(&body);
        let exit_mid = rabbit.instance(rabbit.base(0.5), 0.5, [1., 0.]).motion[1];
        assert!(exit_mid > -1. && exit_mid < 0.);
        for _ in 0..8 {
            body.step(&mut dry);
            rabbit.advance(&body);
        }
        let back_dry = rabbit.instance(rabbit.base(1.), 1., [1., 0.]);
        assert!(back_dry.motion[1] >= 0.);
    }

    fn unpack_coat(value: f32) -> (u8, f32, f32, f32, f32) {
        let coat = value.floor() as u8;
        let packed = ((value - value.floor()) * PACK_SCALE).round() as u32;
        (
            coat,
            (packed & 31) as f32 / 31.,
            ((packed >> 5) & 31) as f32 / 31.,
            ((packed >> 10) & 31) as f32 / 31.,
            ((packed >> 15) & 7) as f32 / 7.,
        )
    }

    #[test]
    fn inspeccion_de_depredadores_se_distingue_de_comer_y_respeta_el_pelaje() {
        let mut sim = Simulation::new();
        let body = tick(&mut sim, 0, &[floor(), spawn(1, 3 * FIXED_ONE)]).bodies[0].1;
        for model in [AnimalModel::Wolf, AnimalModel::Lynx] {
            for coat in 0..4 {
                let mut actor = Rabbit::new(42, body, coat, [1, 0]);
                actor.model = model;
                actor.set_juvenile(true);
                actor.sniffing = true;
                let bits = |actor: &Rabbit| {
                    actor
                        .instance(actor.base(1.), 1., [1., 0.])
                        .light_coat_pitch[2] as u32
                };
                for _ in 0..8 {
                    actor.advance(&body);
                }
                let looking = bits(&actor);
                assert_ne!(looking & (1 << 23), 0);
                assert_eq!((looking >> 21) & 3, u32::from(coat));
                assert_ne!(looking & (1 << 20), 0);
                actor.sniffing = false;
                actor.advance(&body);
                assert_ne!(
                    bits(&actor) & (1 << 23),
                    0,
                    "la salida también es inspección"
                );
                for _ in 0..8 {
                    actor.advance(&body);
                }
                assert_eq!((bits(&actor) >> 10) & 31, 0);
                actor.set_activity(true, false);
                for _ in 0..8 {
                    actor.advance(&body);
                }
                let feeding = bits(&actor);
                assert_eq!(feeding & (1 << 23), 0);
                assert_eq!((feeding >> 10) & 31, 31);
                assert_eq!(feeding >> 20, looking >> 20 & 7);
            }
        }
    }

    #[test]
    fn pastoreo_golpe_defensivo_aterrizaje_y_cria_respetan_contrato() {
        use vx_core::sim::body::{Cell, Terrain};

        struct Ground;
        impl Terrain for Ground {
            fn cell(&mut self, [_, y, _]: [i32; 3]) -> Option<Cell<'_>> {
                Some(if y <= 0 { Cell::Solid } else { Cell::Air })
            }
        }

        let mut ground = Ground;
        let mut adult_body = Body::new([0, FIXED_ONE, 0], SIZE).unwrap();
        adult_body.step(&mut ground);

        // Reposo adulto sin actividad: pelaje exacto y sin golpe espontáneo.
        let mut rabbit = Rabbit::new(11, adult_body, 2, [1, 0]);
        for _ in 0..8 {
            rabbit.set_activity(false, false);
            rabbit.advance(&adult_body);
            let inst = rabbit.instance(rabbit.base(1.), 1., [1., 0.]);
            assert_eq!(inst.light_coat_pitch[2], 2.0);
            assert_eq!(unpack_coat(inst.light_coat_pitch[2]), (2, 0., 0., 0., 0.));
        }

        // Pastoreo: entra gradualmente sin activar golpe y conserva el pelaje 2.
        for _ in 0..5 {
            rabbit.set_activity(true, false);
            rabbit.advance(&adult_body);
        }
        let grazing = rabbit.instance(rabbit.base(1.), 1., [1., 0.]);
        let (coat, graze, strike, land, juv) = unpack_coat(grazing.light_coat_pitch[2]);
        assert_eq!(coat, 2);
        assert!(graze > 0.9, "pastoreo esperado cerca de 1: {graze}");
        assert_eq!(strike, 0.);
        assert_eq!(land, 0.);
        assert_eq!(juv, 0.);

        // Golpe defensivo corto SOLO al recibir la señal `attacking = true`.
        rabbit.set_activity(false, true);
        rabbit.advance(&adult_body);
        let mut strike_peaks = Vec::new();
        for _ in 0..STRIKE_TICKS {
            let inst = rabbit.instance(rabbit.base(1.), 1., [1., 0.]);
            let (c, _, s, _, _) = unpack_coat(inst.light_coat_pitch[2]);
            assert_eq!(c, 2);
            strike_peaks.push(s);
            rabbit.set_activity(false, false);
            rabbit.advance(&adult_body);
        }
        assert!(
            strike_peaks.iter().any(|&s| s > 0.3 && s < 0.8),
            "el golpe defensivo debe recorrer su fase activa: {strike_peaks:?}"
        );
        let settled = rabbit.instance(rabbit.base(1.), 1., [1., 0.]);
        assert_eq!(unpack_coat(settled.light_coat_pitch[2]).2, 0.);

        // Salto real y aterrizaje con compresión elástica que decae a cero.
        assert!(adult_body.jump(FIXED_ONE as u16));
        rabbit.advance(&adult_body);
        let ascent = rabbit.instance(rabbit.base(1.), 1., [1., 0.]);
        assert!(ascent.light_coat_pitch[3] > 0.2);
        assert!(ascent.motion[0] > 0.6);
        let mut landed_weight = 0.0f32;
        for _ in 0..32 {
            adult_body.step(&mut ground);
            rabbit.advance(&adult_body);
            let inst = rabbit.instance(rabbit.base(1.), 1., [1., 0.]);
            let (_, _, _, l, _) = unpack_coat(inst.light_coat_pitch[2]);
            if adult_body.state() == State::Grounded {
                landed_weight = landed_weight.max(l);
                if landed_weight > 0. && l == 0. {
                    break;
                }
            }
        }
        assert!(
            landed_weight > 0.6,
            "el aterrizaje tras un salto real debe comprimir el cuerpo: {landed_weight}"
        );

        // La caja de cría conserva centrado y escala juvenil empaquetada.
        let juvenile_size = [JUVENILE_WIDTH, 5 * MICRO, JUVENILE_WIDTH];
        let mut baby_body = Body::new([0, FIXED_ONE, 0], juvenile_size).unwrap();
        baby_body.step(&mut ground);
        let mut baby = Rabbit::new(19, baby_body, 1, [1, 0]);
        baby.set_juvenile(true);
        baby.advance(&baby_body);
        let baby_base = baby.base(1.);
        let expected_center = (f64::from(JUVENILE_WIDTH / 2) / SCALE) as f32;
        assert_eq!(baby_base[0], expected_center);
        assert_eq!(baby_base[2], expected_center);
        let baby_inst = baby.instance(baby_base, 1., [1., 0.]);
        let (b_coat, _, _, _, b_juv) = unpack_coat(baby_inst.light_coat_pitch[2]);
        assert_eq!(b_coat, 1);
        assert_eq!(b_juv, 1.0);

        // Al pasar a adulto vuelve a centrar en 5 MICRO y despeja el canal juvenil.
        baby.set_juvenile(false);
        baby.advance(&adult_body);
        let grown_base = baby.base(1.);
        assert_eq!(grown_base[0], (f64::from(WIDTH / 2) / SCALE) as f32);
        let grown_inst = baby.instance(grown_base, 1., [1., 0.]);
        assert_eq!(grown_inst.light_coat_pitch[2], 1.0);
    }
}
