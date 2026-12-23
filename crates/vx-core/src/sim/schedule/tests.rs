//! Pruebas de escenario del scheduler: conservación, espera por nivel, histéresis,
//! despertar de L3 y determinismo (spec §5.4).
//!
//! Son las que cubren la aceptación de F8-P3: «0 entidades perdidas al cruzar niveles»,
//! «espera acotada por nivel» y «dos corridas / orden de inserción barajado ⇒ mismo hash».

use super::*;
use crate::sim::FIXED_ONE;

/// Distancia en punto fijo de N bloques.
fn fixed(blocks: i32) -> i32 {
    blocks * FIXED_ONE
}

/// SplitMix64 con semilla explícita (nada de `thread_rng`).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        let span = (hi - lo + 1) as u64;
        lo + (self.next() % span) as i32
    }

    fn shuffle(&mut self, values: &mut [u64]) {
        for index in (1..values.len()).rev() {
            let other = (self.next() % (index as u64 + 1)) as usize;
            values.swap(index, other);
        }
    }
}

/// FNV-1a de 64 bits sobre un valor.
fn fold(state: &mut u64, value: u64) {
    *state ^= value;
    *state = state.wrapping_mul(0x0000_0100_0000_01b3);
}

/// Posición determinista por id (no depende del orden de registro).
fn pos_of(id: u64) -> [i32; 3] {
    let hash = bucket_of(id.wrapping_add(0x5EED));
    let x = ((hash % 1_401) as i32 - 700) * FIXED_ONE;
    let z = (((hash >> 32) % 1_401) as i32 - 700) * FIXED_ONE;
    [x, 0, z]
}

/// Posición de un ancla en un tick (paseo determinista por el mundo).
fn anchor_pos(tick: u64, id: u64) -> [i32; 3] {
    let x = ((tick.wrapping_mul(id + 3) % 1_400) as i32 - 700) * FIXED_ONE;
    let z = ((tick.wrapping_mul(id + 7) % 1_400) as i32 - 700) * FIXED_ONE;
    [x, 0, z]
}

/// Corre un guion con el orden de registro dado y devuelve (hash de la corrida, debidas).
fn run_script(order: &[u64], ticks: u64) -> (u64, u64) {
    let mut scheduler = Scheduler::with_capacity(order.len());
    for &id in order {
        assert!(scheduler.register(id, pos_of(id)), "id {id} repetido");
    }
    for id in 1..=3u64 {
        scheduler.add_anchor(Anchor::new(id, AnchorKind::Player, [0, 0, 0], 8));
    }
    let mut due = Vec::with_capacity(order.len());
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut total_due = 0u64;
    for tick in 0..ticks {
        for id in 1..=3u64 {
            if let Some(anchor) = scheduler.anchors_mut().get_mut(id) {
                anchor.pos = anchor_pos(tick, id);
            }
        }
        scheduler.begin_tick(tick);
        let count = scheduler.due_into(tick, &mut due);
        for &index in &due {
            let entity = scheduler.entity(index).expect("índice de la lista");
            fold(&mut hash, entity.id);
            fold(
                &mut hash,
                scheduler.level_at(index).expect("nivel").index() as u64,
            );
        }
        fold(&mut hash, count as u64);
        total_due += count as u64;
    }
    fold(&mut hash, scheduler.transitions());
    (hash, total_due)
}

// ---------------------------------------------------------------------------------------
// Conservación
// ---------------------------------------------------------------------------------------

