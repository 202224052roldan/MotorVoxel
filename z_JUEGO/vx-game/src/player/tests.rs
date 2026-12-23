use super::*;
use std::collections::HashMap;

/// Mundo de prueba: suelo sólido en `y < floor`, celdas sueltas encima y nada cargado fuera
/// de `|x|, |z| <= extent`.
struct Grid {
    floor: i32,
    extent: i32,
    cells: HashMap<[i32; 3], Cell>,
}

impl Grid {
    fn flat(floor: i32) -> Self {
        Self {
            floor,
            extent: 64,
            cells: HashMap::new(),
        }
    }

    fn with(mut self, cell: [i32; 3], kind: Cell) -> Self {
        self.cells.insert(cell, kind);
        self
    }
}

impl Terrain for Grid {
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
}

fn run(player: &mut Player, input: Input, terrain: &impl Terrain, steps: u32) {
    for _ in 0..steps {
        player.step(&input, terrain);
    }
}

#[test]
fn cae_y_se_posa_sobre_el_suelo() {
    let grid = Grid::flat(10);
    let mut p = Player::new([0.5, 20.0, 0.5]);
    run(&mut p, Input::default(), &grid, 120);
    assert!(p.on_ground);
    assert_eq!(p.pos[1], 10.0, "los pies quedan justo sobre el suelo");
    assert!(!p.waiting);
}

#[test]
fn no_atraviesa_el_suelo_a_velocidad_terminal() {
    // Suelo de un bloque de grosor con aire debajo.
    let mut grid = Grid::flat(-1000);
    for x in -2..=2 {
        for z in -2..=2 {
            grid = grid.with([x, 0, z], Cell::Solid);
        }
    }
    let mut p = Player::new([0.5, 200.0, 0.5]);
    p.vel[1] = -TERMINAL;
    run(&mut p, Input::default(), &grid, 600);
    assert_eq!(p.pos[1], 1.0);
}

#[test]
fn un_muro_detiene_el_avance() {
    let mut grid = Grid::flat(10);
    for y in 10..14 {
        for z in -3..=3 {
            grid = grid.with([5, y, z], Cell::Solid);
        }
    }
    let mut p = Player::new([0.5, 10.0, 0.5]);
    let input = Input {
        forward: 1.0,
        ..Input::default()
    };
    run(&mut p, input, &grid, 300);
    assert!(p.pos[0] <= 5.0 - HALF_WIDTH, "{:?}", p.pos);
    assert!(p.pos[0] > 4.5, "llega hasta el muro: {:?}", p.pos);
}

#[test]
fn el_salto_supera_un_bloque_pero_no_dos() {
    let step_one = Grid::flat(10).with([3, 10, 0], Cell::Solid);
    let mut p = Player::new([0.5, 10.0, 0.5]);
    let input = Input {
        forward: 1.0,
        jump: true,
        ..Input::default()
    };
    run(&mut p, input, &step_one, 120);
    assert!(p.pos[0] > 4.0, "sube el escalón de un bloque: {:?}", p.pos);

    let step_two = Grid::flat(10)
        .with([3, 10, 0], Cell::Solid)
        .with([3, 11, 0], Cell::Solid);
    let mut p = Player::new([0.5, 10.0, 0.5]);
    run(&mut p, input, &step_two, 120);
    assert!(p.pos[0] < 3.0, "no sube dos bloques: {:?}", p.pos);
}

#[test]
fn camina_hacia_donde_mira() {
    let grid = Grid::flat(10);
    for (yaw, axis, sign) in [
        (0.0, 0, 1.0),
        (std::f64::consts::FRAC_PI_2, 2, 1.0),
        (std::f64::consts::PI, 0, -1.0),
    ] {
        let mut p = Player::new([0.5, 10.0, 0.5]);
        let input = Input {
            forward: 1.0,
            yaw,
            ..Input::default()
        };
        run(&mut p, input, &grid, 60);
        let moved = (p.pos[axis] - 0.5) * sign;
        assert!(moved > 3.5 && moved < 4.5, "yaw {yaw}: {:?}", p.pos);
    }
}

#[test]
fn correr_es_mas_rapido_que_andar() {
    let grid = Grid::flat(10);
    let distance = |sprint| {
        let mut p = Player::new([0.5, 10.0, 0.5]);
        let input = Input {
            forward: 1.0,
            sprint,
            ..Input::default()
        };
        run(&mut p, input, &grid, 120);
        p.pos[0]
    };
    assert!(distance(true) > distance(false) + 1.0);
}

