use std::collections::BTreeMap;

use super::{
    build_spatial_index, catmull_rom_fp, d8_of, isqrt_i64, mix_node_hash, round_fp, HydroGrid,
    RiverPoint, SpatialIndex, D8_NEIGHBORS, FP_SCALE,
};
use crate::gen::hash2;

const LAKE_RIVER_PERCENT: usize = 30;
pub(super) const MAX_LAKE_RADIUS: i32 = 75;
const MIN_LAKE_RADIUS: i32 = 24;
const LAKE_NOISE: i32 = 6;
const FEATURE_CELL: i32 = 64;

/// Estanque fluvial con la misma cota que su punto de salida.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiverLake {
    pub x: i32,
    pub z: i32,
    pub radius: i32,
    pub depth: i32,
    pub water_y: i32,
    pub river: u32,
    pub noise_seed: u32,
    pub flow: u8,
}

impl RiverLake {
    pub fn contains(&self, x: i32, z: i32) -> bool {
        self.depth_at(x, z).is_some()
    }

    pub(super) fn reach(self) -> i32 {
        self.radius + LAKE_NOISE
    }

    pub(super) fn depth_at(&self, x: i32, z: i32) -> Option<i32> {
        let dx = i64::from(x) - i64::from(self.x);
        let dz = i64::from(z) - i64::from(self.z);
        let reach = i64::from(self.reach());
        if dx.abs() > reach || dz.abs() > reach {
            return None;
        }
        let d2 = dx * dx + dz * dz;
        let inner = i64::from(self.radius - LAKE_NOISE);
        if d2 <= inner * inner {
            let nominal = i64::from(self.radius).pow(2);
            return Some(1 + (i64::from(self.depth - 1) * (nominal - d2) / nominal) as i32);
        }
        if d2 > reach * reach {
            return None;
        }
        // Ruido bilineal en retícula de 16 bloques. La orilla es continua entre celdas.
        let cx = x.div_euclid(16);
        let cz = z.div_euclid(16);
        let tx = x.rem_euclid(16);
        let tz = z.rem_euclid(16);
        let noise = |x, z| (hash2(x, z, self.noise_seed) % 13) as i32 - LAKE_NOISE;
        let a = noise(cx, cz) * (16 - tx) + noise(cx + 1, cz) * tx;
        let b = noise(cx, cz + 1) * (16 - tx) + noise(cx + 1, cz + 1) * tx;
        let radius = i64::from(self.radius) * 256 + i64::from(a * (16 - tz) + b * tz);
        let radius2 = radius * radius;
        let dist2 = d2 * 256 * 256;
        (dist2 <= radius2)
            .then(|| 1 + (i64::from(self.depth - 1) * (radius2 - dist2) / radius2) as i32)
    }
}

/// Huella seca elíptica alineada con el curso del río.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiverIsland {
    pub x: i32,
    pub z: i32,
    pub along: i32,
    pub across: i32,
    pub crest_y: i32,
    pub flow: u8,
}

impl RiverIsland {
    pub fn contains(&self, x: i32, z: i32) -> bool {
        let dx = i64::from(x) - i64::from(self.x);
        let dz = i64::from(z) - i64::from(self.z);
        let reach = i64::from(self.along.max(self.across));
        if dx.abs() > reach || dz.abs() > reach {
            return false;
        }
        let (fx, fz) = D8_NEIGHBORS[usize::from(self.flow & 7)];
        let (fx, fz) = (i64::from(fx), i64::from(fz));
        let along = i64::from(self.along);
        let across = i64::from(self.across);
        let u = dx * fx + dz * fz;
        let v = dz * fx - dx * fz;
        (u * across).pow(2) + (v * along).pow(2) <= (fx * fx + fz * fz) * (along * across).pow(2)
    }
}

/// Arista adicional a la continuación principal de `split`. El brazo vuelve al
/// tronco en `rejoin` o alcanza una segunda boca de océano.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiverFork {
    pub split: u32,
    pub secondary: u32,
    pub rejoin: Option<u32>,
}