/// 10 000 ticks, 200 entidades y 3 anclas moviéndose: en cada tick la suma de niveles es el
/// total (cada entidad en exactamente un nivel), la lista de debidas está ordenada por id y
/// no repite, y no se pierde ninguna entidad.
#[test]
fn conservacion_en_diez_mil_ticks_con_anclas_moviendose() {
    let mut rng = Rng::new(0x0F80_31C0);
    let mut scheduler = Scheduler::with_capacity(200);
    for id in 0..200u64 {
        let pos = [fixed(rng.range(-700, 700)), 0, fixed(rng.range(-700, 700))];
        assert!(scheduler.register(id, pos));
    }
    for id in 1..=3u64 {
        scheduler.add_anchor(Anchor::new(id, AnchorKind::Player, [0, 0, 0], 8));
    }
    let total = scheduler.len();
    let mut due = Vec::with_capacity(total);
    let mut due_total = 0u64;
    for tick in 0..10_000u64 {
        if tick % 20 == 0 {
            for id in 1..=3u64 {
                if let Some(anchor) = scheduler.anchors_mut().get_mut(id) {
                    anchor.pos = anchor_pos(tick, id);
                }
            }
        }
        scheduler.begin_tick(tick);
        let count = scheduler.due_into(tick, &mut due);
        due_total += count as u64;
        let mut previous: Option<u64> = None;
        for &index in &due {
            let entity = scheduler.entity(index).expect("índice válido");
            if let Some(previous) = previous {
                assert!(entity.id > previous, "la lista va en orden de id");
            }
            previous = Some(entity.id);
        }
        let counts = scheduler.level_counts();
        assert_eq!(
            counts.iter().sum::<u32>() as usize,
            total,
            "conservación de niveles en el tick {tick}"
        );
        assert_eq!(scheduler.len(), total, "ninguna entidad se pierde");
        if tick % 100 == 0 {
            // Los contadores incrementales tienen que cuadrar con los niveles reales.
            let mut recount = [0u32; LEVEL_COUNT];
            for level in scheduler.levels() {
                recount[level.index()] += 1;
            }
            assert_eq!(recount, counts, "contadores de nivel en el tick {tick}");
        }
    }
    assert!(due_total > 0, "el guion tiene que actualizar entidades");
    assert!(
        scheduler.transitions() > 0,
        "con las anclas moviéndose tiene que haber transiciones"
    );
}

// ---------------------------------------------------------------------------------------
// Espera máxima por nivel y despertar de L3
// ---------------------------------------------------------------------------------------

/// Entidades fijas en cada nivel: el hueco entre actualizaciones es su periodo, y L3 no se
/// actualiza. Al mover el ancla encima, L3 despierta en ≤ RELEVEL_PERIOD ticks.
#[test]
fn la_espera_esta_acotada_por_el_periodo_mas_el_recalculo() {
    let mut scheduler = Scheduler::new();
    scheduler.add_anchor(Anchor::new(1, AnchorKind::Player, [0, 0, 0], 8));
    assert!(scheduler.register(1, [fixed(10), 0, 0])); // L0
    assert!(scheduler.register(2, [fixed(100), 0, 0])); // L1
    assert!(scheduler.register(3, [fixed(300), 0, 0])); // L2
    assert!(scheduler.register(4, [fixed(600), 0, 0])); // L3

    let ticks = 400u64;
    let mut due = Vec::new();
    let mut last_due = [None::<u64>; 5];
    let mut max_gap = [0u64; 5];
    for tick in 0..ticks {
        scheduler.begin_tick(tick);
        scheduler.due_into(tick, &mut due);
        for &index in &due {
            let id = scheduler.entity(index).expect("entidad").id;
            let slot = id as usize;
            if let Some(previous) = last_due[slot] {
                max_gap[slot] = max_gap[slot].max(tick - previous);
            }
            last_due[slot] = Some(tick);
        }
    }
    assert_eq!(max_gap[1], 1, "L0 se actualiza cada tick");
    assert_eq!(max_gap[2], 4, "L1 cada 4");
    assert_eq!(max_gap[3], 20, "L2 cada 20");
    assert_eq!(last_due[4], None, "L3 no se actualiza");
    // La cota declarada: periodo + retraso de recálculo.
    assert!(max_gap[2] <= 4 + RELEVEL_PERIOD);
    assert!(max_gap[3] <= 20 + RELEVEL_PERIOD);

    // El ancla se muda encima de la entidad dormida: despierta.
    scheduler.anchors_mut().get_mut(1).expect("ancla").pos = [fixed(600), 0, 0];
    let start = ticks;
    let mut woke = None;
    for tick in start..start + RELEVEL_PERIOD + 2 {
        scheduler.begin_tick(tick);
        scheduler.due_into(tick, &mut due);
        if due
            .iter()
            .any(|&index| scheduler.entity(index).expect("entidad").id == 4)
        {
            woke = Some(tick);
            break;
        }
    }
    let woke = woke.expect("la entidad L3 tiene que despertar");
    assert!(
        woke - start <= RELEVEL_PERIOD + 1,
        "despertar en {} ticks (retraso declarado {RELEVEL_PERIOD})",
        woke - start
    );
    assert_eq!(scheduler.level_of(4), Some(Level::L0));
}

