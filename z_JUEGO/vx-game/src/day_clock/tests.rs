use vx_core::sim::daytime::{DAY_LENGTH_RANGE, TICKS_PER_REAL_MINUTE};

use super::*;

#[test]
fn sin_comandos_y_velocidad_uno_coincide_con_daylight_sky() {
    let custom = Daytime::new().with_day_minutes(10).expect("10 min");
    let custom = custom.starting_at(18 * 60);
    let durations = [
        Duration::ZERO,
        Duration::from_micros(12_345),
        Duration::from_millis(50),
        Duration::from_millis(1_234),
        Duration::from_secs(300),
        Duration::from_secs(1_500),
        Duration::from_secs(3_750),
    ];

    for daytime in [Daytime::new(), custom] {
        for elapsed in durations {
            let mut clock = GameClock::new(daytime, false);
            clock.advance(elapsed);
            let expected = crate::daylight_sky(&daytime, elapsed, false);
            assert_eq!(clock.sky_state(), expected, "desajuste tras {elapsed:?}");
        }

        // Avanzar en varios pasos pequeños da el mismo cielo que avanzar el total de una vez.
        let mut stepped = GameClock::new(daytime, false);
        let parts = [
            Duration::from_micros(16_667),
            Duration::from_micros(33_333),
            Duration::from_millis(750),
            Duration::from_secs(120),
        ];
        let mut total = Duration::ZERO;
        for step in parts {
            stepped.advance(step);
            total += step;
        }
        let expected = crate::daylight_sky(&daytime, total, false);
        assert_eq!(stepped.sky_state(), expected);
    }
}

#[test]
fn congelar_detiene_la_hora_en_el_instante_actual() {
    let daytime = Daytime::new();
    let mut clock = GameClock::new(daytime, false);
    clock.advance(Duration::from_secs(123) + Duration::from_micros(25_000));
    let tick_before = clock.tick();
    assert_eq!(tick_before, 2_460);
    let minute_before = clock.clock_minutes();

    clock.set_frozen(true);
    assert!(clock.frozen());
    assert_eq!(clock.tick(), tick_before, "no debe volver al tick 0");
    assert_eq!(clock.clock_minutes(), minute_before);
    let frozen_sky = clock.sky_state();
    // Con el reloj congelado, alpha = 0 (sin interpolación sub-tick).
    let expected_fraction = daytime.phase(tick_before) as f64 / daytime.day_ticks() as f64;
    let expected_sky = sky_state(expected_fraction, daytime.moon_phase(tick_before));
    assert_eq!(frozen_sky, expected_sky);

    // Mientras esté congelado, `advance` no mueve ni el tick ni el cielo.
    clock.advance(Duration::from_secs(600));
    assert_eq!(clock.tick(), tick_before);
    assert_eq!(clock.clock_minutes(), minute_before);
    assert_eq!(clock.sky_state(), frozen_sky);

    // Al descongelar continúa desde el mismo instante, no desde 0.
    clock.set_frozen(false);
    assert!(!clock.frozen());
    assert_eq!(clock.tick(), tick_before);
    clock.advance(Duration::from_secs(10));
    assert_eq!(clock.tick(), tick_before + 200);
}

#[test]
fn arrancar_congelado_no_avanza_hasta_descongelar() {
    let daytime = Daytime::new();
    let mut clock = GameClock::new(daytime, true);
    assert!(clock.frozen());
    assert_eq!(clock.tick(), 0);
    clock.advance(Duration::from_secs(60));
    assert_eq!(clock.tick(), 0);
    let expected = crate::daylight_sky(&daytime, Duration::from_secs(60), true);
    assert_eq!(clock.sky_state(), expected);

    clock.set_frozen(false);
    clock.advance(Duration::from_secs(5));
    assert_eq!(clock.tick(), 100);
}

