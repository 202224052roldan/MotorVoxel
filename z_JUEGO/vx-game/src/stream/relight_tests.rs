//! F8-P5.3: marcado con frontera y luz incremental en el streamer real.
//!
//! * **Marcado**: una edición interior marca una sola sección; la del borde, solo las vecinas
//!   que toca. Una edición que no cambia ni el coste ni la emisión no deja luz pendiente.
//! * **Exactitud**: tras una secuencia de ediciones aleatorias (semilla fija), **toda** la luz
//!   guardada es idéntica, byte a byte, al recálculo completo de cada columna con la misma
//!   función que ejecuta el worker. Se comprueba después de cada edición.
//!
//! El mundo se congela como en `p5_0_measure`: la generación se inyecta por la ruta real y lo
//! único en vuelo es malla y luz.

use std::collections::{BTreeMap, BTreeSet};

use vx_core::block_light::EmissionTable;
use vx_core::boxels::Shape;
use vx_core::gen::WorldKind;
use vx_core::light::LightSection;
use vx_core::sky;
use vx_core::SEC;

use super::p5_0_measure::{
    bloque, camara, cargar_todas, congelar_generacion, forma, origen, origen_mundo, paso,
    primera_solida, BackendMedida, PRESUPUESTO_MS, SEED,
};
use super::*;

