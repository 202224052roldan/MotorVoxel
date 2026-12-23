use super::*;

fn classic() -> (Args, Streamer, Weather) {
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
    (args, world, wind)
}

#[test]
fn regional_solo_en_los_tres_presets_de_clasico() {
    let (mut args, world, wind) = classic();
    let mut weather = LocalWeather::default();
    let eye = [0.5, 440.0, -0.5];
    let mut settings = config::Settings::default();
    settings.region.calendar.clear_days = 5;
    settings.region.calendar.wet_days = 0;
    weather.settings = Some(settings);
    for p in [
        GraphicsPreset::High,
        GraphicsPreset::Ultra,
        GraphicsPreset::Medium,
        GraphicsPreset::Low,
    ] {
        args.graphics_preset = Some(p);
        args.clouds = Some(
            if matches!(p, GraphicsPreset::Medium | GraphicsPreset::Low) {
                CloudMode::Layer
            } else {
                CloudMode::Volumetric
            },
        );
        let view = weather.update(&args, &world, eye, &wind).expect("Clásico");
        let (map, cover) = weather.layers(&args, Some(view), &world, eye, [1.; 3]);
        assert!(cover.is_none());
        if matches!(p, GraphicsPreset::Low) {
            assert!(map.is_none());
            let climate = climate_at(args.seed, 0, -1);
            let original = front::sample(
                args.seed.into(),
                view.tick,
                climate.temperature,
                climate.humidity,
                surface_height(args.kind, 0, -1, args.seed),
                None,
            );
            assert_eq!(view.front.kind, original.kind);
            assert_eq!(view.front.precipitation, original.precipitation);
        } else {
            assert_eq!(map.unwrap().max_coverage, 0.);
            assert_eq!(view.front.kind, WeatherKind::Clear);
        }
    }
    args.graphics_preset = Some(GraphicsPreset::Ultra);
    args.clouds = Some(CloudMode::Off);
    assert!(weather.update(&args, &world, eye, &wind).is_none());
    args.clouds = Some(CloudMode::Volumetric);
    args.kind = WorldKind::VerticalScenic;
    assert!(weather.update(&args, &world, eye, &wind).is_none());
    let layers = weather.layers(&args, None, &world, eye, [1.0; 3]);
    assert!(layers.0.is_none() && layers.1.is_none());
}

#[test]
fn mapa_anclado_a_coordenadas_incluso_negativas_y_cobertura_manual_prioritaria() {
    use vx_render::clouds::{FRONT_SIDE, FRONT_STEP};
    let (mut args, world, wind) = classic();
    let mut weather = LocalWeather {
        settings: Some(config::Settings::default()),
        ..Default::default()
    };
    let mut eye = [-0.25, 410.0, 0.0];
    let view = weather.update(&args, &world, eye, &wind).unwrap();
    let previous = weather
        .layers(&args, Some(view), &world, eye, [1.; 3])
        .0
        .unwrap()
        .pixels
        .unwrap()
        .to_vec();
    assert_eq!(previous.len(), FRONT_SIDE * FRONT_SIDE);
    assert!(weather
        .layers(&args, Some(view), &world, eye, [1.; 3])
        .0
        .unwrap()
        .pixels
        .is_none());
    eye[0] += FRONT_STEP as f32;
    let next = weather
        .layers(&args, Some(view), &world, eye, [1.; 3])
        .0
        .unwrap()
        .pixels
        .unwrap();
    for (a, b) in previous
        .chunks_exact(FRONT_SIDE)
        .zip(next.chunks_exact(FRONT_SIDE))
    {
        assert_eq!(&a[1..], &b[..FRONT_SIDE - 1]);
    }
    args.cloud_coverage = Some(0.);
    let clear = weather.update(&args, &world, eye, &wind).unwrap();
    assert_eq!(clear.front.precipitation, 0.);
    assert!(weather
        .layers(&args, Some(clear), &world, eye, [1.; 3])
        .0
        .is_none());
}

#[test]
#[ignore = "medición manual en release, sin GPU"]
fn coste_clima_cpu() {
    use std::{hint::black_box, time::Instant};

    let (mut args, _, _) = classic();
    args.seed = 129;
    let world = Streamer::new(1, args.kind, args.seed, 1);
    let mut cfg = config::Settings::default();
    cfg.region.calendar.cycle_days = 1;
    cfg.region.calendar.clear_days = 0;
    cfg.region.calendar.wet_days = 1;
    cfg.region.calendar.rain_ticks = cfg.region.calendar.day_ticks;
    let mut local = LocalWeather {
        settings: Some(cfg),
        ..Default::default()
    };
    let eye = [535., 410., 518.];
    let wind = Weather::new(args.seed.into());
    let mut view = local.update(&args, &world, eye, &wind).unwrap();
    let mut measure = |name: &str, sample: &mut dyn FnMut(View)| {
        let mut times = Vec::new();
        for i in 0..=500 {
            view.tick = 10_000 + 10 * i;
            let start = Instant::now();
            sample(view);
            if i > 0 {
                times.push(start.elapsed().as_nanos());
            }
        }
        times.sort_unstable();
        let mean = times.iter().sum::<u128>() / times.len() as u128;
        println!(
            "{name} en ns por refresco, media {mean}, p50 {}, p99 {}",
            times[249], times[494]
        );
    };
    measure("manto", &mut |v| {
        black_box(
            local
                .snow
                .frame(cfg, v, false, (&mut local.roofs, &world), eye, [1.; 3]),
        );
    });
    measure("mapa", &mut |v| {
        black_box(local.grid.update(&cfg.region, v, eye));
    });
}
