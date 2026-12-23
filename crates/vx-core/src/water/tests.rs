use super::*;
use crate::{AIR, STONE};

/// Terreno denso de prueba: cubo `n³`; fuera de él todo es piedra (sólido).
struct Grid {
    n: i32,
    blocks: Vec<BlockId>,
}

impl Grid {
    fn new(n: i32) -> Self {
        Self {
            n,
            blocks: vec![AIR; (n * n * n) as usize],
        }
    }

    fn at(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        if (0..self.n).contains(&x) && (0..self.n).contains(&y) && (0..self.n).contains(&z) {
            Some(((y * self.n + z) * self.n + x) as usize)
        } else {
            None
        }
    }

    fn set(&mut self, x: i32, y: i32, z: i32, b: BlockId) {
        let i = self.at(x, y, z).expect("celda dentro del cubo");
        self.blocks[i] = b;
    }

    fn floor(&mut self, y: i32) {
        for z in 0..self.n {
            for x in 0..self.n {
                self.set(x, y, z, STONE);
            }
        }
    }
}

impl WaterTerrain for Grid {
    fn block(&self, x: i32, y: i32, z: i32) -> BlockId {
        self.at(x, y, z).map_or(STONE, |i| self.blocks[i])
    }
}

fn run(sim: &mut WaterSim, grid: &Grid, steps: u32) {
    for _ in 0..steps {
        sim.step(grid);
    }
}

#[test]
fn ag2_solo_la_brecha_confirmada_recibe_agua_contra_la_pendiente() {
    let mut grid = Grid::new(7);
    grid.floor(2);
    grid.set(3, 3, 3, WATER);
    grid.set(4, 2, 3, AIR);
    let mut sim = WaterSim::new();
    sim.touch(3, 3, 3);
    sim.terrain_changed(&grid, 3, 3, 4);
    sim.advance_with_banks_in(&grid, 1, |_| true, Some(&|cell| cell == [3, 3, 4]));
    assert_eq!(sim.cell(&grid, 3, 3, 4), MAX_LEVEL - 1);
    assert_eq!(sim.cell(&grid, 4, 3, 3), MAX_LEVEL - 1);
    assert_eq!(sim.cell(&grid, 3, 3, 2), 0);
    assert_eq!(sim.cell(&grid, 2, 3, 3), 0);
    grid.set(3, 3, 4, STONE);
    sim.terrain_changed(&grid, 3, 3, 4);
    assert_eq!(sim.cell(&grid, 3, 3, 4), 0);
}

#[test]
fn ag2_caida_comparte_presupuesto_y_reloj_entre_pasos() {
    let mut grid = Grid::new(8);
    grid.set(3, 6, 3, WATER);
    for (cap, steps) in [(7, 1), (8, 2)] {
        let mut sim = WaterSim::with_cap(cap);
        sim.touch(3, 5, 3);
        assert_eq!(
            sim.advance_with_banks_in(&grid, 1, |_| true, Some(&|_| false)),
            steps
        );
        assert_eq!(sim.ticks(), 1);
        assert_eq!(sim.stats().evaluated as usize, cap);
        assert!(sim.is_active());
    }
}

#[test]
fn pack_y_unpack_son_inversos_y_ordenan_por_y_z_x() {
    for &(x, y, z) in &[
        (0, 0, 0),
        (-1, -1, -1),
        (31, 32, -33),
        (1_000_000, -1_000_000, 5),
    ] {
        assert_eq!(unpack(pack(x, y, z)), (x, y, z));
    }
    assert!(pack(5, 0, 9) < pack(0, 1, 0), "y manda sobre z y x");
    assert!(pack(5, 1, 0) < pack(0, 1, 1), "z manda sobre x");
    assert!(pack(0, 1, 1) < pack(1, 1, 1));
}

#[test]
fn la_fuente_cae_y_se_extiende_por_el_suelo() {
    let mut grid = Grid::new(16);
    grid.floor(0);
    let mut sim = WaterSim::new();
    sim.place_source(&grid, 8, 5, 8);
    run(&mut sim, &grid, 40);
    for y in 1..5 {
        assert!(
            sim.cell(&grid, 8, y, 8) & FALLING != 0,
            "columna cayendo en y={y}"
        );
    }
    // Al llegar al suelo se extiende con nivel decreciente (7 → 6 → ... → 1).
    assert_eq!(level_of(sim.cell(&grid, 8, 1, 8)), 7);
    assert_eq!(level_of(sim.cell(&grid, 9, 1, 8)), 6);
    assert_eq!(level_of(sim.cell(&grid, 8, 1, 10)), 5);
    assert_eq!(level_of(sim.cell(&grid, 8, 1, 14)), 1);
    assert_eq!(sim.cell(&grid, 8, 1, 15), 0, "alcance de siete bloques");
}

