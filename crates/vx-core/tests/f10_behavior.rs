//! F10.3. Decisión pura, independiente del generador, los cuerpos y el render.
use vx_core::sim::behavior::{
    distance_sq, steer, Condition as C, Intent as I, Machine, Senses, Species, Transition,
};
use vx_core::sim::FIXED_ONE as B;

fn profile() -> Species {
    Species {
        health: 10,
        speed: 4 * B,
        jump_height: 192,
        detection_radius: 12 * B,
        flee_radius: 8 * B,
        can_swim: false,
        keep_simulation_active: false,
    }
}

fn rule(from: Option<usize>, when: C, to: usize) -> Transition {
    Transition { from, when, to }
}

#[test]
fn amenaza_global_interrumpe_y_los_radios_evitan_oscilaciones() {
    let machine = Machine::new(
        0,
        vec![I::Idle, I::Eat, I::Flee],
        vec![
            rule(Some(0), C::Hungry(50), 1),
            rule(Some(2), C::Safe, 0),
            rule(None, C::Danger, 2),
        ],
    )
    .unwrap();
    let mut mind = machine.start();
    for (distance, expected) in [
        (8, I::Flee),
        (9, I::Flee),
        (11, I::Flee),
        (12, I::Idle),
        (9, I::Eat),
        (7, I::Flee),
    ] {
        let senses = Senses {
            player_distance_sq: Some((distance * B) as u64 * (distance * B) as u64),
            ..Default::default()
        };
        assert_eq!(machine.decide(&mut mind, &profile(), senses, 80), expected);
    }
}

#[test]
fn reglas_ordenadas_no_encadenan_ciclos_en_un_tick() {
    let mut mind = Machine::new(0, vec![I::Idle], vec![]).unwrap().start();
    let m = Machine::new(
        0,
        vec![I::Idle, I::Follow],
        vec![rule(Some(0), C::Elapsed(2), 1), rule(Some(1), C::Fed, 0)],
    )
    .unwrap();
    for expected in [I::Idle, I::Idle, I::Follow, I::Idle] {
        assert_eq!(
            m.decide(&mut mind, &profile(), Senses::default(), 0),
            expected
        );
    }
    assert!(Machine::new(0, vec![], vec![]).is_none());
    assert!(Machine::new(0, vec![I::Idle], vec![rule(Some(1), C::Fed, 0)]).is_none());
    assert!(Machine::new(0, vec![I::Idle], vec![rule(None, C::Fed, 1)]).is_none());
}

#[test]
fn direccion_acotada_y_coordenadas_extremas() {
    assert_eq!(distance_sq([i32::MAX; 3], [i32::MIN; 3]), u64::MAX);
    assert_eq!(
        steer([0; 3], [3 * B, 0, 4 * B], 5 * B, false),
        [3 * B, 4 * B]
    );
    assert_eq!(
        steer([0; 3], [3 * B, 0, 4 * B], 5 * B, true),
        [-3 * B, -4 * B]
    );
    assert_eq!(steer([0; 3], [1, 0, 0], 5 * B, false), [20, 0]);
    assert_eq!(steer([0; 3], [0; 3], B, true), [B, 0]);
    assert_eq!(steer([i32::MIN; 3], [i32::MAX; 3], B, false), [181, 181]);
}