#[derive(Default)]
pub(crate) struct RiverFeatures {
    pub(crate) preserve_seabed: bool,
    pub(crate) lakes: Vec<RiverLake>,
    pub(crate) islands: Vec<RiverIsland>,
    pub(crate) forks: Vec<RiverFork>,
    pub(crate) index: SpatialIndex,
}

impl RiverFeatures {
    pub(crate) fn byte_size(&self) -> usize {
        self.lakes.capacity() * size_of::<RiverLake>()
            + self.islands.capacity() * size_of::<RiverIsland>()
            + self.forks.capacity() * size_of::<RiverFork>()
            + self.index.byte_size()
    }

    pub(super) fn build(
        points: &mut Vec<RiverPoint>,
        grid: &HydroGrid,
        seed: u32,
        ground: impl Fn(i32, i32) -> i32,
        marine: impl Fn(i32, i32) -> bool,
    ) -> Self {
        let mut features = Self {
            preserve_seabed: true,
            ..Self::default()
        };
        let mut incoming = vec![0u8; points.len()];
        let mut nearby = BTreeMap::<(i32, i32), Vec<usize>>::new();
        for (idx, point) in points.iter().enumerate() {
            if let Some(next) = point.downstream {
                incoming[next as usize] = incoming[next as usize].saturating_add(1);
            }
            nearby
                .entry((
                    point.x.div_euclid(FEATURE_CELL),
                    point.z.div_euclid(FEATURE_CELL),
                ))
                .or_default()
                .push(idx);
        }
        let mut trunks = Vec::new();
        let mut head_by_river = BTreeMap::new();
        for (idx, point) in points.iter().enumerate() {
            head_by_river.entry(point.river).or_insert(idx);
            if point.is_outlet {
                let hash = mix_node_hash(seed ^ 0x133C_2305, u64::from(point.river), 0);
                trunks.push((hash, point.river));
            }
        }
        trunks.sort_unstable();
        trunks.dedup_by_key(|&mut (_, river)| river);
        let lake_limit = (trunks.len() * LAKE_RIVER_PERCENT + 50) / 100;
        let sea = grid.sea_level();
        // Se reservan primero los lagos. Los brazos y los islotes respetan ese espacio.
        let paths: Vec<_> = trunks
            .iter()
            .map(|&(hash, river)| {
                let mut path = Vec::new();
                let mut current = Some(head_by_river[&river]);
                while let Some(idx) = current {
                    let point = &points[idx];
                    if point.river != river {
                        break;
                    }
                    path.push(idx);
                    current = point.downstream.map(|next| next as usize);
                }
                (hash, path)
            })
            .collect();
        for (hash, path) in &paths {
            if features.lakes.len() >= lake_limit {
                break;
            }
            if let Some(lake) =
                choose_lake(points, path, &nearby, *hash, sea, &ground, &features.lakes)
            {
                for &idx in path {
                    let point = &mut points[idx];
                    if lake.contains(point.x, point.z) {
                        point.water = lake.water_y;
                    }
                }
                features.lakes.push(lake);
            }
        }
        for (hash, path) in &paths {
            features.add_forks(points, path, &incoming, *hash, grid, &ground, &marine);
        }
        for (hash, path) in &paths {
            features.add_islands(points, path, *hash, sea, &ground);
        }

        let bounds: Vec<_> = features
            .lakes
            .iter()
            .map(|lake| (lake.x, lake.z, lake.reach()))
            .chain(
                features
                    .islands
                    .iter()
                    .map(|island| (island.x, island.z, island.along.max(island.across))),
            )
            .map(|(x, z, half_width)| RiverPoint {
                x_fp: x * FP_SCALE,
                z_fp: z * FP_SCALE,
                x,
                z,
                half_width,
                water: 0,
                depth: 1,
                flow: 0,
                river: 0,
                is_outlet: false,
                downstream: None,
            })
            .collect();
        features.index = build_spatial_index(&bounds, grid, 1, 1);
        features.lakes.shrink_to_fit();
        features.islands.shrink_to_fit();
        features.forks.shrink_to_fit();
        points.shrink_to_fit();
        features
    }

