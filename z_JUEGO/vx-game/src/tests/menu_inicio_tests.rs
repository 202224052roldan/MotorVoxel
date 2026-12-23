use super::*;

fn args(line: &str) -> Vec<String> {
    let mut argv = vec!["vx-game".to_owned()];
    argv.extend(line.split_whitespace().map(str::to_owned));
    argv
}

/// Carpeta temporal propia de cada test (bajo TMP), limpiada al empezar.
fn temp_root(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("vx-game-inicio-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("carpeta temporal");
    dir
}

/// Sesión de pantalla de inicio con la carpeta de mundos en TMP y el jugador ya creado
/// (los menús de pausa lo necesitan para no tocar la ventana).
fn menu_app(root: &std::path::Path) -> App {
    let (args, _) = parse_args(args(""));
    let mut app = App::new(args);
    app.menu_session = true;
    app.worlds_root = root.to_path_buf();
    app.viewport = (1280, 720);
    app.settings_path = root.join(settings::FILE_NAME);
    app.play = Some(first_person::FirstPerson::new(
        [136.5, 389.0, 80.5],
        0.0,
        0.0,
    ));
    app.screen = Some(Screen::Home);
    app.rebuild_menu();
    app
}

#[test]
fn crear_mundo_empieza_en_nombre_aunque_inicio_tenga_un_boton_crear() {
    // «Crear mundo» en el inicio y «Crear» en su pantalla comparten el id `crear`: el foco
    // no debe pasar de una pantalla a otra.
    let root = temp_root("foco-crear");
    let mut app = menu_app(&root);
    app.menu.key(ui::NavKey::Down);
    assert_eq!(app.menu.focused(), Some("crear"));
    app.ui_activate("crear");
    assert_eq!(app.screen, Some(Screen::CreateWorld));
    assert_eq!(app.menu.focused(), Some("nombre"));
    for expected in ["semilla", "tipo", "rios", "crear"] {
        app.menu.key(ui::NavKey::Down);
        assert_eq!(app.menu.focused(), Some(expected));
    }
}

/// Escribe un mundo de prueba en la raíz de mundos.
fn world(root: &std::path::Path, name: &str, kind: worlds::WorldType, rivers: bool) {
    let meta = worlds::WorldMeta::new(name, 99, kind, rivers);
    worlds::create(root, &meta).expect("mundo de prueba");
}

#[test]
fn sin_mundo_y_sin_no_menu_se_abre_la_pantalla_de_inicio() {
    assert!(start_menu(&args("")), "sin mundo se abre el menú");
    assert!(start_menu(&args("--frames 10 --graphics bajo")));
    assert!(!start_menu(&args("--no-menu")), "--no-menu juega sin menú");
    assert!(!start_menu(&args("--save-dir partidas/mundo")));
    assert!(!start_menu(&args("--save-dir partidas/mundo --no-menu")));
    assert!(!from_menu(&args("")));
    assert!(from_menu(&args("--from-menu")));
}

#[test]
fn los_flags_de_pruebas_siguen_funcionando_con_no_menu() {
    let line = "--no-menu --frames 60 --graphics bajo --time 18:00 --seed 7 \
                --vertical-classic --rivers --save-dir partidas/x";
    let (parsed, _) = parse_args_with(args(line), &settings::Settings::default());
    assert_eq!(parsed.max_frames, Some(60));
    assert_eq!(parsed.seed, 7);
    assert_eq!(parsed.kind, WorldKind::VerticalBiomes);
    assert_eq!(parsed.time_of_day, Some(18 * 60));
    assert!(
        parsed.rivers && parsed.water,
        "--rivers sigue implicando --water"
    );
    assert_eq!(
        parsed.save_dir,
        Some(std::path::PathBuf::from("partidas/x"))
    );
    // Los flags del menú no ensucian el análisis ni cambian los valores de serie.
    let (plain, _) = parse_args(args("--no-menu --from-menu"));
    assert_eq!(plain.seed, 20261027);
    assert_eq!(plain.kind, WorldKind::VerticalScenic);
}

#[test]
fn la_pausa_de_un_mundo_del_menu_guarda_y_vuelve_al_inicio() {
    let root = temp_root("pausa");
    let mut app = menu_app(&root);
    app.menu_session = false;
    app.from_menu = true;
    app.args.save_dir = Some(root.join("mundos").join("aldea"));
    app.open_pause();
    let layout = app.menu.layout(app.viewport);
    assert_eq!(layout.rows[3].lines[0], "Guardar y volver al inicio");
    assert!(app.ui_activate("salir"));
    let argv = app.relaunch.clone().expect("pide reinicio sin mundo");
    assert!(
        !argv.iter().any(|arg| arg == "--save-dir"),
        "volver al inicio no elige mundo: {argv:?}"
    );
    assert!(argv.iter().any(|arg| arg == "--width"), "{argv:?}");
    assert!(
        start_menu(&argv),
        "el proceso nuevo abre la pantalla de inicio"
    );
}

#[test]
fn un_mundo_abierto_a_mano_conserva_guardar_y_salir() {
    let root = temp_root("manual");
    let mut app = menu_app(&root);
    app.menu_session = false;
    app.args.save_dir = Some(root.join("partidas").join("manual"));
    app.open_pause();
    let layout = app.menu.layout(app.viewport);
    assert_eq!(layout.rows[3].lines[0], "Guardar y salir");
    assert!(app.ui_activate("salir"));
    assert!(
        app.relaunch.is_none(),
        "sin --from-menu el cierre es el de siempre"
    );
}

#[test]
fn crear_escribe_el_mundo_los_ajustes_y_lo_abre() {
    let root = temp_root("crear");
    let mut app = menu_app(&root);
    assert!(!app.ui_activate("crear"));
    assert_eq!(app.screen, Some(Screen::CreateWorld));
    app.ui_activate("nombre");
    app.editor.clear_input();
    app.editor.type_text("Aldea de prueba");
    app.ui_activate("nombre");
    app.ui_activate("semilla");
    app.editor.type_text("texto raro");
    app.rebuild_menu();
    let layout = app.menu.layout(app.viewport);
    let create = layout
        .rows
        .iter()
        .find(|row| row.lines.iter().any(|line| line == "Crear"))
        .expect("botón Crear visible")
        .area;
    app.ui_pointer([create.x + create.w / 2.0, create.y + create.h / 2.0]);
    assert!(app.ui_press(), "crear entra en el mundo");
    let dir = root.join("aldea-de-prueba");
    assert!(dir.is_dir(), "la carpeta sale del nombre saneado");
    let meta = worlds::read_meta(&dir).expect("mundo.txt legible");
    assert_eq!(meta.name, "Aldea de prueba");
    assert_eq!(meta.seed, worlds::seed_from_text("texto raro"));
    assert_eq!(meta.kind, worlds::WorldType::Classic);
    assert!(meta.rivers);
    let copied = std::fs::read_to_string(dir.join(settings::FILE_NAME))
        .expect("los ajustes del menú se copian al mundo nuevo");
    assert!(
        copied.contains("distancia ="),
        "la distancia efectiva del menú se copia: {copied}"
    );
    let entry = worlds::Entry {
        folder: String::from("aldea-de-prueba"),
        meta,
        compat: worlds::Compat::Ok,
    };
    assert_eq!(
        app.relaunch.as_ref(),
        Some(&worlds::enter_argv(&root, &entry))
    );
}

#[test]
fn abrir_por_cli_respeta_el_modo_de_rios_de_la_partida() {
    let root = temp_root("rios-cli");
    let meta = worlds::WorldMeta::new("Aldea", 99, worlds::WorldType::Classic, false);
    let dir = worlds::create(&root, &meta).expect("mundo guardado");
    let argv = vec![
        String::from("vx-game"),
        String::from("--vertical-classic"),
        String::from("--seed"),
        String::from("99"),
        String::from("--save-dir"),
        dir.to_string_lossy().into_owned(),
    ];
    let expected = worlds::expected_key(&meta);
    let (parsed, _) = parse_args(argv.clone());
    assert_eq!(world_key_for_args(&parsed), expected, "solo mundo.txt");

    worlds::write_test_save(&dir, &meta, expected.gen_version());
    std::fs::remove_file(dir.join(worlds::META_NAME)).expect("quitar metadatos de la prueba");
    let (parsed, _) = parse_args(argv.clone());
    assert_eq!(world_key_for_args(&parsed), expected, "solo world.vxed");

    let mut argv = argv;
    argv.push(String::from("--rivers"));
    let (parsed, _) = parse_args(argv);
    assert!(parsed.rivers, "el flag explícito tiene prioridad");
    assert_ne!(world_key_for_args(&parsed), expected);
}

#[test]
fn save_dir_valida_mundo_txt_aunque_haya_override_de_rios() {
    let root = temp_root("meta-cli-invalida");
    let dir = root.join("partida");
    std::fs::create_dir_all(&dir).expect("carpeta");
    std::fs::write(
        dir.join(worlds::META_NAME),
        "nombre = Aldea\nsemilla = 99\ntipo = clasico\nrios = ilegible\n",
    )
    .expect("metadatos");
    let argv = vec![
        String::from("vx-game"),
        String::from("--vertical-classic"),
        String::from("--no-rivers"),
        String::from("--save-dir"),
        dir.to_string_lossy().into_owned(),
    ];

    let (parsed, _) = parse_args(argv);
    assert!(!parsed.rivers, "el override sigue teniendo prioridad");
    let error = worlds::validate_save_dir_meta(&dir).expect_err("metadatos ilegibles");
    assert!(
        matches!(&error, worlds::Compat::Damaged(reason) if reason.contains("rios debe ser si o no")),
        "{error:?}"
    );

    std::fs::write(
        dir.join(worlds::META_NAME),
        format!(
            "formato = {}\nnombre = Aldea\nsemilla = 99\ntipo = clasico\nrios = no\n",
            worlds::FORMAT_VERSION + 1
        ),
    )
    .expect("formato futuro");
    let error = worlds::validate_save_dir_meta(&dir).expect_err("formato futuro");
    assert_eq!(
        error,
        worlds::Compat::NewerFormat(worlds::FORMAT_VERSION + 1)
    );
}

fn save_args(root: &std::path::Path) -> Vec<String> {
    vec![
        String::from("vx-game"),
        String::from("--save-dir"),
        root.to_string_lossy().into_owned(),
    ]
}

#[test]
fn al_reabrir_se_recupera_el_jugador_de_esa_partida() {
    let root = temp_root("jugador-guardado");
    let (mut args, _) = parse_args(save_args(&root));
    let spawn = initial_player(&args).play.player.pos;
    let mut player = first_person::FirstPerson::new([20.5, 430.0, -81.75], 0.9, -0.2);
    let mut bar = inventory::Hotbar::starter();
    assert!(bar.select(9), "Cincel en la décima ranura");
    assert_eq!(bar.add_finite(inventory::Item::Block(vx_core::CLAY), 7), 0);
    let clock = player_save::SavedClock {
        minute: Some(18 * 60 + 30),
        speed: Some(2.5),
        frozen: Some(true),
    };
    player_save::save(&root, &player, &bar, clock).expect("primer guardado");
    player.player.teleport([950.125, 443.5, -620.25]);
    player.player.set_flying(true);
    player_save::save(&root, &player, &bar, clock).expect("reemplazar la última posición");

    let reopened = initial_player(&args);
    assert_eq!(reopened.play.player.pos, player.player.pos);
    assert_eq!(
        (reopened.play.yaw, reopened.play.pitch),
        (player.yaw, player.pitch)
    );
    assert!(reopened.play.player.flying);
    assert_eq!(reopened.hotbar, Some(bar.clone()));
    assert_eq!(reopened.clock, Some(clock));

    // `--at` manda en posición y mirada, pero no borra barra ni reloj: el
    // relanzamiento del mismo mundo pasa la posición por argumentos y el inventario
    // solo vive en jugador.txt.
    args.spawn_at = Some([1.0, 450.0, 2.0, 45.0, -10.0]);
    let overridden = initial_player(&args);
    assert_eq!(overridden.play.player.pos, [1.0, 450.0, 2.0]);
    assert_eq!(overridden.play.yaw, 45.0_f64.to_radians());
    assert_eq!(overridden.hotbar, Some(bar));
    assert_eq!(overridden.clock, Some(clock));

    // Un jugador dañado no impide arrancar.
    args.spawn_at = None;
    std::fs::write(
        root.join("jugador.txt"),
        "posicion = NaN 443 -620\nmirada = 0.9 -0.2\nvuelo = si\n",
    )
    .expect("guardado de jugador dañado");
    assert_eq!(initial_player(&args).play.player.pos, spawn);
}

#[test]
fn un_guardado_antiguo_sin_barra_ni_reloj_sigue_abriendo() {
    let root = temp_root("jugador-antiguo");
    let (args, _) = parse_args(save_args(&root));
    std::fs::write(
        root.join("jugador.txt"),
        "posicion = 4 5 6\nmirada = 0.5 -0.1\nvuelo = no\n",
    )
    .expect("guardado anterior a JG-5");
    let initial = initial_player(&args);
    assert_eq!(initial.play.player.pos, [4.0, 5.0, 6.0]);
    assert_eq!(initial.play.yaw, 0.5);
    assert_eq!(initial.hotbar, None, "sin barra guardada no se inventa");
    assert_eq!(initial.clock, None, "sin reloj guardado no se inventa");
}

#[test]
fn una_barra_guardada_ilegible_no_pierde_la_posicion() {
    let root = temp_root("jugador-barra-rota");
    let (args, _) = parse_args(save_args(&root));
    std::fs::write(
        root.join("jugador.txt"),
        "posicion = 7 8 9\nmirada = 0.25 -0.5\nvuelo = si\nhotbar_1 = piedra 0\n",
    )
    .expect("guardado con barra inválida");
    let initial = initial_player(&args);
    assert_eq!(initial.play.player.pos, [7.0, 8.0, 9.0]);
    assert!(initial.play.player.flying);
    assert_eq!(initial.hotbar, None, "la barra inválida se descarta");
}

#[test]
fn el_reloj_guardado_no_pisa_las_opciones_explicitas() {
    let saved = player_save::SavedClock {
        minute: Some(18 * 60),
        speed: Some(3.0),
        frozen: Some(false),
    };
    let mut args = day_clock_args();
    let mut clock = day_clock::GameClock::new(daytime_from_args(&args), args.freeze_time);
    apply_saved_clock(&mut clock, &args, saved);
    assert_eq!(clock.clock_minutes(), 18 * 60);
    assert_eq!(clock.speed(), 3.0);
    assert!(!clock.frozen());

    args.time_of_day = Some(6 * 60);
    args.time_speed = Some(1.5);
    args.freeze_time = true;
    let mut clock = day_clock::GameClock::new(daytime_from_args(&args), args.freeze_time);
    clock.set_speed(1.5).expect("velocidad explícita");
    apply_saved_clock(
        &mut clock,
        &args,
        player_save::SavedClock {
            frozen: Some(false),
            ..saved
        },
    );
    assert_eq!(clock.clock_minutes(), 6 * 60, "--time manda");
    assert_eq!(clock.speed(), 1.5, "--time-speed manda");
    assert!(clock.frozen(), "--freeze-time manda");
}

#[test]
fn cada_mundo_conserva_su_barra_y_su_reloj() {
    let root_a = temp_root("mundo-a");
    let root_b = temp_root("mundo-b");
    let play = first_person::FirstPerson::new([1.5, 20.0, 3.5], 0.1, -0.2);
    let (args_a, _) = parse_args(save_args(&root_a));
    let (args_b, _) = parse_args(save_args(&root_b));

    let mut bar_a = inventory::Hotbar::starter();
    assert!(bar_a.select(9));
    assert_eq!(
        bar_a.add_finite(inventory::Item::Block(vx_core::CLAY), 3),
        0
    );
    let mut bar_b = inventory::Hotbar::empty();
    assert!(bar_b.set_slot(
        5,
        inventory::Slot::finite(inventory::Item::Block(vx_core::ICE), 9)
    ));
    assert!(bar_b.select(5));
    let clock_a = player_save::SavedClock {
        minute: Some(60),
        speed: Some(2.0),
        frozen: Some(false),
    };
    let clock_b = player_save::SavedClock {
        minute: Some(1200),
        speed: Some(0.5),
        frozen: Some(true),
    };
    player_save::save(&root_a, &play, &bar_a, clock_a).expect("mundo A");
    player_save::save(&root_b, &play, &bar_b, clock_b).expect("mundo B");

    let a = initial_player(&args_a);
    let b = initial_player(&args_b);
    assert_eq!(a.hotbar, Some(bar_a));
    assert_eq!(b.hotbar, Some(bar_b));
    assert_eq!(a.clock, Some(clock_a));
    assert_eq!(b.clock, Some(clock_b));
    assert_ne!(a.hotbar, b.hotbar, "cada mundo tiene su inventario");
    assert_ne!(a.clock, b.clock, "cada mundo tiene su reloj");
}

#[test]
fn el_cierre_no_persiste_reservas_de_ediciones_en_vuelo() {
    let root = temp_root("jugador-reserva");
    let play = first_person::FirstPerson::new([1.0, 2.0, 3.0], 0.0, 0.0);
    let bar = inventory::Hotbar::starter();
    let clay = inventory::Item::Block(vx_core::CLAY);
    let mut pending = inventory::PendingEdits::default();
    pending.reserve_grant(42, clay);
    assert!(
        pending.can_grant(&bar, clay),
        "la reserva existe en memoria"
    );
    player_save::save(&root, &play, &bar, player_save::SavedClock::default())
        .expect("guardado con reserva");
    let saved = player_save::load(&root)
        .expect("leer jugador")
        .expect("hay jugador");
    let saved_bar = saved.hotbar.expect("la barra confirmada sí se guarda");
    assert_eq!(saved_bar, bar);
    assert_eq!(
        saved_bar.slot_index_of(clay),
        None,
        "la reserva no se guarda"
    );
}

fn day_clock_args() -> Args {
    let (args, _) = parse_args(vec![String::from("vx-game"), String::from("--no-menu")]);
    args
}

#[test]
fn crear_con_nombre_vacio_avisa_y_no_crea_nada() {
    let root = temp_root("vacio");
    let mut app = menu_app(&root);
    app.ui_activate("crear");
    app.draft.name = String::from("   ");
    app.rebuild_menu();
    assert!(!app.ui_activate("crear"));
    assert!(app.relaunch.is_none());
    assert_eq!(app.screen, Some(Screen::CreateWorld));
    assert!(app.notice.is_some(), "un aviso explica por qué no se crea");
    assert!(worlds::scan(&root).is_empty());
}

#[test]
fn la_lista_muestra_los_mundos_y_entrar_relanza_con_su_argv() {
    let root = temp_root("lista");
    world(&root, "Zeta", worlds::WorldType::Landscape, false);
    world(&root, "alfa", worlds::WorldType::Classic, true);
    let mut app = menu_app(&root);
    assert!(!app.ui_activate("jugar"));
    assert_eq!(app.screen, Some(Screen::Worlds));
    assert_eq!(app.worlds.len(), 2);
    let layout = app.menu.layout(app.viewport);
    // Ordenada por nombre; cada fila enseña el nombre y, a la derecha, tipo y ríos.
    assert_eq!(layout.rows[1].lines[0], "alfa");
    assert_eq!(layout.rows[1].detail.as_deref(), Some("Clásico · ríos"));
    assert_eq!(layout.rows[2].lines[0], "Zeta");
    assert_eq!(layout.rows[2].detail.as_deref(), Some("Paisaje · sin ríos"));
    // La fila de lista se traduce a su mundo y «Entrar» relanza con su argv.
    assert!(!app.ui_activate_item(0));
    assert_eq!(app.screen, Some(Screen::WorldActions));
    assert_eq!(app.selected_world, Some(0));
    assert!(app.ui_activate("entrar"));
    let expected = worlds::enter_argv(&root, &app.worlds[0]);
    assert_eq!(app.relaunch.as_ref(), Some(&expected));
}

#[test]
fn borrar_pide_confirmacion_y_solo_borra_ese_mundo() {
    let root = temp_root("borrar");
    world(&root, "Aldea", worlds::WorldType::Landscape, false);
    world(&root, "Bosque", worlds::WorldType::Classic, false);
    let mut app = menu_app(&root);
    app.ui_activate("jugar");
    // Orden alfabético: «Aldea» es la primera fila.
    assert!(!app.ui_activate_item(0));
    assert!(!app.ui_activate("borrar"));
    assert_eq!(app.screen, Some(Screen::DeleteWorld));
    let layout = app.menu.layout(app.viewport);
    assert!(
        layout.rows[1].lines.join(" ").contains("Aldea"),
        "la confirmación nombra el mundo"
    );
    assert!(!app.ui_activate("borrar_siempre"));
    assert_eq!(app.screen, Some(Screen::Worlds));
    assert_eq!(app.worlds.len(), 1);
    assert!(!root.join("aldea").exists());
    assert!(root.join("bosque").is_dir(), "los demás mundos siguen ahí");
}

#[test]
fn cancelar_el_borrado_por_boton_o_escape_conserva_el_mundo() {
    let root = temp_root("cancelar-borrado");
    world(&root, "Aldea", worlds::WorldType::Classic, false);
    let mut app = menu_app(&root);
    app.ui_activate("jugar");
    app.ui_activate_item(0);

    for cancel_with_button in [true, false] {
        assert!(!app.ui_activate("borrar"));
        assert_eq!(app.screen, Some(Screen::DeleteWorld));
        let should_exit = if cancel_with_button {
            app.ui_activate("cancelar")
        } else {
            app.ui_back()
        };
        assert!(!should_exit);
        assert_eq!(app.screen, Some(Screen::WorldActions));
        assert_eq!(app.selected_world, Some(0));
        assert!(root.join("aldea").is_dir());
    }
}

#[test]
fn la_calidad_del_menu_se_guarda_sin_cerrar_el_juego() {
    let root = temp_root("calidad");
    let mut app = menu_app(&root);
    assert!(
        !app.ui_step("calidad", 1),
        "sin mundo no hay reinicio que pedir"
    );
    assert!(app.relaunch.is_none(), "el menú no se cierra");
    assert_eq!(
        app.args.graphics_preset,
        Some(graphics::GraphicsPreset::Low)
    );
    assert_eq!(app.settings.graphics, Some(graphics::GraphicsPreset::Low));
    assert!(
        app.settings_path.is_file(),
        "el valor queda en ajustes.txt para el próximo mundo"
    );
    let radius = app.args.radius;
    assert!(!app.ui_step("distancia", 1));
    assert!(app.relaunch.is_none());
    assert_eq!(app.args.radius, radius + 1);
    assert_eq!(app.settings.radius, Some(radius + 1));
}

#[test]
fn el_valor_de_un_campo_largo_ensena_el_final() {
    assert_eq!(fit_field_value("corto"), "corto");
    let largo = "0123456789012345678901234567890";
    let fitted = fit_field_value(largo);
    assert_eq!(fitted.chars().count(), 22);
    assert!(fitted.starts_with(".."), "{fitted}");
    assert!(
        fitted.ends_with("90"),
        "se ve el final, donde está el cursor"
    );
}

/// Crea un mundo cuyo guardado es de otra versión del generador y devuelve su carpeta.
fn old_world(root: &std::path::Path, name: &str) -> std::path::PathBuf {
    let meta = worlds::WorldMeta::new(name, 5, worlds::WorldType::Landscape, false);
    let dir = worlds::create(root, &meta).expect("mundo de prueba");
    let old = worlds::expected_key(&meta).gen_version() - 1;
    worlds::write_test_save(&dir, &meta, old);
    dir
}

#[test]
fn un_mundo_de_version_antigua_se_marca_y_entrar_no_cierra_el_juego() {
    let root = temp_root("version-antigua");
    world(&root, "Bueno", worlds::WorldType::Landscape, false);
    old_world(&root, "Viejo");
    let mut app = menu_app(&root);
    app.ui_activate("jugar");
    let layout = app.menu.layout(app.viewport);
    assert_eq!(layout.rows[1].lines[0], "Bueno");
    assert_eq!(layout.rows[1].detail.as_deref(), Some("Paisaje · sin ríos"));
    assert_eq!(layout.rows[2].lines[0], "Viejo");
    assert_eq!(layout.rows[2].detail.as_deref(), Some("versión antigua"));
    // «Entrar» en el viejo: no relanza ni sale, se queda en sus acciones con el motivo.
    assert!(!app.ui_activate_item(1));
    assert_eq!(app.screen, Some(Screen::WorldActions));
    assert!(!app.ui_activate("entrar"), "no hay que cerrar el juego");
    assert!(app.relaunch.is_none(), "no se intenta abrir");
    assert_eq!(app.screen, Some(Screen::WorldActions));
    let notice = app.notice.clone().expect("aviso con la causa");
    assert!(notice.contains("«Viejo»"), "{notice}");
    assert!(notice.contains("versión antigua del generador"), "{notice}");
    let text: Vec<String> = app
        .menu
        .layout(app.viewport)
        .rows
        .iter()
        .map(|row| row.lines.join(" "))
        .collect();
    assert!(
        text.iter().any(|line| line.contains("versión antigua")),
        "el aviso se ve en pantalla: {text:?}"
    );
    // El mundo bueno sigue abriendo.
    app.ui_back();
    assert!(!app.ui_activate_item(0));
    assert!(app.ui_activate("entrar"));
    assert!(app.relaunch.is_some());
}

#[test]
fn la_ficha_no_repite_el_motivo_ni_lleva_espacios_dobles() {
    let root = temp_root("version-antigua-duplicado");
    old_world(&root, "Viejo");
    let mut app = menu_app(&root);
    app.ui_activate("jugar");
    app.ui_activate_item(0);
    app.ui_activate("entrar");
    let lines: Vec<String> = app
        .menu
        .layout(app.viewport)
        .rows
        .iter()
        .map(|row| row.lines.join(" "))
        .collect();
    let reasons = lines
        .iter()
        .filter(|line| line.contains("versión antigua del generador"))
        .count();
    assert_eq!(reasons, 1, "el motivo sale una sola vez: {lines:?}");
    let message = app.notice.clone().expect("aviso");
    assert!(!message.contains("  "), "sin espacios dobles: {message}");
}

#[test]
fn un_mundo_de_version_antigua_se_puede_borrar() {
    let root = temp_root("version-antigua-borrar");
    let dir = old_world(&root, "Viejo");
    let mut app = menu_app(&root);
    app.ui_activate("jugar");
    assert!(!app.ui_activate_item(0));
    assert!(!app.ui_activate("borrar"));
    assert_eq!(app.screen, Some(Screen::DeleteWorld));
    assert!(!app.ui_activate("borrar_siempre"));
    assert_eq!(app.screen, Some(Screen::Worlds));
    assert!(app.worlds.is_empty());
    assert!(!dir.exists());
}

#[test]
fn la_comprobacion_se_repite_al_entrar_aunque_la_lista_estuviera_al_dia() {
    // El guardado cambió después de leer la lista: la fila decía «ok» y ya no lo es.
    let root = temp_root("version-cambia");
    let meta = worlds::WorldMeta::new("Cambia", 9, worlds::WorldType::Classic, false);
    let dir = worlds::create(&root, &meta).expect("mundo");
    let mut app = menu_app(&root);
    app.ui_activate("jugar");
    assert!(app.worlds[0].compat.is_ok());
    worlds::write_test_save(&dir, &meta, worlds::expected_key(&meta).gen_version() - 1);
    app.ui_activate_item(0);
    assert!(!app.ui_activate("entrar"));
    assert!(app.relaunch.is_none());
    assert!(matches!(
        app.worlds[0].compat,
        worlds::Compat::OldVersion { .. }
    ));
}

#[test]
fn un_mundo_que_no_abre_en_el_arranque_vuelve_al_inicio_con_el_motivo() {
    // La sesión pasa a la pantalla de inicio (sin `--save-dir`) y conserva el motivo
    // en `--menu-error`.
    let message = worlds::Compat::OldVersion {
        saved: 4,
        current: 5,
    }
    .message("Viejo")
    .expect("mensaje");
    let argv = menu_error_argv(&message);
    assert_eq!(argv.len(), 2, "el mensaje va como un solo argumento");
    let mut full = vec![String::from("vx-game")];
    full.extend(argv);
    assert!(start_menu(&full), "vuelve a la pantalla de inicio");
    assert_eq!(
        menu_error_from_argv(&full).as_deref(),
        Some(message.as_str())
    );
    assert_eq!(menu_error_from_argv(&args("--no-menu")), None);
    // El flag no es desconocido para el intérprete de argumentos.
    let (parsed, _) = parse_args(full);
    assert!(parsed.save_dir.is_none());
    // La pantalla de inicio enseña el aviso.
    let root = temp_root("menu-error");
    let mut app = menu_app(&root);
    app.notice = Some(message.clone());
    app.rebuild_menu();
    let lines: Vec<String> = app
        .menu
        .layout(app.viewport)
        .rows
        .iter()
        .map(|row| row.lines.join(" "))
        .collect();
    assert!(
        lines.iter().any(|line| line.contains("No se puede abrir")),
        "{lines:?}"
    );
}

#[test]
fn el_nombre_del_error_de_apertura_es_la_carpeta_del_mundo() {
    assert_eq!(
        world_display_name(std::path::Path::new("mundos/mi-aldea")),
        "mi-aldea"
    );
}

#[test]
fn los_ajustes_del_inicio_vuelven_al_inicio() {
    let root = temp_root("ajustes");
    let mut app = menu_app(&root);
    assert!(!app.ui_activate("ajustes"));
    assert_eq!(app.screen, Some(Screen::Settings));
    app.ui_back();
    assert_eq!(app.screen, Some(Screen::Home));
    // Y desde la lista, Esc vuelve al inicio sin borrar nada.
    app.ui_activate("jugar");
    app.ui_back();
    assert_eq!(app.screen, Some(Screen::Home));
}