/// Corre frames hasta que no queda nada en vuelo ni progresa nada durante tres frames.
///
/// A diferencia de la medición (que corre en release y acota por frames), las pruebas corren en
/// debug, donde un trabajo de luz tarda cientos de milisegundos: el tope es de tiempo.
fn asentar(s: &mut Streamer, backend: &mut BackendMedida, cam: [f32; 3]) -> usize {
    let limite = Instant::now() + std::time::Duration::from_secs(240);
    let mut quietos = 0usize;
    let mut frames = 0usize;
    while Instant::now() < limite {
        let antes = (
            s.stats.jobs_done,
            backend.subidas.len(),
            s.mesh_inflight.len(),
            s.light_inflight.len(),
        );
        backend.frame += 1;
        s.update(backend, cam, 12, 48);
        frames += 1;
        let sin_vuelo = s.mesh_inflight.is_empty()
            && s.light_inflight.is_empty()
            && !s.relight_inflight
            && s.jobs.inflight() == 0;
        let ahora = (
            s.stats.jobs_done,
            backend.subidas.len(),
            s.mesh_inflight.len(),
            s.light_inflight.len(),
        );
        if sin_vuelo && antes == ahora {
            quietos += 1;
            if quietos >= 3 {
                return frames;
            }
        } else {
            quietos = 0;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("el streamer no se asentó en 240 s");
}

struct Banco {
    s: Streamer,
    backend: BackendMedida,
    cam: [f32; 3],
}

impl Banco {
    fn nuevo(
        kind: WorldKind,
        radio: i32,
        ventana: Option<i32>,
        emisores: Option<EmissionTable>,
        cam: [f32; 3],
    ) -> Self {
        let mut s = match emisores {
            Some(table) => Streamer::new_lit_with_emissions(2, kind, SEED, radio, table),
            None => Streamer::new_lit(2, kind, SEED, radio),
        }
        .with_incremental_edits();
        if let Some(ventana) = ventana {
            s = s.with_vertical_window(ventana);
        }
        s.set_stream_budget(Some(std::time::Duration::from_millis(PRESUPUESTO_MS)));
        let mut backend = BackendMedida::nuevo();
        congelar_generacion(&mut s, &mut backend, cam);
        cargar_todas(&mut s, &mut backend, kind);
        asentar(&mut s, &mut backend, cam);
        Self { s, backend, cam }
    }

    fn asentar(&mut self) -> usize {
        asentar(&mut self.s, &mut self.backend, self.cam)
    }
}

/// Luz de las columnas pedidas con la propagación completa (la función del worker), sobre la
/// geometría **actual**, para la banda que el streamer tiene guardada. En paralelo.
fn oraculo(s: &Streamer, columnas: &BTreeSet<Coord2>) -> BTreeMap<Coord3, LightSection> {
    let mut trabajos = Vec::new();
    for &col in columnas {
        let Some(banda) = s.light_band.get(&col).copied() else {
            continue;
        };
        let volumen = s.volume_of_core(banda);
        let work = s
            .sky_work_for(col, banda, volumen)
            .expect("entrada de luz completa");
        trabajos.push((col, banda, volumen, work));
    }
    let mut salida = BTreeMap::new();
    std::thread::scope(|scope| {
        let hilos: Vec<_> = trabajos
            .into_iter()
            .map(|(col, banda, volumen, mut work)| {
                scope.spawn(move || {
                    if let Some(band) = &work.band {
                        work.source
                            .set_entry(Arc::new(sky::entry_plane(&band.above)))
                            .expect("plano de entrada");
                    }
                    let luz = match &work.emissions {
                        Some(table) => vx_core::block_light::propagate(&work.source, table),
                        None => sky::propagate(&work.source),
                    }
                    .expect("propagación");
                    (col, banda, volumen, luz)
                })
            })
            .collect();
        for hilo in hilos {
            let (col, banda, volumen, luz) = hilo.join().expect("hilo del oráculo");
            for sy in banda.0..=banda.1 {
                salida.insert(
                    [col[0], sy, col[1]],
                    luz.sections[(sy - volumen.0) as usize].clone(),
                );
            }
        }
    });
    salida
}

/// Compara **toda** la luz guardada con el oráculo; devuelve la primera diferencia.
fn diferencia(s: &Streamer, verdad: &BTreeMap<Coord3, LightSection>) -> Option<String> {
    if s.light.len() != verdad.len() {
        return Some(format!(
            "secciones de luz guardadas {} y de referencia {}",
            s.light.len(),
            verdad.len()
        ));
    }
    for (coord, esperada) in verdad {
        let Some(guardada) = s.light.snapshot(*coord) else {
            return Some(format!("falta la sección {coord:?}"));
        };
        if guardada.light() != esperada {
            let idx = guardada
                .light()
                .as_bytes()
                .iter()
                .zip(esperada.as_bytes())
                .position(|(a, b)| a != b)
                .unwrap_or(0);
            return Some(format!(
                "sección {coord:?}, celda local ({}, {}, {}): incremental {:#04x}, completa \
                 {:#04x}",
                idx & 31,
                idx >> 10,
                (idx >> 5) & 31,
                guardada.light().as_bytes()[idx],
                esperada.as_bytes()[idx]
            ));
        }
    }
    None
}

/// Columnas cuyo núcleo queda a ≤ 15 celdas (en horizontal) de la celda: las únicas cuya luz
/// puede haber cambiado por una edición en ella.
fn columnas_alcanzadas(s: &Streamer, celda: [i32; 3]) -> BTreeSet<Coord2> {
    let mut out = BTreeSet::new();
    for cx in (celda[0] - 15).div_euclid(32)..=(celda[0] + 15).div_euclid(32) {
        for cz in (celda[2] - 15).div_euclid(32)..=(celda[2] + 15).div_euclid(32) {
            if s.loaded_cols.contains(&[cx, cz]) {
                out.insert([cx, cz]);
            }
        }
    }
    out
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 11) % n
    }

    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + self.below((hi - lo + 1) as u64) as i32
    }
}

/// ¿La celda de mundo es sólida (terreno más ediciones)?
fn es_solida(s: &Streamer, cell: [i32; 3]) -> bool {
    let sec = cell.map(|v| v.div_euclid(SEC as i32));
    let local: [usize; 3] = std::array::from_fn(|axis| cell[axis].rem_euclid(SEC as i32) as usize);
    s.loaded.get(&sec).is_some_and(|section| {
        let base = section.get(local[0], local[1], local[2]);
        s.edits.sample(cell, [0, 0, 0], base) != vx_core::AIR
    })
}

