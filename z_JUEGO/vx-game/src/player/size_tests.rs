//! Pruebas de estatura, posturas y colisión exacta del jugador (F12.2.5-7 y F12.3.8).

use super::*;
use std::collections::HashMap;

type Bounds = ([f64; 3], [f64; 3]);

/// Terreno de prueba con suelo plano, celdas especiales y cuboides parciales por celda
/// (en coordenadas locales 0..1).
struct TestTerrain {
    floor: i32,
    extent: i32,
    cells: HashMap<[i32; 3], Cell>,
    cuboids: HashMap<[i32; 3], Vec<Bounds>>,
}

impl TestTerrain {
    fn flat(floor: i32) -> Self {
        Self {
            floor,
            extent: 64,
            cells: HashMap::new(),
            cuboids: HashMap::new(),
        }
    }

    fn with_cell(mut self, cell: [i32; 3], kind: Cell) -> Self {
        self.cells.insert(cell, kind);
        self
    }

    fn with_cuboid(mut self, cell: [i32; 3], lo: [f64; 3], hi: [f64; 3]) -> Self {
        self.cuboids.entry(cell).or_default().push((lo, hi));
        self
    }
}

impl Terrain for TestTerrain {
    fn cell(&self, cell: [i32; 3]) -> Cell {
        if cell[0].abs() > self.extent || cell[2].abs() > self.extent {
            return Cell::Unloaded;
        }
        if let Some(&kind) = self.cells.get(&cell) {
            return kind;
        }
        if cell[1] < self.floor {
            Cell::Solid
        } else {
            Cell::Air
        }
    }

    fn visit_solid(&self, cell: [i32; 3], visit: &mut dyn FnMut([f64; 3], [f64; 3])) {
        let kind = self.cell(cell);
        if kind == Cell::Unloaded {
            let lo = cell.map(f64::from);
            visit(lo, lo.map(|value| value + 1.0));
            return;
        }
        if let Some(cuboids) = self.cuboids.get(&cell) {
            let base = cell.map(f64::from);
            for &(lo, hi) in cuboids {
                visit(
                    [base[0] + lo[0], base[1] + lo[1], base[2] + lo[2]],
                    [base[0] + hi[0], base[1] + hi[1], base[2] + hi[2]],
                );
            }
            return;
        }
        if kind == Cell::Solid {
            let lo = cell.map(f64::from);
            visit(lo, lo.map(|value| value + 1.0));
        }
    }
}

fn run(player: &mut Player, input: Input, terrain: &impl Terrain, steps: u32) {
    for _ in 0..steps {
        player.step(&input, terrain);
    }
}

#[test]
fn tamanos_extremos_y_escala_proporcional() {
    let terrain = TestTerrain::flat(10);
    let mut player = Player::new([0.5, 10.0, 0.5]);
    assert_eq!(player.height(), HEIGHT);
    assert_eq!(player.body_height(), HEIGHT);
    assert_eq!(player.half_width(), HALF_WIDTH);
    assert_eq!(player.eye_height(), EYE_HEIGHT);
    assert!(!player.crouching());

    assert!(player.try_resize(3.6, &terrain));
    assert!((player.height() - 3.6).abs() < 1.0e-12);
    assert!((player.body_height() - 3.6).abs() < 1.0e-12);
    assert!((player.half_width() - 0.6).abs() < 1.0e-12);
    assert!((player.eye_height() - 3.24).abs() < 1.0e-12);

    // Altura fraccionaria continua: no hace falta caer en múltiplos de 0,25.
    assert!(player.try_resize(1.3, &terrain));
    assert_eq!(player.height(), 1.3);
    assert!((player.eye_height() - 1.17).abs() < 1.0e-12);

    // Extremos físicos: 2 microbloques (0,25) y 7 bloques; fuera de rango no cambia nada.
    let before = player;
    assert!(!player.try_resize(MIN_HEIGHT - 0.001, &terrain));
    assert!(!player.try_resize(MAX_HEIGHT + 0.001, &terrain));
    assert!(!player.try_resize(-5.0, &terrain));
    assert!(!player.try_resize(100.0, &terrain));
    assert!(!player.try_resize(f64::NAN, &terrain));
    assert!(!player.try_resize(f64::INFINITY, &terrain));
    assert!(!player.try_resize(f64::NEG_INFINITY, &terrain));
    assert_eq!(player, before);
    assert_eq!(MIN_HEIGHT, 0.25);
    assert_eq!(MAX_HEIGHT, 7.0);
    assert!(player.try_resize(MIN_HEIGHT, &terrain));
    assert_eq!(player.height(), MIN_HEIGHT);
    assert_eq!(player.body_height(), MIN_HEIGHT);
    assert!((player.eye_height() - MIN_HEIGHT * 0.9).abs() < 1.0e-12);
    assert!((player.half_width() - MIN_HEIGHT / 6.0).abs() < 1.0e-12);
    assert!(player.try_resize(MAX_HEIGHT, &terrain));
    assert_eq!(player.height(), MAX_HEIGHT);
    assert!((player.half_width() - HALF_WIDTH * MAX_HEIGHT / HEIGHT).abs() < 1.0e-12);
    assert!((player.eye_height() - MAX_HEIGHT * 0.9).abs() < 1.0e-12);

    // Un techo parcial más bajo impide crecer: solo cabe hasta tocar su cara inferior.
    let partial_ceiling = TestTerrain::flat(10).with_cuboid([0, 11, 0], [0.0; 3], [1.0, 0.5, 1.0]);
    let mut player = Player::new([0.5, 10.0, 0.5]);
    assert!(player.try_resize(1.0, &partial_ceiling));
    assert!(!player.try_resize(1.001, &partial_ceiling));
    assert_eq!(player.height(), 1.0);
}

