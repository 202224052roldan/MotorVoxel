use std::collections::BTreeMap;

use vx_core::gen::hydro::{HydroId, HydroLayer, RiverSample};
use vx_core::gen::WorldKind;
use vx_mesh::horizon::{
    layout, EdgeMask, HorizonConfig, HorizonVertex, LayoutError, Leaf, Pass, RawTile, Resolution,
    TileKey,
};

#[test]
fn layout_matches_reference_leaf_counts_in_blocks() {
    // §3.3 y el anexo A reproducen los valores en centros desalineados. En (0, 0)
    // la simetría del layout da 76 y 88 en los dos casos de mar de §3.5.
    for (near_chunks, view_chunks, center, count) in [
        (4, 128, [-1361.0, 203.0], 133),
        (4, 256, [-1361.0, 203.0], 160),
        (8, 256, [-1361.0, 203.0], 265),
        (12, 128, [-1361.0, 203.0], 306),
        (12, 256, [-1361.0, 203.0], 381),
        (64, 256, [100.25, 700.75], 386),
        (4, 128, [0.0, 0.0], 76),
        (4, 256, [0.0, 0.0], 88),
    ] {
        let config = HorizonConfig {
            near: near_chunks * 16,
            inner: 0,
            outer: view_chunks * 16,
            resolution: Resolution::Desktop,
        };
        let leaves = layout(center, config, Pass::Fine).unwrap();
        assert_eq!(leaves.len(), count, "{config:?}, centro {center:?}");
        assert_eq!(leaves, layout(center, config, Pass::Fine).unwrap());
    }
}

fn neighbors(a: TileKey, b: TileKey) -> Option<(u8, u8, usize, i32)> {
    let [ax, az] = a.origin();
    let [bx, bz] = b.origin();
    let (aw, bw) = (a.size(), b.size());
    if az.max(bz) < (az + aw).min(bz + bw) {
        if ax + aw == bx {
            return Some((EdgeMask::POS_X, EdgeMask::NEG_X, 0, bx));
        }
        if bx + bw == ax {
            return Some((EdgeMask::NEG_X, EdgeMask::POS_X, 0, ax));
        }
    }
    if ax.max(bx) < (ax + aw).min(bx + bw) {
        if az + aw == bz {
            return Some((EdgeMask::POS_Z, EdgeMask::NEG_Z, 1, bz));
        }
        if bz + bw == az {
            return Some((EdgeMask::NEG_Z, EdgeMask::POS_Z, 1, az));
        }
    }
    None
}

fn covering(tiles: &[Leaf], xz: [i32; 2]) -> usize {
    tiles
        .iter()
        .filter(|leaf| {
            let origin = leaf.key.origin();
            (0..2).all(|i| (origin[i]..origin[i] + leaf.key.size()).contains(&xz[i]))
        })
        .count()
}

#[test]
fn both_passes_cover_the_band_and_fine_leaves_are_balanced() {
    let center = [-21, 137];
    let config = HorizonConfig::for_detail(6, 1024, Resolution::Desktop);
    for pass in [Pass::Coarse, Pass::Fine] {
        let leaves = layout(center.map(f64::from), config, pass).unwrap();
        let outer = i32::try_from(config.outer).unwrap();
        for dz in (-outer..=outer).step_by(19) {
            for dx in (-outer..=outer).step_by(17) {
                if dx * dx + dz * dz >= (config.inner as i32).pow(2) {
                    assert_eq!(
                        covering(&leaves, [center[0] + dx, center[1] + dz]),
                        1,
                        "{pass:?}, {dx} {dz}"
                    );
                }
            }
        }
        for a in &leaves {
            let mut expected = 0;
            for b in &leaves {
                if let Some((bit, _, _, _)) = neighbors(a.key, b.key) {
                    assert!(a.key.level().abs_diff(b.key.level()) <= 1, "{a:?} {b:?}");
                    if b.key.level() == a.key.level() + 1 {
                        expected |= bit;
                    }
                }
            }
            assert_eq!(a.edges.bits(), expected, "{a:?}");
        }
        if pass == Pass::Fine {
            assert_eq!(covering(&leaves, center), 0);
        }
    }
}

fn edge(
    key: TileKey,
    axis: usize,
    fixed: i32,
    vertices: impl Iterator<Item = HorizonVertex>,
) -> BTreeMap<i32, i32> {
    let origin = key.origin();
    vertices
        .filter_map(|v| {
            let world = [
                origin[0] + i32::from(v.xz[0]),
                origin[1] + i32::from(v.xz[1]),
            ];
            (world[axis] == fixed).then_some((world[1 - axis], i32::from(v.height_twice)))
        })
        .collect()
}