// ---------------------------------------------------------------------------------------
// Histéresis
// ---------------------------------------------------------------------------------------

/// Pasear dentro de la banda 48..56 no cambia de nivel; cruzar la salida y volver, sí (y
/// solo cuando toca).
#[test]
fn la_histeresis_evita_el_thrashing_en_la_frontera() {
    let mut scheduler = Scheduler::new();
    scheduler.add_anchor(Anchor::new(1, AnchorKind::Player, [0, 0, 0], 8));
    assert!(scheduler.register(1, [fixed(47), 0, 0]));
    assert_eq!(scheduler.level_of(1), Some(Level::L0));

    let mut due = Vec::new();
    let mut tick = 0u64;
    let settle = |scheduler: &mut Scheduler, due: &mut Vec<usize>, tick: &mut u64| {
        for _ in 0..(RELEVEL_PERIOD + 1) {
            scheduler.begin_tick(*tick);
            scheduler.due_into(*tick, due);
            *tick += 1;
        }
    };

    // Dentro de la banda: 0 transiciones.
    let before = scheduler.transitions();
    for step in 0..600u32 {
        let blocks = 47 + (step % 9) as i32; // 47..=55, nunca pasa de 56
        assert!(scheduler.set_position(1, [fixed(blocks), 0, 0]));
        scheduler.begin_tick(tick);
        scheduler.due_into(tick, &mut due);
        tick += 1;
    }
    settle(&mut scheduler, &mut due, &mut tick);
    assert_eq!(
        scheduler.transitions(),
        before,
        "pasear por dentro de la banda no puede cambiar de nivel"
    );
    assert_eq!(scheduler.level_of(1), Some(Level::L0));

    // Sale por encima de 56: baja a L1 (una transición).
    assert!(scheduler.set_position(1, [fixed(57), 0, 0]));
    settle(&mut scheduler, &mut due, &mut tick);
    assert_eq!(scheduler.level_of(1), Some(Level::L1));
    assert_eq!(scheduler.transitions(), before + 1);

    // Volver a 55 no lo devuelve a L0 (la entrada exige ≤ 48).
    assert!(scheduler.set_position(1, [fixed(55), 0, 0]));
    settle(&mut scheduler, &mut due, &mut tick);
    assert_eq!(scheduler.level_of(1), Some(Level::L1));
    assert_eq!(scheduler.transitions(), before + 1);

    // A 47 sí: segunda transición.
    assert!(scheduler.set_position(1, [fixed(47), 0, 0]));
    settle(&mut scheduler, &mut due, &mut tick);
    assert_eq!(scheduler.level_of(1), Some(Level::L0));
    assert_eq!(scheduler.transitions(), before + 2);
}

// ---------------------------------------------------------------------------------------
// Determinismo
// ---------------------------------------------------------------------------------------

/// Dos corridas iguales y una con el orden de registro barajado dan el mismo hash y las
/// mismas actualizaciones (spec §5.4 #2 y #3).
#[test]
fn dos_corridas_y_orden_barajado_dan_el_mismo_hash() {
    let order: Vec<u64> = (0..300).collect();
    let (first, first_due) = run_script(&order, 1_000);
    let (second, second_due) = run_script(&order, 1_000);
    assert_eq!(
        (first, first_due),
        (second, second_due),
        "dos corridas iguales"
    );

    let mut shuffled = order.clone();
    Rng::new(0xB4_2A_0F).shuffle(&mut shuffled);
    assert_ne!(shuffled, order, "el barajado tiene que cambiar el orden");
    let (third, third_due) = run_script(&shuffled, 1_000);
    assert_eq!(
        (first, first_due),
        (third, third_due),
        "el orden de registro no puede cambiar el resultado"
    );
}

