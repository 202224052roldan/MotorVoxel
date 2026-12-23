use super::*;
use vx_render::clouds::CloudMode;

/// Sesión mínima con jugador y una ruta de ajustes en la carpeta temporal, para que los
/// tests no escriban en el directorio del repositorio.
fn app() -> App {
    let (args, _) = parse_args(vec!["vx-game".to_owned()]);
    let mut app = App::new(args);
    app.play = Some(first_person::FirstPerson::new(
        [136.5, 389.0, 80.5],
        0.0,
        0.0,
    ));
    app.viewport = (1280, 720);
    // Una carpeta por llamada: los tests corren en paralelo y otro `app()` borraría el
    // archivo de este entre la escritura y la comprobación.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    app.settings_path = std::env::temp_dir()
        .join(format!("vx-game-menu-{}-{n}", std::process::id()))
        .join(settings::FILE_NAME);
    let _ = std::fs::remove_file(&app.settings_path);
    app
}

fn args(line: &str) -> Vec<String> {
    let mut argv = vec!["vx-game".to_owned()];
    argv.extend(line.split_whitespace().map(str::to_owned));
    argv
}

#[test]
fn el_preset_conserva_vuelo_y_velocidad_al_relanzar() {
    let speed = 2.375;
    let mut original = app();
    original.run_command(console::Command::Fly(true));
    original.run_command(console::Command::TimeSpeed(speed));
    original.request_relaunch_change(Relaunch::Preset(graphics::GraphicsPreset::High));

    let argv = original.relaunch.take().expect("reinicio solicitado");
    let state = argv
        .iter()
        .rposition(|arg| arg == "--at")
        .expect("estado del jugador en los argumentos");
    let mut child = args("--no-rivers --graphics alto");
    child.extend_from_slice(&argv[state..]);
    let (parsed, _) = parse_args(child);

    assert!(initial_player(&parsed).play.player.flying);
    assert_eq!(App::new(parsed).clock.speed(), speed);
}

#[test]
fn el_radio_se_aplica_en_caliente_sin_perder_estado() {
    let mut app = app();
    app.session_argv = [
        "--save-dir",
        "partidas/mundo",
        "--seed",
        "7",
        "--from-menu",
        "--radius",
        "6",
    ]
    .map(String::from)
    .to_vec();
    app.run_command(console::Command::Fly(true));
    app.run_command(console::Command::TimeSpeed(0.0));
    let bar = app.hotbar.clone();

    app.request_relaunch_change(Relaunch::Radius(7));

    assert!(app.relaunch.is_none(), "el radio no pide reiniciar");
    assert_eq!(app.args.radius, 7);
    assert_eq!(app.clock.speed(), 0.0);
    assert!(app.play.as_ref().expect("jugador").player.flying);
    assert_eq!(app.hotbar, bar);
    assert_eq!(
        app.session_argv
            .iter()
            .filter(|arg| *arg == "--radius")
            .count(),
        1,
        "el radio se reemplaza, no se duplica"
    );
    for preserved in ["--save-dir", "partidas/mundo", "--seed", "7", "--from-menu"] {
        assert!(
            app.session_argv.iter().any(|arg| arg == preserved),
            "se perdió {preserved}: {:?}",
            app.session_argv
        );
    }

    // Un segundo cambio tampoco duplica el flag.
    app.request_relaunch_change(Relaunch::Radius(8));
    assert_eq!(
        app.session_argv
            .iter()
            .filter(|arg| *arg == "--radius")
            .count(),
        1
    );
    assert!(app.session_argv.iter().any(|arg| arg == "8"));
}

#[test]
fn el_relanzamiento_descarta_el_vuelo_y_la_velocidad_del_argv_anterior() {
    let original = args("--no-rivers --radius 8 --fly --time-speed 90 --graphics alto");
    let child = relaunch_argv(&original, &[("--radius", 1)], &["--radius", "7"]);
    let (parsed, _) = parse_args(child);

    assert_eq!(parsed.radius, 7);
    assert!(!parsed.fly);
    assert_eq!(App::new(parsed).clock.speed(), 1.0);
}