#[test]
fn no_redimensiona_sobre_terreno_descargado_y_obstructed_lo_detecta() {
    let terrain = TestTerrain::flat(10).with_cell([0, 12, 0], Cell::Unloaded);
    let mut player = Player::new([0.5, 10.0, 0.5]);
    assert!(player.try_resize(1.5, &terrain));
    assert!(!player.try_resize(2.5, &terrain));
    assert_eq!(player.height(), 1.5);

    // La caja de la cámara que pisa la celda sin cargar está obstruida; la que no, no.
    assert!(obstructed(&terrain, [0.2, 11.9, 0.2], [0.8, 12.1, 0.8]));
    assert!(!obstructed(&terrain, [0.2, 10.2, 0.2], [0.8, 10.8, 0.8]));
    // El suelo lleno también obstruye; una caja vacía o invertida no.
    assert!(obstructed(&terrain, [0.2, 9.5, 0.2], [0.8, 9.9, 0.8]));
    assert!(!obstructed(&terrain, [0.5, 10.5, 0.5], [0.5, 10.6, 0.5]));
    assert!(!obstructed(&terrain, [0.8, 10.5, 0.5], [0.2, 10.6, 0.5]));
}

#[test]
fn agacharse_en_tierra_y_no_levantarse_bajo_techo() {
    // Corredor de un bloque de alto (suelo en y=10, techo en y=11) con pared al final.
    let mut corridor = TestTerrain::flat(10);
    for x in 2..8 {
        for z in -2..=2 {
            corridor = corridor.with_cell([x, 11, z], Cell::Solid);
        }
    }
    let corridor = corridor.with_cell([7, 10, 0], Cell::Solid);

    let mut player = Player::new([0.5, 10.0, 0.5]);
    run(&mut player, Input::default(), &corridor, 2);
    assert!(player.on_ground);
    let walking_crouched = Input {
        forward: 1.0,
        descend: true,
        ..Input::default()
    };
    run(&mut player, walking_crouched, &corridor, 180);
    assert!(player.crouching(), "se agacha al mantener descend");
    assert!(
        player.pos[0] > 3.0 && player.pos[0] < 7.0,
        "atraviesa el corredor y se detiene antes de la pared: {:?}",
        player.pos
    );
    assert!(player.body_height() < player.height());
    assert!((player.eye_height() - player.body_height() * 0.9).abs() < 1.0e-12);
    assert!(player.pos[1] > 9.9);

    // Al soltar descend sigue agachado: de pie no cabe bajo el techo.
    run(&mut player, Input::default(), &corridor, 5);
    assert!(player.crouching(), "no se levanta dentro del techo");
    assert!(player.body_height() < player.height());
    let (low_lo, low_hi) = body_box(player.pos, player.body_height(), player.half_width());
    assert!(!obstructed(&corridor, low_lo, low_hi));
    let (stand_lo, stand_hi) = body_box(player.pos, player.height, player.half_width());
    assert!(obstructed(&corridor, stand_lo, stand_hi));

    // En campo abierto se agacha y se incorpora al soltar.
    let open = TestTerrain::flat(10);
    let mut free = Player::new([0.5, 10.0, 0.5]);
    run(&mut free, Input::default(), &open, 2);
    run(
        &mut free,
        Input {
            descend: true,
            ..Input::default()
        },
        &open,
        1,
    );
    assert!(free.crouching());
    assert!(free.body_height() < free.height());
    assert!((free.eye_height() - free.body_height() * 0.9).abs() < 1.0e-12);
    run(&mut free, Input::default(), &open, 1);
    assert!(!free.crouching());
    assert_eq!(free.body_height(), free.height());
    assert_eq!(free.eye_height(), EYE_HEIGHT);

    // En el aire o volando, descend no agacha.
    let down = Input {
        descend: true,
        ..Input::default()
    };
    let mut airborne = Player::new([0.5, 30.0, 0.5]);
    run(&mut airborne, down, &open, 5);
    assert!(!airborne.crouching(), "no se agacha en el aire");
    let mut flying = Player::new([0.5, 30.0, 0.5]);
    flying.set_flying(true);
    run(&mut flying, down, &open, 5);
    assert!(!flying.crouching(), "descend vuela, no agacha");
}