#[test]
fn en_reposo_la_simulacion_se_duerme() {
    let mut grid = Grid::new(16);
    grid.floor(0);
    let mut sim = WaterSim::new();
    sim.place_source(&grid, 8, 1, 8);
    run(&mut sim, &grid, 40);
    assert!(!sim.is_active(), "el frente debe vaciarse");
    let hash = sim.hash();
    run(&mut sim, &grid, 5);
    assert_eq!(sim.hash(), hash);
    assert_eq!(sim.stats().evaluated, 0);
}

#[test]
fn el_agua_busca_la_pendiente_mas_cercana() {
    // Suelo plano con un agujero tres celdas al este de la fuente.
    let mut grid = Grid::new(16);
    grid.floor(0);
    grid.set(11, 0, 8, AIR);
    let mut sim = WaterSim::new();
    sim.place_source(&grid, 8, 1, 8);
    run(&mut sim, &grid, 30);
    assert!(
        has_water(sim.cell(&grid, 9, 1, 8)) && has_water(sim.cell(&grid, 10, 1, 8)),
        "fluye hacia el agujero"
    );
    assert_eq!(
        sim.cell(&grid, 7, 1, 8),
        0,
        "no se extiende al lado contrario"
    );
    assert_eq!(sim.cell(&grid, 8, 1, 9), 0, "ni a los lados");
    assert!(has_water(sim.cell(&grid, 11, 0, 8)), "cae por el agujero");
}

#[test]
fn sin_pendiente_cercana_se_extiende_en_todas_direcciones() {
    let mut grid = Grid::new(16);
    grid.floor(0);
    let mut sim = WaterSim::new();
    sim.place_source(&grid, 8, 1, 8);
    run(&mut sim, &grid, 20);
    for (x, z) in [(9, 8), (7, 8), (8, 9), (8, 7)] {
        assert_eq!(level_of(sim.cell(&grid, x, 1, z)), 6, "({x},{z})");
    }
}

#[test]
fn quitar_la_fuente_vacia_el_agua_en_pocos_pasos() {
    let mut grid = Grid::new(16);
    grid.floor(0);
    let mut sim = WaterSim::new();
    sim.place_source(&grid, 8, 1, 8);
    run(&mut sim, &grid, 20);
    assert!(sim.layer_count() > 0);
    // Se rompe la fuente: el dueño de la partida la sustituye por aire en la capa.
    sim.write(8, 1, 8, 0);
    sim.touch(8, 1, 8);
    run(&mut sim, &grid, 20);
    assert_eq!(sim.layer_count(), 0, "no queda agua ni capas");
    assert!(!sim.is_active());
}

#[test]
fn un_bloque_puesto_ahoga_el_agua_de_su_celda() {
    let mut grid = Grid::new(16);
    grid.floor(0);
    let mut sim = WaterSim::new();
    sim.place_source(&grid, 8, 1, 8);
    run(&mut sim, &grid, 20);
    assert!(has_water(sim.cell(&grid, 9, 1, 8)));
    grid.set(9, 1, 8, STONE);
    sim.terrain_changed(&grid, 9, 1, 8);
    run(&mut sim, &grid, 5);
    assert_eq!(sim.cell(&grid, 9, 1, 8), 0);
}

#[test]
fn dos_fuentes_laterales_crean_una_fuente_nueva() {
    let mut grid = Grid::new(16);
    grid.floor(0);
    let mut sim = WaterSim::new();
    sim.place_source(&grid, 6, 1, 8);
    sim.place_source(&grid, 8, 1, 8);
    run(&mut sim, &grid, 10);
    assert!(
        sim.cell(&grid, 7, 1, 8) & SOURCE != 0,
        "estanque que se rellena"
    );
}

#[test]
fn el_agua_generada_es_fuente_sin_materializar_capas() {
    let mut grid = Grid::new(16);
    grid.floor(0);
    grid.set(8, 1, 8, WATER);
    let mut sim = WaterSim::new();
    assert_eq!(sim.cell(&grid, 8, 1, 8), SOURCE | MAX_LEVEL);
    assert_eq!(sim.layer_count(), 0);
    sim.touch(8, 1, 8);
    run(&mut sim, &grid, 20);
    assert_eq!(
        level_of(sim.cell(&grid, 9, 1, 8)),
        6,
        "el lago generado fluye si se toca"
    );
}