#[test]
fn all_four_edges_stitch_exactly_and_reversibly() {
    for resolution in [Resolution::Desktop, Resolution::Laptop] {
        let config = HorizonConfig {
            near: 128,
            inner: 0,
            outer: 384,
            resolution,
        };
        let leaves = layout([123.0, -77.0], config, Pass::Fine).unwrap();
        let mut cache = BTreeMap::new();
        let mut directions = 0;
        let mut gaps = 0;
        let mut sloped = false;
        for fine in &leaves {
            for coarse in &leaves {
                if coarse.key.level() != fine.key.level() + 1 {
                    continue;
                }
                let Some((bit, _, axis, fixed)) = neighbors(fine.key, coarse.key) else {
                    continue;
                };
                directions |= bit;
                for key in [fine.key, coarse.key] {
                    cache.entry(key).or_insert_with(|| {
                        RawTile::sample(key, resolution, WorldKind::VerticalScenic, 42, || false)
                            .unwrap()
                    });
                }
                let raw = &cache[&fine.key];
                let unstitched = raw.stitch(EdgeMask::default());
                let coarse_mesh = cache[&coarse.key].stitch(coarse.edges);
                let stitched = raw.stitch(fine.edges);
                let stride = resolution.cells() + 1;
                assert_eq!(stitched.vertices().len(), stride * stride);
                assert_eq!(stitched.indices().len(), resolution.cells().pow(2) * 6);
                assert!(stitched
                    .indices()
                    .iter()
                    .all(|&i| (i as usize) < stride * stride));
                assert_eq!(stitched.raw().stitch(EdgeMask::default()), unstitched);
                for (v, original) in stitched.vertices().zip(unstitched.vertices()) {
                    assert_eq!((v.xz, v.biome), (original.xz, original.biome));
                    if v.xz
                        .iter()
                        .all(|&p| p != 0 && i32::from(p) != fine.key.size())
                    {
                        assert_eq!(v, original);
                    }
                    sloped |= v.normal[0] != 0 || v.normal[2] != 0;
                }
                let shared = edge(coarse.key, axis, fixed, coarse_mesh.vertices());
                let unstitched = edge(fine.key, axis, fixed, unstitched.vertices());
                for (coordinate, height) in edge(fine.key, axis, fixed, stitched.vertices()) {
                    // La interpolación a mitad del segmento conserva los medios bloques.
                    let expected = shared.get(&coordinate).copied().unwrap_or_else(|| {
                        let before = shared.range(..coordinate).next_back().unwrap().1;
                        let after = shared.range(coordinate..).next().unwrap().1;
                        (before + after) / 2
                    });
                    assert_eq!(height, expected, "{fine:?} / {coarse:?}, {coordinate}");
                    gaps += usize::from(unstitched[&coordinate] != expected);
                }
            }
        }
        assert_eq!(directions, 15, "{resolution:?}");
        assert!(gaps > 0, "{resolution:?}");
        assert!(sloped, "{resolution:?}");
    }
}

#[test]
fn visibility_warning_and_cancellation_between_rows() {
    let config = HorizonConfig::for_detail(8, 1023, Resolution::Desktop);
    assert_eq!((config.near, config.inner), (256, 640));
    assert_eq!(config.visibility_warning().unwrap().minimum, 1024);
    assert!(HorizonConfig {
        outer: 1024,
        ..config
    }
    .visibility_warning()
    .is_none());
    assert!(HorizonConfig { outer: 0, ..config }
        .visibility_warning()
        .is_none());
    assert_eq!(
        layout([0.0, f64::NAN], config, Pass::Fine),
        Err(LayoutError::Center)
    );
    assert_eq!(
        layout(
            [0.0; 2],
            HorizonConfig {
                outer: 8193,
                ..config
            },
            Pass::Fine
        ),
        Err(LayoutError::Radius(8193))
    );
    let key = layout([0.0; 2], config, Pass::Coarse).unwrap()[0].key;
    let mut rows = 0;
    assert!(RawTile::sample(
        key,
        config.resolution,
        WorldKind::VerticalScenic,
        42,
        || {
            rows += 1;
            rows == 3
        }
    )
    .is_none());
    assert_eq!(rows, 3);
}

