//! F8-P5.2: mediciones de cierre de **A4, A6, A7 y R2** del motor de cascada de bloques, más
//! los dos tests de aceptación de **D7** (la regla de gravedad de `--sim-blocks`).
//!
//! A6, R2 y A7 no comprueban nada: miden. Por eso son `#[ignore]` y se ejecutan a mano. **A4 y
//! los dos tests de D7 sí son tests de aceptación** y corren en `cargo test` normal.
//!
//! ```text
//! cargo test -p vx-game --bin vx-game p52 -- --nocapture
//! cargo test --release -p vx-game --bin vx-game p52 -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Qué mide cada banco:
//!
//! * **A6** (`p52_a6_phase_blocks`) — coste de `Phase::Blocks` con el presupuesto lleno:
//!   4.096 entregas y 512 cambios aplicados por tick. Criterio: **p95 < 0,6 ms**. Publica
//!   además el reparto del coste (solo entregas frente a entregas + cambios).
//! * **R2** (`p52_r2_agua`) — coste de `notify_block_water`/`refresh_block_water` cuando
//!   `Phase::Blocks` ensucia 8 secciones distintas en un tick con agua activa, y coste de
//!   `terrain()` por sección con el raster **parcheado** frente al **invalidado**.
//! * **A4** (`p52_a4_cadena_de_200`) — una cadena de 200 cambios pasa por el `Streamer` con
//!   luz incremental: 0 recálculos de columna completa y 0 dobles despachos de malla.
//! * **A7** (`p52_a7_latencia_con_fondo`) — latencia edición → subida del jugador con y sin
//!   cascada de fondo en otras 8 secciones por tick. Criterio: **p95 ≤ 33 ms**.
//! * **D7** (`p52_d7_cadena_de_200_en_terreno_real`) — la cadena de 200 movimientos de la
//!   regla de gravedad sobre el terreno **real** de Paisaje (nada sintético): 4 SAND naturales
//!   caen 50 celdas cada uno en ≤ 25 ticks, sin recálculos de columna completa de luz y sin
//!   dobles despachos de malla.
//! * **D7** (`p52_d7_sin_sim_blocks_imagen_byte_a_byte_identica`) — sin `--sim-blocks` el
//!   motor es inerte y las mallas subidas son byte a byte las de siempre (huellas de P5.4),
//!   con una corrida de control que demuestra que el test **sí** detecta la caída.
//!
//! Los escenarios de A6 y R2 montan un `Simulation` **suelto** (sin hilo) y le dan el tick
//! puro de `vx_core::sim`: así el banco mide exactamente la fase, sin reloj ni canales.
//! A4 y A7 usan el `Streamer` de verdad y le inyectan lo que publica la cascada por
//! `apply_block_delta`, que es la ruta del juego.

use vx_core::boxels::CellParts;
use vx_core::sim::blocks::MAX_UPDATES_PER_TICK;
use vx_core::sim::cascade::{BlockView, CascadeStats, NeighborRule, RuleChange};
use vx_core::sim::{tick as sim_tick, Phase, TickWorld};
use vx_core::{AIR, ROCK, SEC, STONE};

use super::blocks::{BlockCommand, PublishedBlocks};
use super::p5_0_measure as measure;
use super::simulation::{Simulation, SimulationCommand};
use super::*;

/// Muestras medidas de cada banco de `Phase::Blocks` (A6 y R2).
const MUESTRAS: usize = 200;
/// Ticks de calentamiento que no entran en los percentiles (cachés y buffers del motor).
const CALENTAR: usize = 20;
/// Tope de tiempo de pared para asentar en las pruebas (debug: un trabajo de luz de una
/// columna tarda cientos de milisegundos; ver `relight_tests`).
const TOPE_ASENTAR_S: u64 = 240;

// ---------------------------------------------------------------------------------------
// Escenario común: `Simulation` suelto con secciones cargadas
// ---------------------------------------------------------------------------------------

/// Sección de terreno de prueba: piedra en `y == 0` y aire encima.
///
/// Tiene paleta de dos entradas (aire y piedra), así que el raster cacheado se puede
/// **parchear** con `Section::set` (R2) y `terrain()` reconstruye 32³ de verdad cuando se
/// invalida.
fn terreno() -> Arc<Section> {
    Arc::new(Section::from_fn(
        |_x, y, _z| {
            if y == 0 {
                STONE
            } else {
                AIR
            }
        },
    ))
}

/// Terreno del escenario A6: piedra en `y == 31` y aire encima.
///
/// Paleta de dos entradas, así que el raster se puede **parchear** con `Section::set`. Con
/// `Section::uniform(AIR)` (paleta de ancho 0) `Section::set` devuelve siempre `false` y la
/// medida incluía invalidaciones de raster que no son el caso normal.
fn terreno_a6() -> Arc<Section> {
    Arc::new(Section::from_fn(
        |_x, y, _z| {
            if y == 31 {
                STONE
            } else {
                AIR
            }
        },
    ))
}

/// Vacía la cola de la cascada **fuera** del cronómetro.
///
/// El tick deja pendiente la propagación de sus 512 cambios (3.072 vecinos sembrados que ya no
/// caben en el presupuesto de 4.096 entregas). Si se dejaran, la muestra siguiente drenaría una
/// mezcla y no aplicaría exactamente 512 cambios.
fn vaciar_cola(sim: &mut Simulation, tick: u64) {
    loop {
        let output = sim.publish(tick);
        if output.block_updates.0 == 0 {
            break;
        }
        sim.run_phase(Phase::Blocks, tick, &[]);
    }
}

/// `Simulation` con las secciones dadas cargadas con `base`.
///
/// La carga va por `Phase::Inputs` con `BlockCommand::Load`, que es la ruta real del hilo de
/// simulación; no se toca la autoridad por dentro.
fn simulacion(coords: &[Coord3], base: &Arc<Section>) -> Simulation {
    let mut sim = Simulation::new();
    let commands: Vec<SimulationCommand> = coords
        .iter()
        .map(|coord| {
            SimulationCommand::Blocks(BlockCommand::Load {
                coord: *coord,
                base: Arc::clone(base),
                generated: None,
                player: None,
            })
        })
        .collect();
    sim.run_phase(Phase::Inputs, 0, &commands);
    sim
}

/// Corre `muestras` ticks de `Phase::Blocks` con las celdas sembradas y devuelve los ms de
/// cada uno y los contadores del último tick.
///
/// El cronómetro envuelve **solo** la fase: el sembrado y la publicación quedan fuera, que es
/// lo que pide la aceptación (el coste de la fase, no el del tick entero).
fn medir_blocks(
    sim: &mut Simulation,
    cells: &[[i32; 3]],
    depth: u8,
    muestras: usize,
) -> (Vec<f64>, CascadeStats) {
    let mut tiempos = Vec::with_capacity(muestras);
    let mut stats = CascadeStats::default();
    for sample in 0..(CALENTAR + muestras) {
        let tick = sample as u64 + 1;
        sim.run_phase(Phase::Inputs, tick, &[]);
        sim.seed_updates(cells, depth);
        let reloj = Instant::now();
        sim.run_phase(Phase::Blocks, tick, &[]);
        let ms = reloj.elapsed().as_secs_f64() * 1000.0;
        // La publicación va fuera del cronómetro, pero es la única vía pública de leer los
        // contadores del tick (`CascadeStats` viaja en `SimulationOutput`).
        let output = sim.publish(tick);
        stats = output.cascade;
        if sample >= CALENTAR {
            tiempos.push(ms);
        }
    }
    (tiempos, stats)
}

/// Imprime p50/p95/máx de una lista de ms y, si hay criterio, si se cumple.
fn imprimir_tiempos(etiqueta: &str, muestras: &mut [f64], criterio: Option<f64>) {
    muestras.sort_by(f64::total_cmp);
    let p50 = measure::percentil(muestras, 50.0);
    let p95 = measure::percentil(muestras, 95.0);
    let max = muestras.last().copied().unwrap_or(0.0);
    let veredicto = match criterio {
        Some(limite) => format!(
            " | criterio p95 < {limite} ms: {}",
            if p95 < limite { "CUMPLE" } else { "NO CUMPLE" }
        ),
        None => String::new(),
    };
    println!("{etiqueta}: p50 {p50:.3} ms | p95 {p95:.3} ms | máx {max:.3} ms{veredicto}");
}

/// Imprime p50/p95/máx de una lista de µs.
fn imprimir_micros(etiqueta: &str, muestras: &mut [f64]) {
    muestras.sort_by(f64::total_cmp);
    println!(
        "{etiqueta}: p50 {:.2} µs | p95 {:.2} µs | máx {:.2} µs",
        measure::percentil(muestras, 50.0),
        measure::percentil(muestras, 95.0),
        muestras.last().copied().unwrap_or(0.0)
    );
}

// ---------------------------------------------------------------------------------------
// A6: coste de `Phase::Blocks` con 4.096 entregas y 512 cambios por tick
// ---------------------------------------------------------------------------------------

/// Secciones del escenario A6: 8 en fila (el tope `MAX_SECTIONS_PER_TICK`).
fn secciones_a6() -> Vec<Coord3> {
    (0..8).map(|x| [x, 0, 0]).collect()
}