#[test]
fn el_resultado_es_deterministico_y_no_depende_del_orden_de_activacion() {
    let build = |reverse: bool| {
        let mut grid = Grid::new(24);
        grid.floor(0);
        grid.set(14, 0, 10, AIR);
        let mut sim = WaterSim::new();
        let mut sources = vec![(6, 1, 6), (9, 3, 9), (12, 1, 6)];
        if reverse {
            sources.reverse();
        }
        for (x, y, z) in sources {
            sim.place_source(&grid, x, y, z);
        }
        run(&mut sim, &grid, 60);
        sim.hash()
    };
    assert_eq!(build(false), build(false), "dos corridas, mismo hash");
    assert_eq!(
        build(false),
        build(true),
        "mismo hash con otro orden de activación"
    );
}

#[test]
fn el_tope_recorta_de_forma_determinista_y_termina_convergiendo() {
    let mut grid = Grid::new(24);
    grid.floor(0);
    let run_with = |cap: usize| {
        let mut sim = WaterSim::with_cap(cap);
        sim.place_source(&grid, 12, 1, 12);
        for _ in 0..400 {
            sim.step(&grid);
        }
        (sim.hash(), sim.is_active())
    };
    let small_a = run_with(20);
    let small_b = run_with(20);
    assert_eq!(small_a, small_b, "mismo tope, mismo resultado");
    // Con cualquier tope acaba en el mismo estado estable (Jacobi converge al mismo punto fijo).
    assert!(!small_a.1);
    assert_eq!(small_a.0, run_with(DEFAULT_STEP_CAP).0);
}

#[test]
fn los_restos_del_reloj_de_guardados_antiguos_se_aceptan_y_se_reducen() {
    let period = FluidProps::WATER.flow_period_ticks();
    // Con el periodo antiguo (5) el resto guardado iba de 0 a 4.
    for old in 0..LEGACY_FLOW_PERIOD_TICKS {
        let mut sim = WaterSim::new();
        sim.set_tick_remainder(old).expect("resto antiguo válido");
        assert_eq!(sim.tick_remainder(), old.checked_rem(period).unwrap());
        assert!(sim.tick_remainder() < period);
    }
    let mut sim = WaterSim::new();
    assert!(sim.set_tick_remainder(LEGACY_FLOW_PERIOD_TICKS).is_err());
    // Un líquido más lento valida contra su propio periodo y reduce los restos mayores.
    let mut slow = WaterSim::with_fluid(DEFAULT_STEP_CAP, FluidProps::new(3));
    slow.set_tick_remainder(2).unwrap();
    assert_eq!(slow.tick_remainder(), 2);
    slow.set_tick_remainder(4).unwrap();
    assert_eq!(slow.tick_remainder(), 1);
    assert!(slow.set_tick_remainder(LEGACY_FLOW_PERIOD_TICKS).is_err());
}

#[test]
fn el_agua_avanza_un_bloque_por_tick() {
    assert_eq!(FluidProps::WATER.flow_period_ticks(), 1);
    let mut grid = Grid::new(16);
    grid.floor(0);
    let mut sim = WaterSim::new();
    sim.place_source(&grid, 8, 1, 8);
    for tick in 1..=3 {
        assert_eq!(sim.advance(&grid, 1), 1, "un paso de flujo por tick");
        assert_eq!(level_of(sim.cell(&grid, 8 + tick, 1, 8)), (7 - tick) as u8);
    }
}

#[test]
fn un_liquido_con_periodo_3_avanza_un_paso_cada_3_ticks_y_llega_al_mismo_reposo() {
    let fluid = FluidProps::new(3);
    assert_eq!(fluid.flow_period_ticks(), 3);
    let mut grid = Grid::new(16);
    grid.floor(0);
    grid.set(12, 0, 8, AIR);
    let scene = |sim: &mut WaterSim| {
        sim.place_source(&grid, 8, 4, 8);
    };
    let mut reference = WaterSim::new();
    scene(&mut reference);
    let mut slow = WaterSim::with_fluid(DEFAULT_STEP_CAP, fluid);
    scene(&mut slow);
    let mut reference_hashes = vec![reference.hash()];
    for _ in 0..80 {
        reference.step(&grid);
        reference_hashes.push(reference.hash());
    }
    assert!(!reference.is_active(), "la referencia se duerme");
    let mut steps = 0;
    for tick in 1..=240usize {
        steps += slow.advance(&grid, 1);
        // Un paso exactamente cada 3 ticks, y el estado es el de la referencia tras ese paso.
        assert_eq!(steps as usize, tick / 3, "tick {tick}");
        assert_eq!(slow.hash(), reference_hashes[tick / 3], "tick {tick}");
    }
    assert!(!slow.is_active());
    assert_eq!(slow.hash(), reference.hash(), "mismo reposo");
}

