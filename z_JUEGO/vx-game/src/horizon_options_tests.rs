use super::{parse_args, parse_horizon_radius};

fn parse(values: &[&str]) -> (super::Args, Option<super::HorizonArgs>) {
    parse_args(
        std::iter::once("voxelcraft")
            .chain(values.iter().copied())
            .map(String::from)
            .collect(),
    )
}

#[test]
fn horizon_flag_checks_limits_and_implications() {
    assert_eq!(parse_horizon_radius("1024"), Some(1024));
    assert_eq!(parse_horizon_radius("8192"), Some(8192));
    for invalid in ["1023", "8193", "-1", "4096.0", ""] {
        assert_eq!(parse_horizon_radius(invalid), None, "{invalid:?}");
    }
    let (args, horizon) = parse(&["--vertical", "--skylight", "--lod-horizon", "4096"]);
    let horizon = horizon.expect("banderas válidas");
    assert_eq!(horizon.radius, 4096);
    assert!(horizon.use_default_view && args.lod_volumetric && args.atmosphere);
    assert_eq!(args.view_radius, Some(4096));
    let (args, horizon) = parse(&[
        "--vertical",
        "--skylight",
        "--lod-horizon",
        "8192",
        "--view-radius",
        "4096",
    ]);
    assert!(!horizon.expect("radio explícito válido").use_default_view);
    assert_eq!(args.view_radius, Some(4096));
    // Los ríos por defecto activan el agua y con ella la ruta iluminada.
    let (args, horizon) = parse(&["--vertical", "--lod-horizon", "4096"]);
    assert!(args.rivers && args.skylight);
    assert_eq!(horizon.expect("ruta iluminada").radius, 4096);

    // Desde JG-11 la ruta iluminada es la de serie, así que el horizonte ya no exige
    // banderas adicionales aunque se desactiven los ríos.
    let (args, horizon) = parse(&["--vertical", "--no-rivers", "--lod-horizon", "4096"]);
    assert!(args.skylight);
    assert_eq!(horizon.expect("ruta iluminada de serie").radius, 4096);
    assert_eq!(args.view_radius, Some(4096));
}
