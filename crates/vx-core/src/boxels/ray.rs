//! Selección exacta por microcubo; el vacío de una pieza parcial no tapa lo que hay detrás.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeHit {
    pub voxel: [i32; 3],
    pub micro: [u8; 3],
    pub block: BlockId,
    pub normal: u8,
    pub distance: f64,
}
impl ShapeHit {
    /// Origen para apoyar la forma en la cara, alineado a la rejilla de dos unidades.
    pub fn placement_origin(self, shape: &Shape) -> Option<[i64; 3]> {
        let mut origin =
            std::array::from_fn(|i| i64::from(self.voxel[i]) * 16 + i64::from(self.micro[i]) * 2);
        let axis = usize::from(self.normal / 2);
        if axis >= 3 {
            return None;
        }
        if self.normal.is_multiple_of(2) {
            origin[axis] += 2;
        } else {
            origin[axis] -= i64::from(shape.size()[axis]);
        }
        Some(origin)
    }
    pub fn micro_origin(self) -> [i64; 3] {
        std::array::from_fn(|i| i64::from(self.voxel[i]) * 16 + i64::from(self.micro[i]) * 2)
    }
}

/// DDA en octavos con presupuesto duro. `None` de base detiene el rayo en datos ausentes.
pub fn cast(
    edits: &BoxelEdits,
    origin: [f64; 3],
    direction: [f64; 3],
    limit: f64,
    mut base: impl FnMut([i32; 3]) -> Option<BlockId>,
) -> Option<ShapeHit> {
    if !limit.is_finite()
        || limit < 0.0
        || origin
            .iter()
            .chain(direction.iter())
            .any(|v| !v.is_finite())
    {
        return None;
    }
    let scale = direction.iter().fold(0.0f64, |a, b| a.max(b.abs()));
    if scale == 0.0 {
        return None;
    }
    let dir = direction.map(|v| v / scale);
    let length = dir.iter().map(|v| v * v).sum::<f64>().sqrt();
    let dir = dir.map(|v| v / length);
    let crossings = (limit * 8.0 * dir.iter().map(|v| v.abs()).sum::<f64>()).ceil() + 3.0;
    if crossings > f64::from(1 << 21) {
        return None;
    }
    let mut cell = [0i64; 3];
    let mut step = [0i64; 3];
    let mut next = [f64::INFINITY; 3];
    let mut delta = [f64::INFINITY; 3];
    let strongest = (0..3).max_by(|&a, &b| dir[a].abs().total_cmp(&dir[b].abs()))?;
    let mut normal = (strongest * 2 + usize::from(dir[strongest] >= 0.0)) as u8;
    for i in 0..3 {
        let p = (origin[i] * 8.0).floor();
        if p < (i64::from(i32::MIN) * 8) as f64 || p > (i64::from(i32::MAX) * 8 + 7) as f64 {
            return None;
        }
        cell[i] = p as i64;
        if dir[i] > 0.0 {
            step[i] = 1;
            delta[i] = 0.125 / dir[i];
            next[i] = ((cell[i] + 1) as f64 / 8.0 - origin[i]) / dir[i];
        } else if dir[i] < 0.0 {
            step[i] = -1;
            delta[i] = -0.125 / dir[i];
            next[i] = (cell[i] as f64 / 8.0 - origin[i]) / dir[i];
        }
    }
    let mut distance = 0.0;
    for _ in 0..crossings as usize {
        let mut voxel = [0i32; 3];
        for i in 0..3 {
            voxel[i] = i32::try_from(cell[i].div_euclid(8)).ok()?;
        }
        let micro = cell.map(|v| v.rem_euclid(8) as u8);
        let block = edits.sample(voxel, micro, base(voxel)?);
        if is_solid(block) {
            return Some(ShapeHit {
                voxel,
                micro,
                block,
                normal,
                distance,
            });
        }
        let axis = if next[0] <= next[1] && next[0] <= next[2] {
            0
        } else if next[1] <= next[2] {
            1
        } else {
            2
        };
        distance = next[axis];
        if !distance.is_finite() || distance > limit {
            return None;
        }
        cell[axis] = cell[axis].checked_add(step[axis])?;
        normal = (axis * 2 + usize::from(step[axis] > 0)) as u8;
        next[axis] += delta[axis];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::STONE;
    #[test]
    fn ray_crosses_empty_part_and_hits_the_true_surface() {
        let mut edits = BoxelEdits::default();
        edits
            .place(
                [0; 3],
                &Shape::rectangular([4, 10, 4]).unwrap(),
                STONE,
                |_| Some(AIR),
            )
            .unwrap();
        let base = |p: [i32; 3]| Some(if p == [0, 0, -2] { STONE } else { AIR });
        let hit = cast(&edits, [0.1, 0.5, 2.0], [0.0, 0.0, -1.0], 5.0, base).unwrap();
        assert_eq!(hit.voxel, [0; 3]);
        assert_eq!(hit.normal, 4);
        assert!((hit.distance - 1.75).abs() < 1e-10);
        let miss = cast(&edits, [0.6, 0.5, 2.0], [0.0, 0.0, -1.0], 5.0, base).unwrap();
        assert_eq!(miss.voxel, [0, 0, -2]);
    }
    #[test]
    fn placement_and_chiseling_use_exact_even_grid_across_zero() {
        let mut edits = BoxelEdits::default();
        let shape = Shape::rectangular([4, 10, 4]).unwrap();
        edits
            .place([-4, 0, -4], &shape, STONE, |_| Some(AIR))
            .unwrap();
        let hit = cast(&edits, [-0.1, 2.0, -0.1], [0.0, -2.0, 0.0], 3.0, |_| {
            Some(AIR)
        })
        .unwrap();
        assert_eq!(hit.normal, 2);
        assert_eq!(hit.voxel, [-1, 0, -1]);
        let origin = hit.placement_origin(&shape).unwrap();
        assert_eq!(origin[1], 10);
        edits.place(origin, &shape, STONE, |_| Some(AIR)).unwrap();
        edits
            .erase(
                hit.micro_origin(),
                &Shape::rectangular([2; 3]).unwrap(),
                |_| Some(AIR),
            )
            .unwrap();
        assert_eq!(edits.sample(hit.voxel, hit.micro, AIR), AIR);
    }
    #[test]
    fn malformed_and_absent_inputs_are_bounded() {
        let e = BoxelEdits::default();
        let forged = ShapeHit {
            voxel: [0; 3],
            micro: [0; 3],
            block: STONE,
            normal: 255,
            distance: 0.0,
        };
        assert!(forged.placement_origin(&Shape::stairs()).is_none());
        assert!(cast(&e, [0.; 3], [0.; 3], 10., |_| Some(AIR)).is_none());
        assert!(cast(&e, [f64::NAN, 0., 0.], [1., 0., 0.], 10., |_| Some(STONE)).is_none());
        assert!(cast(&e, [0.; 3], [1., 0., 0.], f64::MAX, |_| Some(AIR)).is_none());
        assert!(cast(&e, [0.; 3], [1., 0., 0.], 10., |_| None).is_none());
        assert!(cast(
            &e,
            [i32::MAX as f64 + 10., 0., 0.],
            [1., 0., 0.],
            10.,
            |_| Some(STONE)
        )
        .is_none());
        assert!(cast(&e, [0.; 3], [f64::MAX, 0., 0.], 10., |_| Some(STONE)).is_some());
    }
}