#[test]
fn el_agua_que_fluye_no_recupera_nivel_al_caer_un_escalon() {
    // Repisa de piedra en y = 1 (x = 3..=9) sobre un suelo en y = 0. La fuente está en la repisa
    // más cerca del borde este (x = 10), así que el agua se encamina hacia él.
    let mut grid = Grid::new(16);
    grid.floor(0);
    for z in 0..16 {
        for x in 3..=9 {
            grid.set(x, 1, z, STONE);
        }
    }
    let mut sim = WaterSim::new();
    sim.place_source(&grid, 7, 2, 8);
    run(&mut sim, &grid, 40);
    // Sobre la repisa el nivel baja con la distancia: 7 (fuente), 6, 5 en x = 7..=9.
    assert_eq!(level_of(sim.cell(&grid, 9, 2, 8)), 5);
    // Al borde cae con el nivel heredado (4), no con 7, y al aterrizar solo alcanza 3 más allá.
    let falling = sim.cell(&grid, 10, 1, 8);
    assert!(falling & FALLING != 0, "cae junto a la repisa");
    assert_eq!(level_of(falling), 4);
    assert_eq!(level_of(sim.cell(&grid, 11, 1, 8)), 3);
}

#[test]
fn la_fuente_que_cae_directamente_mantiene_el_nivel_maximo() {
    let mut grid = Grid::new(16);
    grid.floor(0);
    let mut sim = WaterSim::new();
    sim.place_source(&grid, 8, 5, 8);
    run(&mut sim, &grid, 40);
    for y in 1..5 {
        assert_eq!(level_of(sim.cell(&grid, 8, y, 8)), MAX_LEVEL, "y={y}");
    }
}

#[test]
fn las_celdas_sucias_incluyen_la_seccion_vecina_en_el_borde() {
    let mut grid = Grid::new(16);
    grid.floor(0);
    let mut sim = WaterSim::new();
    sim.place_source(&grid, 0, 1, 8);
    let dirty = sim.take_dirty_sections();
    assert!(
        dirty.contains(&[0, 0, 0]) && dirty.contains(&[-1, 0, 0]),
        "{dirty:?}"
    );
    assert!(sim.take_dirty_sections().is_empty());
}

// ---------------------------------------------------------------------------
// Oráculo independiente: barre TODAS las celdas con un array denso (sin frente activo, sin
// cachés, sin HashMap) y reescribe las reglas a partir de la especificación.
// ---------------------------------------------------------------------------

struct Dense {
    n: i32,
    cells: Vec<u8>,
}

impl Dense {
    fn get(&self, grid: &Grid, x: i32, y: i32, z: i32) -> u8 {
        if grid.at(x, y, z).is_none() {
            return 0;
        }
        let v = self.cells[grid.at(x, y, z).unwrap()];
        if v != 0 {
            v
        } else if grid.block(x, y, z) == WATER {
            SOURCE | MAX_LEVEL
        } else {
            0
        }
    }

    fn floor_under(&self, grid: &Grid, x: i32, y: i32, z: i32) -> bool {
        if !is_free(grid.block(x, y - 1, z)) {
            return true;
        }
        let c = self.get(grid, x, y - 1, z);
        c & SOURCE != 0 || (c & LEVEL_MASK == MAX_LEVEL && c & FALLING == 0)
    }

