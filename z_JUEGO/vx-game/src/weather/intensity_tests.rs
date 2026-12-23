use super::*;
use crate::console::{parse, Command};

#[test]
fn niveles_de_consola_y_cli_se_corresponden_con_la_precipitacion_y_cobertura() {
    let (args, _) = crate::parse_args(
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
    let world = Streamer::new(1, args.kind, args.seed, 1);
    let wind = Weather::new(args.seed.into());
    for kind in [WeatherKind::Rain, WeatherKind::Snow] {
        let mut previous = [0.0; 3];
        for level in 1..=5 {
            let name = kind.label();
            assert_eq!(
                parse(&format!("/clima {name} {level}")),
                Ok(Some(Command::Weather(Request::At(kind, level))))
            );
            let mut state = LocalWeather::from_args(&["--clima".into(), format!("{name}:{level}")]);
            let view = state
                .update(&args, &world, [0.5, 390.0, 0.5], &wind)
                .expect("Clásico");
            let f = view.front;
            let values = [view.coverage(), f.overcast, f.precipitation];
            assert!(values.iter().zip(previous).all(|(&a, b)| a > b && a <= 1.0));
            assert_eq!(f.snow > 0.0, kind == WeatherKind::Snow);
            assert_eq!(f.storm > 0.0, kind == WeatherKind::Rain && level == 5);
            previous = values;
        }
    }
    for bad in [
        "auto 1",
        "nieve 6",
        "lluvia 0",
        "cumulos 4",
        "lluvia:5 2",
        "lluvia -1",
    ] {
        assert!(parse(&format!("clima {bad}")).is_err());
    }
}