/// Una edición aleatoria sobre la celda: coloca o quita según lo que haya.
fn editar(s: &mut Streamer, rng: &mut Rng, cell: [i32; 3], emisores: bool) -> bool {
    let origen = origen_mundo(cell);
    let pieza = |offset: [i64; 3]| -> [i64; 3] { std::array::from_fn(|i| origen[i] + offset[i]) };
    let solida = es_solida(s, cell);
    let tipo = rng.below(10);
    let resultado = if solida {
        match tipo {
            0..=5 => s.erase_shape(origen, &bloque()),
            // Tallar una esquina: la celda sigue opaca.
            6..=7 => s.erase_shape(origen, &Shape::rectangular([4; 3]).expect("forma")),
            // Quitar la mitad de arriba.
            _ => s.erase_shape(
                pieza([0, 8, 0]),
                &Shape::rectangular([16, 8, 16]).expect("forma"),
            ),
        }
    } else {
        match tipo {
            0..=3 => s.place_shape(origen, &bloque(), vx_core::STONE),
            // Una pieza fina: filtra como las hojas.
            4..=5 => s.place_shape(
                pieza([4, 0, 4]),
                &Shape::rectangular([4, 16, 4]).expect("forma"),
                vx_core::WOOD,
            ),
            6 if emisores => s.place_shape(origen, &bloque(), vx_core::GOLD_ORE),
            7 if emisores => s.place_shape(
                pieza([6, 6, 6]),
                &Shape::rectangular([4; 3]).expect("forma"),
                vx_core::GOLD_ORE,
            ),
            // Una losa: opaca por proyección.
            8 => s.place_shape(
                origen,
                &Shape::rectangular([16, 4, 16]).expect("forma"),
                vx_core::DIRT,
            ),
            _ => s.place_shape(
                pieza([2, 2, 2]),
                &Shape::rectangular([4; 3]).expect("forma"),
                vx_core::ROCK,
            ),
        }
    };
    resultado.is_ok()
}

fn emisores() -> EmissionTable {
    EmissionTable::new([(vx_core::GOLD_ORE, 14)]).expect("tabla")
}

struct Resumen {
    ediciones: usize,
    stats: RelightStats,
}

/// Aplica `n` ediciones aleatorias y comprueba la luz completa tras cada una.
fn recorrer(
    banco: &mut Banco,
    semilla: u64,
    n: usize,
    region: ([i32; 2], [i32; 2], [i32; 2]),
    con_emisores: bool,
    pozo: Option<[i32; 3]>,
) -> Resumen {
    let mut rng = Rng(semilla);
    let todas: BTreeSet<Coord2> = banco.s.loaded_cols.iter().copied().collect();
    let mut verdad = oraculo(&banco.s, &todas);
    if let Some(error) = diferencia(&banco.s, &verdad) {
        panic!("punto de partida: {error}");
    }
    let mut hechas = 0usize;
    let mut intentos = 0usize;
    while hechas < n {
        intentos += 1;
        assert!(intentos < n * 4, "demasiadas ediciones rechazadas");
        let (rx, ry, rz) = region;
        let cell = [
            rng.range(rx[0], rx[1]),
            rng.range(ry[0], ry[1]),
            rng.range(rz[0], rz[1]),
        ];
        let mut tocadas = vec![cell];
        // Una de cada diez abre o tapa el pozo de cielo (varias celdas seguidas).
        if let (Some(base), 0) = (pozo, rng.below(10)) {
            let abrir = rng.below(2) == 0;
            for y in (base[1] - 24..=base[1]).rev() {
                let c = [base[0], y, base[2]];
                tocadas.push(c);
                if abrir {
                    banco
                        .s
                        .erase_shape(origen_mundo(c), &bloque())
                        .expect("abrir pozo");
                } else if y == base[1] {
                    let _ = banco
                        .s
                        .place_shape(origen_mundo(c), &bloque(), vx_core::STONE);
                }
            }
            hechas += 1;
        } else if editar(&mut banco.s, &mut rng, cell, con_emisores) {
            hechas += 1;
        } else {
            continue;
        }
        banco.asentar();
        assert_eq!(
            banco.s.relight_pending(),
            (0, 0),
            "edición {hechas}: no debe quedar luz pendiente tras asentar"
        );
        let mut columnas = BTreeSet::new();
        for c in &tocadas {
            columnas.extend(columnas_alcanzadas(&banco.s, *c));
        }
        verdad.extend(oraculo(&banco.s, &columnas));
        if let Some(error) = diferencia(&banco.s, &verdad) {
            panic!("edición {hechas} en {cell:?}: {error}");
        }
    }
    // Control final con el oráculo de todo el mundo recalculado de cero.
    let completo = oraculo(&banco.s, &todas);
    if let Some(error) = diferencia(&banco.s, &completo) {
        panic!("control final: {error}");
    }
    Resumen {
        ediciones: hechas,
        stats: banco.s.relight_stats(),
    }
}