    // Distancia a la caída más cercana por esa dirección (hasta 4 pasos), explorando solo
    // celdas libres sin volver atrás.
    fn drop_dist(&self, grid: &Grid, x: i32, y: i32, z: i32, back: (i32, i32), d: u8) -> u8 {
        if !is_free(grid.block(x, y, z)) || self.get(grid, x, y, z) & SOURCE != 0 {
            return 255;
        }
        if !self.floor_under(grid, x, y, z) {
            return d;
        }
        if d >= 4 {
            return 255;
        }
        let mut best = 255;
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            if (dx, dz) == back {
                continue;
            }
            best = best.min(self.drop_dist(grid, x + dx, y, z + dz, (-dx, -dz), d + 1));
        }
        best
    }

    fn allowed(&self, grid: &Grid, nx: i32, y: i32, nz: i32, toward: (i32, i32)) -> bool {
        let dirs = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        let d: Vec<u8> = dirs
            .iter()
            .map(|&(dx, dz)| self.drop_dist(grid, nx + dx, y, nz + dz, (-dx, -dz), 1))
            .collect();
        let best = *d.iter().min().unwrap();
        if best == 255 {
            return true;
        }
        let i = dirs.iter().position(|&t| t == toward).unwrap();
        d[i] == best
    }

    fn next(&self, grid: &Grid, x: i32, y: i32, z: i32) -> u8 {
        let b = grid.block(x, y, z);
        if !is_free(b) {
            return 0;
        }
        let old = self.get(grid, x, y, z);
        if old & SOURCE != 0 || b == WATER {
            return SOURCE | MAX_LEVEL;
        }
        let up = self.get(grid, x, y + 1, z);
        if up & LEVEL_MASK > 0 || up & SOURCE != 0 {
            // Una fuente alimenta la caída a tope; el agua que fluye transmite su nivel.
            let lvl = if up & SOURCE != 0 { 7 } else { up & LEVEL_MASK };
            return FALLING | lvl;
        }
        let mut best = 0u8;
        let mut sources = 0;
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let (nx, nz) = (x + dx, z + dz);
            let n = self.get(grid, nx, y, nz);
            if n & SOURCE != 0 {
                sources += 1;
            }
            let lvl = if n & SOURCE != 0 { 7 } else { n & LEVEL_MASK };
            if lvl >= 2
                && self.floor_under(grid, nx, y, nz)
                && self.allowed(grid, nx, y, nz, (-dx, -dz))
            {
                best = best.max(lvl - 1);
            }
        }
        if sources >= 2 && self.floor_under(grid, x, y, z) {
            return SOURCE | MAX_LEVEL;
        }
        best.max((old & LEVEL_MASK).saturating_sub(1))
    }

    fn step(&mut self, grid: &Grid) {
        let mut out = self.cells.clone();
        for y in 0..self.n {
            for z in 0..self.n {
                for x in 0..self.n {
                    let i = grid.at(x, y, z).unwrap();
                    let n = self.next(grid, x, y, z);
                    // Solo se materializa lo que difiere del agua generada por el terreno.
                    let generated = if grid.block(x, y, z) == WATER {
                        SOURCE | MAX_LEVEL
                    } else {
                        0
                    };
                    out[i] = if n == generated { 0 } else { n };
                }
            }
        }
        self.cells = out;
    }
}

#[test]
fn el_oraculo_denso_coincide_celda_a_celda_en_terrenos_aleatorios() {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut rnd = move |m: u64| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) % m
    };
    for case in 0..6 {
        let n = 14;
        let mut grid = Grid::new(n);
        grid.floor(0);
        for _ in 0..40 {
            let (x, z) = (rnd(n as u64) as i32, rnd(n as u64) as i32);
            let h = 1 + rnd(3) as i32;
            for y in 1..=h {
                grid.set(x, y, z, STONE);
            }
        }
        for _ in 0..4 {
            let (x, z) = (rnd(n as u64) as i32, rnd(n as u64) as i32);
            grid.set(x, 0, z, AIR);
        }
        let mut sim = WaterSim::new();
        let mut dense = Dense {
            n,
            cells: vec![0; (n * n * n) as usize],
        };
        for _ in 0..2 {
            let (x, y, z) = (
                rnd(n as u64) as i32,
                2 + rnd(5) as i32,
                rnd(n as u64) as i32,
            );
            if is_free(grid.block(x, y, z)) {
                sim.place_source(&grid, x, y, z);
                dense.cells[grid.at(x, y, z).unwrap()] = SOURCE | MAX_LEVEL;
            }
        }
        for step in 0..30 {
            sim.step(&grid);
            dense.step(&grid);
            for y in 0..n {
                for z in 0..n {
                    for x in 0..n {
                        assert_eq!(
                            sim.cell(&grid, x, y, z),
                            dense.get(&grid, x, y, z),
                            "caso {case}, paso {step}, celda ({x},{y},{z})"
                        );
                    }
                }
            }
        }
    }
}

#[test]
#[ignore = "medición: cargo test -p vx-core --release water::tests::coste -- --ignored --nocapture"]
fn coste_de_diez_mil_celdas_activas() {
    // Una balsa de 100×100 de suelo con una fuente en el centro y 10 000 celdas activas a la vez.
    let n = 128;
    let mut grid = Grid::new(n);
    grid.floor(0);
    let mut sim = WaterSim::new();
    for z in 0..100 {
        for x in 0..100 {
            sim.touch(14 + x, 1, 14 + z);
        }
    }
    let start = std::time::Instant::now();
    sim.step(&grid);
    let first = start.elapsed();
    println!(
        "[agua] paso con {} celdas evaluadas: {:.3} ms (cambios {})",
        sim.stats().evaluated,
        first.as_secs_f64() * 1e3,
        sim.stats().changed
    );
    // Frente real: una fuente que se extiende.
    let mut sim = WaterSim::new();
    sim.place_source(&grid, 64, 1, 64);
    let mut worst = 0.0f64;
    for _ in 0..12 {
        let t = std::time::Instant::now();
        sim.step(&grid);
        worst = worst.max(t.elapsed().as_secs_f64() * 1e3);
    }
    println!("[agua] peor paso de un frente en expansión: {worst:.3} ms");
}

// ---------------------------------------------------------------------------
// Equivalencia del BFS de `drop_distance` y de los buffers reutilizables con la versión anterior.
// ---------------------------------------------------------------------------