/// El bucket y la lista de debidas no dependen del orden de iteración de ninguna tabla hash:
/// mover el orden de las anclas tampoco cambia nada.
#[test]
fn el_orden_de_las_anclas_no_cambia_el_resultado() {
    let mut a = Scheduler::with_capacity(64);
    let mut b = Scheduler::with_capacity(64);
    for id in 0..64u64 {
        assert!(a.register(id, pos_of(id)));
        assert!(b.register(id, pos_of(id)));
    }
    for id in [1u64, 2, 3] {
        a.add_anchor(Anchor::new(id, AnchorKind::Player, pos_of(id), 8));
    }
    for id in [3u64, 1, 2] {
        b.add_anchor(Anchor::new(id, AnchorKind::Player, pos_of(id), 8));
    }
    let mut due_a = Vec::new();
    let mut due_b = Vec::new();
    for tick in 0..200u64 {
        a.begin_tick(tick);
        b.begin_tick(tick);
        let count_a = a.due_into(tick, &mut due_a);
        let count_b = b.due_into(tick, &mut due_b);
        assert_eq!(count_a, count_b);
        assert_eq!(due_a, due_b);
        assert_eq!(a.level_counts(), b.level_counts());
    }
}

// ---------------------------------------------------------------------------------------
// B2: la fase de recálculo sale del id, no del índice
// ---------------------------------------------------------------------------------------

/// Con altas y bajas **en cada tick** y anclas moviéndose, ninguna entidad presente puede
/// pasar más de `RELEVEL_PERIOD` ticks sin que se le recalcule el nivel.
///
/// Las altas usan ids cada vez menores (se insertan delante) para desplazar +3 el índice de
/// todas las demás, que es exactamente lo que rompía la fase por índice: con la fase atada
/// al índice, media plantilla se quedaba sin turno de recálculo para siempre (medido antes
/// del arreglo: 66 ticks sin recalcular con máximo declarado 20).
#[test]
fn con_altas_y_bajas_el_recalculo_no_se_salta_turnos() {
    use std::collections::VecDeque;

    const TICKS: u64 = 10_000;
    const ENTITIES: usize = 200;
    const ALTAS: usize = 3;
    let mut scheduler = Scheduler::with_capacity(ENTITIES + ALTAS);
    scheduler.add_anchor(Anchor::new(1, AnchorKind::Player, [0, 0, 0], 8));

    // Presentes en orden de id; ids iniciales altos para poder insertar ids menores delante.
    let mut present: VecDeque<u64> = VecDeque::new();
    let mut next_low = 1_000_000u64;
    for id in (2_000_000u64..).take(ENTITIES) {
        assert!(scheduler.register(id, [fixed(10), 0, 0]));
        present.push_back(id);
    }
    let mut worst_age = 0u64;
    for tick in 0..TICKS {
        // Las anclas se mueven: el nivel puede cambiar, pero la fase de recálculo es del id.
        if let Some(anchor) = scheduler.anchors_mut().get_mut(1) {
            anchor.pos = [fixed((tick % 400) as i32), 0, fixed(10)];
        }
        // Altas: ids decrecientes, se insertan al principio y desplazan +1 cada una.
        for _ in 0..ALTAS {
            let id = next_low;
            next_low -= 1;
            assert!(scheduler.register(id, [fixed(10), 0, 0]));
            present.push_front(id);
        }
        // Bajas: el id mayor (al final), que no desplaza a nadie.
        for _ in 0..ALTAS {
            if let Some(id) = present.pop_back() {
                assert!(scheduler.remove(id));
            }
        }
        scheduler.begin_tick(tick);
        // Una consulta sin efectos: si `begin_tick` no hubiera recalculado, la edad lo delata.
        let _ = scheduler.due(tick);
        for &id in &present {
            let last = scheduler.relevel_tick(id).expect("presente");
            worst_age = worst_age.max(tick.saturating_sub(last));
        }
    }
    assert!(
        worst_age <= RELEVEL_PERIOD,
        "una entidad pasó {worst_age} ticks sin recalcular su nivel (máximo {RELEVEL_PERIOD})"
    );
}