/// Celdas del escenario A6: 4.096 entregas repartidas en las 8 secciones.
///
/// Cada sección aporta 32 × 8 × 2 = 512 celdas; en total 4.096, que es justo el presupuesto
/// de drenado por tick (`MAX_UPDATES_PER_TICK`).
fn celdas_a6() -> Vec<[i32; 3]> {
    let mut cells = Vec::with_capacity(4_096);
    for sx in 0..8i32 {
        for x in 0..SEC as i32 {
            for z in 0..8i32 {
                for y in 0..2i32 {
                    cells.push([sx * SEC as i32 + x, y, z]);
                }
            }
        }
    }
    cells
}

/// Regla de A6: dispara en las celdas con las **tres coordenadas pares** y alterna
/// aire ↔ piedra.
///
/// Son 512 de las 4.096 (1/8) y están **aisladas**: un vecino de cara cambia exactamente una
/// coordenada a impar, así que la propagación no vuelve a sembrar ninguna celda que dispare.
/// Alternar evita resetear la autoridad entre muestras: un `BlockCommand::Bootstrap`
/// destruiría los `Arc<ShapeSection>` de las 8 secciones y cada muestra mediría el coste en
/// frío de realojarlos, no el de la fase.
struct Paridad;

impl NeighborRule for Paridad {
    fn name(&self) -> &'static str {
        "paridad"
    }

    fn evaluate(&self, view: &dyn BlockView, cell: [i32; 3]) -> Option<RuleChange> {
        // La regla lee el mundo (como cualquier regla real).
        let block = view.block(cell)?;
        if !cell.iter().all(|v| v.rem_euclid(2) == 0) {
            return None;
        }
        Some(if block == AIR {
            RuleChange::Set(STONE)
        } else {
            RuleChange::Clear
        })
    }
}

/// Regla de A6 para el control de coste: no dispara nunca.
///
/// Sirve para separar el coste del **camino de entregas** (drenar + comprobar sección +
/// evaluar) del de los **cambios** aplicados a la autoridad.
struct SinCambios;

impl NeighborRule for SinCambios {
    fn name(&self) -> &'static str {
        "sin-cambios"
    }

    fn evaluate(&self, _view: &dyn BlockView, _cell: [i32; 3]) -> Option<RuleChange> {
        None
    }
}

/// A6: coste de `Phase::Blocks` con el presupuesto lleno.
#[test]
#[ignore = "medición: se ejecuta a mano con --ignored --nocapture"]
fn p52_a6_phase_blocks() {
    println!("=== F8-P5.2 · A6: coste de Phase::Blocks con 4.096 entregas y 512 cambios ===");
    let secciones = secciones_a6();
    let cells = celdas_a6();
    let base = terreno_a6();

    // Control: las mismas 4.096 entregas con una regla que no dispara. Es el suelo del
    // camino de entregas; la diferencia con la fila siguiente es lo que cuestan los cambios.
    let mut control = simulacion(&secciones, &base);
    for coord in &secciones {
        calentar_raster(&mut control, *coord);
    }
    control.install_rules(vec![Box::new(SinCambios)]);
    let (mut ms_control, stats_control) = medir_blocks(&mut control, &cells, 1, MUESTRAS);

    let mut sim = simulacion(&secciones, &base);
    for coord in &secciones {
        calentar_raster(&mut sim, *coord);
    }
    sim.install_rules(vec![Box::new(Paridad)]);
    let mut tiempos = Vec::with_capacity(MUESTRAS);
    let mut stats = CascadeStats::default();
    for sample in 0..(CALENTAR + MUESTRAS) {
        let tick = sample as u64 + 1;
        // Fuera del cronómetro: se vacía la cola que dejó la propagación del tick anterior. La
        // regla alterna, así que la autoridad no se toca ni se reconstruye nada.
        vaciar_cola(&mut sim, tick);
        sim.seed_updates(&cells, 1);
        let reloj = Instant::now();
        sim.run_phase(Phase::Blocks, tick, &[]);
        let ms = reloj.elapsed().as_secs_f64() * 1000.0;
        let output = sim.publish(tick);
        stats = output.cascade;
        if sample >= CALENTAR {
            tiempos.push(ms);
        }
    }

    println!(
        "escenario: {} secciones con el raster caliente, {} entregas sembradas a profundidad 1, \
         regla «paridad» (dispara en 512 celdas aisladas alternando aire ↔ piedra)",
        secciones.len(),
        cells.len()
    );
    imprimir_tiempos(
        "A6 solo entregas (la regla no dispara)",
        &mut ms_control,
        None,
    );
    println!(
        "    contadores: drained {} | evaluated {} | changes {}",
        stats_control.drained, stats_control.evaluated, stats_control.changes
    );
    imprimir_tiempos(
        &format!("A6 completo ({MUESTRAS} muestras)"),
        &mut tiempos,
        Some(0.6),
    );
    println!(
        "contadores del tick: drained {} | evaluated {} | changes {} | rules_fired {} | \
         seeded {} | cut_changes {} | cut_sections {} | skipped_unloaded {} | deferred_depth {}",
        stats.drained,
        stats.evaluated,
        stats.changes,
        stats.rules_fired,
        stats.seeded,
        stats.cut_changes,
        stats.cut_sections,
        stats.skipped_unloaded,
        stats.deferred_depth
    );
    assert_eq!(
        stats_control.drained, MAX_UPDATES_PER_TICK,
        "el control drena exactamente el presupuesto"
    );
    assert_eq!(
        stats.drained, MAX_UPDATES_PER_TICK,
        "el tick no drena más que su presupuesto de entregas"
    );
    assert_eq!(stats.changes, 512, "el tick aplica exactamente 512 cambios");
    assert_eq!(stats.cut_changes, 0, "512 cambios caben en el tope");
    assert_eq!(stats.cut_sections, 0, "8 secciones caben en el tope");
}

// ---------------------------------------------------------------------------------------
// R2: coste de `notify_block_water` y del raster parcheado
// ---------------------------------------------------------------------------------------

/// Secciones de R2: 8 secciones distintas, una por columna.
fn secciones_r2() -> Vec<Coord3> {
    (0..8).map(|x| [x, 1, 0]).collect()
}

/// Celdas de R2: una por sección, en el centro local de cada una.
///
/// Están aisladas (un vecino de cara cambia `x`, `y` o `z` y deja de cumplir la
/// condición), así que la propagación no añade cambios: 8 cambios y 8 secciones por tick.
fn celdas_r2() -> Vec<[i32; 3]> {
    (0..8)
        .map(|x| [x * SEC as i32 + 16, SEC as i32 + 16, 16])
        .collect()
}

/// Regla de R2: dispara en la celda central de cada una de las 8 secciones.
struct UnaPorSeccion;

impl NeighborRule for UnaPorSeccion {
    fn name(&self) -> &'static str {
        "una-por-seccion"
    }

    fn evaluate(&self, view: &dyn BlockView, cell: [i32; 3]) -> Option<RuleChange> {
        view.block(cell)?;
        let objetivo =
            cell[1] == SEC as i32 + 16 && cell[2] == 16 && cell[0].rem_euclid(SEC as i32) == 16;
        objetivo.then_some(RuleChange::Set(STONE))
    }
}

/// Deja una edición **parcheable** en la sección y construye su raster.
///
/// `terrain()` solo cachea el raster cuando la sección tiene ediciones (sin ellas devuelve la
/// base y no lo guarda), así que sin este paso la primera llamada tras un cambio reconstruye
/// 32³ aunque el cambio se pudiera parchear. Es el estado caliente del juego.
fn calentar_raster(sim: &mut Simulation, coord: Coord3) {
    let cell = [
        coord[0] * SEC as i32 + 16,
        coord[1] * SEC as i32 + 16,
        coord[2] * SEC as i32 + 16,
    ];
    assert!(
        sim.blocks.set_block_from_simulation(cell, STONE),
        "la sección está cargada"
    );
    let _ = sim.blocks.terrain(coord).expect("sección cargada");
}

/// Monta el escenario de R2 y devuelve la simulación y las celdas que cambia la regla.
///
/// Con `agua` se activa el mundo del agua y se le carga el terreno de las 8 secciones
/// (`EnableWater` + `RefreshWater`), que es lo que hace el streamer al cargar una columna.
fn escenario_r2(agua: bool) -> (Simulation, Vec<[i32; 3]>) {
    let secciones = secciones_r2();
    let base = terreno();
    let mut sim = simulacion(&secciones, &base);
    if agua {
        let mut comandos = vec![SimulationCommand::EnableWater];
        comandos.extend(
            secciones
                .iter()
                .map(|coord| SimulationCommand::RefreshWater(*coord)),
        );
        sim.run_phase(Phase::Inputs, 0, &comandos);
    }
    // El raster se calienta en los dos casos: la única diferencia medida es el agua.
    for coord in &secciones {
        calentar_raster(&mut sim, *coord);
    }
    sim.install_rules(vec![Box::new(UnaPorSeccion)]);
    (sim, celdas_r2())
}

