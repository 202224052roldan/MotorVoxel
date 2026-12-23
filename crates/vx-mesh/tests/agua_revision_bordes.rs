use vx_core::water::{MAX_LEVEL, SOURCE};
use vx_mesh::water::{mesh_water, WaterField};

struct WaterBoundary {
    top: i32,
    lower_west: bool,
    check_halo: bool,
}

impl WaterField for WaterBoundary {
    fn water(&self, x: i32, y: i32, z: i32) -> u8 {
        if self.check_halo {
            assert!(
                (-1..=32).contains(&x) && (-32..=32).contains(&y) && (-1..=32).contains(&z),
                "consulta fuera del halo: ({x}, {y}, {z})"
            );
        }
        let top = self.top - i32::from(self.lower_west && x == -1);
        if (-32..=top).contains(&y) {
            SOURCE | MAX_LEVEL
        } else {
            0
        }
    }

    fn solid(&self, _x: i32, _y: i32, _z: i32) -> bool {
        false
    }

    fn light(&self, _x: i32, _y: i32, _z: i32) -> (u8, u8) {
        (15, 0)
    }
}

#[test]
fn conserva_la_franja_lateral_ante_un_halo_mas_bajo() {
    for top in [10, 31] {
        let mesh = mesh_water(&WaterBoundary {
            top,
            lower_west: true,
            check_halo: false,
        });
        let lower = ((top - 1) * 8 + 7) as u16;
        let upper = lower + 1;
        let strips = mesh
            .verts
            .chunks_exact(4)
            .filter(|quad| {
                quad.iter().all(|v| v.normal == 1 && v.pos[0] == 0)
                    && quad.iter().map(|v| v.pos[1]).min() == Some(lower)
                    && quad.iter().map(|v| v.pos[1]).max() == Some(upper)
            })
            .count();
        assert_eq!(strips, 32, "faltan caras laterales en la capa {}", top - 1);
    }
}

#[test]
fn el_precalculo_no_consulta_por_encima_del_halo() {
    mesh_water(&WaterBoundary {
        top: 32,
        lower_west: false,
        check_halo: true,
    });
}
