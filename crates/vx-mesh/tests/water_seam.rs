use vx_core::mesh_input::Padded;
use vx_core::{idx, Section, AIR, SEC, SEC_VOLUME, WATER};
use vx_mesh::lod::{mesh_macro_with_water_level, TRANSITION_ALL};

#[test]
fn open_water_matches_the_detail_height_for_every_grid_alignment() {
    for scale in [2u8, 4] {
        let step = i32::from(scale);
        for level in 24..28 {
            let mut blocks = vec![AIR; SEC_VOLUME];
            for y in 0..SEC {
                if (y as i32 * step) + step / 2 - 1 <= level {
                    for z in 0..SEC {
                        for x in 0..SEC {
                            blocks[idx(x, y, z)] = WATER;
                        }
                    }
                }
            }
            let padded = Padded::isolated(&Section::from_raw(&blocks));
            let mesh = mesh_macro_with_water_level(&padded, None, TRANSITION_ALL, scale, |_, _| {
                Some(level)
            });
            assert_eq!(mesh.coarse.len(), 1);
            let quad = &mesh.coarse[0];
            assert_eq!(quad.size, [SEC as u16; 2]);
            let roof = (i32::from(quad.plane[1]) + 1) * step;
            let flags = mesh.coarse_flags(0);
            assert_eq!(flags & 7, 7);
            let offset = i32::from((flags << 2) as i8 >> 5);
            assert_eq!((roof + offset) * 8 - 1, level * 8 + 7);
        }
    }
}

#[test]
fn stitched_horizon_uses_the_mean_of_the_two_water_heights() {
    use vx_core::gen::WorldKind;
    use vx_mesh::horizon::{layout, EdgeMask, HorizonConfig, Pass, RawTile, Resolution};

    let config = HorizonConfig {
        near: 128,
        inner: 0,
        outer: 2048,
        resolution: Resolution::Desktop,
    };
    let mut mixed = 0;
    for leaf in layout([123.0, -77.0], config, Pass::Fine).expect("centro válido") {
        if leaf.edges.bits() & EdgeMask::NEG_X == 0 {
            continue;
        }
        let raw = RawTile::sample(
            leaf.key,
            config.resolution,
            WorldKind::VerticalScenic,
            42,
            || false,
        )
        .expect("muestras");
        let base: Vec<_> = raw.stitch(EdgeMask::default()).vertices().collect();
        let stride = config.resolution.cells() + 1;
        for z in (1..stride - 1).step_by(2) {
            let heights = [
                base[(z - 1) * stride].height_twice,
                base[(z + 1) * stride].height_twice,
            ];
            if heights[0] == heights[1] {
                continue;
            }
            let sea = i32::from(heights[0].min(heights[1])) / 2 + 1;
            let mesh = raw.stitch(leaf.edges);
            let (v, weight) = mesh
                .surface_vertices_with_water_weight(sea)
                .nth(z * stride)
                .expect("borde");
            let expected = heights.map(|h| ((i32::from(h) + 2) * 8).max(sea * 16 + 14));
            assert_eq!(
                i32::from(v.height_twice) * 8 + i32::from(weight) * 7,
                (expected[0] + expected[1]) / 2
            );
            mixed += 1;
            break;
        }
    }
    assert!(mixed > 0);
}

struct SeamRiverHydro {
    fixed_x: i32,
    sea: i32,
}

impl vx_core::gen::HydroLayer for SeamRiverHydro {
    fn id(&self) -> vx_core::gen::hydro::HydroId {
        vx_core::gen::hydro::HydroId::new(4)
    }

    fn river_at(&self, x: i32, z: i32) -> Option<vx_core::gen::hydro::RiverSample> {
        if x != self.fixed_x {
            return None;
        }
        // Colocamos muestras deterministas a lo largo de Z para ejercitar todos los pares de costura.
        match z.rem_euclid(32) {
            // Par (0, 8): río elevado (430) + tierra seca (se garantiza > sea abajo si aplica) o río A + río B.
            0 => Some(vx_core::gen::hydro::RiverSample {
                bed: self.sea + 40,
                water: self.sea + 46,
                river: 1,
                flow: 0,
            }),
            8 => Some(vx_core::gen::hydro::RiverSample {
                bed: self.sea + 16,
                water: self.sea + 20,
                river: 1,
                flow: 0,
            }),
            // Punto medio impar (z % 32 == 4) entre dos muestras secas en z=2..6 si coincide, o (12, 16) río + mar.
            12 => Some(vx_core::gen::hydro::RiverSample {
                bed: self.sea + 10,
                water: self.sea + 14,
                river: 2,
                flow: 0,
            }),
            16 => Some(vx_core::gen::hydro::RiverSample {
                bed: self.sea - 8,
                water: self.sea,
                river: 2,
                flow: 0,
            }),
            // Punto medio impar (22) marcado como río entre dos extremos secos (20 y 24).
            22 => Some(vx_core::gen::hydro::RiverSample {
                bed: self.sea + 30,
                water: self.sea + 34,
                river: 3,
                flow: 0,
            }),
            _ => None,
        }
    }

    fn levee_at(&self, x: i32, z: i32) -> Option<i32> {
        if x != self.fixed_x {
            return None;
        }
        matches!(z.rem_euclid(32), 4 | 20 | 24).then_some(self.sea + 26)
    }
}