fn file_settings() -> settings::Settings {
    settings::Settings {
        graphics: Some(graphics::GraphicsPreset::High),
        radius: Some(9),
        clouds: Some(CloudMode::Volumetric),
        fog: false,
        fov: 70.0,
        sensitivity: 2.0,
        hud: false,
    }
}

#[test]
fn el_archivo_fija_los_ajustes_que_no_llegan_por_flags() {
    let (args, _) = parse_args_with(args(""), &file_settings());
    assert_eq!(args.graphics_preset, Some(graphics::GraphicsPreset::High));
    assert_eq!(args.radius, 9, "el archivo manda sobre el radio del preset");
    assert_eq!(args.clouds, Some(CloudMode::Volumetric));
    assert!(args.fog_off);
    assert_eq!(args.fov, Some(70.0));
    assert_eq!(args.sensitivity, Some(2.0));
    assert_eq!(args.hud, Some(false));
}

#[test]
fn los_flags_mandan_sobre_el_archivo() {
    let (args, _) = parse_args_with(
        args(
            "--graphics bajo --radius 3 --clouds off --fog-scale 1.5 --fov 90 --sensitivity 0.5 --hud on",
        ),
        &file_settings(),
    );
    assert_eq!(args.graphics_preset, Some(graphics::GraphicsPreset::Low));
    assert_eq!(args.radius, 3);
    assert_eq!(args.clouds, Some(CloudMode::Off));
    assert!(!args.fog_off, "--fog-scale manda sobre niebla = no");
    assert_eq!(args.fog_scale, Some(1.5));
    assert_eq!(args.fov, Some(90.0));
    assert_eq!(args.sensitivity, Some(0.5));
    assert_eq!(args.hud, Some(true));
}

#[test]
fn los_flags_de_la_sesion_se_validan() {
    assert_eq!(parse_fov("80"), Some(80.0));
    assert_eq!(parse_fov("60"), Some(60.0));
    assert_eq!(parse_fov("59.9"), None);
    assert_eq!(parse_fov("110.1"), None);
    assert_eq!(parse_fov("ochenta"), None);
    assert_eq!(parse_sensitivity("1.5"), Some(1.5));
    assert_eq!(parse_sensitivity("0.1"), None);
    assert_eq!(parse_sensitivity("nada"), None);
    assert_eq!(settings::parse_switch("off"), Some(false));
    assert_eq!(settings::parse_switch("SI"), Some(true));
    assert_eq!(settings::parse_switch("quizá"), None);
}

#[test]
fn la_carpeta_de_ajustes_sigue_a_save_dir() {
    assert_eq!(
        save_dir_from_argv(&args("--save-dir partidas/mundo")),
        Some(std::path::PathBuf::from("partidas/mundo"))
    );
    assert_eq!(save_dir_from_argv(&args("")), None);
    assert_eq!(save_dir_from_argv(&args("--save-dir --water")), None);
    assert_eq!(
        settings::Settings::path_for(Some(std::path::Path::new("partidas/mundo"))),
        std::path::Path::new("partidas/mundo").join(settings::FILE_NAME)
    );
}

