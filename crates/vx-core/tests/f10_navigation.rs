//! F10.4. La cola y el corredor no dependen de un generador ni de un reloj real.
use vx_core::sim::behavior::{Intent, Species};
use vx_core::sim::body::navigation::{Navigation, Waypoint, MAX_SEARCHES};
use vx_core::sim::body::{Body, Cell, Terrain};
use vx_core::sim::FIXED_ONE as B;

struct Gate;
impl Terrain for Gate {
    fn cell(&mut self, [x, y, z]: [i32; 3]) -> Option<Cell<'_>> {
        if x > 36 {
            return None;
        }
        Some(if y < 0 || (x == 31 && z.abs() <= 2) {
            Cell::Solid
        } else {
            Cell::Air
        })
    }
}

const PROFILE: Species = Species {
    speed: 3 * B,
    health: 10,
    jump_height: 0,
    detection_radius: 16 * B,
    flee_radius: 8 * B,
    can_swim: false,
    keep_simulation_active: false,
};
const GOAL: [i32; 3] = [32 * B + B / 2, 0, B / 2];

fn actor() -> Body {
    Body::new([30 * B, 0, 0], [B; 3]).unwrap()
}

#[test]
fn ocho_busquedas_como_maximo_con_prioridad_y_desempate_por_id() {
    let mut nav = Navigation::default();
    nav.begin(1);
    for id in (1..=12).rev() {
        let (intent, target) = match id {
            12 => (Intent::Flee, [28 * B, 0, B / 2]),
            11 => (Intent::Follow, GOAL),
            _ => (Intent::MoveTo, GOAL),
        };
        let profile = Species {
            speed: id as i32 * B,
            ..PROFILE
        };
        nav.request(id, &actor(), &profile, intent, target, 32);
    }
    let mut accepted = vec![];
    nav.resolve(&mut Gate, 1, |id, _| accepted.push(id));
    assert_eq!(accepted, [12, 11, 1, 2, 3, 4, 5, 6]);
    assert_eq!(nav.stats.searched, MAX_SEARCHES);
    assert_eq!(nav.stats.waiting, 4);
    assert_eq!(nav.stats.shared, 0);
    nav.begin(2);
    for id in 7..=10 {
        nav.request(
            id,
            &actor(),
            &Species {
                speed: id as i32 * B,
                ..PROFILE
            },
            Intent::MoveTo,
            GOAL,
            32,
        );
    }
    nav.resolve(&mut Gate, 2, |id, _| accepted.push(id));
    assert_eq!(accepted.len(), 12);
    assert_eq!(nav.stats.waiting, 0);
}

#[test]
fn corredor_entre_secciones_reutilizado_hasta_edicion_descarga_o_caducidad() {
    for cause in 0..3 {
        let mut nav = Navigation::default();
        let mut routes = vec![];
        for t in 0..2 {
            nav.begin(t);
            nav.request(t, &actor(), &PROFILE, Intent::Follow, GOAL, 32);
            nav.resolve(&mut Gate, t, |_, r| routes.push(r));
        }
        assert_eq!(nav.stats.shared, 1);
        assert_eq!(nav.stats.searched, 0);
        nav.invalidate(&[[31, 0, 15]]);
        nav.begin(199);
        for r in &mut routes {
            assert!(matches!(
                r.next(&actor(), Intent::Follow, GOAL),
                Waypoint::Walk(_)
            ));
        }
        match cause {
            0 => nav.invalidate(&[[31, 0, -3]]),
            1 => nav.section_changed([1, 0, 0]),
            _ => nav.begin(200),
        }
        for r in &mut routes {
            assert!(matches!(
                r.next(&actor(), Intent::Follow, GOAL),
                Waypoint::Direct
            ));
        }
    }
}

#[test]
fn zona_sin_datos_no_se_convierte_en_atajo() {
    struct Unknown;
    impl Terrain for Unknown {
        fn cell(&mut self, _: [i32; 3]) -> Option<Cell<'_>> {
            None
        }
    }
    let mut nav = Navigation::default();
    nav.request(1, &actor(), &PROFILE, Intent::Follow, GOAL, 32);
    let mut received = false;
    nav.resolve(&mut Unknown, 1, |_, mut r| {
        assert!(matches!(
            r.next(&actor(), Intent::Follow, GOAL),
            Waypoint::Wait
        ));
        received = true;
    });
    assert!(received);
    assert_eq!(nav.stats.expanded, 1);
}