#[test]
fn surface_vertices_codifica_profundidad_en_mar_sin_tocar_tierra() {
    let config = HorizonConfig {
        near: 128,
        inner: 0,
        outer: 384,
        resolution: Resolution::Desktop,
    };
    let leaf = layout([123.0, -77.0], config, Pass::Fine).unwrap()[0];
    let raw = RawTile::sample(
        leaf.key,
        config.resolution,
        WorldKind::VerticalScenic,
        42,
        || false,
    )
    .unwrap();
    let mesh = raw.stitch(leaf.edges);
    let base: Vec<HorizonVertex> = mesh.vertices().collect();
    let raw_unstitched: Vec<HorizonVertex> = raw.stitch(EdgeMask::default()).vertices().collect();

    // Nivel del mar intermedio dentro del rango del tile para garantizar mar y tierra.
    let min_top = raw_unstitched
        .iter()
        .map(|v| v.height_twice.saturating_add(2))
        .min()
        .unwrap();
    let max_top = raw_unstitched
        .iter()
        .map(|v| v.height_twice.saturating_add(2))
        .max()
        .unwrap();
    assert!(
        max_top > min_top + 4,
        "el tile de prueba debe tener relieve"
    );
    let sea_level = (i32::from(min_top) + i32::from(max_top)) / 4;
    let sea_twice = (sea_level * 2) as i16;

    let mut sea_count = 0usize;
    let mut deep_sea_count = 0usize;
    let mut land_count = 0usize;
    for ((surface, original), raw_v) in mesh
        .surface_vertices(sea_level)
        .zip(&base)
        .zip(&raw_unstitched)
    {
        let top_h = raw_v.height_twice.saturating_add(2);
        if surface.height_twice == sea_twice && top_h <= sea_twice {
            let expected_depth =
                ((i32::from(sea_twice) - i32::from(top_h)) / 2).clamp(0, 127) as i8;
            assert_eq!(surface.biome, 20);
            assert_eq!(surface.normal, [expected_depth, 127, 0]);
            sea_count += 1;
            if expected_depth > 0 {
                deep_sea_count += 1;
            }
        } else {
            assert_eq!(surface.biome, original.biome);
            assert_eq!(surface.normal, original.normal);
            land_count += 1;
        }
    }
    assert!(sea_count > 0 && deep_sea_count > 0 && land_count > 0);

    // Con el nivel del mar muy por encima del relieve, la profundidad satura en 127.
    let flood_level = i32::from(max_top) / 2 + 200;
    for surface in mesh.surface_vertices(flood_level) {
        assert_eq!(surface.biome, 20);
        assert_eq!(surface.normal, [127, 127, 0]);
    }
}

struct MockHydro {
    elevated_pos: [i32; 2],
    elevated_water: i32,
    elevated_bed: i32,
    sea_channel_pos: [i32; 2],
    sea_channel_bed: i32,
    bank_pos: [i32; 2],
    bank_cap: i32,
    dry_levee_pos: [i32; 2],
    dry_levee: i32,
    submerged_levee_pos: [i32; 2],
    submerged_levee: i32,
}

impl HydroLayer for MockHydro {
    fn id(&self) -> HydroId {
        HydroId::new(2)
    }

    fn river_at(&self, x: i32, z: i32) -> Option<RiverSample> {
        if [x, z] == self.elevated_pos {
            Some(RiverSample {
                bed: self.elevated_bed,
                water: self.elevated_water,
                river: 1,
                flow: 0,
            })
        } else if [x, z] == self.sea_channel_pos {
            Some(RiverSample {
                bed: self.sea_channel_bed,
                water: 384,
                river: 2,
                flow: 0,
            })
        } else {
            None
        }
    }

    fn bank_at(&self, x: i32, z: i32) -> Option<i32> {
        ([x, z] == self.bank_pos).then_some(self.bank_cap)
    }

    fn levee_at(&self, x: i32, z: i32) -> Option<i32> {
        if [x, z] == self.dry_levee_pos {
            Some(self.dry_levee)
        } else if [x, z] == self.submerged_levee_pos {
            Some(self.submerged_levee)
        } else {
            None
        }
    }
}

struct GridRiverHydro {
    water: i32,
    bed: i32,
    period: i32,
}

impl HydroLayer for GridRiverHydro {
    fn id(&self) -> HydroId {
        HydroId::new(3)
    }

    fn river_at(&self, x: i32, z: i32) -> Option<RiverSample> {
        if x.rem_euclid(self.period) < 16 || z.rem_euclid(self.period) < 16 {
            Some(RiverSample {
                bed: self.bed,
                water: self.water,
                river: 1,
                flow: 0,
            })
        } else {
            None
        }
    }
}