#[test]
fn luz_incremental_exacta_en_mundo_plano_200_ediciones() {
    let kind = WorldKind::Plain;
    let mut banco = Banco::nuevo(kind, 1, None, Some(emisores()), camara(1));
    let resumen = recorrer(
        &mut banco,
        0x5EED_5301,
        200,
        ([-20, 52], [20, 70], [-20, 52]),
        true,
        None,
    );
    let stats = resumen.stats;
    println!(
        "plano: {} ediciones | trabajos {} aceptados {} descartados {} | recálculos de \
         columnas {} ({} celdas) | secciones cambiadas {}",
        resumen.ediciones,
        stats.jobs,
        stats.applied,
        stats.stale,
        stats.fallbacks,
        stats.fallback_cells,
        stats.sections_changed
    );
    assert!(resumen.ediciones >= 200);
    assert!(
        stats.applied >= 50,
        "la ruta incremental debe llevar la mayoría de las ediciones con luz: {stats:?}"
    );
    assert!(
        stats.fallback_cells * 4 <= stats.cells,
        "el recálculo de columnas debe ser la excepción: {stats:?}"
    );
}

#[test]
fn luz_incremental_exacta_en_mundo_vertical_con_pozo_100_ediciones() {
    let kind = WorldKind::VerticalBiomes;
    let superficie = primera_solida(kind, 16, 16);
    let cam = [16.0, superficie as f32 + 8.0, 16.0];
    let mut banco = Banco::nuevo(kind, 1, Some(3), Some(emisores()), cam);
    let resumen = recorrer(
        &mut banco,
        0x5EED_5302,
        100,
        ([4, 28], [superficie - 20, superficie + 10], [4, 28]),
        true,
        Some([16, superficie, 16]),
    );
    let stats = resumen.stats;
    println!(
        "vertical: {} ediciones | trabajos {} aceptados {} descartados {} | recálculos de \
         columnas {} ({} celdas) | secciones cambiadas {}",
        resumen.ediciones,
        stats.jobs,
        stats.applied,
        stats.stale,
        stats.fallbacks,
        stats.fallback_cells,
        stats.sections_changed
    );
    assert!(resumen.ediciones >= 100);
    assert!(
        stats.applied > 0,
        "alguna edición debe ir por la vía incremental"
    );
}

// ---------------------------------------------------------------------------------------
// Marcado con frontera
// ---------------------------------------------------------------------------------------

/// Edita una celda de aire de la sección central y devuelve las secciones marcadas.
fn marcar(banco: &mut Banco, sec: Coord3, cell: [i32; 3], shape: &Shape, colocar: bool) -> usize {
    let origen = origen(sec, cell);
    let antes = banco.s.edit_serial;
    if colocar {
        banco
            .s
            .place_shape(origen, shape, vx_core::ROCK)
            .expect("colocar");
    } else {
        banco.s.erase_shape(origen, shape).expect("borrar");
    }
    assert_eq!(banco.s.edit_serial, antes + 1);
    super::p5_0_measure::marcadas_por(&banco.s, banco.s.edit_serial).len()
}

#[test]
fn una_edicion_interior_marca_una_seccion_y_ninguna_columna() {
    let mut banco = Banco::nuevo(WorldKind::Plain, 2, None, None, camara(1));
    let sec: Coord3 = [0, 2, 0];
    let cell = super::p5_0_measure::celda_aire(&banco.s, sec, [16, 16, 16]);
    // Pieza de 1/4 en aire: cambia el coste de la celda (0 -> 1).
    let marcadas = marcar(&mut banco, sec, cell, &forma(), true);
    assert_eq!(marcadas, 1, "una edición interior marca solo su sección");
    assert!(
        banco.s.light_pending.is_empty(),
        "no se invalida ninguna columna de luz entera"
    );
    assert_eq!(
        banco.s.relight_pending().0,
        1,
        "la luz queda para el worker"
    );
    banco.asentar();
    assert_eq!(banco.s.relight_pending(), (0, 0));
    assert!(banco.s.relight_stats().applied >= 1);
    assert_eq!(banco.s.relight_stats().fallbacks, 0);
}