/// Coste de `terrain()` por sección con el raster **parcheado** o **invalidado**.
///
/// Cada sección se usa una sola vez: se calienta su raster, se aplica el cambio medido y se
/// mide la siguiente llamada a `terrain()`. Así el caso invalidado reconstruye 32³ siempre (si
/// se reutilizara la sección, el bloque ajeno entraría en la paleta del raster reconstruido y
/// el parche siguiente ya valdría).
fn coste_terrain(parcheado: bool, muestras: usize) -> Vec<f64> {
    let base = terreno();
    let coords: Vec<Coord3> = (0..muestras as i32).map(|x| [x, 1, 0]).collect();
    let mut sim = simulacion(&coords, &base);
    let mut tiempos = Vec::with_capacity(muestras);
    for coord in &coords {
        calentar_raster(&mut sim, *coord);
        // El cambio medido va en otra celda de la misma sección.
        let cell = [
            coord[0] * SEC as i32 + 8,
            coord[1] * SEC as i32 + 8,
            coord[2] * SEC as i32 + 8,
        ];
        let block = if parcheado {
            // Bloque que ya está en la paleta del terreno: `Section::set` lo parchea.
            STONE
        } else {
            // Bloque que **no** está en la paleta: invalida el raster y reconstruye 32³.
            ROCK
        };
        assert!(
            sim.blocks.set_block_from_simulation(cell, block),
            "la sección está cargada"
        );
        let reloj = Instant::now();
        let section = sim.blocks.terrain(*coord).expect("sección cargada");
        tiempos.push(reloj.elapsed().as_secs_f64() * 1_000_000.0);
        std::hint::black_box(&section);
    }
    tiempos
}

/// R2: coste de `notify_block_water` y del raster parcheado.
#[test]
#[ignore = "medición: se ejecuta a mano con --ignored --nocapture"]
fn p52_r2_agua() {
    println!("=== F8-P5.2 · R2: notify_block_water y raster parcheado ===");
    let (mut con_agua, cells) = escenario_r2(true);
    let (mut sin_agua, _) = escenario_r2(false);

    let (mut ms_con, stats_con) = medir_blocks(&mut con_agua, &cells, 1, MUESTRAS);
    let (mut ms_sin, stats_sin) = medir_blocks(&mut sin_agua, &cells, 1, MUESTRAS);
    assert_eq!(stats_con.changes, 8, "8 cambios por tick con agua");
    assert_eq!(stats_sin.changes, 8, "8 cambios por tick sin agua");

    println!(
        "escenario: 8 secciones distintas sucias por tick (una celda por sección), agua activa \
         con el terreno de las 8 cargado"
    );
    imprimir_tiempos("(a) Phase::Blocks con agua activa", &mut ms_con, None);
    imprimir_tiempos("(b) Phase::Blocks sin agua", &mut ms_sin, None);
    // Diferencia por pares: las dos corridas hacen el mismo trabajo salvo el aviso al agua.
    let mut diferencia: Vec<f64> = ms_con
        .iter()
        .zip(ms_sin.iter())
        .map(|(con, sin)| (con - sin).max(0.0))
        .collect();
    imprimir_tiempos(
        "(c) coste de notify_block_water (a - b)",
        &mut diferencia,
        None,
    );

    println!();
    let mut parcheado = coste_terrain(true, 100);
    let mut invalidado = coste_terrain(false, 100);
    imprimir_micros("terrain() con el raster parcheado ", &mut parcheado);
    imprimir_micros("terrain() con el raster invalidado", &mut invalidado);
    let medio_parcheado = parcheado.iter().sum::<f64>() / parcheado.len() as f64;
    let medio_invalidado = invalidado.iter().sum::<f64>() / invalidado.len() as f64;
    let ahorro = medio_invalidado - medio_parcheado;
    println!(
        "ahorro por sección: {ahorro:.2} µs ({:.2} %); 8 secciones por tick: {:.3} ms frente a \
         {:.3} ms",
        if medio_invalidado > 0.0 {
            ahorro / medio_invalidado * 100.0
        } else {
            0.0
        },
        medio_parcheado * 8.0 / 1000.0,
        medio_invalidado * 8.0 / 1000.0
    );
}

// ---------------------------------------------------------------------------------------
// A4: la cadena de 200 cambios pasa por el `Streamer` con luz incremental
// ---------------------------------------------------------------------------------------

/// Radio de streaming del escenario A4 (el objetivo se genera 2 anillos más allá).
const RADIO_A4: i32 = 1;
/// Anillos de columnas del escenario A4: cuadrado de 5×5 = 25 columnas.
///
/// No se cargan las 29 columnas del objetivo: la generación está congelada (todas tienen
/// identidad), así que las que faltan no se piden nunca. Hacen falta **dos** anillos (el
/// cuadrado, no el disco): la luz de una columna necesita el 3×3 de columnas entero a su
/// alrededor, así que las 9 columnas del 3×3 de la cadena solo se calculan si existe el 5×5.
const ANILLOS_A4: i32 = 2;
/// Celdas de la cadena de A4.
const CADENA: i32 = 200;
/// Celda donde arranca la cadena: justo encima del pedestal de piedra.
const ARRANQUE: [i32; 3] = [16, 4, 16];

/// Secciones de una columna del escenario A4.
///
/// La columna central lleva un pedestal de piedra de 4 bloques y un techo de piedra en
/// `y = 4 + CADENA`: la cadena de cristalización sube 200 celdas (de `y = 4` a
/// `y = 203`) y se para sola. El resto es aire, así que las secciones son triviales hasta
/// que la cadena las cruza (y entonces se mallan de verdad).
fn columna_a4() -> Vec<Arc<Section>> {
    (0..WorldKind::Scenic.sections_high())
        .map(|sy| {
            let base = sy * SEC as i32;
            Arc::new(Section::from_fn(|x, y, z| {
                let world_y = base + y as i32;
                let central = x == 16 && z == 16;
                if central && (world_y < 4 || world_y == 4 + CADENA) {
                    STONE
                } else {
                    AIR
                }
            }))
        })
        .collect()
}

/// Regla de A4: cristalización. Una celda de aire con piedra justo debajo se vuelve piedra.
///
/// Es monótona y avanza una celda por salto de profundidad: la cadena de 200 celdas se
/// asienta en ⌈200/16⌉ = 13 ticks.
struct Cristaliza;

impl NeighborRule for Cristaliza {
    fn name(&self) -> &'static str {
        "cristaliza"
    }

    fn evaluate(&self, view: &dyn BlockView, cell: [i32; 3]) -> Option<RuleChange> {
        if view.block(cell)? != AIR {
            return None;
        }
        let below = [cell[0], cell[1] - 1, cell[2]];
        (view.block(below)? == STONE).then_some(RuleChange::Set(STONE))
    }
}