#[test]
fn sample_with_none_matches_sample_bit_for_bit() {
    let key = layout(
        [123.0, -77.0],
        HorizonConfig::for_detail(4, 512, Resolution::Desktop),
        Pass::Fine,
    )
    .unwrap()[0]
        .key;
    for kind in [WorldKind::VerticalBiomes, WorldKind::VerticalScenic] {
        for resolution in [Resolution::Desktop, Resolution::Laptop] {
            let a = RawTile::sample(key, resolution, kind, 42, || false).unwrap();
            let b = RawTile::sample_with(key, resolution, kind, 42, None, || false).unwrap();
            assert_eq!(a, b);
        }
    }
}

#[test]
fn sample_with_hydro_marks_elevated_rivers_and_carves_banks() {
    let seed = 20_261_027;
    let leaves = layout(
        [160.0, 96.0],
        HorizonConfig {
            near: 128,
            inner: 0,
            outer: 512,
            resolution: Resolution::Desktop,
        },
        Pass::Fine,
    )
    .unwrap();
    let (key, base_verts, dry_indices, sea_idx) = leaves
        .into_iter()
        .find_map(|leaf| {
            let base = RawTile::sample(
                leaf.key,
                Resolution::Desktop,
                WorldKind::VerticalScenic,
                seed,
                || false,
            )
            .unwrap();
            let base_verts: Vec<_> = base.stitch(EdgeMask::default()).vertices().collect();
            let dry: Vec<usize> = base_verts
                .iter()
                .enumerate()
                .filter_map(|(i, v)| (i32::from(v.height_twice) / 2 >= 396).then_some(i))
                .collect();
            let sea = base_verts
                .iter()
                .position(|v| i32::from(v.height_twice) / 2 <= 376)?;
            (dry.len() >= 4).then_some((leaf.key, base_verts, dry, sea))
        })
        .expect("debe haber un tile con costa (tierra >= 396 y mar <= 376)");
    let origin = key.origin();
    let world_pos = |idx: usize| {
        let v = base_verts[idx];
        [
            origin[0] + i32::from(v.xz[0]),
            origin[1] + i32::from(v.xz[1]),
        ]
    };

    let elev_idx = dry_indices[0];
    let bank_idx = dry_indices[1];
    let dry_levee_idx = dry_indices[2];
    let sea_chan_idx = dry_indices[3];

    let h_elev = i32::from(base_verts[elev_idx].height_twice) / 2;
    let h_bank = i32::from(base_verts[bank_idx].height_twice) / 2;
    let h_levee = i32::from(base_verts[dry_levee_idx].height_twice) / 2;
    let h_submerged = i32::from(base_verts[sea_idx].height_twice) / 2;

    let mock = MockHydro {
        elevated_pos: world_pos(elev_idx),
        elevated_water: h_elev + 12,
        elevated_bed: h_elev + 8,
        sea_channel_pos: world_pos(sea_chan_idx),
        sea_channel_bed: 378,
        bank_pos: world_pos(bank_idx),
        bank_cap: h_bank - 10,
        dry_levee_pos: world_pos(dry_levee_idx),
        dry_levee: h_levee + 20,
        submerged_levee_pos: world_pos(sea_idx),
        submerged_levee: 384,
    };

    let with_hydro = RawTile::sample_with(
        key,
        Resolution::Desktop,
        WorldKind::VerticalScenic,
        seed,
        Some(&mock),
        || false,
    )
    .unwrap();
    let raw_verts: Vec<_> = with_hydro.stitch(EdgeMask::default()).vertices().collect();
    let surface: Vec<_> = with_hydro
        .stitch(EdgeMask::default())
        .surface_vertices_with_water_weight(384)
        .collect();

    // Cauce elevado > sea: `bed` se acota a `h_elev`, `water = h_elev + 12`, profundidad = 12.
    let (v_elev, w_elev) = surface[elev_idx];
    assert_eq!(i32::from(v_elev.height_twice), mock.elevated_water * 2);
    assert_eq!(w_elev, 2);
    assert_eq!(v_elev.biome, 20);
    assert_eq!(v_elev.normal, [12, 127, 0]);
    assert_eq!(
        i32::from(raw_verts[elev_idx].height_twice),
        (mock.elevated_water - 1) * 2
    );
    assert_ne!(raw_verts[elev_idx].reserved, 0);

    // Cauce a cota <= mar: rebajado al lecho (378) con `reserved == 0` y tratado como mar.
    assert_eq!(
        i32::from(raw_verts[sea_chan_idx].height_twice),
        mock.sea_channel_bed * 2
    );
    assert_eq!(raw_verts[sea_chan_idx].reserved, 0);
    let (v_chan_sea, w_chan_sea) = surface[sea_chan_idx];
    assert_eq!(v_chan_sea.height_twice, 384 * 2);
    assert_eq!(w_chan_sea, 2);
    assert_eq!(v_chan_sea.biome, 20);
    assert_eq!(v_chan_sea.normal, [5, 127, 0]);

    // `bank_cap` rebaja la cresta seca sin marcar agua ni bioma 20.
    let (v_bank, w_bank) = surface[bank_idx];
    assert_eq!(w_bank, 0);
    assert_ne!(v_bank.biome, 20);
    assert_eq!(i32::from(v_bank.height_twice), (mock.bank_cap + 1) * 2);

    // `levee` en tierra eleva la orilla sin marcar agua ni bioma 20.
    let (v_levee, w_levee) = surface[dry_levee_idx];
    assert_eq!(w_levee, 0);
    assert_ne!(v_levee.biome, 20);
    assert_eq!(i32::from(v_levee.height_twice), (mock.dry_levee + 1) * 2);

    // `levee` sobre columna ya sumergida bajo el mar no la levanta sobre el agua.
    assert_eq!(i32::from(raw_verts[sea_idx].height_twice), h_submerged * 2);

    // En Plain y Vertical la capa hidrográfica se ignora por completo.
    for non_biome in [WorldKind::Plain, WorldKind::Vertical] {
        let plain = RawTile::sample(key, Resolution::Desktop, non_biome, seed, || false).unwrap();
        let ignored = RawTile::sample_with(
            key,
            Resolution::Desktop,
            non_biome,
            seed,
            Some(&mock),
            || false,
        )
        .unwrap();
        assert_eq!(plain, ignored);
    }
}

