use super::*;

fn args(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

#[test]
fn los_mundos_verticales_nuevos_activan_rios_agua_y_cielo() {
    for command in [
        "vx-game --no-menu",
        "vx-game --no-menu --vertical-classic",
        "vx-game --no-menu --rivers",
    ] {
        let (parsed, _) = parse_args(args(command));
        assert!(parsed.rivers && parsed.water, "{command}");
        assert!(parsed.atmosphere && parsed.skylight, "{command}");
    }
}

#[test]
fn rivers_se_ignora_en_mundos_que_no_lo_admiten() {
    // El juego solo ofrece los dos mundos de biomas por CLI, así que el caso que se
    // ignora se reproduce como en el arnés: un `Args` con otro mundo y `rivers` activo.
    let (mut parsed, _) = parse_args(args("vx-game --vertical-classic --rivers"));
    parsed.kind = WorldKind::Plain;
    parsed.water = false;
    parsed.atmosphere = false;
    parsed.skylight = false;
    resolve_river_args(&mut parsed, Some(true));
    assert!(
        !parsed.rivers,
        "--rivers debe ignorarse en {:?}",
        parsed.kind
    );
    assert!(
        !parsed.water,
        "un --rivers ignorado no puede encender el agua"
    );
}

#[test]
fn el_reinicio_conserva_rivers() {
    let original = args(
        "--rivers --graphics alto --at 1 2 3 4 5 --water --radius 8 --time 07:00 --freeze-time",
    );
    let rolled = relaunch_argv(
        &original,
        &[("--graphics", 1), ("--radius", 1)],
        &["--graphics", "medio"],
    );
    assert!(
        rolled.iter().any(|arg| arg == "--rivers"),
        "el reinicio de la consola no puede perder --rivers"
    );
    assert!(rolled.iter().any(|arg| arg == "--water"));
    assert!(!rolled.iter().any(|arg| arg == "--radius"));
    // El argv reescrito se vuelve a leer como una sesión con ríos.
    let mut relaunched = vec!["vx-game".to_owned()];
    relaunched.extend(rolled);
    let (parsed, _) = parse_args(relaunched);
    assert!(parsed.rivers && parsed.water);
}

#[test]
fn sin_rivers_la_clave_del_mundo_no_cambia() {
    // Con --no-rivers la clave es la de siempre (`WorldSpec::new`, sin
    // capa de hidrografía), así que las partidas guardadas siguen abriendo igual.
    let (parsed, _) = parse_args(args("vx-game --seed 7 --no-rivers"));
    assert!(!parsed.rivers);
    assert!(!parsed.water);
    assert_eq!(
        world_key_for_args(&parsed),
        vx_core::world::WorldSpec::new(parsed.kind, parsed.seed).key()
    );
}

#[test]
fn con_rivers_la_clave_del_mundo_cambia() {
    // La capa entra en `gen_version`: un mundo con ríos no reabre la partida de uno sin
    // ellos. Es el cambio esperado, igual que en el arnés.
    let (parsed, _) = parse_args(args("vx-game --seed 7"));
    let stub = vx_core::gen::ChannelStub::new(parsed.seed);
    assert_ne!(
        world_key(&parsed, Some(&stub)),
        world_key(&parsed, None),
        "la clave del mundo debe distinguir con y sin capa"
    );
}

#[test]
fn rivers_cache_se_deriva_de_save_dir_o_flag_explicito() {
    let (sin_save, _) = parse_args(args("vx-game --rivers"));
    assert_eq!(resolve_rivers_cache_dir(&sin_save), None);

    let (con_save, _) = parse_args(args("vx-game --save-dir mundos/mi-mundo --rivers"));
    assert_eq!(
        resolve_rivers_cache_dir(&con_save),
        Some(std::path::PathBuf::from("mundos/mi-mundo").join("cache"))
    );

    let (explicito, _) = parse_args(args(
        "vx-game --save-dir mundos/mi-mundo --rivers --rivers-cache target/tmp/rc",
    ));
    assert_eq!(
        resolve_rivers_cache_dir(&explicito),
        Some(std::path::PathBuf::from("target/tmp/rc"))
    );
}

#[test]
fn world_key_sin_hornear_coincide_con_clave_esperada() {
    let (sin_rios, _) = parse_args(args("vx-game --seed 42 --no-rivers"));
    assert_eq!(world_key_for_args(&sin_rios), world_key(&sin_rios, None));

    let (con_rios, _) = parse_args(args("vx-game --seed 42"));
    let expected = vx_core::world::WorldSpec::with_hydro_id(
        con_rios.kind,
        con_rios.seed,
        Some(vx_core::gen::hydro::network::NETWORK_ID),
    )
    .key();
    assert_eq!(world_key_for_args(&con_rios), expected);
}

#[test]
fn ag1_solo_versiona_clasico_con_rios() {
    for (flags, expected) in [
        ("--vertical-classic --rivers", 0x0907),
        ("--vertical-classic --no-rivers", 9),
        ("--vertical --rivers", 0x0a06),
    ] {
        let (parsed, _) = parse_args(args(&format!("vx-game {flags}")));
        assert_eq!(
            world_key_for_args(&parsed).gen_version(),
            expected,
            "{flags}"
        );
    }
}

#[test]
fn relaunch_conserva_rivers_cache() {
    let original = args("--rivers --rivers-cache target/tmp/rc --graphics medio --radius 6");
    let rolled = relaunch_argv(&original, &[("--graphics", 1)], &["--graphics", "bajo"]);
    let mut relaunched = vec!["vx-game".to_owned()];
    relaunched.extend(rolled);
    let (parsed, _) = parse_args(relaunched);
    assert!(parsed.rivers);
    assert_eq!(
        parsed.rivers_cache,
        Some(std::path::PathBuf::from("target/tmp/rc"))
    );
}
