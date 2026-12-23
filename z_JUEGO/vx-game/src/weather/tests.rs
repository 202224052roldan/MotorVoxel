use super::*;
use crate::console::{parse, Command};

#[test]
fn consola_y_arranque_comparten_estados_y_rechazan_argumentos_sobrantes() {
    for kind in WeatherKind::ALL {
        let label = kind.label();
        assert_eq!(
            parse(&format!("/clima {label}")),
            Ok(Some(Command::Weather(Request::Force(kind))))
        );
        let local = LocalWeather::from_args(&["--clima".into(), label.into()]);
        assert_eq!(local.forced, Some(kind));
    }
    assert_eq!(parse("/clima"), Ok(Some(Command::Weather(Request::Show))));
    assert_eq!(
        parse("clima auto"),
        Ok(Some(Command::Weather(Request::Auto)))
    );
    assert!(parse("clima lluvia nieve").is_err());
    assert!(parse("clima desconocido").is_err());
}

#[test]
fn solo_clasico_con_volumen_y_calidad_alta_modifica_la_luz_y_recibe_gotas() {
    let (mut args, _) = crate::parse_args(
        [
            "vx-game",
            "--vertical-classic",
            "--graphics",
            "alto",
            "--no-rivers",
        ]
        .map(str::to_owned)
        .to_vec(),
    );
    let mut local = LocalWeather {
        forced: Some(WeatherKind::Rain),
        ..Default::default()
    };
    let world = Streamer::new(1, args.kind, args.seed, 1);
    let wind = Weather::new(u64::from(args.seed));
    let eye = [0.5, 400.0, 0.5];
    let day = AtmosphereConfig::for_stream_radius(3).expect("radio válido");
    for preset in [
        GraphicsPreset::Low,
        GraphicsPreset::Medium,
        GraphicsPreset::High,
        GraphicsPreset::Ultra,
    ] {
        args.graphics_preset = Some(preset);
        for mode in [CloudMode::Volumetric, CloudMode::Layer] {
            args.clouds = Some(mode);
            let v = local
                .update(&args, &world, eye, &wind)
                .expect("clima de Clásico");
            assert_eq!(v.coverage(), 1.0);
            assert_eq!(v.clouds().band[3], 1.0);
            let mut sky = day;
            v.apply_light(&mut sky, eye[1]);
            sky.validate().expect("atmósfera válida");
            let full = matches!(preset, GraphicsPreset::High | GraphicsPreset::Ultra)
                && mode == CloudMode::Volumetric;
            assert_eq!(
                v.precipitation(&mut local.roofs, &world, eye, sky.sky_light)
                    .is_some(),
                full
            );
            if full {
                assert_eq!(v.clouds().band[0], 1034.0);
                assert!(sky.sky_light[0] < day.sky_light[0]);
                assert!(sky.light_color[0] < sky.sky_light[0]);
                let mut above = day;
                v.apply_light(&mut above, 3000.0);
                assert_eq!(above, day);
            } else {
                assert_eq!(sky, day);
                assert_eq!(v.clouds().band[0], 0.0);
                assert_eq!(v.clouds().climate, [0.0; 4]);
            }
        }
    }
    args.clouds = Some(CloudMode::Off);
    assert!(local.update(&args, &world, eye, &wind).is_none());
    args.clouds = Some(CloudMode::Volumetric);
    args.cloud_coverage = Some(0.0);
    let view = local
        .update(&args, &world, eye, &wind)
        .expect("cobertura manual");
    assert_eq!(view.front.precipitation, 0.0);
    assert_eq!(view.front.overcast, 0.0);
    args.cloud_coverage = None;
    args.kind = WorldKind::VerticalScenic;
    assert!(local.update(&args, &world, eye, &wind).is_none());
}

#[test]
fn tormenta_filtra_estrellas_y_conserva_la_noche() {
    let mut sky = AtmosphereConfig::for_stream_radius(3).expect("radio válido");
    sky.sky_light = [0.05, 0.08, 0.12];
    sky.light_color = [0.08; 3];
    sky.star_visibility = 1.0;
    sky.fog_density = 0.0;
    let mut front = front::sample(1, 0, 0, 0, 384, Some(WeatherKind::Storm));
    front.flash = 0.0;
    let view = View {
        front,
        tick: 0,
        alpha: 0.0,
        seed: 1,
        full: true,
        wind: [0.0; 2],
    };
    view.apply_light(&mut sky, 390.0);
    assert_eq!(sky.star_visibility, 0.0);
    assert_eq!(sky.fog_density, 0.0);
    assert!(sky.sky_light[2] < 0.12 && sky.sky_light[2] > sky.sky_light[0]);
    sky.validate()
        .expect("la tormenta mantiene los rangos del shader");
}