#[test]
fn all_four_edges_stitch_exactly_with_hydro() {
    let hydro = GridRiverHydro {
        water: 460,
        bed: 456,
        period: 48,
    };
    for kind in [WorldKind::VerticalBiomes, WorldKind::VerticalScenic] {
        for resolution in [Resolution::Desktop, Resolution::Laptop] {
            let config = HorizonConfig {
                near: 128,
                inner: 0,
                outer: 384,
                resolution,
            };
            let leaves = layout([123.0, -77.0], config, Pass::Fine).unwrap();
            let mut cache = BTreeMap::new();
            let mut directions = 0;
            let mut elevated_rivers = 0usize;
            for fine in &leaves {
                for coarse in &leaves {
                    if coarse.key.level() != fine.key.level() + 1 {
                        continue;
                    }
                    let Some((bit, _, axis, fixed)) = neighbors(fine.key, coarse.key) else {
                        continue;
                    };
                    directions |= bit;
                    for key in [fine.key, coarse.key] {
                        cache.entry(key).or_insert_with(|| {
                            RawTile::sample_with(key, resolution, kind, 42, Some(&hydro), || false)
                                .unwrap()
                        });
                    }
                    let coarse_mesh = cache[&coarse.key].stitch(coarse.edges);
                    let stitched = cache[&fine.key].stitch(fine.edges);

                    let mut world_water_y = |key: TileKey, mesh: &vx_mesh::horizon::TileMesh| {
                        let origin = key.origin();
                        mesh.surface_vertices_with_water_weight(384)
                            .filter_map(|(v, w)| {
                                if v.biome == 20 && w == 2 && v.height_twice > 384 * 2 {
                                    elevated_rivers += 1;
                                }
                                let world = [
                                    origin[0] + i32::from(v.xz[0]),
                                    origin[1] + i32::from(v.xz[1]),
                                ];
                                (world[axis] == fixed).then_some((
                                    world[1 - axis],
                                    i32::from(v.height_twice) * 8 + i32::from(w) * 7,
                                ))
                            })
                            .collect::<BTreeMap<i32, i32>>()
                    };
                    let shared = world_water_y(coarse.key, &coarse_mesh);
                    for (coordinate, world_y) in world_water_y(fine.key, &stitched) {
                        let expected = shared.get(&coordinate).copied().unwrap_or_else(|| {
                            let before = shared.range(..coordinate).next_back().unwrap().1;
                            let after = shared.range(coordinate..).next().unwrap().1;
                            (before + after) / 2
                        });
                        assert_eq!(world_y, expected, "{kind:?} {resolution:?} {coordinate}");
                    }
                }
            }
            assert_eq!(directions, 15, "{kind:?} {resolution:?}");
            assert!(elevated_rivers > 0, "{kind:?} {resolution:?}");
        }
    }
}
