//! Un pulso de luz, un canal fijo durante la descarga y un solo trueno retardado.
use super::{Streamer, View, TICK_HZ};
use crate::audio::Audio;
use glam::Vec3;
use vx_core::tex::noise::splitmix64;
use vx_render::clouds::LightningFrame;

#[derive(Default)]
pub(crate) struct Effects {
    bolt: Option<LightningFrame>,
    last_attempt: Option<u64>,
    thunder: Option<Thunder>,
    shelter: f32,
    last_probe: Option<u64>,
}

struct Thunder {
    seed: u32,
    due: u64,
    distance: f32,
    pan: f32,
    gain: f32,
}

impl Thunder {
    fn new(bolt: LightningFrame, tick: u64, eye: Vec3, forward: Vec3, power: f32) -> Self {
        let offset = Vec3::from_array(bolt.ground) - eye;
        let distance = offset.length();
        // Las coordenadas son metros. Se redondea hacia arriba al tick de llegada.
        let delay = (distance * TICK_HZ as f32 / 343.0).ceil() as u64;
        Self {
            seed: bolt.seed,
            due: tick.saturating_add(delay),
            distance,
            pan: forward
                .cross(Vec3::Y)
                .dot(offset.normalize_or_zero())
                .clamp(-1.0, 1.0),
            gain: power,
        }
    }
}

impl Effects {
    pub(crate) fn update(
        &mut self,
        view: Option<View>,
        world: &Streamer,
        eye: [f32; 3],
        forward: Vec3,
        audio: &mut Audio,
    ) -> Option<LightningFrame> {
        let Some(view) = view else {
            if self.last_probe.is_some() {
                audio.weather(0.0, 0.0, 0.0, 0.0);
                *self = Self::default();
            }
            return None;
        };
        let f = view.front;
        let eye = Vec3::from_array(eye);
        if f.precipitation > 0.0 {
            // Una sola columna a 5 Hz, también en 2D. No construye el mapa de partículas.
            if self
                .last_probe
                .is_none_or(|tick| view.tick.saturating_sub(tick) >= 4)
            {
                self.last_probe = Some(view.tick);
                let height = world.weather_surface(eye.x.floor() as i32, eye.z.floor() as i32);
                self.shelter = match height {
                    Some(y) if y > eye.y => (0.66 + (y - eye.y) * 0.035).min(1.0),
                    _ => 0.0,
                };
            }
            let amount = f.precipitation * ((f.base_y - eye.y) / 8.0).clamp(0.0, 1.0);
            let wind = (view.wind[0].hypot(view.wind[1]) / 12.0 + f.storm * 0.42).min(1.0);
            audio.weather(
                amount * (1.0 - f.snow),
                amount * f.snow,
                wind * amount.sqrt(),
                self.shelter,
            );
        } else if self.last_probe.take().is_some() {
            audio.weather(0.0, 0.0, 0.0, 0.0);
        }

        let flashing = f.flash > 0.0;
        // Si la primera columna aún no estaba cargada, reintentar una vez por tick.
        if flashing && self.bolt.is_none() && self.last_attempt != Some(view.tick) {
            self.last_attempt = Some(view.tick);
            let dir = Vec3::new(forward.x, 0.0, forward.z)
                .try_normalize()
                .unwrap_or(Vec3::NEG_Z);
            self.bolt = strike(view, eye, dir, |x, z| world.weather_surface(x, z));
            if let Some(bolt) = self.bolt {
                self.thunder = Some(Thunder::new(bolt, view.tick, eye, dir, f.storm));
            }
        }
        if self.thunder.as_ref().is_some_and(|t| view.tick >= t.due) {
            if let Some(t) = self.thunder.take() {
                audio.thunder(
                    t.seed,
                    t.gain * (1.0 - 0.6 * self.shelter),
                    t.pan,
                    t.distance,
                );
            }
        }
        if !flashing {
            self.bolt = None;
        }
        self.bolt.filter(|_| view.full).map(|mut bolt| {
            bolt.strength = (f.flash / 0.55).min(1.0);
            bolt
        })
    }
}

/// Se prueban varias direcciones una vez por descarga. La primera está en el
/// campo de visión y las siguientes permiten evitar columnas aún sin cargar.
fn strike(
    view: View,
    eye: Vec3,
    forward: Vec3,
    surface: impl Fn(i32, i32) -> Option<f32>,
) -> Option<LightningFrame> {
    let key = splitmix64(u64::from(view.seed) ^ view.tick);
    let unit = |n: u64| (n & 0xffff) as f32 / 65535.0;
    let right = forward.cross(Vec3::Y);
    for i in 0..6 {
        let sample = splitmix64(key.wrapping_add(i));
        let angle = (unit(sample) - 0.5) * if i == 0 { 1.2 } else { 5.8 };
        let direction = forward * angle.cos() + right * angle.sin();
        let radius = (38.0 + 48.0 * unit(sample >> 16)) * if i >= 3 { 0.48 } else { 1.0 };
        let position = (eye + direction * radius).floor();
        let Some(y) = surface(position.x as i32, position.z as i32) else {
            continue;
        };
        if y >= view.front.base_y - 8.0 {
            continue;
        }
        let ground = Vec3::new(position.x + 0.5, y, position.z + 0.5);
        // El extremo superior se interna en la base de la nube para ocultar el corte.
        let drift = Vec3::new(unit(key >> 16) - 0.5, 0.0, unit(key >> 32) - 0.5) * 84.0;
        let top = ground + drift + Vec3::Y * (view.front.base_y + 55.0 - y);
        return Some(LightningFrame {
            seed: key as u32,
            ground: ground.to_array(),
            top: top.to_array(),
            strength: 1.0,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use vx_core::sim::weather::front::{sample, WeatherKind};

    #[test]
    fn anclaje_en_suelo_cargado_y_trueno_con_retardo_y_direccion() {
        let view = View {
            front: sample(3, 42, 0, 0, 384, Some(WeatherKind::Storm)),
            tick: 42,
            alpha: 0.,
            seed: 3,
            full: true,
            wind: [0.; 2],
        };
        let eye = Vec3::new(10.0, 390.0, 10.0);
        let forward = Vec3::NEG_Z;
        assert!(strike(view, eye, forward, |_, _| None).is_none());
        let hit = strike(view, eye, forward, |_, _| Some(384.25)).expect("columna cargada");
        assert_eq!(hit.ground[1], 384.25);
        assert!(hit.top[1] > view.front.base_y);
        assert_eq!(Some(hit), strike(view, eye, forward, |_, _| Some(384.25)));
        let t = Thunder::new(
            LightningFrame {
                ground: [353., 390., 10.],
                ..hit
            },
            42,
            eye,
            forward,
            1.,
        );
        assert_eq!(t.due, 62);
        assert_eq!(t.pan, 1.);
    }
}
