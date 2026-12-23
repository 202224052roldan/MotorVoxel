//! La cámara acompaña a los ojos. Ningún desplazamiento de cámara altera el rayo de edición.
use crate::player::{obstructed, Terrain};
use glam::Vec3;

#[derive(Clone, Copy, Debug)]
pub struct Perspective {
    pub third: bool,
    pub distance: f32,
    pub offset: Vec3,
    pub near: f32,
    boom: f32,
}
impl Default for Perspective {
    fn default() -> Self {
        Self {
            third: false,
            distance: 1.75,
            offset: Vec3::ZERO,
            near: 0.05,
            boom: 0.,
        }
    }
}

impl Perspective {
    pub fn show_body(&self, height: f32) -> bool {
        self.boom > height * 0.36
    }
    pub fn follow(
        &mut self,
        terrain: &impl Terrain,
        ray: ([f32; 3], [f32; 3]),
        height: f32,
        corner: f32,
        near: f32,
        dt: f32,
    ) {
        let (eye, dir) = ray;
        // El volumen del plano cercano entero cabe en el margen anatómico de la cabeza.
        self.near = near.min(0.085 * height / corner);
        let radius = self.near * corner;
        let goal = if self.third {
            self.distance * height
        } else {
            0.
        };
        self.boom += (goal - self.boom) * (1. - (-14. * dt.clamp(0., 0.2)).exp());
        if self.boom < 0.001 {
            self.boom = 0.;
        }
        let dir = Vec3::from(dir);
        let right = dir.cross(Vec3::Y).normalize_or_zero();
        let backwards = (-dir + right * 0.22).normalize_or_zero();
        self.boom = clearance(terrain, eye.into(), backwards, self.boom, radius);
        self.offset = if self.show_body(height) {
            backwards * self.boom
        } else {
            Vec3::ZERO
        };
    }
}

/// Barrido conservador del plano cercano. Los tramos vacíos no precisan subdivisión.
pub fn clearance(
    terrain: &impl Terrain,
    origin: Vec3,
    dir: Vec3,
    distance: f32,
    radius: f32,
) -> f32 {
    let blocked = |a, b| {
        let p: Vec3 = origin + dir * a;
        let q = origin + dir * b;
        let margin = Vec3::splat(radius);
        obstructed(
            terrain,
            (p.min(q) - margin).as_dvec3().to_array(),
            (p.max(q) + margin).as_dvec3().to_array(),
        )
    };
    let mut start = 0.;
    while start < distance {
        let mut end = (start + 0.25).min(distance);
        if blocked(start, end) {
            for _ in 0..10 {
                let mid = 0.5 * (start + end);
                if blocked(start, mid) {
                    end = mid;
                } else {
                    start = mid;
                }
            }
            return start;
        }
        start = end;
    }
    distance
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::Cell;
    struct Wall;
    impl Terrain for Wall {
        fn cell(&self, p: [i32; 3]) -> Cell {
            if p[0] < 0 {
                Cell::Solid
            } else {
                Cell::Air
            }
        }
    }
    #[test]
    fn wall_and_zoom() {
        let mut view = Perspective {
            third: true,
            ..Perspective::default()
        };
        for height in [0.25, 1., 2., 4., 7.] {
            let ray = ([0.8, 1., 0.], [1., 0., 0.]);
            for _ in 0..45 {
                view.follow(&Wall, ray, height, 2.4, 0.075, 0.016);
            }
            assert!(view.near * 2.4 <= height * 0.09);
            assert!(0.8 + view.offset.x >= view.near * 2.4 - 0.001);
        }
        view.third = false;
        for _ in 0..45 {
            view.follow(&Wall, ([1.; 3], [1., 0., 0.]), 1., 2., 0.05, 0.016);
        }
        assert_eq!(view.offset, Vec3::ZERO);
    }
}