#[test]
fn nado_ajusta_postura_y_ojos_sin_levantarse() {
    let water = TestTerrain::flat(10).with_cell([0, 10, 0], Cell::Water);
    let down = Input {
        descend: true,
        ..Input::default()
    };
    let mut swimmer = Player::new([0.5, 10.0, 0.5]);
    run(&mut swimmer, down, &water, 4);
    assert!(swimmer.in_water);
    assert!(!swimmer.crouching(), "en el agua no se agacha");
    assert!((swimmer.body_height() - 0.9).abs() < 1.0e-12);
    assert!((swimmer.eye_height() - 0.81).abs() < 1.0e-12);

    // Al salir a aire abierto recupera la estatura completa.
    run(&mut swimmer, Input::default(), &TestTerrain::flat(10), 1);
    assert!(!swimmer.in_water);
    assert!(!swimmer.crouching());
    assert_eq!(swimmer.body_height(), swimmer.height());
    assert_eq!(swimmer.eye_height(), EYE_HEIGHT);

    // Si al salir del agua hay un techo a un bloque, no se incorpora: queda agachado.
    let mut trapped = Player::new([0.5, 10.0, 0.5]);
    run(&mut trapped, Input::default(), &water, 2);
    assert!(trapped.in_water);
    let dry_low = TestTerrain::flat(10).with_cell([0, 11, 0], Cell::Solid);
    trapped.step(&Input::default(), &dry_low);
    assert!(!trapped.in_water);
    assert!(
        trapped.crouching(),
        "el techo impide levantarse al salir del agua"
    );
    assert!((trapped.body_height() - 0.9).abs() < 1.0e-12);
    assert!((trapped.eye_height() - 0.81).abs() < 1.0e-12);
    let (lo, hi) = body_box(trapped.pos, trapped.body_height(), trapped.half_width());
    assert!(!obstructed(&dry_low, lo, hi));
    let (lo, hi) = body_box(trapped.pos, trapped.height, trapped.half_width());
    assert!(obstructed(&dry_low, lo, hi));
    run(&mut trapped, Input::default(), &dry_low, 3);
    assert!(trapped.crouching());
}

#[test]
fn solidos_parciales_y_microbloques_frenan_exacto() {
    // Pared de 1/8 de bloque de grosor (un microbloque), desplazada dentro de la celda:
    // cara próxima en x=5.5 y cara lejana en x=5.625.
    let wall = TestTerrain::flat(10)
        .with_cuboid([5, 10, 0], [0.5, 0.0, 0.0], [0.625, 1.0, 1.0])
        .with_cuboid([5, 11, 0], [0.5, 0.0, 0.0], [0.625, 1.0, 1.0]);
    let mut player = Player::new([0.5, 10.0, 0.5]);
    run(&mut player, Input::default(), &wall, 2);
    let forward = Input {
        forward: 1.0,
        ..Input::default()
    };
    run(&mut player, forward, &wall, 180);
    let expected = 5.5 - HALF_WIDTH;
    assert!(
        (player.pos[0] - expected).abs() < 1.0e-9,
        "se detiene en la cara exacta: {:?} != {expected}",
        player.pos
    );
    assert!(player.pos[0] + player.half_width() <= 5.5 + 1.0e-9);

    // La misma ruta exacta para la caja de la cámara.
    assert!(obstructed(&wall, [5.55, 10.2, 0.4], [5.6, 10.6, 0.6]));
    assert!(!obstructed(&wall, [5.45, 10.2, 0.4], [5.5, 10.6, 0.6]));
    assert!(!obstructed(&wall, [5.625, 10.2, 0.4], [5.65, 10.6, 0.6]));
    assert!(!obstructed(&wall, [5.55, 10.2, 1.4], [5.6, 10.6, 1.6]));
    assert!(obstructed(&wall, [0.2, 9.5, 0.2], [0.8, 9.9, 0.8]));

    // Una losa en la mitad superior deja pasar a un jugador de 0.25 por debajo.
    let slab = TestTerrain::flat(10).with_cuboid([5, 10, 0], [0.0, 0.5, 0.0], [1.0, 1.0, 1.0]);
    let mut tiny = Player::new([0.5, 10.0, 0.5]);
    assert!(tiny.try_resize(MIN_HEIGHT, &slab));
    run(&mut tiny, Input::default(), &slab, 2);
    run(&mut tiny, forward, &slab, 240);
    assert!(
        tiny.pos[0] > 6.0,
        "pasa por debajo de la losa: {:?}",
        tiny.pos
    );
    assert!(!obstructed(&slab, [5.1, 10.0, 0.4], [5.2, 10.25, 0.6]));
    assert!(obstructed(&slab, [5.1, 10.4, 0.4], [5.2, 10.6, 0.6]));
}

