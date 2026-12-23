//! F10.1. El mismo recorrido debe funcionar con cajas y con su máscara.
use vx_core::boxels::{BoxelEdits, Shape};
use vx_core::sim::body::{Body, Cell, Occupancy, State, Terrain, MICRO};
use vx_core::sim::{FIXED_ONE as B, TICK_HZ};
use vx_core::STONE;

struct Tunnel<'a> {
    blocks: &'a BoxelEdits,
    mask: Option<Occupancy>,
}

impl Terrain for Tunnel<'_> {
    fn gravity_at(&self, _: [i32; 3]) -> u8 {
        0
    }
    fn cell(&mut self, pos: [i32; 3]) -> Option<Cell<'_>> {
        if pos != [0; 3] {
            return Some(Cell::Air);
        }
        Some(match &self.mask {
            Some(m) => Cell::Mask(m),
            None => Cell::Pieces(self.blocks.cell(pos).unwrap().pieces()),
        })
    }
}

fn drive(body: &mut Body, terrain: &mut impl Terrain, delta: [i32; 3]) {
    body.set_velocity(delta.map(|d| d * TICK_HZ as i32));
    body.step(terrain);
}

fn check(blocks: &BoxelEdits, turn: bool, passes: [bool; 2]) {
    let parts = blocks.cell([0; 3]).unwrap();
    for mask in [None, Some(Occupancy::from_pieces(parts.pieces()))] {
        let mut world = Tunnel { blocks, mask };
        for (i, pass) in passes.into_iter().enumerate() {
            let side = (i as i32 + 1) * MICRO;
            let mut body = Body::new([-side, 3 * MICRO, 3 * MICRO], [side; 3]).unwrap();
            if turn && i == 0 {
                // x=3, z=3 -> z=4 -> x=5 -> z=3.
                for step in [[4, 0, 0], [0, 0, 1], [2, 0, 0], [0, 0, -1], [3, 0, 0]] {
                    drive(&mut body, &mut world, step.map(|v| v * MICRO));
                }
            } else {
                drive(&mut body, &mut world, [B + side, 0, 0]);
            }
            assert_eq!(body.position()[0] == B, pass, "{body:?}");
            assert_ne!(body.state(), State::Embedded);
        }
    }
}

#[test]
fn mascaras_y_cajas_dan_el_mismo_paso_en_huecos_irregulares() {
    let mut seed = 481u32;
    let mut random = |range: i32| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        ((seed >> 8) % range as u32) as i32
    };
    let tiny = Shape::rectangular([2; 3]).unwrap();
    for _ in 0..8 {
        let mut blocks = BoxelEdits::default();
        for _ in 0..24 {
            let cell = std::array::from_fn(|_| i64::from(random(8) * 2));
            blocks.erase(cell, &tiny, |_| Some(STONE)).unwrap();
        }
        let parts = blocks.cell([0; 3]).unwrap();
        let mut direct = Tunnel {
            blocks: &blocks,
            mask: None,
        };
        let mut cached = Tunnel {
            blocks: &blocks,
            mask: Some(Occupancy::from_pieces(parts.pieces())),
        };
        for _ in 0..256 {
            let from = std::array::from_fn(|_| random(3 * B) - B);
            let size = std::array::from_fn(|_| 1 + random(2 * MICRO));
            let delta = std::array::from_fn(|_| random(4 * B) - 2 * B);
            let mut a = Body::new(from, size).unwrap();
            let mut b = a;
            drive(&mut a, &mut direct, delta);
            drive(&mut b, &mut cached, delta);
            assert_eq!(a, b, "desde {from:?}, caja {size:?}, paso {delta:?}");
        }
    }
}

#[test]
fn cinco_formas_dos_tamanos_y_dos_representaciones() {
    let mut blocks = BoxelEdits::default();
    let stone = |_| Some(STONE);
    let cut = |s| Shape::rectangular(s).unwrap();
    blocks.erase([0, 6, 6], &cut([16, 2, 2]), stone).unwrap();
    check(&blocks, false, [true, false]);
    blocks.place([8, 6, 6], &cut([2; 3]), STONE, stone).unwrap();
    check(&blocks, false, [false, false]);
    blocks.erase([6, 6, 8], &cut([2; 3]), stone).unwrap();
    check(&blocks, false, [false, false]);
    blocks.erase([8, 6, 8], &cut([4, 2, 2]), stone).unwrap();
    check(&blocks, true, [true, false]);
    blocks.erase([0, 6, 6], &cut([16, 4, 4]), stone).unwrap();
    check(&blocks, false, [true, true]);
}