#[test]
fn stitched_horizon_matches_elevated_river_and_bank_mean() {
    use vx_core::gen::WorldKind;
    use vx_mesh::horizon::{layout, EdgeMask, HorizonConfig, Pass, RawTile, Resolution};

    let config = HorizonConfig {
        near: 128,
        inner: 0,
        outer: 2048,
        resolution: Resolution::Desktop,
    };
    let leaf = layout([123.0, -77.0], config, Pass::Fine)
        .expect("centro válido")
        .into_iter()
        .find(|leaf| leaf.edges.bits() & EdgeMask::NEG_X != 0 && leaf.key.size() / 32 == 2)
        .expect("hoja con borde NEG_X de paso 2");
    let origin = leaf.key.origin();
    let stride = config.resolution.cells() + 1;
    let sea = WorldKind::VerticalBiomes.sea_level();
    let hydro = SeamRiverHydro {
        fixed_x: origin[0],
        sea,
    };
    let raw = RawTile::sample_with(
        leaf.key,
        config.resolution,
        WorldKind::VerticalBiomes,
        42,
        Some(&hydro),
        || false,
    )
    .expect("con hydro");
    let unstitched: Vec<_> = raw
        .stitch(EdgeMask::default())
        .surface_vertices_with_water_weight(sea)
        .collect();
    let stitched: Vec<_> = raw
        .stitch(leaf.edges)
        .surface_vertices_with_water_weight(sea)
        .collect();

    let world_y = |v: vx_mesh::horizon::HorizonVertex, w: u8| {
        i32::from(v.height_twice) * 8 + i32::from(w) * 7
    };

    let mut checked_river_river = false;
    let mut checked_river_sea = false;
    let mut checked_river_land = false;
    let mut checked_dry_midpoint = false;

    for z_idx in (1..stride - 1).step_by(2) {
        let wz = origin[1] + z_idx as i32 * 2;
        let idx_prev = (z_idx - 1) * stride;
        let idx_curr = z_idx * stride;
        let idx_next = (z_idx + 1) * stride;
        let (v_prev, w_prev) = unstitched[idx_prev];
        let (v_next, w_next) = unstitched[idx_next];
        let (v_mid, w_mid) = stitched[idx_curr];
        assert_eq!(
            world_y(v_mid, w_mid),
            (world_y(v_prev, w_prev) + world_y(v_next, w_next)) / 2,
            "desajuste de costura en wz={wz}"
        );
        match wz.rem_euclid(32) {
            // Entre z=0 (río +46) y z=4 (tierra): par río elevado + tierra seca -> weight=1, no biome 20.
            2 => {
                assert_eq!(w_mid, 1);
                assert_ne!(v_mid.biome, 20);
                checked_river_land = true;
            }
            // Entre z=12 (río +14) y z=16 (mar): par río elevado + mar -> weight=2, biome 20, normal[0]>=1.
            14 => {
                assert_eq!(w_mid, 2);
                assert_eq!(v_mid.biome, 20);
                assert!(v_mid.normal[0] >= 1);
                checked_river_sea = true;
            }
            // Entre z=20 (tierra) y z=24 (tierra) con z=22 marcado como río: conserva tierra (weight=0, no biome 20).
            22 => {
                assert_eq!(w_mid, 0);
                assert_ne!(v_mid.biome, 20);
                checked_dry_midpoint = true;
            }
            _ => {}
        }
    }

    // Par río A + río B con paso 4 (donde dos extremos pares consecutivos caen en múltiplos de 8: 0 y 8).
    let leaf4 = layout([123.0, -77.0], config, Pass::Fine)
        .expect("centro válido")
        .into_iter()
        .find(|l| l.edges.bits() & EdgeMask::NEG_X != 0 && l.key.size() / 32 == 4)
        .expect("hoja con borde NEG_X de paso 4");
    let origin4 = leaf4.key.origin();
    let hydro4 = SeamRiverHydro {
        fixed_x: origin4[0],
        sea,
    };
    let raw4 = RawTile::sample_with(
        leaf4.key,
        config.resolution,
        WorldKind::VerticalBiomes,
        42,
        Some(&hydro4),
        || false,
    )
    .expect("con hydro4");
    let unstitched4: Vec<_> = raw4
        .stitch(EdgeMask::default())
        .surface_vertices_with_water_weight(sea)
        .collect();
    let stitched4: Vec<_> = raw4
        .stitch(leaf4.edges)
        .surface_vertices_with_water_weight(sea)
        .collect();
    for z_idx in (1..stride - 1).step_by(2) {
        let wz = origin4[1] + z_idx as i32 * 4;
        if wz.rem_euclid(32) == 4 {
            let (v_prev, w_prev) = unstitched4[(z_idx - 1) * stride];
            let (v_next, w_next) = unstitched4[(z_idx + 1) * stride];
            let (v_mid, w_mid) = stitched4[z_idx * stride];
            assert_eq!(w_mid, 2);
            assert_eq!(v_mid.biome, 20);
            assert_eq!(
                world_y(v_mid, w_mid),
                (world_y(v_prev, w_prev) + world_y(v_next, w_next)) / 2
            );
            checked_river_river = true;
            break;
        }
    }

    assert!(
        checked_river_land && checked_river_sea && checked_dry_midpoint && checked_river_river,
        "faltó algún caso: land={checked_river_land} sea={checked_river_sea} dry={checked_dry_midpoint} river={checked_river_river}"
    );
}