#[test]
fn velocidad_independiente_de_altura_y_paso_fijo() {
    let terrain = TestTerrain::flat(10);
    let heights = [MIN_HEIGHT, 0.9, 1.8, 3.6, MAX_HEIGHT];
    let mut distances = Vec::new();
    for height in heights {
        let mut player = Player::new([0.5, 10.0, 0.5]);
        assert!(player.try_resize(height, &terrain));
        run(&mut player, Input::default(), &terrain, 2);
        let start = player.pos[0];
        let input = Input {
            forward: 1.0,
            ..Input::default()
        };
        run(&mut player, input, &terrain, 120);
        distances.push(player.pos[0] - start);
    }
    for (height, distance) in heights.iter().zip(&distances).skip(1) {
        assert!(
            (distance - distances[0]).abs() < 1.0e-12,
            "la altura {height} cambia la velocidad: {distance} vs {}",
            distances[0]
        );
    }

    // El reloj sigue dando pasos fijos de STEP y el paso no depende de la altura.
    let mut clock = Clock::default();
    assert_eq!(clock.advance(STEP * 3.5), 3);
    assert!((clock.alpha() - 0.5).abs() < 1.0e-9);
    assert_eq!(clock.advance(5.0), MAX_STEPS_PER_FRAME);
}

#[test]
fn barrido_no_atraviesa_cuboides_finos_a_velocidad_alta() {
    // Plataforma parcial a media celda (cara superior en y=10), sin suelo debajo.
    let platform =
        TestTerrain::flat(-1000).with_cuboid([0, 9, 0], [0.0, 0.5, 0.0], [1.0, 1.0, 1.0]);
    let mut falling = Player::new([0.5, 40.0, 0.5]);
    falling.vel[1] = -TERMINAL;
    run(&mut falling, Input::default(), &platform, 120);
    assert!(
        falling.pos[1] == 10.0,
        "aterriza en la cara de la losa: {:?}",
        falling.pos
    );
    assert!(falling.on_ground);

    // Pared de un microbloque y velocidad horizontal enorme: frena en la cara.
    let wall = TestTerrain::flat(10)
        .with_cuboid([5, 10, 0], [0.5, 0.0, 0.0], [0.625, 1.0, 1.0])
        .with_cuboid([5, 11, 0], [0.5, 0.0, 0.0], [0.625, 1.0, 1.0]);
    let mut fast = Player::new([0.5, 10.0, 0.5]);
    fast.vel[0] = 600.0;
    fast.step(&Input::default(), &wall);
    let expected = 5.5 - HALF_WIDTH;
    assert!(
        (fast.pos[0] - expected).abs() < 1.0e-9,
        "no atraviesa la pared a velocidad alta: {:?}",
        fast.pos
    );
    assert!(fast.vel[0] == 0.0);
}

#[test]
fn simulacion_con_altura_y_posturas_es_determinista() {
    let terrain = TestTerrain::flat(10)
        .with_cuboid([4, 10, 0], [0.0, 0.0, 0.0], [0.125, 1.0, 1.0])
        .with_cuboid([4, 11, 0], [0.0, 0.0, 0.0], [0.125, 1.0, 1.0])
        .with_cuboid([2, 10, 2], [0.0, 0.5, 0.0], [0.5, 1.0, 0.5]);
    let simulate = || {
        let mut player = Player::new([0.5, 10.0, 0.5]);
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        for i in 0..600 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let r = seed;
            let input = Input {
                forward: ((r % 3) as f64) - 1.0,
                strafe: (((r >> 2) % 3) as f64) - 1.0,
                yaw: ((r >> 4) % 628) as f64 / 100.0,
                jump: (r >> 14).is_multiple_of(5),
                descend: (r >> 17).is_multiple_of(4),
                sprint: (r >> 19).is_multiple_of(2),
            };
            if i == 50 {
                let _ = player.try_resize(0.75, &terrain);
            }
            if i == 200 {
                let _ = player.try_resize(4.5, &terrain);
            }
            player.step(&input, &terrain);
            if player.waiting {
                player.teleport([0.5, 30.0, 0.5]);
            }
        }
        player
    };
    let first = simulate();
    let second = simulate();
    assert_eq!(
        first, second,
        "mismo estado inicial y entradas => mismo resultado"
    );
}