/// Corre frames hasta que no queda luz ni malla en vuelo.
///
/// La luz incremental solo se puede usar si **ninguna** columna de la ventana tiene un trabajo
/// pendiente o en vuelo (`relight_column_clean`); si no, el motor cae al recálculo de
/// columnas. El juego tiene 3 frames por tick de 20 Hz, así que asentar entre ticks es lo que
/// hace el juego de verdad; sin asentar, el banco mediría una carrera y no el criterio.
fn asentar_luz(s: &mut Streamer, backend: &mut measure::BackendMedida, cam: [f32; 3]) -> usize {
    let inicio = Instant::now();
    let mut frames = 0usize;
    let mut sin_progreso = 0usize;
    loop {
        let antes = (s.stats.jobs_done, backend.subidas.len());
        s.update(backend, cam, 12, 48);
        frames += 1;
        // No se exige `light_pending` vacío: las columnas del borde del área cargada nunca
        // reúnen su 3×3 de vecinas y se quedan esperando para siempre (es lo normal en el
        // streaming). Lo que importa es que no haya luz **en vuelo** ni ediciones pendientes.
        let quieto = s.light_inflight.is_empty()
            && s.relight_sky.is_empty()
            && s.relight_block.is_empty()
            && !s.relight_inflight
            && s.mesh_inflight.is_empty()
            && s.jobs.inflight() == 0;
        if quieto {
            return frames;
        }
        if antes == (s.stats.jobs_done, backend.subidas.len()) {
            sin_progreso += 1;
            // 20 000 frames sin que termine ni un trabajo: en debug un solo trabajo de luz
            // tarda cientos de milisegundos (y más con la máquina cargada), así que un tope
            // corto daría falsos positivos. Un atasco de verdad no progresa nunca.
            assert!(
                sin_progreso < 20_000,
                "el streamer está atascado: 20000 frames sin progreso ({frames} frames)"
            );
        } else {
            sin_progreso = 0;
        }
        assert!(
            inicio.elapsed() < Duration::from_secs(TOPE_ASENTAR_S),
            "la luz no se asentó en {TOPE_ASENTAR_S} s ({frames} frames)"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Monta el `Streamer` y el `Simulation` de A4 con las mismas secciones.
fn escenario_a4() -> (Streamer, measure::BackendMedida, Simulation) {
    let kind = WorldKind::Scenic;
    let cam = measure::camara(0);
    let mut backend = measure::BackendMedida::nuevo();
    let mut s = Streamer::new_lit(2, kind, measure::SEED, RADIO_A4);
    s.set_stream_budget(Some(Duration::from_millis(measure::PRESUPUESTO_MS)));
    let huecos = s.max_inflight();
    s.set_result_slack(huecos * 2);
    s.set_mesh_reserve((huecos / 3).max(1));
    measure::congelar_generacion(&mut s, &mut backend, cam);

    // Columnas propias (aire con pedestal y techo), no las del generador: el escenario tiene
    // que ser determinista y caber en 8 secciones de alto.
    let secciones = columna_a4();
    let centro = s.center_col;
    let mut columnas: Vec<Coord2> = Vec::new();
    for dz in -ANILLOS_A4..=ANILLOS_A4 {
        for dx in -ANILLOS_A4..=ANILLOS_A4 {
            columnas.push([centro[0] + dx, centro[1] + dz]);
        }
    }
    columnas.sort_unstable();
    for col in &columnas {
        let version = s.versions[col];
        assert!(
            s.apply_result(
                &mut backend,
                JobResult::ColumnGenerated {
                    col: *col,
                    version,
                    sections: secciones.clone(),
                    elapsed_us: 0,
                }
            ),
            "la columna {col:?} se aplica"
        );
    }
    // El hilo de simulación del streamer no participa: la cascada la lleva el `Simulation` de
    // prueba y lo que publica entra por `apply_block_delta`, que es la ruta del juego.
    s.sim = None;
    asentar_luz(&mut s, &mut backend, cam);

    // La autoridad de la simulación carga las mismas secciones.
    let mut coords = Vec::with_capacity(columnas.len() * secciones.len());
    for col in &columnas {
        for sy in 0..kind.sections_high() {
            coords.push([col[0], kind.sy_min() + sy, col[1]]);
        }
    }
    let mut sim = Simulation::new();
    let commands: Vec<SimulationCommand> = coords
        .iter()
        .map(|coord| {
            let sy = (coord[1] - kind.sy_min()) as usize;
            SimulationCommand::Blocks(BlockCommand::Load {
                coord: *coord,
                base: Arc::clone(&secciones[sy]),
                generated: None,
                player: None,
            })
        })
        .collect();
    sim.run_phase(Phase::Inputs, 0, &commands);
    sim.install_rules(vec![Box::new(Cristaliza)]);
    sim.seed_updates(&[ARRANQUE], 0);
    (s, backend, sim)
}

/// A4: la cadena de 200 cambios pasa por el `Streamer` sin recálculos de columna ni dobles
/// despachos de malla.
#[test]
fn p52_a4_cadena_de_200() {
    let (mut s, mut backend, mut sim) = escenario_a4();
    let cam = measure::camara(0);
    let mut ticks = 0u64;
    let mut cambios = 0usize;
    let mut frames = 0usize;
    let mut max_cambios_por_tick = 0usize;
    for tick in 0..40u64 {
        let output = sim_tick(&mut sim, tick, &[]);
        let stats = output.cascade;
        assert!(
            stats.changes <= super::relight::RELIGHT_MAX_CELLS,
            "un tick no puede cambiar más de RELIGHT_MAX_CELLS celdas: {}",
            stats.changes
        );
        max_cambios_por_tick = max_cambios_por_tick.max(stats.changes);
        cambios += stats.changes;
        if stats.changes > 0 {
            ticks += 1;
        }
        let pendientes = output.block_updates.0;
        s.apply_block_delta(output.blocks);
        frames += asentar_luz(&mut s, &mut backend, cam);
        if pendientes == 0 && stats.changes == 0 {
            break;
        }
    }

    let relight = s.relight_stats();
    let mesh = s.mesh_stats();
    println!(
        "A4: {cambios} cambios en {ticks} ticks (máx {max_cambios_por_tick} por tick), {frames} \
         frames de asentamiento"
    );
    println!(
        "A4 luz: {} trabajos, {} aceptados, {} descartados, {} recálculos de columna completa \
         ({} celdas), {} secciones de luz cambiadas, {} µs de worker",
        relight.jobs,
        relight.applied,
        relight.stale,
        relight.fallbacks,
        relight.fallback_cells,
        relight.sections_changed,
        relight.worker_us
    );
    println!(
        "A4 malla: {} despachos, {} dobles en el mismo frame, {} muestras de latencia",
        mesh.totals.iter().sum::<u64>(),
        mesh.duplicates,
        mesh.latency_samples
    );

    assert_eq!(cambios, CADENA as usize, "la cadena aplica 200 cambios");
    assert_eq!(relight.fallbacks, 0, "ningún recálculo de columna completa");
    assert!(
        relight.jobs > 0 && relight.applied > 0,
        "la luz incremental se usó de verdad ({} trabajos, {} aceptados)",
        relight.jobs,
        relight.applied
    );
    assert_eq!(mesh.duplicates, 0, "ningún doble despacho de malla");
}

// ---------------------------------------------------------------------------------------
// A7: latencia edición → subida con cascada de fondo
// ---------------------------------------------------------------------------------------

/// Dónde caen las 8 secciones de fondo de A7 respecto a la columna editada.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fondo {
    /// Sin cambios de fondo: la referencia.
    Ninguno,
    /// Otras 8 secciones, a 3–4 columnas de la editada. Fuera de `relight_hold` (radio 2
    /// secciones alrededor de cada celda con luz pendiente), así que la malla de la edición no
    /// queda retenida por la luz de fondo.
    Lejos,
    /// **Estrés**: las mismas 8 secciones, pero adyacentes (1–2 columnas). Aquí la luz del fondo
    /// cae dentro de `relight_hold` de la edición y comparten trabajos de relight, que es el
    /// riesgo R3 que este banco documenta. No lleva asertos: se imprime y se deja constancia.
    Pegado,
}

/// Secciones de fondo de A7, ancladas a la columna de la cámara para que sigan cargadas
/// mientras la cámara avanza. Cuatro columnas × dos secciones = 8 secciones.
fn secciones_fondo(col: Coord2, fondo: Fondo) -> Vec<Coord3> {
    let desplazamientos: [(i32, i32); 4] = match fondo {
        Fondo::Ninguno => return Vec::new(),
        Fondo::Lejos => [(-3, -2), (-3, -1), (-2, -3), (-1, -3)],
        Fondo::Pegado => [(-2, -2), (-2, -1), (-1, -2), (-1, -1)],
    };
    let mut out = Vec::with_capacity(8);
    for (dx, dz) in desplazamientos {
        for sy in [0, 1] {
            out.push([col[0] + dx, sy, col[1] + dz]);
        }
    }
    out
}

/// Aplica un delta de fondo: una celda por sección, con **origen simulación**.
///
/// Se construye el `PublishedBlocks` tal cual lo publica la cascada (mismo formato y mismo
/// origen: las celdas van en `sim_cells`), para medir el coste del camino del hilo principal
/// sin depender de qué reglas tenga instaladas el hilo de simulación. El valor alterna
/// aire ↔ roca, que es el caso que **sí** mueve la luz de la columna.
fn fondo_delta(s: &mut Streamer, cells: &[[i32; 3]], tick: u64, poner: bool) {
    if cells.is_empty() {
        return;
    }
    let mut delta = PublishedBlocks::default();
    for &cell in cells {
        delta
            .cells
            .insert(cell, poner.then(|| CellParts::from_block(ROCK)));
        delta.sim_cells.insert(cell);
    }
    delta.stats.tick = tick;
    s.apply_block_delta(delta);
}

/// Una corrida de A7: 30 ediciones con la cámara en movimiento y, según `fondo`, 8 cambios
/// de la simulación cada 3 frames (un tick de 20 Hz con 60 FPS de render).
///
/// Devuelve los frames de latencia por sección marcada, los ms de pared de cada edición y
/// cuántas ediciones no llegaron a subir.
fn latencia_a7(fondo: Fondo) -> (Vec<f64>, Vec<f64>, usize) {
    let kind = WorldKind::Plain;
    let cam0 = measure::camara(1);
    let mut backend = measure::BackendMedida::nuevo();
    let mut s = Streamer::new_lit(2, kind, measure::SEED, 2);
    s.set_stream_budget(Some(Duration::from_millis(measure::PRESUPUESTO_MS)));
    let huecos = s.max_inflight();
    s.set_result_slack(huecos * 2);
    s.set_mesh_reserve((huecos / 3).max(1));
    measure::congelar_generacion(&mut s, &mut backend, cam0);
    measure::cargar_todas(&mut s, &mut backend, kind);
    measure::asentar(&mut s, &mut backend, cam0);

    let mut frames_muestras: Vec<f64> = Vec::new();
    let mut ms_muestras: Vec<f64> = Vec::new();
    let mut sin_subir = 0usize;
    for edit in 0..30i32 {
        let camera = [16.0 + edit as f32 * 8.0, 48.0, 16.0];
        let col = [
            (camera[0] as i32).div_euclid(SEC as i32),
            (camera[2] as i32).div_euclid(SEC as i32),
        ];
        let section: Coord3 = [col[0], 1, col[1]];
        let base = if edit % 2 == 0 { [16; 3] } else { [0; 3] };
        let shift = (edit / 2) % 4 * 2;
        let cell = measure::celda_aire(&s, section, [base[0] + shift, base[1], base[2] + shift]);
        let origin = measure::origen(section, cell);
        s.erase_shape(origin, &measure::forma()).expect("borrar");
        measure::asentar(&mut s, &mut backend, camera);

        // Celdas de fondo: una por sección, en el rincón o pegadas a la edición.
        let celdas_fondo: Vec<[i32; 3]> = secciones_fondo(col, fondo)
            .into_iter()
            .map(|coord| {
                let local = measure::celda_aire(&s, coord, [16, 16, 16]);
                [
                    coord[0] * SEC as i32 + local[0],
                    coord[1] * SEC as i32 + local[1],
                    coord[2] * SEC as i32 + local[2],
                ]
            })
            .collect();

        let subidas_antes = backend.subidas.len();
        let frame_edicion = backend.frame;
        let reloj = Instant::now();
        s.place_shape(origin, &measure::forma(), vx_core::ROCK)
            .expect("editar");
        let targets = measure::marcadas_por(&s, s.edit_serial);
        let mut primera: BTreeMap<Coord3, u64> = BTreeMap::new();
        let mut subido = false;
        for frame in 1..=120u64 {
            // Un tick de simulación cada 3 frames (20 Hz de tick, 60 FPS de render).
            if fondo != Fondo::Ninguno && frame % 3 == 0 {
                let poner = (frame / 3) % 2 == 1;
                fondo_delta(&mut s, &celdas_fondo, frame, poner);
            }
            let mut moving = camera;
            moving[2] += frame as f32 * 0.1;
            measure::paso(&mut s, &mut backend, moving);
            for &(frame_subida, coord) in &backend.subidas[subidas_antes..] {
                if targets.contains(&coord) {
                    primera.entry(coord).or_insert(frame_subida);
                }
            }
            if primera.len() == targets.len() {
                frames_muestras.extend(
                    primera
                        .values()
                        .map(|&frame_subida| frame_subida.saturating_sub(frame_edicion) as f64),
                );
                ms_muestras.push(reloj.elapsed().as_secs_f64() * 1000.0);
                subido = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if !subido {
            sin_subir += 1;
        }
        s.erase_shape(origin, &measure::forma()).expect("restaurar");
        measure::asentar(&mut s, &mut backend, camera);
    }
    let relight = s.relight_stats();
    let mesh = s.mesh_stats();
    println!(
        "  (luz {} trabajos, {} aceptados, {} fallbacks; malla {} despachos, {} dobles)",
        relight.jobs,
        relight.applied,
        relight.fallbacks,
        mesh.totals.iter().sum::<u64>(),
        mesh.duplicates
    );
    (frames_muestras, ms_muestras, sin_subir)
}

/// Imprime una fila de A7: frames, ms y ediciones sin subir.
fn fila_a7(etiqueta: &str, frames: &mut [f64], ms: &mut [f64], sin_subir: usize) {
    frames.sort_by(f64::total_cmp);
    ms.sort_by(f64::total_cmp);
    println!(
        "{etiqueta}: n = {} secciones | frames p50 {:.0} p95 {:.0} | ms p50 {:.3} p95 {:.3} máx \
         {:.3} | ediciones sin subir {sin_subir}",
        frames.len(),
        measure::percentil(frames, 50.0),
        measure::percentil(frames, 95.0),
        measure::percentil(ms, 50.0),
        measure::percentil(ms, 95.0),
        ms.last().copied().unwrap_or(0.0)
    );
}

/// A7: la cascada de fondo no degrada la latencia edición → subida del jugador.
///
/// Tres filas: la referencia sin fondo, el caso de aceptación (fondo en otras 8 secciones, a
/// 3–4 columnas) y el **estrés** con el fondo pegado a la edición, que es el riesgo R3 y se
/// publica sin asertos.
#[test]
#[ignore = "medición: se ejecuta a mano con --ignored --nocapture"]
fn p52_a7_latencia_con_fondo() {
    println!("=== F8-P5.2 · A7: latencia edición → subida con y sin cascada de fondo ===");
    println!(
        "escenario: 30 ediciones con la cámara en movimiento (8 bloques por edición), \
         presupuesto {} ms, 12 despachos y 48 resultados por frame, 8 secciones de fondo por \
         tick (20 Hz)",
        measure::PRESUPUESTO_MS
    );

    let (mut frames, mut ms, sin_subir) = latencia_a7(Fondo::Ninguno);
    fila_a7("sin fondo", &mut frames, &mut ms, sin_subir);
    assert_eq!(sin_subir, 0, "todas las ediciones suben sin fondo");
    assert!(
        measure::percentil(&ms, 95.0) <= 33.0,
        "criterio A7 sin fondo: p95 ≤ 33 ms"
    );

    let (mut frames, mut ms, sin_subir) = latencia_a7(Fondo::Lejos);
    fila_a7(
        "fondo en otras 8 secciones (a 3-4 columnas)",
        &mut frames,
        &mut ms,
        sin_subir,
    );
    assert_eq!(sin_subir, 0, "todas las ediciones suben con el fondo lejos");
    assert!(
        measure::percentil(&ms, 95.0) <= 33.0,
        "criterio A7 con el fondo lejos: p95 ≤ 33 ms"
    );

    // Estrés: sin asserts. Es el riesgo R3 (el fondo se come la prioridad de la edición y
    // retiene su malla esperando la luz) y se deja constancia del número, no se «arregla».
    let (mut frames, mut ms, sin_subir) = latencia_a7(Fondo::Pegado);
    fila_a7(
        "estrés: fondo adyacente (1-2 columnas)",
        &mut frames,
        &mut ms,
        sin_subir,
    );
}

// ---------------------------------------------------------------------------------------
// D7: la regla de gravedad (`--sim-blocks`) sobre el terreno real de Paisaje
// ---------------------------------------------------------------------------------------
//
// Los dos tests de esta sección son de **aceptación** (sin `#[ignore]`): el mundo no se
// fabrica con `Section::from_fn`, se genera con `vx_core::gen::generate_column` en
// `WorldKind::Scenic` y la cadena entra por la ruta del juego (edición del jugador +
// `Simulation` de verdad, deltas por `apply_block_delta`).

/// Radio de streaming del escenario D7 (el objetivo se genera 2 anillos más allá).
const RADIO_D7: i32 = 1;
/// Anillos de columnas cargadas: cuadrado de 5×5 = 25 columnas.
///
/// Es el mínimo que pide la ruta iluminada: la luz de una columna solo se propaga si existe su
/// 3×3 entero, así que las 9 columnas del 3×3 de la cadena necesitan el 5×5. Sin él la luz de
/// D7 no estaría calculada y el motor caería al recálculo de columnas enteras.
const ANILLOS_D7: i32 = 2;
/// Celdas que cae cada bloque con gravedad de la cadena.
const CAIDA_D7: i32 = 50;
/// Bloques con gravedad de la cadena: 2 + 2 SAND naturales de dos columnas contiguas.
const BLOQUES_D7: usize = 4;
/// Movimientos de la cadena (criterio del dueño): 4 bloques × 50 celdas.
const MOVIMIENTOS_D7: usize = BLOQUES_D7 * CAIDA_D7 as usize;
/// Ticks máximos en los que la cadena tiene que asentarse (criterio del dueño).
const TOPE_TICKS_D7: u64 = 25;
/// Tope del bucle de ticks: los 25 del criterio y margen para ver que ya no hay cambios.
const MAX_TICKS_D7: u64 = 60;
/// Anillos de columnas que recorre la búsqueda determinista del perfil de orilla.
const ANILLOS_BUSQUEDA_D7: i32 = 6;

/// Bloque de una columna generada, en coordenadas locales de la columna y de bloque de mundo.
fn bloque_columna<T: std::borrow::Borrow<Section>>(
    secciones: &[T],
    lx: i32,
    lz: i32,
    y: i32,
) -> vx_core::BlockId {
    let sy = y.div_euclid(SEC as i32);
    let ly = y.rem_euclid(SEC as i32);
    if sy < 0 {
        return AIR;
    }
    secciones.get(sy as usize).map_or(AIR, |section| {
        let section: &Section = section.borrow();
        section.get(lx as usize, ly as usize, lz as usize)
    })
}

/// Bloque sólido más alto de una columna de bloque, o `-1` si no hay ninguno.
fn solido_mas_alto(secciones: &[Section], lx: i32, lz: i32, alto: i32) -> i32 {
    (0..=alto)
        .rev()
        .find(|&y| vx_core::boxels::is_solid(bloque_columna(secciones, lx, lz, y)))
        .unwrap_or(-1)
}

/// Perfil de orilla sumergida que necesita D7.
struct PerfilD7 {
    /// Bloque sólido más alto del fondo sumergido (el SAND de arriba).
    g: i32,
    /// Coordenadas de mundo `(x, z)` de las dos columnas del pozo, en orden fijo.
    columnas: [[i32; 2]; 2],
}

/// ¿La celda local `(lx, lz)` sirve para el pozo de D7? Devuelve su bloque sólido más alto.
///
/// Todo sale de `generate_column`; no hay nada sintético. Perfil exigido:
///
/// * **orilla sumergida**: 2 SAND naturales (`top = SAND, soil = SAND, soil_depth = 2`) en
///   `y = g-1..=g` con agua encima. El generador solo apila SAND cerca del agua y **nunca**
///   deja cuatro en una columna: en la costa son 3 (`soil_depth = 3`) y bajo el mar 2. Por eso
///   la cadena de cuatro bloques usa **dos** columnas contiguas del mismo fondo.
/// * **soporte de roca** en `g-2`: si fuera un bloque con gravedad sería un quinto fallador y
///   la cuenta de 200 dejaría de ser 4 × 50.
/// * **columna sólida** (ni aire ni agua) desde una celda por debajo del fondo del pozo hasta el
///   soporte, para que el pozo no se cruce con el mar ni con un hueco del generador.
fn perfil_valido(secciones: &[Section], lx: i32, lz: i32, alto: i32) -> Option<i32> {
    let g = solido_mas_alto(secciones, lx, lz, alto);
    let fondo = g - 1 - CAIDA_D7;
    if fondo < 1 {
        return None;
    }
    let bloque = |y: i32| bloque_columna(secciones, lx, lz, y);
    if bloque(g) != vx_core::SAND || bloque(g - 1) != vx_core::SAND {
        return None;
    }
    if bloque(g + 1) != vx_core::WATER || vx_core::sim::is_gravity_block(bloque(g - 2)) {
        return None;
    }
    let solida = (fondo - 1..=g - 3).all(|y| {
        let b = bloque(y);
        b != AIR && b != vx_core::WATER
    });
    solida.then_some(g)
}

/// Busca de forma **determinista** el perfil de D7: anillos crecientes alrededor de `[0, 0]`,
/// columnas ordenadas y celdas en orden fijo; se queda con el primer par contiguo que cumple.
///
/// El par va en `x` y se mantiene dentro de la columna de streaming (local `4..=27`), así que
/// su pozo, su luz y su malla caen siempre en las mismas secciones y en la misma columna.
fn buscar_perfil_d7() -> PerfilD7 {
    let kind = WorldKind::Scenic;
    let alto = kind.max_y();
    for anillo in 0..=ANILLOS_BUSQUEDA_D7 {
        let mut columnas: Vec<Coord2> = Vec::new();
        for dz in -anillo..=anillo {
            for dx in -anillo..=anillo {
                if dx.abs().max(dz.abs()) == anillo {
                    columnas.push([dx, dz]);
                }
            }
        }
        columnas.sort_unstable();
        for col in columnas {
            let secciones = vx_core::gen::generate_column(kind, col[0], col[1], measure::SEED);
            for lz in 4..SEC as i32 - 4 {
                for lx in 4..SEC as i32 - 5 {
                    let Some(g) = perfil_valido(&secciones, lx, lz, alto) else {
                        continue;
                    };
                    if perfil_valido(&secciones, lx + 1, lz, alto) != Some(g) {
                        continue;
                    }
                    let x0 = col[0] * SEC as i32 + lx;
                    let z0 = col[1] * SEC as i32 + lz;
                    return PerfilD7 {
                        g,
                        columnas: [[x0, z0], [x0 + 1, z0]],
                    };
                }
            }
        }
    }
    panic!(
        "no hay orilla sumergida con el perfil de D7 en {ANILLOS_BUSQUEDA_D7} anillos alrededor \
         de [0, 0]"
    );
}

/// Escenario D7: `Streamer` iluminado con terreno real, espejo de imagen de P5.4 y la
/// `Simulation` que lleva la autoridad y la cascada.
struct EscenarioD7 {
    s: Streamer,
    backend: p54_image::ImageBackend,
    sim: Simulation,
    /// Bloque sólido más alto de las dos columnas del pozo (el SAND de arriba).
    g: i32,
    /// Primera celda del pozo: donde se posa el SAND de abajo tras la caída.
    fondo: i32,
    /// Cámara del escenario: el centro de la columna de streaming de la cadena.
    cam: [f32; 3],
    /// Celdas de roca que se vacían para abrir el pozo, en orden fijo.
    pozo: Vec<[i32; 3]>,
    /// Fila de soporte que se rompe en el tick de disparo (una celda por columna).
    soportes: [[i32; 3]; 2],
    /// Bloques con gravedad naturales (2 SAND por columna), en orden fijo.
    arena: [[i32; 3]; 4],
    /// Dónde acaba cada bloque de `arena` tras caer `CAIDA_D7` celdas (mismo índice).
    suelo: [[i32; 3]; 4],
}

/// Bloque que enseña el espejo del jugador del streamer en una celda.
///
/// Es la misma regla que `BlockAuthority::block_at`: un override de aire (`CellParts` sin
/// piezas) es aire; un override de bloque completo, ese bloque; sin override, el terreno base.
fn bloque_en_espejo(s: &Streamer, cell: [i32; 3]) -> Option<vx_core::BlockId> {
    let coord = cell.map(|v| v.div_euclid(SEC as i32));
    let local = cell.map(|v| v.rem_euclid(SEC as i32) as usize);
    let base = s.loaded.get(&coord)?.get(local[0], local[1], local[2]);
    let Some(parts) = s.edits.player_cell(cell) else {
        return Some(base);
    };
    Some(match parts.pieces() {
        [] => AIR,
        [pieza] if pieza.bounds.min() == [0; 3] && pieza.bounds.max() == [16; 3] => pieza.block,
        _ => base,
    })
}

/// Fija el objetivo de generación sin despachar nada y da identidad a todas sus columnas.
///
/// Es `measure::congelar_generacion`, pero con el backend de imagen de P5.4 (que no expone su
/// `BackendMedida` interno). Así ninguna columna del objetivo se pide al pool: la generación
/// del escenario la inyecta el propio banco con `generate_column`.
fn congelar_generacion_d7(s: &mut Streamer, backend: &mut p54_image::ImageBackend, cam: [f32; 3]) {
    s.update(backend, cam, 0, 0);
    let mut columnas: Vec<Coord2> = s.target.iter().copied().collect();
    // Orden estable: la identidad de cada columna no depende del orden del `HashSet`.
    columnas.sort_unstable();
    for (indice, col) in columnas.into_iter().enumerate() {
        s.versions.insert(col, indice as u64 + 1);
    }
}

/// Corre frames hasta que no queda luz ni malla en vuelo.
///
/// Es `asentar_luz` (ver A4), pero para el backend de imagen de P5.4. Exige además las colas
/// de luz **incremental** vacías: el criterio de D7 es `relight.fallbacks == 0`, y aplicar un
/// delta con un trabajo de relight en vuelo lo descartaría por no vigente.
fn asentar_d7(s: &mut Streamer, backend: &mut p54_image::ImageBackend, cam: [f32; 3]) -> usize {
    let inicio = Instant::now();
    let mut frames = 0usize;
    let mut quietos = 0usize;
    let mut sin_progreso = 0usize;
    loop {
        let antes = (
            s.stats.jobs_done,
            backend.uploads.len(),
            s.mesh_inflight.len(),
            s.light_inflight.len(),
        );
        s.update(backend, cam, 12, 48);
        frames += 1;
        let quieto = s.light_inflight.is_empty()
            && s.relight_sky.is_empty()
            && s.relight_block.is_empty()
            && !s.relight_inflight
            && s.mesh_inflight.is_empty()
            && s.jobs.inflight() == 0;
        let ahora = (
            s.stats.jobs_done,
            backend.uploads.len(),
            s.mesh_inflight.len(),
            s.light_inflight.len(),
        );
        // Hacen falta **varios** frames seguidos sin nada en vuelo: si se devuelve en el primero
        // que coincide, el banco puede fotografiar la escena entre dos despachos y comparar dos
        // corridas que se asentaron en momentos distintos (así se colaba el fallo de la imagen).
        if quieto && antes == ahora {
            quietos += 1;
            if quietos >= 4 {
                return frames;
            }
        } else {
            quietos = 0;
        }
        if antes == ahora {
            sin_progreso += 1;
            assert!(
                sin_progreso < 20_000,
                "el streamer está atascado: 20000 frames sin progreso ({frames} frames)"
            );
        } else {
            sin_progreso = 0;
        }
        assert!(
            inicio.elapsed() < Duration::from_secs(TOPE_ASENTAR_S),
            "la luz no se asentó en {TOPE_ASENTAR_S} s ({frames} frames)"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Fuerza un **re-mallado completo** de las secciones cargadas y vuelve a asentar.
///
/// La malla de una sección depende de sus vecinas y del orden en que el pool termina los
/// trabajos, así que dos corridas idénticas pueden acabar con una sección mallada en momentos
/// distintos. Para comparar imagen byte a byte no basta con «está asentado»: hay que volver a
/// mallar **desde el estado final** todas las secciones y comparar esa foto, no la historia de
/// despachos del pool.
fn remallar_todo_d7(s: &mut Streamer, backend: &mut p54_image::ImageBackend, cam: [f32; 3]) {
    let mut coords: Vec<Coord3> = s.loaded.keys().copied().collect();
    coords.sort_unstable();
    for coord in coords {
        s.forget_remesh(coord);
        s.queue_mesh(coord);
    }
    asentar_d7(s, backend, cam);
}

/// Monta el escenario D7 sobre el terreno real de Paisaje.
///
/// Carga las 25 columnas del 5×5 con `generate_column` (misma ruta que `update`), asienta luz
/// y malla y monta la `Simulation` con **las mismas** secciones y coordenadas. El hilo de
/// simulación del streamer se apaga: la cascada la lleva el `Simulation` del banco y lo que
/// publica entra por `apply_block_delta`, que es la ruta del juego.
fn escenario_d7() -> EscenarioD7 {
    let kind = WorldKind::Scenic;
    let perfil = buscar_perfil_d7();
    let g = perfil.g;
    let fondo = g - 1 - CAIDA_D7;
    assert!(
        fondo >= 1,
        "el pozo de D7 no cabe en el mundo: fondo y={fondo}"
    );
    let col: Coord2 = [
        perfil.columnas[0][0].div_euclid(SEC as i32),
        perfil.columnas[0][1].div_euclid(SEC as i32),
    ];
    for &[x, z] in &perfil.columnas {
        assert_eq!(
            [x.div_euclid(SEC as i32), z.div_euclid(SEC as i32)],
            col,
            "las dos columnas del pozo caen en la misma columna de streaming"
        );
    }
    let cam = [
        col[0] as f32 * SEC as f32 + 16.0,
        48.0,
        col[1] as f32 * SEC as f32 + 16.0,
    ];

    let mut backend = p54_image::backend();
    let mut s = Streamer::new_lit(2, kind, measure::SEED, RADIO_D7);
    s.set_stream_budget(Some(Duration::from_millis(measure::PRESUPUESTO_MS)));
    let huecos = s.max_inflight();
    s.set_result_slack(huecos * 2);
    s.set_mesh_reserve((huecos / 3).max(1));
    congelar_generacion_d7(&mut s, &mut backend, cam);

    let centro = s.center_col;
    let mut columnas: Vec<Coord2> = Vec::new();
    for dz in -ANILLOS_D7..=ANILLOS_D7 {
        for dx in -ANILLOS_D7..=ANILLOS_D7 {
            columnas.push([centro[0] + dx, centro[1] + dz]);
        }
    }
    columnas.sort_unstable();
    let mut generadas: BTreeMap<Coord2, Vec<Arc<Section>>> = BTreeMap::new();
    for &column in &columnas {
        assert!(
            s.target.contains(&column),
            "la columna {column:?} está en el objetivo de generación"
        );
        let version = s.versions[&column];
        let secciones: Vec<Arc<Section>> =
            vx_core::gen::generate_column(kind, column[0], column[1], measure::SEED)
                .into_iter()
                .map(Arc::new)
                .collect();
        assert!(
            s.apply_result(
                &mut backend,
                JobResult::ColumnGenerated {
                    col: column,
                    version,
                    sections: secciones.clone(),
                    elapsed_us: 0,
                }
            ),
            "la columna {column:?} se aplica"
        );
        generadas.insert(column, secciones);
    }
    // El hilo de simulación del streamer no participa (ver la cabecera de la sección).
    s.sim = None;
    asentar_d7(&mut s, &mut backend, cam);

    // Perfil comprobado sobre las secciones **ya cargadas**: si el generador cambiara, D7 falla
    // aquí con un mensaje claro en vez de con un número de la cascada raro.
    let cargada = &generadas[&col];
    for &[x, z] in &perfil.columnas {
        let (lx, lz) = (x.rem_euclid(SEC as i32), z.rem_euclid(SEC as i32));
        assert_eq!(
            bloque_columna(cargada, lx, lz, g),
            vx_core::SAND,
            "el SAND de arriba de la columna ({x}, {z})"
        );
        assert_eq!(
            bloque_columna(cargada, lx, lz, g - 1),
            vx_core::SAND,
            "el segundo SAND natural de la columna ({x}, {z})"
        );
        assert_eq!(
            bloque_columna(cargada, lx, lz, g + 1),
            vx_core::WATER,
            "la columna ({x}, {z}) es orilla sumergida (agua encima)"
        );
        assert!(
            !vx_core::sim::is_gravity_block(bloque_columna(cargada, lx, lz, g - 2)),
            "el soporte de la columna ({x}, {z}) no es un bloque con gravedad"
        );
    }

    // La autoridad de la simulación carga exactamente las mismas secciones.
    let mut sim = Simulation::new();
    let mut comandos = Vec::with_capacity(columnas.len() * kind.sections_high() as usize);
    for column in &columnas {
        let secciones = &generadas[column];
        assert_eq!(
            secciones.len(),
            kind.sections_high() as usize,
            "alto de la columna {column:?}"
        );
        for sy in kind.sy_min()..=kind.sy_max() {
            let indice = (sy - kind.sy_min()) as usize;
            comandos.push(SimulationCommand::Blocks(BlockCommand::Load {
                coord: [column[0], sy, column[1]],
                base: Arc::clone(&secciones[indice]),
                generated: None,
                player: None,
            }));
        }
    }
    sim.run_phase(Phase::Inputs, 0, &comandos);

    let mut pozo = Vec::with_capacity(2 * CAIDA_D7 as usize);
    for &[x, z] in &perfil.columnas {
        for y in fondo..=(g - 3) {
            pozo.push([x, y, z]);
        }
    }
    let mut arena = [[0i32; 3]; BLOQUES_D7];
    let mut suelo = [[0i32; 3]; BLOQUES_D7];
    for (indice, &[x, z]) in perfil.columnas.iter().enumerate() {
        arena[indice * 2] = [x, g - 1, z];
        arena[indice * 2 + 1] = [x, g, z];
        suelo[indice * 2] = [x, fondo, z];
        suelo[indice * 2 + 1] = [x, fondo + 1, z];
    }
    EscenarioD7 {
        s,
        backend,
        sim,
        g,
        fondo,
        cam,
        pozo,
        soportes: [
            [perfil.columnas[0][0], g - 2, perfil.columnas[0][1]],
            [perfil.columnas[1][0], g - 2, perfil.columnas[1][1]],
        ],
        arena,
        suelo,
    }
}

impl EscenarioD7 {
    /// Activa los bloques reactivos en la autoridad: es el comando que manda el juego con
    /// `--sim-blocks` e instala la regla `Gravity`. Sin él la tabla de reglas está vacía y el
    /// motor es inerte.
    fn activar_sim_blocks(&mut self) {
        self.sim
            .run_phase(Phase::Inputs, 0, &[SimulationCommand::EnableSimBlocks]);
    }

    /// Un frame de asentamiento (luz y malla) con la cámara fija del escenario.
    fn asentar(&mut self) -> usize {
        asentar_d7(&mut self.s, &mut self.backend, self.cam)
    }

    /// Aplica al espejo del streamer el delta pendiente de la autoridad.
    fn publicar(&mut self) {
        let delta = self.sim.publish(0).blocks;
        self.s.apply_block_delta(delta);
    }

    /// Abre el pozo en la autoridad y lo publica al espejo del streamer.
    ///
    /// Va **antes** del disparo: deja el soporte de `g-2` como única sujeción de los cuatro
    /// SAND. Se escribe por la ruta de la autoridad (`set_block_from_simulation`), que es la
    /// que usa la cascada, y no se siembra nada, así que la caída no empieza hasta el disparo.
    fn abrir_pozo(&mut self) {
        for &cell in &self.pozo {
            assert!(
                self.sim
                    .blocks
                    .set_block_from_simulation(cell, vx_core::AIR),
                "la autoridad abre el pozo en {cell:?}"
            );
        }
        self.publicar();
        self.asentar();
    }

    /// Rompe el soporte **en el streamer**, por la ruta del jugador (`erase_shape`).
    fn romper_soporte_en_el_streamer(&mut self) {
        for &cell in &self.soportes {
            self.s
                .erase_shape(measure::origen_mundo(cell), &measure::bloque())
                .expect("romper el soporte por la ruta del jugador");
        }
    }

    /// Rompe el soporte **en la autoridad** y siembra la cascada.
    ///
    /// Equivale a lo que hace `Simulation::apply` al aceptar una edición: escribe la celda en
    /// la autoridad y encola **solo** esa celda con profundidad cero (los seis vecinos los
    /// evalúa `Phase::Blocks` al procesarla).
    fn romper_soporte_en_la_simulacion(&mut self) {
        for &cell in &self.soportes {
            assert!(
                self.sim
                    .blocks
                    .set_block_from_simulation(cell, vx_core::AIR),
                "la autoridad rompe el soporte en {cell:?}"
            );
        }
        let soportes = self.soportes;
        self.sim.seed_updates(&soportes, 0);
    }

    /// Las dos rutas a la vez, en el mismo tick de disparo.
    fn romper_soporte(&mut self) {
        self.romper_soporte_en_el_streamer();
        self.romper_soporte_en_la_simulacion();
    }
}

/// D7: la cadena de 200 movimientos de gravedad sobre el terreno real de Paisaje.
///
/// Cuatro bloques con gravedad **naturales** (2 + 2 SAND de dos columnas contiguas de la orilla
/// sumergida) caen 50 celdas cada uno en un pozo abierto bajo el mar: 200 movimientos, 400
/// celdas cambiadas, en ≤ 25 ticks, sin recálculos de columna completa de luz y sin dobles
/// despachos de malla.
#[test]
fn p52_d7_cadena_de_200_en_terreno_real() {
    let mut esc = escenario_d7();
    println!(
        "D7 escenario: {:?} | g={} | fondo y={} | pozo de {} celdas | {} bloques × {} celdas | \
         cámara {:?}",
        WorldKind::Scenic,
        esc.g,
        esc.fondo,
        esc.pozo.len(),
        BLOQUES_D7,
        CAIDA_D7,
        esc.cam
    );
    esc.activar_sim_blocks();
    esc.abrir_pozo();
    esc.romper_soporte();

    let mut total = CascadeStats::default();
    let mut ticks = 0u64;
    let mut frames = 0usize;
    let mut max_por_tick = 0usize;
    for tick in 0..MAX_TICKS_D7 {
        let output = sim_tick(&mut esc.sim, tick, &[]);
        let stats = output.cascade;
        total.accumulate(stats);
        max_por_tick = max_por_tick.max(stats.changes);
        let pendientes = output.block_updates.0;
        esc.s.apply_block_delta(output.blocks);
        frames += esc.asentar();
        if stats.changes > 0 {
            ticks += 1;
        }
        if pendientes == 0 && stats.changes == 0 {
            break;
        }
    }

    let relight = esc.s.relight_stats();
    let mesh = esc.s.mesh_stats();
    println!(
        "D7 cadena: {} movimientos y {} celdas cambiadas en {ticks} ticks (máx {max_por_tick} \
         celdas por tick), {frames} frames de asentamiento",
        total.rules_fired, total.changes
    );
    println!(
        "D7 luz: {} trabajos, {} aceptados, {} descartados, {} recálculos de columna completa \
         ({} celdas), {} secciones de luz cambiadas, {} µs de worker",
        relight.jobs,
        relight.applied,
        relight.stale,
        relight.fallbacks,
        relight.fallback_cells,
        relight.sections_changed,
        relight.worker_us
    );
    println!(
        "D7 malla: {} despachos, {} dobles en el mismo frame, {} muestras de latencia",
        mesh.totals.iter().sum::<u64>(),
        mesh.duplicates,
        mesh.latency_samples
    );

    assert_eq!(
        total.rules_fired, MOVIMIENTOS_D7,
        "la cadena son {MOVIMIENTOS_D7} movimientos ({} bloques × {CAIDA_D7} celdas)",
        BLOQUES_D7
    );
    assert_eq!(
        total.changes,
        MOVIMIENTOS_D7 * 2,
        "cada Move toca dos celdas (origen y destino)"
    );
    assert!(
        ticks <= TOPE_TICKS_D7,
        "la cadena se asienta en ≤ {TOPE_TICKS_D7} ticks (tardó {ticks})"
    );
    assert!(
        total.deferred_depth > 0,
        "la cadena pasa del tope de 16 saltos de profundidad por tick (si no, no habría nada \
         diferido)"
    );
    assert_eq!(relight.fallbacks, 0, "ningún recálculo de columna completa");
    assert!(
        relight.jobs > 0 && relight.applied > 0,
        "la luz incremental se usó de verdad ({} trabajos, {} aceptados)",
        relight.jobs,
        relight.applied
    );
    assert_eq!(mesh.duplicates, 0, "ningún doble despacho de malla");

    // --- Estado final: ni evaporado ni duplicado, y el streamer ve lo mismo que la autoridad ---
    for (indice, &cell) in esc.arena.iter().enumerate() {
        assert_eq!(
            esc.sim.blocks.block_at(cell),
            Some(vx_core::AIR),
            "la celda de arena {indice} {cell:?} queda vacía en la autoridad"
        );
        assert_eq!(
            bloque_en_espejo(&esc.s, cell),
            Some(vx_core::AIR),
            "la celda de arena {indice} {cell:?} queda vacía en el espejo del streamer"
        );
    }
    for &cell in esc.pozo.iter().filter(|cell| cell[1] > esc.fondo + 1) {
        assert_eq!(
            esc.sim.blocks.block_at(cell),
            Some(vx_core::AIR),
            "el pozo queda abierto en la autoridad en {cell:?}"
        );
        assert_eq!(
            bloque_en_espejo(&esc.s, cell),
            Some(vx_core::AIR),
            "el pozo queda abierto en el espejo del streamer en {cell:?}"
        );
    }
    for (indice, &cell) in esc.soportes.iter().enumerate() {
        assert_eq!(
            esc.sim.blocks.block_at(cell),
            Some(vx_core::AIR),
            "el soporte {indice} {cell:?} queda en aire"
        );
        assert_eq!(
            bloque_en_espejo(&esc.s, cell),
            Some(vx_core::AIR),
            "el soporte {indice} {cell:?} queda en aire en el espejo"
        );
    }
    for (indice, &cell) in esc.suelo.iter().enumerate() {
        assert_eq!(
            esc.sim.blocks.block_at(cell),
            Some(vx_core::SAND),
            "el SAND {indice} acaba en el fondo, en {cell:?} (autoridad)"
        );
        assert_eq!(
            bloque_en_espejo(&esc.s, cell),
            Some(vx_core::SAND),
            "el SAND {indice} acaba en el fondo, en {cell:?} (espejo del streamer)"
        );
    }
    // La columna no gana ni pierde arena: exactamente los cuatro SAND entre el fondo del pozo y
    // la superficie del fondo marino, contando las dos columnas del pozo.
    let columnas_pozo = [
        [esc.arena[0][0], esc.arena[0][2]],
        [esc.arena[2][0], esc.arena[2][2]],
    ];
    let mut arena_final = 0usize;
    for [x, z] in columnas_pozo {
        for y in esc.fondo..=esc.g {
            if esc.sim.blocks.block_at([x, y, z]) == Some(vx_core::SAND) {
                arena_final += 1;
            }
        }
    }
    assert_eq!(
        arena_final, BLOQUES_D7,
        "el pozo conserva exactamente los {BLOQUES_D7} SAND (ni evaporados ni duplicados)"
    );
    println!(
        "D7 estado final: 4 SAND en el fondo del pozo (y {}..={}), pozo y soportes en aire, \
         autoridad y espejo coinciden",
        esc.fondo,
        esc.fondo + 1
    );
}

/// D7: sin `--sim-blocks` el motor de cascada es inerte y las mallas subidas son **byte a
/// byte** las de siempre.
///
/// Tres corridas del mismo escenario real (mismo terreno, misma edición):
///
/// * **A** — referencia: la edición del jugador por `erase_shape` y ninguna cascada.
/// * **B** — la carga y la edición pasan por el `Simulation` por defecto: la tabla de reglas
///   está vacía, `changes` y `rules_fired` son 0 y lo único que llega al streamer es el delta
///   de la autoridad. Las huellas de malla tienen que ser **idénticas** a A.
/// * **C** — control de sensibilidad: lo mismo con `EnableSimBlocks`. La arena cae y la imagen
///   cambia, así que el test **sí** detecta una caída.
///
/// Las huellas (quads + FNV-1a de vértices e índices por sección) solo se rellenan con
/// `capture: true`, que es justo lo que pone `p54_image::backend()` para los bancos nuevos.
#[test]
fn p52_d7_sin_sim_blocks_imagen_byte_a_byte_identica() {
    // Corrida A: referencia sin cascada. La edición entra solo por el hilo principal.
    let mut a = escenario_d7();
    a.romper_soporte_en_el_streamer();
    a.asentar();
    remallar_todo_d7(&mut a.s, &mut a.backend, a.cam);
    let terreno_a = a.backend.terrain.clone();

    // Corrida B: la misma edición por el Simulation por defecto (sin EnableSimBlocks).
    let mut b = escenario_d7();
    b.romper_soporte_en_la_simulacion();
    let output = sim_tick(&mut b.sim, 0, &[]);
    assert_eq!(
        output.cascade.changes, 0,
        "sin --sim-blocks la cascada no cambia ninguna celda"
    );
    assert_eq!(
        output.cascade.rules_fired, 0,
        "sin --sim-blocks la tabla de reglas está vacía y ninguna regla dispara"
    );
    b.s.apply_block_delta(output.blocks);
    b.asentar();
    remallar_todo_d7(&mut b.s, &mut b.backend, b.cam);
    assert_eq!(
        b.backend.terrain, terreno_a,
        "sin --sim-blocks las mallas subidas son byte a byte las mismas que sin la cascada"
    );
    for (indice, &cell) in b.arena.iter().enumerate() {
        assert_eq!(
            b.sim.blocks.block_at(cell),
            Some(vx_core::SAND),
            "la arena natural {indice} sigue en {cell:?}: el motor inerte no ha movido nada"
        );
    }
    println!(
        "D7 sin --sim-blocks: {} secciones con huella, {} subidas | motor inerte (0 cambios, 0 \
         reglas) | mallas idénticas a la referencia",
        terreno_a.len(),
        b.backend.uploads.len()
    );

    // Corrida C: control de sensibilidad. Con --sim-blocks la arena cae y la imagen cambia.
    let mut c = escenario_d7();
    c.activar_sim_blocks();
    c.romper_soporte_en_la_simulacion();
    let mut caidos = CascadeStats::default();
    for tick in 0..MAX_TICKS_D7 {
        let output = sim_tick(&mut c.sim, tick, &[]);
        caidos.accumulate(output.cascade);
        let pendientes = output.block_updates.0;
        c.s.apply_block_delta(output.blocks);
        c.asentar();
        if pendientes == 0 && output.cascade.changes == 0 {
            break;
        }
    }
    assert_eq!(
        caidos.rules_fired, BLOQUES_D7,
        "con --sim-blocks caen los {BLOQUES_D7} bloques con gravedad"
    );
    assert_eq!(
        caidos.changes,
        BLOQUES_D7 * 2,
        "cada bloque cae una celda: {BLOQUES_D7} movimientos y {} celdas",
        BLOQUES_D7 * 2
    );
    remallar_todo_d7(&mut c.s, &mut c.backend, c.cam);
    assert_ne!(
        c.backend.terrain, terreno_a,
        "con --sim-blocks la imagen cambia: el test es sensible a la caída"
    );
    println!(
        "D7 con --sim-blocks: {} movimientos y {} celdas caídas | imagen distinta de la \
         referencia (el test detecta la caída)",
        caidos.rules_fired, caidos.changes
    );
}