/// Versión recursiva original de `drop_distance` (DFS sin conjunto de visitados), conservada solo
/// como referencia para comprobar que el BFS iterativo da exactamente el mismo resultado.
fn drop_distance_recursive<T: WaterTerrain>(
    sim: &WaterSim,
    terrain: &T,
    (x, y, z): (i32, i32, i32),
    came_from_dir: usize,
    depth: u8,
) -> u8 {
    if !is_free(terrain.block(x, y, z)) || sim.cell(terrain, x, y, z) & SOURCE != 0 {
        return u8::MAX;
    }
    if !sim.rests_on_floor(terrain, x, y, z) {
        return depth;
    }
    if depth >= SLOPE_RANGE {
        return u8::MAX;
    }
    let mut best = u8::MAX;
    for (index, (dx, dz)) in HORIZONTAL.into_iter().enumerate() {
        if index == opposite_index(came_from_dir) {
            continue;
        }
        best = best.min(drop_distance_recursive(
            sim,
            terrain,
            (x + dx, y, z + dz),
            index,
            depth + 1,
        ));
    }
    best
}

/// Referencia de `slope_mask` construida con la versión recursiva.
fn slope_mask_recursive<T: WaterTerrain>(
    sim: &WaterSim,
    terrain: &T,
    (x, y, z): (i32, i32, i32),
) -> u8 {
    let mut dist = [u8::MAX; 4];
    for (index, (dx, dz)) in HORIZONTAL.into_iter().enumerate() {
        dist[index] = drop_distance_recursive(sim, terrain, (x + dx, y, z + dz), index, 1);
    }
    let best = dist.into_iter().min().unwrap_or(u8::MAX);
    if best == u8::MAX {
        return 0b1111;
    }
    let mut mask = 0u8;
    for (index, d) in dist.into_iter().enumerate() {
        if d == best {
            mask |= 1 << index;
        }
    }
    mask
}

/// Generador congruencial con semilla explícita (nunca `thread_rng`).
fn lcg(seed: u64) -> impl FnMut(u64) -> u64 {
    let mut state = seed;
    move |m: u64| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) % m
    }
}

/// Terreno aleatorio de `n³` con suelo agujereado, pilares, terrazas y varias fuentes.
fn random_scene(seed: u64, n: i32) -> (Grid, WaterSim) {
    let mut rnd = lcg(seed);
    let mut grid = Grid::new(n);
    grid.floor(0);
    for _ in 0..(n * n / 4) {
        let (x, z) = (rnd(n as u64) as i32, rnd(n as u64) as i32);
        let h = 1 + rnd(3) as i32;
        for y in 1..=h {
            grid.set(x, y, z, STONE);
        }
    }
    for _ in 0..(n / 2) {
        let (x, z) = (rnd(n as u64) as i32, rnd(n as u64) as i32);
        grid.set(x, 0, z, AIR);
        if rnd(2) == 0 {
            grid.set((x + 1).min(n - 1), 0, z, AIR);
        }
    }
    let mut sim = WaterSim::with_cap(37);
    for _ in 0..3 {
        let (x, y, z) = (
            rnd(n as u64) as i32,
            1 + rnd(5) as i32,
            rnd(n as u64) as i32,
        );
        sim.place_source(&grid, x, y, z);
    }
    (grid, sim)
}

#[test]
fn el_bfs_de_drop_distance_coincide_con_la_version_recursiva() {
    let n = 18;
    let mut compared = 0u32;
    let mut reachable = 0u32;
    for seed in 0..60u64 {
        let (grid, mut sim) = random_scene(0xA11CE + seed, n);
        // Se compara con distintos estados de agua: el suelo "de agua llena" cambia el resultado.
        for _ in 0..4 {
            for y in 0..8 {
                for z in 0..n {
                    for x in 0..n {
                        let mask = sim.slope_mask(&grid, x, y, z, &mut HashMap::default());
                        assert_eq!(
                            mask,
                            slope_mask_recursive(&sim, &grid, (x, y, z)),
                            "semilla {seed}, celda ({x},{y},{z}): máscara distinta"
                        );
                        for (index, (dx, dz)) in HORIZONTAL.into_iter().enumerate() {
                            let want =
                                drop_distance_recursive(&sim, &grid, (x + dx, y, z + dz), index, 1);
                            assert_eq!(
                                sim.drop_distance(&grid, (x, y, z), index),
                                want,
                                "semilla {seed}, celda ({x},{y},{z}), dirección {index}"
                            );
                            compared += 1;
                            reachable += u32::from(want != u8::MAX);
                        }
                    }
                }
            }
            for _ in 0..3 {
                sim.step(&grid);
            }
        }
    }
    // El oráculo debe ejercitar de verdad el caso con camino y el caso sin él.
    assert!(compared > 100_000, "{compared}");
    assert!(reachable > 1_000 && reachable < compared, "{reachable}");
}