#[test]
fn volando_no_cae_y_sube_y_baja() {
    let grid = Grid::flat(10);
    let mut p = Player::new([0.5, 30.0, 0.5]);
    p.set_flying(true);
    run(&mut p, Input::default(), &grid, 120);
    assert!((p.pos[1] - 30.0).abs() < 0.01, "{:?}", p.pos);
    let up = Input {
        jump: true,
        ..Input::default()
    };
    run(&mut p, up, &grid, 60);
    assert!(p.pos[1] > 38.0, "{:?}", p.pos);
    let down = Input {
        descend: true,
        ..Input::default()
    };
    run(&mut p, down, &grid, 600);
    assert_eq!(p.pos[1], 10.0, "baja hasta el suelo sin atravesarlo");
}

#[test]
fn en_el_agua_se_hunde_despacio_y_sube_nadando() {
    let mut grid = Grid::flat(0);
    for x in -4..=4 {
        for z in -4..=4 {
            for y in 0..20 {
                grid = grid.with([x, y, z], Cell::Water);
            }
        }
    }
    let mut p = Player::new([0.5, 15.0, 0.5]);
    run(&mut p, Input::default(), &grid, 30);
    assert!(p.in_water);
    assert!(p.vel[1] >= -WATER_SINK - 1.0e-9, "{:?}", p.vel);
    let before = p.pos[1];
    let swim = Input {
        jump: true,
        ..Input::default()
    };
    run(&mut p, swim, &grid, 60);
    assert!(
        p.pos[1] > before + 1.0,
        "sube al nadar: {} -> {}",
        before,
        p.pos[1]
    );
}

#[test]
fn sin_terreno_cargado_espera_y_no_cae() {
    let grid = Grid::flat(10);
    let mut p = Player::new([200.5, 50.0, 0.5]);
    run(&mut p, Input::default(), &grid, 120);
    assert!(p.waiting);
    assert_eq!(p.pos, [200.5, 50.0, 0.5]);
    // Al llegar al terreno cargado sigue normalmente.
    p.teleport([0.5, 50.0, 0.5]);
    run(&mut p, Input::default(), &grid, 300);
    assert!(!p.waiting && p.on_ground);
}

#[test]
fn si_aparece_dentro_de_un_solido_sube() {
    let grid = Grid::flat(10);
    let mut p = Player::new([0.5, 5.0, 0.5]);
    run(&mut p, Input::default(), &grid, 20);
    assert_eq!(p.pos[1], 10.0);
}

#[test]
fn diez_mil_pasos_al_azar_nunca_acaban_dentro_de_un_solido() {
    let mut grid = Grid::flat(10);
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..300 {
        let r = next();
        let cell = [
            (r % 21) as i32 - 10,
            10 + ((r >> 8) % 4) as i32,
            ((r >> 16) % 21) as i32 - 10,
        ];
        grid = grid.with(cell, Cell::Solid);
    }
    let mut p = Player::new([0.5, 30.0, 0.5]);
    for i in 0..10_000 {
        let r = next();
        let input = Input {
            forward: ((r % 3) as f64) - 1.0,
            strafe: (((r >> 2) % 3) as f64) - 1.0,
            yaw: ((r >> 4) % 628) as f64 / 100.0,
            jump: (r >> 14) % 4 == 0,
            descend: false,
            sprint: (r >> 16) % 2 == 0,
        };
        p.step(&input, &grid);
        if p.waiting {
            p.teleport([0.5, 30.0, 0.5]);
            continue;
        }
        assert!(
            !p.overlaps(p.pos, &grid, |c| c == Cell::Solid),
            "paso {i}: dentro de un sólido en {:?}",
            p.pos
        );
    }
}

#[test]
fn el_reloj_da_pasos_fijos_y_acota_los_tirones() {
    let mut clock = Clock::default();
    assert_eq!(clock.advance(STEP * 2.5), 2);
    assert!((clock.alpha() - 0.5).abs() < 1.0e-9);
    assert_eq!(clock.advance(5.0), MAX_STEPS_PER_FRAME);
    assert!(clock.alpha() <= 1.0);
    assert_eq!(clock.advance(f64::NAN), 0);
    assert_eq!(clock.advance(-1.0), 0);
}

#[test]
fn la_interpolacion_va_del_paso_anterior_al_actual() {
    let grid = Grid::flat(10);
    let mut p = Player::new([0.5, 10.0, 0.5]);
    let input = Input {
        forward: 1.0,
        ..Input::default()
    };
    run(&mut p, input, &grid, 30);
    let before = p.eye_lerp(0.0);
    let after = p.eye_lerp(1.0);
    assert_eq!(after, p.eye());
    assert!(after[0] > before[0]);
    let mid = p.eye_lerp(0.5);
    assert!((mid[0] - (before[0] + after[0]) * 0.5).abs() < 1.0e-12);
}