#[test]
fn velocidad_controla_el_avance_y_valida_limites() {
    let mut clock = GameClock::new(Daytime::new(), false);
    assert!((clock.speed() - 1.0).abs() < 1e-12);

    // Velocidad 2 avanza el doble.
    assert!(clock.set_speed(2.0).is_ok());
    assert!((clock.speed() - 2.0).abs() < 1e-12);
    clock.advance(Duration::from_secs(10));
    assert_eq!(clock.tick(), 400);

    // Redondeo a milésimas.
    assert!(clock.set_speed(1.2345).is_ok());
    assert!((clock.speed() - 1.235).abs() < 1e-12);

    // Velocidad 0 detiene el avance sin cambiar `frozen`.
    let tick_before = clock.tick();
    assert!(clock.set_speed(0.0).is_ok());
    assert!((clock.speed() - 0.0).abs() < 1e-12);
    assert!(!clock.frozen());
    clock.advance(Duration::from_secs(60));
    assert_eq!(clock.tick(), tick_before);

    // Velocidad máxima permitida.
    assert!(clock.set_speed(100.0).is_ok());
    assert!((clock.speed() - 100.0).abs() < 1e-12);
    clock.advance(Duration::from_secs(1));
    assert_eq!(clock.tick(), tick_before + 2_000);

    // Valores inválidos devuelven error y conservan la velocidad anterior.
    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(clock.set_speed(invalid).is_err(), "velocidad {invalid}");
        assert!((clock.speed() - 100.0).abs() < 1e-12);
    }
    for invalid in [-0.001, -1.0, 100.001, 101.0] {
        assert!(clock.set_speed(invalid).is_err(), "velocidad {invalid}");
        assert!((clock.speed() - 100.0).abs() < 1e-12);
    }
}

#[test]
fn set_clock_fija_la_hora_exacta_sin_retroceder_de_dia() {
    let daytime = Daytime::new(); // empieza a las 07:00
    for target in [0, 6 * 60, 12 * 60 + 30, 23 * 60 + 59] {
        let mut clock = GameClock::new(daytime, false);
        let day_before = clock.daytime().day_index(clock.tick());
        clock.set_clock(target);
        let label = format_clock(target);
        assert_eq!(clock.clock_minutes(), target, "hora {label}");
        assert!(clock.daytime().day_index(clock.tick()) >= day_before);
        assert_eq!(*clock.daytime(), daytime, "no debe cambiar Daytime");
    }

    // Pedir una hora anterior a la actual avanza al día siguiente.
    let mut clock = GameClock::new(daytime, false);
    clock.set_clock(12 * 60 + 30);
    assert_eq!(clock.clock_minutes(), 12 * 60 + 30);
    let day_at_noon = clock.daytime().day_index(clock.tick());
    assert_eq!(day_at_noon, 0);

    clock.set_clock(7 * 60);
    assert_eq!(clock.clock_minutes(), 7 * 60);
    assert_eq!(clock.daytime().day_index(clock.tick()), day_at_noon + 1);

    // Pedir las 06:00 estando a las 07:00 también pasa al día siguiente.
    clock.set_clock(6 * 60);
    assert_eq!(clock.clock_minutes(), 6 * 60);
    assert_eq!(clock.daytime().day_index(clock.tick()), day_at_noon + 2);

    // Módulo 1440.
    clock.set_clock(1_440 + 12 * 60 + 30);
    assert_eq!(clock.clock_minutes(), 12 * 60 + 30);
    assert_eq!(clock.daytime().day_index(clock.tick()), day_at_noon + 2);

    // Pedir la misma hora unos ticks después dentro del mismo minuto no salta de día.
    clock.advance(Duration::from_millis(100));
    assert_eq!(clock.clock_minutes(), 12 * 60 + 30);
    clock.set_clock(12 * 60 + 30);
    assert_eq!(clock.clock_minutes(), 12 * 60 + 30);
    assert_eq!(clock.daytime().day_index(clock.tick()), day_at_noon + 2);
}

#[test]
fn set_tick_situa_el_reloj_y_satura_sin_panico() {
    let daytime = Daytime::new();
    let mut clock = GameClock::new(daytime, false);
    clock.set_tick(15_000);
    assert_eq!(clock.tick(), 15_000);
    assert_eq!(clock.clock_minutes(), daytime.clock_minutes(15_000));

    clock.set_tick(0);
    assert_eq!(clock.tick(), 0);
    assert_eq!(clock.clock_minutes(), daytime.clock_minutes(0));

    clock.set_tick(u64::MAX);
    assert_eq!(clock.tick(), u64::MAX / TICK_US);
}