#[test]
fn una_edicion_que_no_cambia_la_luz_no_la_toca() {
    let mut banco = Banco::nuevo(WorldKind::Plain, 2, None, None, camara(1));
    // Dentro del terreno sólido: tallar una esquina de 1/4 deja la celda opaca.
    let sec: Coord3 = [0, 0, 0];
    let cell = (2..30)
        .rev()
        .map(|y| [16, y, 16])
        .find(|c| {
            let s = &banco.s;
            es_solida(s, [c[0], c[1], c[2]]) && es_solida(s, [c[0], c[1] + 1, c[2]])
        })
        .expect("una celda de roca con otra encima");
    let jobs = banco.s.relight_stats().jobs;
    let revision = banco.s.edit_serial;
    banco
        .s
        .erase_shape(origen(sec, cell), &forma())
        .expect("tallar");
    assert_eq!(banco.s.edit_serial, revision + 1);
    assert_eq!(
        super::p5_0_measure::marcadas_por(&banco.s, banco.s.edit_serial).len(),
        1,
        "interior: una sección"
    );
    assert!(banco.s.light_pending.is_empty());
    assert_eq!(banco.s.relight_pending(), (0, 0), "sin luz pendiente");
    banco.asentar();
    assert_eq!(banco.s.relight_stats().jobs, jobs, "sin trabajo de luz");
}

#[test]
fn en_el_borde_solo_se_marcan_las_vecinas_que_toca() {
    let mut banco = Banco::nuevo(WorldKind::Plain, 2, None, None, camara(1));
    let sec: Coord3 = [0, 2, 0];
    // Cara: x = 0 toca solo la vecina -X (y la propia).
    let cara = super::p5_0_measure::celda_aire(&banco.s, sec, [0, 16, 16]);
    let n = marcar(&mut banco, sec, cara, &forma(), true);
    assert_eq!(cara[0], 0, "la celda de prueba está en la cara");
    assert_eq!(n, 2, "cara: la sección y una vecina");
    banco.asentar();
    // Arista: dos ejes en el borde -> 3 vecinas + la propia.
    let arista = super::p5_0_measure::celda_aire(&banco.s, sec, [0, 0, 16]);
    assert_eq!((arista[0], arista[1]), (0, 0), "la celda está en la arista");
    let n = marcar(&mut banco, sec, arista, &forma(), true);
    assert_eq!(n, 4, "arista: la sección y tres vecinas");
    banco.asentar();
    // Esquina: tres ejes -> 7 vecinas + la propia.
    let esquina = super::p5_0_measure::celda_aire(&banco.s, sec, [0, 0, 0]);
    assert_eq!(esquina, [0, 0, 0], "la celda está en la esquina");
    let n = marcar(&mut banco, sec, esquina, &forma(), true);
    assert_eq!(n, 8, "esquina: la sección y siete vecinas");
}

#[test]
fn la_ruta_sin_luz_marca_solo_las_caras_que_toca() {
    let kind = WorldKind::Plain;
    let cam = camara(1);
    let mut s = Streamer::new(1, kind, SEED, 2).with_incremental_edits();
    let mut backend = BackendMedida::nuevo();
    congelar_generacion(&mut s, &mut backend, cam);
    cargar_todas(&mut s, &mut backend, kind);
    asentar(&mut s, &mut backend, cam);
    let sec: Coord3 = [0, 2, 0];
    let cell = super::p5_0_measure::celda_aire(&s, sec, [16, 16, 16]);
    s.place_shape(origen(sec, cell), &forma(), vx_core::ROCK)
        .expect("colocar");
    assert_eq!(
        super::p5_0_measure::marcadas_por(&s, s.edit_serial).len(),
        1,
        "interior sin luz: una sección"
    );
    let esquina = super::p5_0_measure::celda_aire(&s, sec, [0, 0, 0]);
    assert_eq!(esquina, [0, 0, 0]);
    s.place_shape(origen(sec, esquina), &forma(), vx_core::ROCK)
        .expect("colocar");
    assert_eq!(
        super::p5_0_measure::marcadas_por(&s, s.edit_serial).len(),
        4,
        "esquina sin luz: la sección y sus tres caras (sin aristas ni esquinas)"
    );
}

