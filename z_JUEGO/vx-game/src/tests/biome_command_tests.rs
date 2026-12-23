use super::*;
use vx_core::gen::biome::{find_scenic_biome, BiomeId, ScenicBiome};

fn at_spawn(classic: bool) -> App {
    let mut argv = vec!["vx-game".to_owned()];
    if classic {
        argv.push("--vertical-classic".into());
    }
    let (args, _) = parse_args(argv);
    let mut app = App::new(args);
    app.play = Some(first_person::FirstPerson::new(
        [136.5, 389.0, 80.5],
        0.0,
        0.0,
    ));
    app
}

fn submit(app: &mut App, line: &str) {
    app.console.type_text(line);
    let command = app
        .console
        .submit()
        .expect("orden escrita")
        .expect("orden válida");
    app.run_command(command);
}

#[test]
fn biome_muestra_la_misma_costa_que_f3() {
    let mut app = at_spawn(false);
    // La costa cambia de coordenadas al actualizar la generación.
    let [x, z] = find_scenic_biome(app.args.seed, ScenicBiome::ArchCoast, 4096)
        .expect("la semilla de prueba tiene costa de arcos");
    let ground = vx_core::gen::surface_height(app.args.kind, x, z, app.args.seed);
    app.play = Some(first_person::FirstPerson::new(
        [
            f64::from(x) + 0.5,
            f64::from(ground) + 1.0,
            f64::from(z) + 0.5,
        ],
        0.0,
        0.0,
    ));
    submit(&mut app, "/biome");
    let play = app.play.as_ref().expect("jugador inicializado");
    let biome = surface_biome_at(app.args.kind, app.args.seed, play.block_xz());
    let lines = hud_lines(play, &app.args, &app.clock, 60.0, biome);
    let expected = "bioma · costa de arcos";
    assert_eq!(app.console.log().last(), Some(expected));
    assert!(lines.iter().any(|line| line == expected));
}

#[test]
fn locate_entrega_un_tp_valido_al_bioma_solicitado() {
    for (classic, name, target) in [
        (true, "taiga", WorldBiome::Classic(BiomeId::Taiga)),
        (
            false,
            "campos de agujas",
            WorldBiome::Scenic(vx_core::gen::biome::ScenicBiome::SpireFields),
        ),
    ] {
        let mut app = at_spawn(classic);
        let origin = app.play.as_ref().expect("jugador inicializado").player.pos;
        submit(&mut app, &format!("locate {name}"));
        let lines = app.console.log().collect::<Vec<_>>();
        assert!(lines[1].starts_with(name));
        assert!(lines[1].ends_with("bloques"));
        let teleport = lines[2].to_owned();
        assert_eq!(app.play.as_ref().unwrap().player.pos, origin);
        submit(&mut app, &teleport);
        let actual = app.play.as_ref().unwrap();
        let biome = surface_biome_at(app.args.kind, app.args.seed, actual.block_xz());
        assert_eq!(biome, Some(target));
        assert!(actual.player.pos[1] > f64::from(app.args.kind.sea_level()));
        submit(&mut app, "biome");
        assert_eq!(
            app.console.log().last(),
            Some(format!("bioma · {name}").as_str())
        );
    }
}

#[test]
fn locate_informa_si_el_mundo_clasico_no_tiene_el_bioma() {
    let mut app = at_spawn(true);
    submit(&mut app, "locate arcos");
    assert_eq!(
        app.console.log().last(),
        Some("costa de arcos solo aparece en el mundo Paisaje")
    );
}