#[test]
fn calidad_y_distancia_reinician_igual_que_los_comandos_de_consola() {
    // Consola: «preset alto» desde medio.
    let mut with_console = app();
    with_console.args.graphics_preset = Some(graphics::GraphicsPreset::Medium);
    with_console.run_command(console::Command::Preset(Some(
        graphics::GraphicsPreset::High,
    )));
    let expected = with_console
        .relaunch
        .clone()
        .expect("la consola pide reiniciar");

    // Ajustes: un paso a la derecha desde el mismo preset.
    let mut with_settings = app();
    with_settings.args.graphics_preset = Some(graphics::GraphicsPreset::Medium);
    with_settings.open_settings();
    assert!(with_settings.ui_step("calidad", 1));
    assert_eq!(with_settings.relaunch.as_ref(), Some(&expected));

    // El radio va en caliente: ni la consola ni los ajustes piden reiniciar.
    let mut with_console = app();
    with_console.args.radius = 8;
    with_console.run_command(console::Command::Radius(9));
    assert!(with_console.relaunch.is_none());
    assert_eq!(with_console.args.radius, 9);

    let mut with_settings = app();
    with_settings.args.radius = 8;
    with_settings.open_settings();
    assert!(!with_settings.ui_step("distancia", 1));
    assert!(with_settings.relaunch.is_none());
    assert_eq!(with_settings.args.radius, 9);
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("vx-game-jg13-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("carpeta temporal");
    dir
}

#[test]
fn volver_al_inicio_prepara_la_transicion_y_guarda_el_mundo() {
    let mut app = app();
    let root = temp_dir("inicio");
    app.args.save_dir = Some(root.clone());
    app.streamer = Some(Streamer::new(1, WorldKind::Plain, 42, 1));
    let hydro: Arc<dyn vx_core::gen::HydroLayer> = Arc::new(vx_core::gen::ChannelStub::new(42));
    app.hydro = Some(hydro);
    app.play = Some(first_person::FirstPerson::new(
        [10.5, 30.0, -4.5],
        0.5,
        -0.2,
    ));
    app.hotbar = inventory::Hotbar::empty();
    assert!(app.hotbar.set_slot(
        0,
        inventory::Slot::finite(inventory::Item::Block(vx_core::TORCH), 3)
    ));
    assert!(app.hotbar.select(0));
    app.clock.set_clock(18 * 60);
    let bar = app.hotbar.clone();

    let prepared = app.prepare_transition(vec![
        String::from("--width"),
        String::from("1280"),
        String::from("--height"),
        String::from("720"),
    ]);
    assert_eq!(prepared.target, TransitionTarget::Menu);
    assert!(prepared.carried_hotbar.is_none());
    assert!(app.menu_session);
    assert!(app.streamer.is_none());
    assert!(app.hydro.is_none(), "la pantalla de inicio no hereda ríos");
    assert_eq!(app.hotbar, bar, "la barra en memoria no se pierde");

    let saved = player_save::load(&root)
        .expect("leer jugador")
        .expect("jugador guardado");
    assert_eq!(saved.play.player.pos, [10.5, 30.0, -4.5]);
    assert_eq!((saved.play.yaw, saved.play.pitch), (0.5, -0.2));
    assert_eq!(saved.hotbar, Some(bar));
    assert_eq!(
        saved.clock.and_then(|clock| clock.minute),
        Some(18 * 60),
        "el reloj del mundo se guarda antes de salir"
    );
}

#[test]
fn cambiar_el_preset_del_mismo_mundo_conserva_rios_y_barra() {
    let root = temp_dir("mismo-mundo");
    let save = format!(
        "--save-dir {} --seed 42 --water --no-rivers",
        root.display()
    );
    let (world_args, _) = parse_args(args(&save));
    let mut app = App::new(world_args);
    app.play = Some(first_person::FirstPerson::new([1.0, 20.0, 2.0], 0.0, 0.0));
    app.streamer = Some(Streamer::new(1, WorldKind::Plain, 42, 1));
    let hydro: Arc<dyn vx_core::gen::HydroLayer> = Arc::new(vx_core::gen::ChannelStub::new(42));
    app.hydro = Some(hydro);
    let bar = app.hotbar.clone();

    let mut argv: Vec<String> = save.split_whitespace().map(str::to_owned).collect();
    argv.extend([String::from("--graphics"), String::from("alto")]);
    let prepared = app.prepare_transition(argv);

    assert_eq!(prepared.target, TransitionTarget::World);
    assert_eq!(
        prepared.carried_hotbar,
        Some(bar),
        "la barra viaja al mundo reabierto"
    );
    assert!(app.hydro.is_some(), "el mismo mundo reutiliza sus ríos");
    assert!(app.streamer.is_none(), "el streamer anterior se cerró");
    assert!(app.save_io.is_some(), "el guardado del mundo se reabrió");
    assert_eq!(
        app.args.graphics_preset,
        Some(graphics::GraphicsPreset::High)
    );
}

#[test]
fn una_apertura_invalida_vuelve_al_menu_con_el_error() {
    let root = temp_dir("apertura-invalida");
    let meta = worlds::WorldMeta::new(
        String::from("Mundo roto"),
        7,
        worlds::WorldType::Landscape,
        false,
    );
    let dir = worlds::create(&root, &meta).expect("mundo de prueba");
    let path = dir.join(worlds::META_NAME);
    let text = std::fs::read_to_string(&path).expect("mundo.txt");
    let broken = text.replace("formato = 1", "formato = 99");
    assert_ne!(text, broken, "el formato debe estar en mundo.txt");
    std::fs::write(&path, broken).expect("romper el formato");

    let save = format!("--save-dir {}", dir.display());
    let (world_args, _) = parse_args(args(&save));
    let mut app = App::new(world_args);
    let prepared = app.prepare_transition(save.split_whitespace().map(str::to_owned).collect());

    assert_eq!(prepared.target, TransitionTarget::Menu);
    assert!(app.menu_session);
    assert!(
        app.startup_notice.is_some(),
        "el motivo llega a la pantalla"
    );
    assert!(app.streamer.is_none());
    assert!(app.save_io.is_none(), "no queda un guardador abierto");
}

#[test]
fn preset_repetido_conserva_la_identidad_del_mundo_abierto_desde_el_menu() {
    let root = temp_dir("preset-menu");
    let meta = worlds::WorldMeta::new(
        String::from("Mundo"),
        123,
        worlds::WorldType::Landscape,
        true,
    );
    let world_dir = worlds::create(&root, &meta).expect("mundo scratch");
    let menu_argv = args("--width 1280 --height 720");
    let (menu_args, _) = parse_args(menu_argv.clone());
    let mut app = App::new(menu_args);
    app.session_argv = menu_argv[1..].to_vec();
    app.worlds_root = root.clone();
    app.worlds = worlds::scan(&root);
    app.selected_world = Some(0);
    assert!(app.enter_selected(), "entrar pide transición");
    let entered = app.relaunch.take().expect("argv del mundo");
    assert_eq!(
        app.prepare_transition(entered).target,
        TransitionTarget::World
    );
    app.play = Some(first_person::FirstPerson::new([1.0, 20.0, 2.0], 0.0, 0.0));

    // Dos presets seguidos: cada transición parte de la sesión efectiva anterior.
    for preset in [
        graphics::GraphicsPreset::Medium,
        graphics::GraphicsPreset::High,
    ] {
        app.request_relaunch_change(Relaunch::Preset(preset));
        let argv = app.relaunch.take().expect("el preset pide transición");
        assert!(argv.iter().any(|arg| arg == "--save-dir"), "{argv:?}");
        assert!(argv.iter().any(|arg| arg == "--from-menu"), "{argv:?}");
        assert_eq!(app.prepare_transition(argv).target, TransitionTarget::World);
        assert_eq!(app.args.save_dir, Some(world_dir.clone()));
        assert_eq!(app.args.seed, 123);
        assert!(app.args.rivers);
        assert!(app.from_menu, "el origen del menú se conserva");
        app.play = Some(first_person::FirstPerson::new([1.0, 20.0, 2.0], 0.0, 0.0));
    }
}

#[test]
fn el_cierre_resuelve_confirmaciones_antes_de_capturar_la_barra() {
    let root = temp_dir("cierre-confirmado");
    let save = format!(
        "--save-dir {} --seed 42 --water --no-rivers",
        root.display()
    );
    let (world_args, _) = parse_args(args(&save));
    let mut app = App::new(world_args);
    app.play = Some(first_person::FirstPerson::new([1.0, 20.0, 2.0], 0.0, 0.0));
    app.streamer = Some(Streamer::new(1, WorldKind::Plain, 42, 1));
    app.hotbar = inventory::Hotbar::empty();
    assert!(app.hotbar.set_slot(
        0,
        inventory::Slot::finite(inventory::Item::Block(vx_core::TORCH), 1)
    ));
    assert!(app.hotbar.select(0));
    // La última antorcha se colocó: el gasto espera confirmación.
    app.pending_edits
        .reserve_consume(99, 0, inventory::Item::Block(vx_core::TORCH));
    app.streamer
        .as_mut()
        .expect("streamer")
        .push_confirmed_edit(99, true);

    let mut argv: Vec<String> = save.split_whitespace().map(str::to_owned).collect();
    argv.extend([String::from("--graphics"), String::from("alto")]);
    let prepared = app.prepare_transition(argv);

    assert_eq!(prepared.target, TransitionTarget::World);
    let carried = prepared.carried_hotbar.expect("barra del mismo mundo");
    assert_eq!(carried.slot(0), None, "la última antorcha no reaparece");
    assert_eq!(
        app.audio.take_played(),
        vec![audio::Cue::BlockPlace],
        "una confirmación reproduce una vez"
    );
}

#[test]
fn un_fallo_al_guardar_el_jugador_conserva_la_sesion_para_reintentar() {
    let mut app = app();
    let root = temp_dir("reintento");
    app.args.save_dir = Some(root.clone());
    app.streamer = Some(Streamer::new(1, WorldKind::Plain, 42, 1));
    let blocker = root.join(format!(".jugador-{}.tmp", std::process::id()));
    std::fs::write(&blocker, b"ocupado").expect("temporal bloqueado");
    let menu = vec![
        String::from("--width"),
        String::from("1280"),
        String::from("--height"),
        String::from("720"),
    ];

    let prepared = app.prepare_transition(menu.clone());
    assert_eq!(prepared.target, TransitionTarget::Aborted);
    assert!(app.play.is_some(), "no se sale del mundo");
    assert!(app.streamer.is_some(), "el streamer sigue vivo");
    assert_eq!(app.args.save_dir, Some(root.clone()), "no cambian los args");
    assert!(!app.menu_session);
    assert!(app
        .hotbar_notice
        .as_ref()
        .is_some_and(|(message, _)| message.contains("jugador")));
    assert!(app.player_save_pending);
    app.break_selected("intento tras el fallo de guardado");
    assert!(app
        .hotbar_notice
        .as_ref()
        .is_some_and(|(message, _)| message.contains("antes de editar")));

    std::fs::remove_file(&blocker).expect("liberar temporal");
    let prepared = app.prepare_transition(menu);
    assert_eq!(prepared.target, TransitionTarget::Menu);
    assert!(app.play.is_none());
    assert!(app.streamer.is_none());
    assert!(!app.player_save_pending);
}

#[test]
fn esc_abre_la_pausa_y_el_menu_vuelve_al_juego() {
    let mut app = app();
    assert_eq!(app.screen, None);
    app.open_pause();
    assert_eq!(app.screen, Some(Screen::Pause));
    assert_eq!(app.menu.focused(), Some("volver"));
    app.ui_back();
    assert_eq!(app.screen, None);

    // «Ajustes» desde la pausa y Esc de vuelta (que guarda el archivo).
    app.open_pause();
    assert!(!app.ui_activate("ajustes"));
    assert_eq!(app.screen, Some(Screen::Settings));
    assert_eq!(app.menu.focused(), Some("calidad"));
    app.ui_back();
    assert_eq!(app.screen, Some(Screen::Pause));
    assert!(
        app.settings_path.exists(),
        "los ajustes se escriben al salir de la pantalla"
    );

    // «Salir» pide cerrar el bucle; main guarda la partida como al cerrar la ventana.
    assert!(app.ui_activate("salir"));
}

#[test]
fn los_ajustes_cambian_en_caliente() {
    let mut app = app();
    app.args.atmosphere = true;
    app.open_settings();

    let fov = app.fov_deg;
    assert!(!app.ui_step("campo_vision", 1));
    assert_eq!(app.fov_deg, fov + 1.0);
    for _ in 0..200 {
        app.ui_step("campo_vision", 1);
    }
    assert_eq!(app.fov_deg, settings::FOV_RANGE.1);

    // La sensibilidad llega al jugador en el acto y queda en el rango.
    let before = app.play.as_ref().expect("jugador").sensitivity;
    app.ui_step("sensibilidad", -1);
    let after = app.play.as_ref().expect("jugador").sensitivity;
    assert!(after < before, "{before} -> {after}");
    assert!((after - first_person::MOUSE_SENSITIVITY * f64::from(app.sensitivity)).abs() < 1.0e-12);

    // HUD y niebla, con los mismos caminos que la consola.
    let visible = app.hud.visible;
    app.ui_activate("hud");
    assert_eq!(app.hud.visible, !visible);
    assert!(app.fog_on());
    app.ui_activate("niebla");
    assert!(!app.fog_on());
    app.ui_activate("niebla");
    assert!(app.fog_on());
}

#[test]
fn el_raton_pulsa_la_fila_que_se_ve() {
    let mut app = app();
    app.open_pause();
    let layout = app.menu.layout(app.viewport);
    let ajustes = layout.rows[2].area;
    app.pointer = Some([ajustes.x + ajustes.w * 0.5, ajustes.y + ajustes.h * 0.5]);
    assert!(!app.ui_press());
    assert_eq!(app.screen, Some(Screen::Settings));
}

#[test]
fn el_clic_en_un_selector_lo_avanza() {
    let mut app = app();
    app.open_settings();
    let layout = app.menu.layout(app.viewport);
    // Fila 0 = título; la 1 es «Calidad gráfica».
    let area = layout.rows[1].area;
    app.pointer = Some([area.x + area.w * 0.5, area.y + area.h * 0.5]);
    // Sin preset fijado, el primer paso elige bajo y pide reiniciar, como la consola.
    assert!(app.ui_press());
    assert_eq!(app.settings.graphics, Some(graphics::GraphicsPreset::Low));
    assert!(app.relaunch.is_some());
}

#[test]
fn el_campo_de_vision_por_defecto_es_el_de_siempre() {
    let eye = Vec3::new(10.0, 540.0, -20.0);
    let look = eye + Vec3::new(80.0, -40.0, 60.0);
    let reference = camera_looking(
        eye,
        look,
        16.0 / 9.0,
        3000.0,
        vx_render::horizon::Depth::Standard,
    );
    let same = camera_looking_fov(
        eye,
        look,
        16.0 / 9.0,
        3000.0,
        vx_render::horizon::Depth::Standard,
        settings::DEFAULT_FOV,
    );
    assert_eq!(reference.view_proj, same.view_proj);
    let wide = camera_looking_fov(
        eye,
        look,
        16.0 / 9.0,
        3000.0,
        vx_render::horizon::Depth::Standard,
        settings::FOV_RANGE.1,
    );
    assert_ne!(reference.view_proj, wide.view_proj);
}

#[test]
fn los_selectores_ciclicos_dan_la_vuelta() {
    use graphics::GraphicsPreset;
    assert_eq!(
        next_preset(Some(GraphicsPreset::Ultra), 1),
        GraphicsPreset::Low
    );
    assert_eq!(
        next_preset(Some(GraphicsPreset::Low), -1),
        GraphicsPreset::Ultra
    );
    assert_eq!(next_preset(None, 1), GraphicsPreset::Low);
    assert_eq!(next_preset(None, -1), GraphicsPreset::Ultra);
    assert_eq!(next_cloud(CloudMode::Off, -1), CloudMode::Volumetric);
    assert_eq!(next_cloud(CloudMode::Volumetric, 1), CloudMode::Off);
    assert_eq!(fraction_of(80.0, settings::FOV_RANGE), 0.4);
    assert_eq!(fraction_of(200.0, settings::FOV_RANGE), 1.0);
}