#[test]
fn el_bfs_respeta_el_alcance_y_el_desempate_en_casos_a_mano() {
    // Suelo con un agujero a distancia 3 por +x y otro a 4 por -z: gana +x (menor distancia).
    let mut grid = Grid::new(16);
    grid.floor(0);
    grid.set(11, 0, 8, AIR);
    grid.set(8, 0, 4, AIR);
    let sim = WaterSim::new();
    assert_eq!(sim.drop_distance(&grid, (8, 1, 8), 0), 3);
    assert_eq!(sim.drop_distance(&grid, (8, 1, 8), 3), 4);
    assert_eq!(sim.drop_distance(&grid, (8, 1, 8), 1), u8::MAX);
    assert_eq!(
        sim.slope_mask(&grid, 8, 1, 8, &mut HashMap::default()),
        0b0001
    );
    // A 5 pasos queda fuera del alcance: máscara de las cuatro direcciones.
    let mut far = Grid::new(16);
    far.floor(0);
    far.set(13, 0, 8, AIR);
    assert_eq!(sim.drop_distance(&far, (8, 1, 8), 0), u8::MAX);
    assert_eq!(
        sim.slope_mask(&far, 8, 1, 8, &mut HashMap::default()),
        0b1111
    );
    // Empate a distancia 2 por +x y -x: ambas direcciones en la máscara.
    let mut tie = Grid::new(16);
    tie.floor(0);
    tie.set(10, 0, 8, AIR);
    tie.set(6, 0, 8, AIR);
    assert_eq!(
        sim.slope_mask(&tie, 8, 1, 8, &mut HashMap::default()),
        0b0011
    );
}

/// Escenario con varias roturas de muro y terrazas, para comparar topes y huellas por paso.
fn scene_con_roturas(n: i32) -> (Grid, Vec<(i32, i32, i32)>) {
    let mut grid = Grid::new(n);
    grid.floor(0);
    // Dos terrazas escalonadas.
    for z in 0..n {
        for x in n / 2..n {
            grid.set(x, 1, z, STONE);
            if x >= 3 * n / 4 {
                grid.set(x, 2, z, STONE);
            }
        }
    }
    let breaks = vec![
        (n / 2 - 1, 1, 6),
        (3 * n / 4 - 1, 2, n / 2),
        (n / 3, 1, n - 5),
    ];
    (grid, breaks)
}

#[test]
fn con_tope_de_4096_y_de_32768_se_llega_al_mismo_estado_final() {
    let n = 80;
    let (grid, breaks) = scene_con_roturas(n);
    let run_with = |cap: usize| {
        let mut sim = WaterSim::with_cap(cap);
        // Fuente en cada rotura y un parche grande activo a la vez (> 4 096 celdas) para que el
        // tope más bajo recorte de verdad.
        for &(x, y, z) in &breaks {
            sim.place_source(&grid, x, y, z);
        }
        for z in 8..70 {
            for x in 8..70 {
                sim.touch(x, 1, z);
            }
        }
        let mut max_evaluated = 0;
        let mut steps = 0;
        while sim.is_active() && steps < 3_000 {
            sim.step(&grid);
            max_evaluated = max_evaluated.max(sim.stats().evaluated);
            steps += 1;
        }
        assert!(!sim.is_active(), "tope {cap}: no converge en {steps} pasos");
        (sim.hash(), max_evaluated)
    };
    let (hash_small, max_small) = run_with(FRAME_STEP_CAP);
    let (hash_big, max_big) = run_with(DEFAULT_STEP_CAP);
    assert!(max_small as usize <= FRAME_STEP_CAP);
    assert!(
        max_big as usize > FRAME_STEP_CAP,
        "el escenario debe superar el tope pequeño ({max_big})"
    );
    assert_eq!(hash_small, hash_big, "el tope no cambia el estado final");
    assert_eq!(hash_small, run_with(FRAME_STEP_CAP).0, "determinista");
}

