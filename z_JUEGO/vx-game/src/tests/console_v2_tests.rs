use super::*;

fn app_with_player(classic: bool, extra: &str) -> App {
    let mut argv = vec![
        String::from("vx-game"),
        String::from(if classic {
            "--vertical-classic"
        } else {
            "--vertical"
        }),
        String::from("--no-menu"),
    ];
    argv.extend(extra.split_whitespace().map(str::to_owned));
    let (args, horizon) = parse_args(argv);
    let mut app = App::new(args);
    app.horizon = horizon;
    app.play = Some(first_person::FirstPerson::new([0.5, 400.0, 0.5], 0.0, 0.0));
    app
}

fn run(app: &mut App, line: &str) {
    app.console.type_text(line);
    let command = app
        .console
        .submit()
        .expect("orden escrita")
        .expect("orden válida");
    app.run_command(command);
}

#[test]
fn locate_rio_avisa_con_rios_desactivados() {
    let mut app = app_with_player(true, "--no-rivers");
    run(&mut app, "locate rio");
    assert_eq!(app.console.log().last(), Some("sin ríos en esta sesión"));
}

#[test]
fn lod_controla_anillos_y_vista_en_caliente_sin_mover_radius() {
    let mut app = app_with_player(false, "--graphics alto");
    let base_radius = app.args.radius;
    assert_eq!(base_radius, 8);

    run(&mut app, "lod x2 18");
    assert_eq!(app.args.radius, base_radius);
    assert_eq!(app.effective_lod_radii(), (Some(18), Some(24)));

    run(&mut app, "lod x4 30");
    assert_eq!(app.args.radius, base_radius);
    assert_eq!(app.effective_lod_radii(), (Some(18), Some(30)));

    // No deja activar ×4 si ×2 está apagado.
    run(&mut app, "lod x2 off");
    assert_eq!(app.effective_lod_radii(), (None, None));
    assert!(!app.args.lod_volumetric);

    run(&mut app, "lod x4 30");
    assert_eq!(app.effective_lod_radii(), (None, None));
    assert!(app
        .console
        .log()
        .last()
        .is_some_and(|l| l.contains("no se puede activar ×4 sin ×2")));

    run(&mut app, "lod auto");
    assert_eq!(app.effective_lod_radii(), (Some(16), Some(24)));
    assert!(app.args.lod_volumetric);

    run(&mut app, "lod vista 3000");
    assert_eq!(app.args.view_radius, Some(3000));

    run(&mut app, "lod horizonte 2048");
    assert_eq!(app.horizon.map(|h| h.radius), Some(2048));

    run(&mut app, "lod horizonte off");
    assert!(app.horizon.is_none());
}

#[test]
fn lod_hud_line_resume_anillos_horizonte_y_vista() {
    assert_eq!(lod_hud_line(6, None, None, None), None);
    assert_eq!(
        lod_hud_line(8, Some((Some(16), Some(24))), Some(4096), Some(4096)),
        Some("lod ×1 8c · ×2 16c · ×4 24c · horiz 4096 b · vista 4096 b".to_owned())
    );
}

#[test]
fn f3_muestra_los_dibujos_y_residentes_del_anillo_y_del_horizonte() {
    let mut stats = FrameStats::default();
    stats.terrain_bands[1] = vx_render::TerrainBandStats {
        resident: 8,
        ready: 6,
        draws: 2,
        triangles: 120,
    };
    stats.horizon_draw = vx_render::HorizonDrawStats {
        tiles: 32,
        draws: 1,
        triangles: 2048,
    };

    assert_eq!(
        terrain_hud_lines(&stats).collect::<Vec<_>>(),
        [
            "×2 2/6 draws · 120 tris · 8 res",
            "Horizonte 1 draw · 2048 tris · 32 teselas",
        ]
    );
}