#[test]
fn set_day_minutes_conserva_la_hora_y_rechaza_fuera_de_rango() {
    let (lo, hi) = DAY_LENGTH_RANGE;
    let mut clock = GameClock::new(Daytime::new(), false);
    clock.set_clock(12 * 60 + 30);
    let tick_before = clock.tick();
    let daytime_before = *clock.daytime();

    assert!(clock.set_day_minutes(0).is_err());
    assert!(clock.set_day_minutes(hi + 1).is_err());
    assert_eq!(clock.tick(), tick_before);
    assert_eq!(*clock.daytime(), daytime_before);

    // Cambiar la duración a varios valores válidos conserva hora (±1) y nunca retrocede de día.
    for target_minutes in [lo, 2, 10, 25, 60, hi] {
        let hour_before = clock.clock_minutes();
        let day_before = clock.daytime().day_index(clock.tick());
        assert!(clock.set_day_minutes(target_minutes).is_ok());
        let expected_ticks = target_minutes * TICKS_PER_REAL_MINUTE;
        assert_eq!(clock.daytime().day_ticks(), expected_ticks);
        let hour_after = clock.clock_minutes();
        let diff = hour_after.abs_diff(hour_before);
        assert!(diff <= 1, "{hour_before} -> {hour_after}");
        assert!(clock.daytime().day_index(clock.tick()) >= day_before);
    }

    // Caso de borde en día 0, tick 0 con minuto de arranque que redondea hacia arriba (07:01).
    let mut edge = GameClock::new(Daytime::new().starting_at(7 * 60 + 1), false);
    assert_eq!(edge.clock_minutes(), 7 * 60 + 1);
    assert!(edge.set_day_minutes(2).is_ok());
    assert_eq!(edge.daytime().day_index(edge.tick()), 0);
    assert!(edge.clock_minutes().abs_diff(7 * 60 + 1) <= 1);

    // También en días avanzados (día > 0).
    let mut late = GameClock::new(Daytime::new(), false);
    late.set_tick(75_000);
    let day_before = late.daytime().day_index(late.tick());
    let hour_before = late.clock_minutes();
    assert!(day_before >= 2);
    assert!(late.set_day_minutes(5).is_ok());
    assert_eq!(late.daytime().day_index(late.tick()), day_before);
    assert!(late.clock_minutes().abs_diff(hour_before) <= 1);
}

#[test]
fn report_muestra_hora_pausa_y_velocidad() {
    let daytime = Daytime::new();
    let mut clock = GameClock::new(daytime, false);
    let expected = crate::daytime_report(&daytime, clock.tick(), false);
    assert_eq!(clock.report(), expected);
    assert!(clock.report().contains("07:00"));
    assert!(!clock.report().contains("congelada"));
    assert!(!clock.report().contains(" | x"));

    clock.set_clock(12 * 60 + 30);
    clock.set_frozen(true);
    let frozen_report = clock.report();
    let expected_frozen = crate::daytime_report(&daytime, clock.tick(), true);
    assert_eq!(frozen_report, expected_frozen);
    assert!(frozen_report.contains("12:30"));
    assert!(frozen_report.contains(" | congelada"));

    assert!(clock.set_speed(2.0).is_ok());
    let fast_frozen = clock.report();
    assert!(fast_frozen.contains(" | congelada"));
    assert!(fast_frozen.contains(" | x2"));

    clock.set_frozen(false);
    assert!(clock.set_speed(0.5).is_ok());
    let slow = clock.report();
    assert!(!slow.contains("congelada"));
    assert!(slow.contains(" | x0.5"));
}

#[test]
fn advance_con_duration_max_no_entra_en_panico() {
    let mut clock = GameClock::new(Daytime::new(), false);
    clock.advance(Duration::MAX);
    assert_eq!(clock.tick(), u64::MAX / TICK_US);
    let _ = clock.clock_minutes();
    let _ = clock.sky_state();
    let _ = clock.report();

    let mut fast = GameClock::new(Daytime::new(), false);
    assert!(fast.set_speed(100.0).is_ok());
    fast.advance(Duration::MAX);
    assert_eq!(fast.tick(), u64::MAX / TICK_US);

    let mut stopped = GameClock::new(Daytime::new(), false);
    assert!(stopped.set_speed(0.0).is_ok());
    stopped.advance(Duration::MAX);
    assert_eq!(stopped.tick(), 0);

    let mut frozen = GameClock::new(Daytime::new(), true);
    frozen.advance(Duration::MAX);
    assert_eq!(frozen.tick(), 0);
}