/// Huella de la simulación tras un paso: hash de capas más contadores del paso.
fn step_fingerprint(sim: &WaterSim) -> u64 {
    let s = sim.stats();
    let mut h = sim.hash();
    for v in [s.evaluated, s.changed, s.pending] {
        h = (h ^ u64::from(v)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[test]
fn la_huella_por_paso_es_identica_a_la_de_la_implementacion_anterior() {
    // `EXPECTED_FOLDED` se capturó con la implementación previa a los buffers reutilizables y al
    // BFS (main). Cualquier diferencia en un paso intermedio, con tope pequeño o grande,
    // rompe la igualdad bit a bit.
    let n = 40;
    let (grid, breaks) = scene_con_roturas(n);
    let capture = |cap: usize| -> Vec<u64> {
        let mut sim = WaterSim::with_cap(cap);
        for &(x, y, z) in &breaks {
            sim.place_source(&grid, x, y, z);
        }
        for z in 4..30 {
            for x in 4..30 {
                sim.touch(x, 1, z);
            }
        }
        (0..60)
            .map(|_| {
                sim.step(&grid);
                step_fingerprint(&sim)
            })
            .collect()
    };
    let mut folded = [0u64; 3];
    for (slot, cap) in [64usize, 700, DEFAULT_STEP_CAP].into_iter().enumerate() {
        let fingerprints = capture(cap);
        assert_eq!(fingerprints, capture(cap), "determinista con tope {cap}");
        folded[slot] = fingerprints.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &f| {
            (h ^ f).wrapping_mul(0x0000_0100_0000_01b3)
        });
    }
    println!("HUELLAS {folded:#x?}");
    assert_eq!(folded, EXPECTED_FOLDED);
}

const EXPECTED_FOLDED: [u64; 3] = [0xcfcaf7a8cd8839ae, 0xc8606cc02217df62, 0x5e1e992675e8c84f];

/// Canal de agua fuente de ancho 3 con una caída al otro lado (a 3 celdas de la orilla, cruzando
/// el propio canal) y una orilla sólida: romper la orilla debe meter agua en ella. La búsqueda de
/// caída no puede atravesar las fuentes del canal, o prefiere solo la dirección que ya es agua.
#[test]
fn romper_la_orilla_de_un_canal_de_fuentes_mete_agua_aunque_haya_caida_al_otro_lado() {
    let mut grid = Grid::new(24);
    grid.floor(0);
    for x in 0..24 {
        // Orilla sólida (z=7), canal de fuentes (z=8..=10) y muro (z=11) con una sola abertura.
        grid.set(x, 1, 7, STONE);
        for z in 8..=10 {
            grid.set(x, 1, z, WATER);
        }
        if x != 12 {
            grid.set(x, 1, 11, STONE);
        }
    }
    grid.set(12, 0, 11, AIR);
    let mut sim = WaterSim::new();
    // El canal es fuente y la caída (+z) queda tras él: la búsqueda no la ve cruzando fuentes.
    assert_eq!(sim.cell(&grid, 12, 1, 8) & SOURCE, SOURCE);
    assert_eq!(sim.drop_distance(&grid, (12, 1, 8), 2), u8::MAX);
    // Se rompe la orilla justo junto a una fuente.
    grid.set(12, 1, 7, AIR);
    sim.terrain_changed(&grid, 12, 1, 7);
    run(&mut sim, &grid, 60);
    assert!(
        has_water(sim.cell(&grid, 12, 1, 7)),
        "el agua entra en la celda de orilla rota"
    );
    assert!(!sim.is_active(), "y la simulación se estabiliza");
}

#[test]
fn presence_tracking_registra_solo_transiciones_de_presencia_y_es_opt_in() {
    let mut grid = Grid::new(16);
    grid.floor(0);
    // Por defecto está desactivado y no acumula memoria.
    let mut off = WaterSim::new();
    off.place_source(&grid, 5, 1, 5);
    off.step(&grid);
    assert!(off.take_presence_changes().is_empty());

    // Al activarlo registra `0 -> >0` y `>0 -> 0` ordenados y sin duplicados.
    let mut sim = WaterSim::new();
    sim.enable_presence_tracking();
    sim.place_source(&grid, 5, 1, 5);
    assert_eq!(sim.take_presence_changes(), vec![[5, 1, 5]]);
    assert!(sim.take_presence_changes().is_empty());

    // Al avanzar un paso, el agua llega a los 4 vecinos horizontales.
    sim.step(&grid);
    let wetted = sim.take_presence_changes();
    assert_eq!(wetted, vec![[4, 1, 5], [5, 1, 4], [5, 1, 6], [6, 1, 5]]);

    // Tapar la fuente con piedra apaga `[5, 1, 5]` en el mismo aviso y al drenar registra las
    // salidas `>0 -> 0`.
    grid.set(5, 1, 5, STONE);
    sim.terrain_changed(&grid, 5, 1, 5);
    assert_eq!(sim.take_presence_changes(), vec![[5, 1, 5]]);
    let mut dried = BTreeSet::new();
    for _ in 0..30 {
        sim.step(&grid);
        dried.extend(sim.take_presence_changes());
    }
    for cell in wetted {
        assert!(
            dried.contains(&cell),
            "la celda {cell:?} debe registrar salida al secarse"
        );
    }
}
