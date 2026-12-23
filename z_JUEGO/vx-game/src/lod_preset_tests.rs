use super::{graphics::GraphicsPreset, parse_args};

fn parse(values: &[&str]) -> (super::Args, Option<super::HorizonArgs>) {
    parse_args(
        std::iter::once("voxelcraft")
            .chain(values.iter().copied())
            .map(String::from)
            .collect(),
    )
}

#[test]
fn presets_enable_the_vertical_rings() {
    for (preset, radius, view, horizon) in [
        (GraphicsPreset::Low, 4, 416, None),
        (GraphicsPreset::Medium, 6, 608, None),
        (GraphicsPreset::High, 8, 4096, Some(4096)),
        (GraphicsPreset::Ultra, 10, 8192, Some(8192)),
    ] {
        let (args, config) = parse(&["--vertical", "--graphics", preset.name()]);
        assert!(args.lod_volumetric, "{preset:?}");
        assert_eq!(args.radius, radius, "{preset:?}");
        assert_eq!(args.view_radius, Some(view), "{preset:?}");
        assert_eq!(config.map(|config| config.radius), horizon, "{preset:?}");
    }

    let (args, horizon) = parse(&["--vertical-classic", "--graphics", "alto"]);
    assert!(args.lod_volumetric && horizon.is_some());

    // (El caso del mundo plano del arnés, sin `--vertical`, ya no existe en el juego: el
    // mundo es siempre el vertical con biomas.)

    let (args, horizon) = parse(&["--vertical", "--water"]);
    assert!(!args.lod_volumetric && horizon.is_none());
}

#[test]
fn explicit_settings_override_the_preset() {
    let flags = [
        "--vertical",
        "--radius",
        "7",
        "--view-radius",
        "4000",
        "--lod-horizon",
        "3000",
        "--far-no-ao-radius",
        "3",
    ];
    let preset = ["--graphics", "ultra"];
    for options in [[&preset[..], &flags[..]], [&flags[..], &preset[..]]] {
        let options: Vec<_> = options.into_iter().flatten().copied().collect();
        let (args, horizon) = parse(&options);
        let horizon = horizon.expect("horizonte explícito");
        assert_eq!(args.radius, 7);
        assert_eq!(args.view_radius, Some(4000));
        assert_eq!(args.far_no_ao_radius, Some(3));
        assert_eq!(horizon.radius, 3000);
        assert!(!horizon.use_default_view);

        let (args, _) = parse(&[&options[..], &["--full-ao"]].concat());
        assert_eq!(args.far_no_ao_radius, None);
    }
}

#[test]
fn no_lod_restores_the_previous_preset() {
    for (preset, radius, far_no_ao) in [
        ("bajo", 4, None),
        ("medio", 6, None),
        ("alto", 8, Some(4)),
        ("ultra", 12, Some(4)),
    ] {
        let (args, horizon) = parse(&["--vertical", "--no-lod", "--graphics", preset]);
        assert_eq!(args.radius, radius);
        assert_eq!(args.far_no_ao_radius, far_no_ao);
        assert_eq!(args.view_radius, None);
        assert!(!args.lod_volumetric && horizon.is_none());
    }

    let (args, horizon) = parse(&[
        "--vertical",
        "--graphics",
        "ultra",
        "--no-lod",
        "--lod-volumetric",
        "--radius",
        "7",
    ]);
    assert_eq!(args.radius, 7);
    assert_eq!(args.view_radius, Some(704));
    assert!(args.lod_volumetric && horizon.is_none());

    let (args, horizon) = parse(&[
        "--vertical",
        "--graphics",
        "alto",
        "--no-lod",
        "--lod-horizon",
        "3000",
    ]);
    assert!(args.lod_volumetric);
    assert_eq!(horizon.map(|config| config.radius), Some(3000));
}

#[test]
fn auto_preserves_gpu_selection_and_uses_the_chosen_rings() {
    for (gpu, backend, preset, horizon) in [
        ("DiscreteGpu", "Vulkan", GraphicsPreset::High, Some(4096)),
        ("IntegratedGpu", "Gl", GraphicsPreset::Low, None),
        ("IntegratedGpu", "Vulkan", GraphicsPreset::Medium, None),
    ] {
        let chosen = GraphicsPreset::auto_for(gpu, backend);
        assert_eq!(chosen, preset);
        let (args, config) = parse(&["--vertical", "--graphics", chosen.name()]);
        assert!(args.lod_volumetric);
        assert_eq!(config.map(|config| config.radius), horizon);
    }
}

#[test]
fn standard_depth_caps_preset_horizon_and_only_its_automatic_view() {
    let options = ["--vertical", "--graphics", "ultra"];
    for (extra, expected_horizon, expected_view) in [
        (&[][..], 2048, 2048),
        (&["--view-radius", "4000"][..], 2048, 4000),
        (&["--lod-horizon", "1024"][..], 1024, 1024),
    ] {
        let (mut args, horizon) = parse(&[&options[..], extra].concat());
        let mut horizon = horizon.expect("horizonte de Ultra");
        horizon.limit_for_standard_depth(&mut args);
        assert_eq!(horizon.radius, expected_horizon);
        assert_eq!(args.view_radius, Some(expected_view));
    }
}