#[test]
fn flotacion_en_agua_negativa_y_cambios_de_nivel_sin_impulso_residual() {
    struct Pool(i32);
    impl Terrain for Pool {
        fn cell(&mut self, [_, y, _]: [i32; 3]) -> Option<Cell<'_>> {
            Some(if y < 0 { Cell::Water } else { Cell::Air })
        }
        fn water_height(&mut self, [_, y, _]: [i32; 3]) -> i32 {
            match y {
                ..=-2 => B,
                -1 => self.0,
                _ => 0,
            }
        }
    }
    for height in [MICRO, B, 4 * B] {
        let mut body = Body::new([0, -5 * B, 0], [MICRO, height, MICRO]).unwrap();
        let mut pool = Pool(0);
        for level in [7, 1, 8, 5] {
            pool.0 = level * B / 8;
            let rest = -B + pool.0 - height * 9 / 32;
            for _ in 0..64 {
                let before = body.feet()[1];
                body.step_swimmer(&mut pool);
                if body.swimming() {
                    assert!((before.min(rest)..=before.max(rest)).contains(&body.feet()[1]));
                }
            }
            assert!(body.swimming());
            assert_eq!(body.feet()[1], rest);
            assert_eq!(body.velocity()[1], 0);
        }
        body.step(&mut pool);
        assert!(!body.swimming());
        assert!(body.velocity()[1] < 0);
    }
}

struct Floor {
    gravity: u8,
    loaded: bool,
}

impl Terrain for Floor {
    fn gravity_at(&self, _: [i32; 3]) -> u8 {
        self.gravity
    }
    fn cell(&mut self, [x, y, _]: [i32; 3]) -> Option<Cell<'_>> {
        if x < 0 && !self.loaded {
            return None;
        }
        Some(if y < 0 {
            Cell::Solid
        } else if x == 1 {
            Cell::Water
        } else {
            Cell::Air
        })
    }
}

#[test]
fn caida_salto_y_apoyo_con_gravedad_del_mundo() {
    for (gravity, peak, steps) in [(32, B, 5), (16, 2 * B, 10)] {
        let mut terrain = Floor {
            gravity,
            loaded: true,
        };
        let mut b = Body::new([0, 3 * B, 0], [MICRO; 3]).unwrap();
        for _ in 0..20 {
            b.step(&mut terrain);
        }
        assert_eq!(b.position()[1], 0);
        assert!(b.jump(B as u16));
        assert!(!b.jump(B as u16));
        for _ in 0..steps {
            b.step(&mut terrain);
        }
        assert_eq!(b.position()[1], peak);
        for _ in 0..steps {
            b.step(&mut terrain);
        }
        assert_eq!(b.position()[1], 0);
        assert_eq!(b.state(), State::Grounded);
    }
}

#[test]
fn seccion_negativa_pendiente_reanuda_sin_consumir_el_paso() {
    let mut terrain = Floor {
        gravity: 32,
        loaded: false,
    };
    let mut b = Body::new([0, B, 0], [MICRO; 3]).unwrap();
    b.set_velocity([-B, 0, 0]);
    let mut reference = b;
    for _ in 0..50 {
        b.step(&mut terrain);
    }
    assert_eq!(b.state(), State::Waiting);
    assert_eq!(b.position(), reference.position());
    terrain.loaded = true;
    b.step(&mut terrain);
    reference.step(&mut terrain);
    assert_eq!(b, reference);
    assert!(b.position()[0] < 0);
}

#[test]
fn detecta_agua_al_cruzarla_y_mantiene_el_apoyo() {
    let mut terrain = Floor {
        gravity: 32,
        loaded: true,
    };
    let mut b = Body::new([0; 3], [MICRO; 3]).unwrap();
    drive(&mut b, &mut terrain, [3 * B, 0, 0]);
    assert!(b.touched_water());
    assert_eq!(b.state(), State::Grounded);
    drive(&mut b, &mut terrain, [-2 * B, 0, 0]);
    drive(&mut b, &mut terrain, [0; 3]);
    assert!(b.touched_water());
}

#[test]
fn barrido_diagonal_y_retroceso_con_pared_fina() {
    let mut blocks = BoxelEdits::default();
    blocks
        .place(
            [6, 0, 0],
            &Shape::rectangular([2, 16, 16]).unwrap(),
            STONE,
            |_| Some(vx_core::AIR),
        )
        .unwrap();
    let mut terrain = Tunnel {
        blocks: &blocks,
        mask: None,
    };
    let mut b = Body::new([-B, 0, -B], [MICRO; 3]).unwrap();
    drive(&mut b, &mut terrain, [3 * B, 0, 3 * B]);
    assert_eq!(b.position(), [2 * MICRO, 0, 2 * B]);
    let mut b = Body::new([2 * B, 0, 0], [MICRO; 3]).unwrap();
    drive(&mut b, &mut terrain, [-3 * B, 0, 0]);
    assert_eq!(b.position(), [4 * MICRO, 0, 0]);
}