    fn overlaps(&self, x: i32, z: i32, reach: i32) -> bool {
        self.lakes.iter().any(|lake| {
            (lake.x - x).abs() <= reach + lake.reach() && (lake.z - z).abs() <= reach + lake.reach()
        }) || self.islands.iter().any(|island| {
            (island.x - x).abs() <= reach + island.along
                && (island.z - z).abs() <= reach + island.along
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn add_forks(
        &mut self,
        points: &mut Vec<RiverPoint>,
        path: &[usize],
        incoming: &[u8],
        hash: u64,
        grid: &HydroGrid,
        ground: &impl Fn(i32, i32) -> i32,
        marine: &impl Fn(i32, i32) -> bool,
    ) {
        let sea = grid.sea_level();
        let mut start = 1;
        while start + 2 < path.len() {
            let a = points[path[start]];
            if a.half_width < 7 {
                start += 1;
                continue;
            }
            let mut end = start + 1;
            while end + 1 < path.len() && planar_distance(a, points[path[end]]) < 126 {
                end += 1;
            }
            let b = points[path[end]];
            let distance = planar_distance(a, b);
            if !(90..=205).contains(&distance) {
                start += 1;
                continue;
            }
            let middle = points[path[(start + end) / 2]];
            let end_is_mouth = b.is_outlet;
            let drop = a.water - b.water;
            let low_slope = if end_is_mouth { drop <= 5 } else { drop <= 2 };
            let split = path[start];
            let rejoin = path[end];
            let window = &path[start..=end];
            let arc: i32 = window
                .windows(2)
                .map(|pair| planar_distance(points[pair[0]], points[pair[1]]))
                .sum();
            let straight = (90..=220).contains(&arc)
                && window.iter().all(|&idx| {
                    let p = points[idx];
                    let offset = i64::from(b.x - a.x) * i64::from(p.z - a.z)
                        - i64::from(b.z - a.z) * i64::from(p.x - a.x);
                    offset.abs() <= i64::from(distance) * 8
                });
            start = end;
            if !low_slope
                || !straight
                || (!end_is_mouth && b.water <= sea + 3)
                || self.overlaps(middle.x, middle.z, distance / 2 + 24)
                || window.iter().any(|&idx| incoming[idx] > 1)
                || mix_node_hash(hash as u32, split as u64, 1) % 100 >= 30
            {
                continue;
            }
            let alternate = if end_is_mouth {
                let Some(outlet) = other_mouth(grid, a, b, marine) else {
                    continue;
                };
                Some(outlet)
            } else {
                None
            };
            let offset = (a.half_width + 12).min(27);
            let middle_width = (offset - (a.half_width * 7 / 10) - 2).min(10);
            let island = RiverIsland {
                x: middle.x,
                z: middle.z,
                along: (distance / 6).min(24),
                across: middle_width,
                crest_y: a.water + 1,
                flow: d8_of(b.x - a.x, b.z - a.z),
            };
            if !end_is_mouth && ground(island.x, island.z) > island.crest_y + 12 {
                continue;
            }

            let left = shifted_arm(points, window, offset, None, 7);
            let right = shifted_arm(points, window, -offset, alternate, 5);
            if left.len() != window.len() || right.len() < 3 {
                continue;
            }
            let secondary = points.len() as u32;
            for (&idx, point) in window[1..window.len() - 1]
                .iter()
                .zip(&left[1..left.len() - 1])
            {
                let down = points[idx].downstream;
                points[idx] = RiverPoint {
                    downstream: down,
                    ..*point
                };
            }
            points[split].flow = left[0].flow;
            let end_offset = if end_is_mouth {
                right.len()
            } else {
                right.len() - 1
            };
            for (n, point) in right.iter().copied().enumerate().take(end_offset).skip(1) {
                let down = if n + 1 < end_offset {
                    Some(points.len() as u32 + 1)
                } else if end_is_mouth {
                    None
                } else {
                    Some(rejoin as u32)
                };
                points.push(RiverPoint {
                    downstream: down,
                    ..point
                });
            }
            fill_arm_gaps(points, window);
            self.forks.push(RiverFork {
                split: split as u32,
                secondary,
                rejoin: (!end_is_mouth).then_some(rejoin as u32),
            });
            if !end_is_mouth {
                self.islands.push(island);
            }
        }
    }

    fn add_islands(
        &mut self,
        points: &[RiverPoint],
        path: &[usize],
        hash: u64,
        sea: i32,
        ground: &impl Fn(i32, i32) -> i32,
    ) {
        for window in path.windows(3) {
            let p = points[window[1]];
            let roll = mix_node_hash(hash as u32, window[1] as u64, 2);
            if p.half_width < 10 || p.water < sea + 4 || !roll.is_multiple_of(19) {
                continue;
            }
            let a = points[window[0]];
            let b = points[window[2]];
            if a.water != p.water || b.water != p.water || a.flow != p.flow || b.flow != p.flow {
                continue;
            }
            let island = RiverIsland {
                x: p.x,
                z: p.z,
                along: 4 + (roll % 5) as i32,
                across: (p.half_width - 5).min(5),
                crest_y: p.water + 1 + (roll & 1) as i32,
                flow: p.flow,
            };
            if self.overlaps(p.x, p.z, island.along + p.half_width)
                || ground(p.x, p.z) > island.crest_y + 8
                || !island_has_passages(&island, [a, p, b])
            {
                continue;
            }
            self.islands.push(island);
        }
    }
}

fn planar_distance(a: RiverPoint, b: RiverPoint) -> i32 {
    let dx = i64::from(a.x) - i64::from(b.x);
    let dz = i64::from(a.z) - i64::from(b.z);
    isqrt_i64(dx * dx + dz * dz) as i32
}

fn choose_lake(
    points: &[RiverPoint],
    path: &[usize],
    nearby: &BTreeMap<(i32, i32), Vec<usize>>,
    hash: u64,
    sea: i32,
    ground: &impl Fn(i32, i32) -> i32,
    lakes: &[RiverLake],
) -> Option<RiverLake> {
    let start = path.len() / 8;
    let end = path.len().saturating_sub(start + 1);
    if start + 2 >= end {
        return None;
    }
    let offset = (hash >> 32) as usize % (end - start);
    for n in 0..end - start {
        let i = start + (n + offset) % (end - start);
        let p = points[path[i]];
        if p.water < sea + 8 {
            continue;
        }
        let roll = mix_node_hash(hash as u32, path[i] as u64, 3);
        let variation = (MAX_LAKE_RADIUS - MIN_LAKE_RADIUS + 1) as u64;
        let preferred = MIN_LAKE_RADIUS + (roll % variation) as i32;
        for radius in [preferred, MIN_LAKE_RADIUS] {
            let lake = RiverLake {
                x: p.x,
                z: p.z,
                radius,
                depth: 4 + ((roll >> 8) % 9) as i32,
                water_y: p.water,
                river: p.river,
                noise_seed: (roll >> 32) as u32,
                flow: p.flow,
            };
            let mut low = i;
            let mut high = i;
            while low > 0 && lake.contains(points[path[low - 1]].x, points[path[low - 1]].z) {
                low -= 1;
            }
            while high + 1 < path.len()
                && lake.contains(points[path[high + 1]].x, points[path[high + 1]].z)
            {
                high += 1;
            }
            if low == 0 || high + 1 == path.len() {
                continue;
            }
            let exit = points[path[high + 1]];
            let lake = RiverLake {
                water_y: exit.water,
                ..lake
            };
            if lake.water_y < sea + 8
                || points[path[low - 1]].water - lake.water_y > 2
                || lakes.iter().any(|other| {
                    (lake.x - other.x).abs() <= lake.reach() + other.reach()
                        && (lake.z - other.z).abs() <= lake.reach() + other.reach()
                })
            {
                continue;
            }
            let r = lake.reach();
            let mut isolated = true;
            for cz in (lake.z - r).div_euclid(FEATURE_CELL)..=(lake.z + r).div_euclid(FEATURE_CELL)
            {
                for cx in
                    (lake.x - r).div_euclid(FEATURE_CELL)..=(lake.x + r).div_euclid(FEATURE_CELL)
                {
                    isolated &= nearby.get(&(cx, cz)).into_iter().flatten().all(|&idx| {
                        let p = points[idx];
                        !lake.contains(p.x, p.z) || path[low..=high].contains(&idx)
                    });
                }
            }
            if isolated
                && D8_NEIGHBORS.iter().all(|&(dx, dz)| {
                    let offset = if dx != 0 && dz != 0 {
                        radius * 7 / 10
                    } else {
                        radius
                    };
                    let h = ground(lake.x + dx * offset, lake.z + dz * offset);
                    (lake.water_y - 1..=lake.water_y + 14).contains(&h)
                })
            {
                return Some(lake);
            }
        }
    }
    None
}

fn other_mouth(
    grid: &HydroGrid,
    a: RiverPoint,
    b: RiverPoint,
    marine: &impl Fn(i32, i32) -> bool,
) -> Option<[i32; 2]> {
    let [cx, cz] = grid.cell_of(b.x, b.z)?;
    let mut best = None;
    for (dx, dz) in D8_NEIGHBORS {
        let (Some(ix), Some(iz)) = (
            cx.checked_add_signed(dx as isize),
            cz.checked_add_signed(dz as isize),
        ) else {
            continue;
        };
        if ix >= grid.params().size || iz >= grid.params().size || !grid.is_sea(ix, iz) {
            continue;
        }
        let [x, z] = grid.center_of(ix, iz);
        let cross = (b.x - a.x) * (z - b.z) - (b.z - a.z) * (x - b.x);
        let distance = planar_distance(a, RiverPoint { x, z, ..b });
        if cross < 0 && (90..=220).contains(&distance) && marine(x, z) {
            let score = (-cross, x, z);
            if best.is_none_or(|old| score > old) {
                best = Some(score);
            }
        }
    }
    best.map(|(_, x, z)| [x, z])
}

fn shifted_arm(
    points: &[RiverPoint],
    path: &[usize],
    offset: i32,
    mouth: Option<[i32; 2]>,
    width_tenths: i32,
) -> Vec<RiverPoint> {
    let a = points[path[0]];
    let b = points[path[path.len() - 1]];
    let dx = i64::from(b.x_fp - a.x_fp);
    let dz = i64::from(b.z_fp - a.z_fp);
    let length = isqrt_i64(dx * dx + dz * dz).max(1);
    let last = (path.len() - 1) as i64;
    let side = i64::from(offset * FP_SCALE);
    let mut controls = Vec::with_capacity(path.len());
    for (j, &idx) in path.iter().enumerate() {
        let current = points[idx];
        let t = j as i64;
        let envelope = 4 * t * (last - t);
        let scale = side * envelope / (last * last);
        let (mouth_dx, mouth_dz) = mouth.map_or((0, 0), |[x, z]| {
            (
                i64::from(x * FP_SCALE - b.x_fp),
                i64::from(z * FP_SCALE - b.z_fp),
            )
        });
        controls.push((
            i64::from(current.x_fp) - dz * scale / length + mouth_dx * t / last,
            i64::from(current.z_fp) + dx * scale / length + mouth_dz * t / last,
        ));
    }

    // Se conservan los índices del tronco. La curva del brazo secundario admite
    // muestras adicionales para que las bocas separadas no abran huecos.
    let extended = width_tenths == 5;
    let mut arm = Vec::with_capacity(path.len());
    for (j, &idx) in path.iter().enumerate() {
        let p = points[idx];
        let (x_fp, z_fp) = (controls[j].0 as i32, controls[j].1 as i32);
        let width = if j == 0 || (!extended && j + 1 == path.len()) {
            p.half_width
        } else {
            (p.half_width * width_tenths / 10).max(3)
        };
        arm.push(RiverPoint {
            x_fp,
            z_fp,
            x: round_fp(x_fp),
            z: round_fp(z_fp),
            half_width: width,
            ..p
        });
        if extended && j + 1 < path.len() {
            let from = controls[j];
            let to = controls[j + 1];
            let arc = isqrt_i64((to.0 - from.0).pow(2) + (to.1 - from.1).pow(2));
            let steps = (arc / i64::from(width * FP_SCALE) + 1).max(2);
            let p0 = if j == 0 {
                (2 * from.0 - to.0, 2 * from.1 - to.1)
            } else {
                controls[j - 1]
            };
            let p3 = controls
                .get(j + 2)
                .copied()
                .unwrap_or((2 * to.0 - from.0, 2 * to.1 - from.1));
            for k in 1..steps {
                let (x_fp, z_fp) = catmull_rom_fp(p0, from, to, p3, k, steps);
                arm.push(RiverPoint {
                    x_fp,
                    z_fp,
                    x: round_fp(x_fp),
                    z: round_fp(z_fp),
                    half_width: (p.half_width * width_tenths / 10).max(3),
                    is_outlet: false,
                    ..p
                });
            }
        }
    }
    if extended {
        let total = arm.len() as i64 - 1;
        for (idx, p) in arm.iter_mut().enumerate() {
            p.water = a.water - (i64::from(a.water - b.water) * idx as i64 / total) as i32;
        }
    }
    for idx in 0..arm.len() - 1 {
        arm[idx].flow = d8_of(
            arm[idx + 1].x_fp - arm[idx].x_fp,
            arm[idx + 1].z_fp - arm[idx].z_fp,
        );
    }
    arm
}

/// Al repartir anchura, un par de discos sucesivos puede dejar de tocarse.
fn fill_arm_gaps(points: &mut Vec<RiverPoint>, path: &[usize]) {
    for pair in path.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let a = points[from];
        let b = points[to];
        let dx = i64::from(b.x_fp - a.x_fp);
        let dz = i64::from(b.z_fp - a.z_fp);
        let step = a.half_width.min(b.half_width);
        let reach = i64::from((a.half_width + b.half_width - 1) * FP_SCALE);
        if dx * dx + dz * dz <= reach * reach {
            continue;
        }
        let length = isqrt_i64(dx * dx + dz * dz);
        let steps = length / i64::from(step * FP_SCALE) + 1;
        points[from].downstream = Some(points.len() as u32);
        for k in 1..steps {
            let x_fp = a.x_fp + (dx * k / steps) as i32;
            let z_fp = a.z_fp + (dz * k / steps) as i32;
            let water = a.water - (i64::from(a.water - b.water) * k / steps) as i32;
            let downstream = if k + 1 == steps { to } else { points.len() + 1 };
            points.push(RiverPoint {
                x_fp,
                z_fp,
                x: round_fp(x_fp),
                z: round_fp(z_fp),
                water,
                half_width: step,
                flow: d8_of(dx as i32, dz as i32),
                downstream: Some(downstream as u32),
                is_outlet: false,
                ..a
            });
        }
    }
}

fn island_has_passages(island: &RiverIsland, points: [RiverPoint; 3]) -> bool {
    let (fx, fz) = D8_NEIGHBORS[island.flow as usize];
    // Se comprueban columnas cardinales de cada pasaje. En diagonal las muestras
    // se normalizan para que la separación siga expresada en bloques.
    let norm = if fx == 0 || fz == 0 { 1024 } else { 724 };
    let adjust = |v: i32| (v * norm + v.signum() * 512) / 1024;
    for u in -island.along..=island.along {
        for side in [-1, 1] {
            for distance in island.across + 1..=island.across + 3 {
                let v = side * distance;
                let x = island.x + adjust(fx * u - fz * v);
                let z = island.z + adjust(fz * u + fx * v);
                if island.contains(x, z)
                    || !points.iter().any(|p| {
                        let dx = i64::from(x * FP_SCALE - p.x_fp);
                        let dz = i64::from(z * FP_SCALE - p.z_fp);
                        dx * dx + dz * dz <= i64::from(p.half_width * FP_SCALE).pow(2)
                    })
                {
                    return false;
                }
            }
        }
    }
    true
}