// ---------------------------------------------------------------------------------------
// Vigencia, caída al recálculo de columnas y descarga
// ---------------------------------------------------------------------------------------

/// Varias ediciones seguidas sin esperar a la luz: los resultados viejos se descartan y se
/// reintentan, y al final la luz sigue siendo exactamente la completa.
#[test]
fn ediciones_seguidas_sin_asentar_terminan_con_la_luz_exacta() {
    let mut banco = Banco::nuevo(WorldKind::Plain, 1, None, Some(emisores()), camara(1));
    let mut rng = Rng(0x5EED_5303);
    let mut hechas = 0usize;
    while hechas < 24 {
        let cell = [rng.range(-20, 52), rng.range(20, 70), rng.range(-20, 52)];
        if editar(&mut banco.s, &mut rng, cell, true) {
            hechas += 1;
        }
        // Un par de frames solo cada tres ediciones: el trabajo de luz queda en vuelo con
        // ediciones nuevas por detrás.
        if hechas.is_multiple_of(3) {
            for _ in 0..2 {
                paso(&mut banco.s, &mut banco.backend, banco.cam);
            }
        }
    }
    banco.asentar();
    assert_eq!(banco.s.relight_pending(), (0, 0));
    let todas: BTreeSet<Coord2> = banco.s.loaded_cols.iter().copied().collect();
    let verdad = oraculo(&banco.s, &todas);
    if let Some(error) = diferencia(&banco.s, &verdad) {
        panic!("tras {hechas} ediciones seguidas: {error}");
    }
    let stats = banco.s.relight_stats();
    println!("seguidas: {stats:?}");
    assert!(stats.jobs > 0);
}

/// Con una columna del entorno pendiente de recalcular, la luz incremental no puede confiar en
/// la luz guardada: cae al recálculo de columnas y el resultado sigue siendo exacto.
#[test]
fn con_una_columna_pendiente_se_recalculan_las_columnas() {
    let mut banco = Banco::nuevo(WorldKind::Plain, 1, None, Some(emisores()), camara(1));
    banco.s.queue_light([0, 0]);
    assert!(banco.s.light_pending.contains(&[0, 0]));
    let cell = [10, 60, 10];
    let origen = origen_mundo(cell);
    banco
        .s
        .place_shape(origen, &bloque(), vx_core::STONE)
        .expect("colocar");
    banco.asentar();
    let stats = banco.s.relight_stats();
    assert_eq!(
        stats.fallbacks, 1,
        "debe caer al recálculo de columnas: {stats:?}"
    );
    assert_eq!(banco.s.relight_pending(), (0, 0));
    let todas: BTreeSet<Coord2> = banco.s.loaded_cols.iter().copied().collect();
    let verdad = oraculo(&banco.s, &todas);
    assert_eq!(diferencia(&banco.s, &verdad), None);
}

/// Si la columna de una edición se descarga antes de que llegue su luz, no queda nada
/// pendiente ni ninguna malla retenida.
#[test]
fn descargar_la_columna_de_una_edicion_libera_la_luz_pendiente() {
    let mut banco = Banco::nuevo(WorldKind::Plain, 1, None, Some(emisores()), camara(1));
    let columnas_previas = banco.s.loaded_cols.clone();
    banco
        .s
        .place_shape(origen_mundo([10, 60, 10]), &bloque(), vx_core::STONE)
        .expect("colocar");
    assert_eq!(banco.s.relight_pending().0, 1);
    assert!(!banco.s.relight_hold.is_empty());
    // Al alejar la cámara se descargan las columnas previas, aunque ya puedan llegar nuevas.
    for _ in 0..4 {
        banco
            .s
            .update(&mut banco.backend, [4096.0, 48.0, 4096.0], 12, 48);
    }
    banco
        .s
        .update(&mut banco.backend, [4096.0, 48.0, 4096.0], 12, 48);
    assert!(
        banco.s.loaded_cols.is_disjoint(&columnas_previas),
        "se descargan todas las columnas anteriores"
    );
    assert_eq!(banco.s.relight_pending(), (0, 0));
    assert!(
        banco.s.relight_hold.is_empty(),
        "no queda ninguna malla retenida"
    );
}
