use super::*;

#[test]
fn biome_admite_barra_y_no_lleva_argumentos() {
    assert_eq!(parse(" /BIOME "), Ok(Some(Command::Biome)));
    assert_eq!(parse("biome arcos"), Err("uso: biome".into()));
}

#[test]
fn locate_acepta_nombres_clasicos_y_de_paisaje() {
    use vx_core::gen::biome::BiomeId;

    for (name, biome) in [
        ("ALTA MONTAÑA", WorldBiome::Classic(BiomeId::Alpine)),
        ("oceano", WorldBiome::Classic(BiomeId::Ocean)),
        (
            "deciduous_forest",
            WorldBiome::Classic(BiomeId::DeciduousForest),
        ),
        ("costa de arcos", WorldBiome::Scenic(ScenicBiome::ArchCoast)),
        ("agujas", WorldBiome::Scenic(ScenicBiome::SpireFields)),
    ] {
        assert_eq!(
            parse(&format!("/locate {name}")),
            Ok(Some(Command::Locate(biome)))
        );
    }
    assert_eq!(parse("locate"), Err("uso: locate <bioma>".into()));
    assert_eq!(
        parse("locate desconocido"),
        Err("bioma desconocido: desconocido".into())
    );
    assert_eq!(
        parse("locate cueva caliza"),
        Err("locate busca biomas de superficie".into())
    );
}

#[test]
fn time_set_acepta_alias_y_hhmm() {
    assert_eq!(
        parse("time set amanecer"),
        Ok(Some(Command::TimeSet(TimeOfDay::Clock(360))))
    );
    assert_eq!(
        parse("time set mediodia"),
        Ok(Some(Command::TimeSet(TimeOfDay::Clock(720))))
    );
    assert_eq!(
        parse("TIME SET MEDIODÍA"),
        Ok(Some(Command::TimeSet(TimeOfDay::Clock(720))))
    );
    assert_eq!(
        parse("time set atardecer"),
        Ok(Some(Command::TimeSet(TimeOfDay::Clock(1080))))
    );
    assert_eq!(
        parse("time set noche"),
        Ok(Some(Command::TimeSet(TimeOfDay::Clock(0))))
    );
    assert_eq!(
        parse("time set 07:30"),
        Ok(Some(Command::TimeSet(TimeOfDay::Clock(450))))
    );
    assert_eq!(
        parse("time set 23:59"),
        Ok(Some(Command::TimeSet(TimeOfDay::Clock(1439))))
    );
}

#[test]
fn time_set_rechaza_hhmm_invalido() {
    assert!(parse("time set 25:00").is_err());
    assert!(parse("time set 12:60").is_err());
    assert!(parse("time set 24:00").is_err());
    assert!(parse("time set 12:00:00").is_err());
    assert!(parse("time set :30").is_err());
}

#[test]
fn time_set_acepta_tick_entero() {
    assert_eq!(
        parse("time set 0"),
        Ok(Some(Command::TimeSet(TimeOfDay::Tick(0))))
    );
    assert_eq!(
        parse("time set 15000"),
        Ok(Some(Command::TimeSet(TimeOfDay::Tick(15_000))))
    );
    assert!(parse("time set -5").is_err());
    assert!(parse("time set mañana").is_err());
}

#[test]
fn time_freeze_acepta_los_tres_estados() {
    assert_eq!(
        parse("time freeze on"),
        Ok(Some(Command::TimeFreeze(Switch::On)))
    );
    assert_eq!(
        parse("time freeze OFF"),
        Ok(Some(Command::TimeFreeze(Switch::Off)))
    );
    assert_eq!(
        parse("time freeze Toggle"),
        Ok(Some(Command::TimeFreeze(Switch::Toggle)))
    );
    assert!(parse("time freeze").is_err());
    assert!(parse("time freeze si").is_err());
}

#[test]
fn time_speed_valida_rango_y_finitud() {
    assert_eq!(parse("time speed 0"), Ok(Some(Command::TimeSpeed(0.0))));
    assert_eq!(parse("time speed 2.5"), Ok(Some(Command::TimeSpeed(2.5))));
    assert_eq!(parse("time speed 100"), Ok(Some(Command::TimeSpeed(100.0))));
    assert!(parse("time speed -0.1").is_err());
    assert!(parse("time speed 100.1").is_err());
    assert!(parse("time speed NaN").is_err());
    assert!(parse("time speed inf").is_err());
    assert!(parse("time speed -inf").is_err());
    assert!(parse("time speed rapido").is_err());
}

#[test]
fn time_day_length_valida_rango() {
    let (lo, hi) = DAY_LENGTH_RANGE;
    assert_eq!(
        parse(&format!("time day_length {lo}")),
        Ok(Some(Command::TimeDayLength(lo)))
    );
    assert_eq!(
        parse("time day_length 25"),
        Ok(Some(Command::TimeDayLength(25)))
    );
    assert_eq!(
        parse(&format!("time day_length {hi}")),
        Ok(Some(Command::TimeDayLength(hi)))
    );
    assert!(parse(&format!("time day_length {}", lo - 1)).is_err());
    assert!(parse(&format!("time day_length {}", hi + 1)).is_err());
    assert!(parse("time day_length -10").is_err());
    assert!(parse("time day_length 10.5").is_err());
}

#[test]
fn preset_sin_argumento_con_mayusculas_y_auto_rechazado() {
    assert_eq!(parse("preset"), Ok(Some(Command::Preset(None))));
    assert_eq!(
        parse("preset bajo"),
        Ok(Some(Command::Preset(Some(GraphicsPreset::Low))))
    );
    assert_eq!(
        parse("preset MEDIO"),
        Ok(Some(Command::Preset(Some(GraphicsPreset::Medium))))
    );
    assert_eq!(
        parse("PRESET Alto"),
        Ok(Some(Command::Preset(Some(GraphicsPreset::High))))
    );
    assert_eq!(
        parse("preset ULTRA"),
        Ok(Some(Command::Preset(Some(GraphicsPreset::Ultra))))
    );
    assert!(parse("preset auto").is_err());
    assert!(parse("preset AUTO").is_err());
    assert!(parse("preset high").is_err());
}

#[test]
fn clouds_y_coverage() {
    assert_eq!(
        parse("clouds off"),
        Ok(Some(Command::Clouds(CloudMode::Off)))
    );
    assert_eq!(
        parse("clouds 2D"),
        Ok(Some(Command::Clouds(CloudMode::Layer)))
    );
    assert_eq!(
        parse("clouds volumetric"),
        Ok(Some(Command::Clouds(CloudMode::Volumetric)))
    );
    assert!(parse("clouds").is_err());
    assert!(parse("clouds 3d").is_err());

    assert_eq!(
        parse("clouds coverage auto"),
        Ok(Some(Command::CloudsCoverage(None)))
    );
    assert_eq!(
        parse("CLOUDS COVERAGE AUTO"),
        Ok(Some(Command::CloudsCoverage(None)))
    );
    assert_eq!(
        parse("clouds coverage 0"),
        Ok(Some(Command::CloudsCoverage(Some(0.0))))
    );
    assert_eq!(
        parse("clouds coverage 0.5"),
        Ok(Some(Command::CloudsCoverage(Some(0.5))))
    );
    assert_eq!(
        parse("clouds coverage 1"),
        Ok(Some(Command::CloudsCoverage(Some(1.0))))
    );
    assert!(parse("clouds coverage 1.5").is_err());
    assert!(parse("clouds coverage -0.1").is_err());
    assert!(parse("clouds coverage NaN").is_err());
    assert!(parse("clouds coverage inf").is_err());
}

#[test]
fn fog_todas_las_formas_y_limites() {
    assert_eq!(parse("fog on"), Ok(Some(Command::Fog(FogCommand::On))));
    assert_eq!(parse("fog OFF"), Ok(Some(Command::Fog(FogCommand::Off))));
    assert_eq!(
        parse("fog biome on"),
        Ok(Some(Command::Fog(FogCommand::Biome(true))))
    );
    assert_eq!(
        parse("fog biome off"),
        Ok(Some(Command::Fog(FogCommand::Biome(false))))
    );
    assert!(parse("fog biome").is_err());
    assert!(parse("fog biome auto").is_err());

    assert_eq!(
        parse("fog margin 0"),
        Ok(Some(Command::Fog(FogCommand::Margin(0.0))))
    );
    assert_eq!(
        parse(&format!("fog margin {MAX_FOG_MARGIN}")),
        Ok(Some(Command::Fog(FogCommand::Margin(MAX_FOG_MARGIN))))
    );
    assert!(parse("fog margin -1").is_err());
    assert!(parse(&format!("fog margin {}", MAX_FOG_MARGIN + 1.0)).is_err());
    assert!(parse("fog margin NaN").is_err());

    assert_eq!(
        parse("fog scale 0"),
        Ok(Some(Command::Fog(FogCommand::Scale(0.0))))
    );
    assert_eq!(
        parse(&format!("fog scale {MAX_FOG_SCALE}")),
        Ok(Some(Command::Fog(FogCommand::Scale(MAX_FOG_SCALE))))
    );
    assert!(parse("fog scale -0.5").is_err());
    assert!(parse(&format!("fog scale {}", MAX_FOG_SCALE + 0.5)).is_err());
    assert!(parse("fog scale inf").is_err());
    assert!(parse("fog").is_err());
}

#[test]
fn hud_fly_pos_y_help() {
    assert_eq!(parse("hud on"), Ok(Some(Command::Hud(HudCommand::On))));
    assert_eq!(parse("hud off"), Ok(Some(Command::Hud(HudCommand::Off))));
    assert_eq!(
        parse("HUD F3"),
        Ok(Some(Command::Hud(HudCommand::ToggleDebug)))
    );
    assert!(parse("hud").is_err());
    assert!(parse("hud f4").is_err());

    assert_eq!(parse("fly on"), Ok(Some(Command::Fly(true))));
    assert_eq!(parse("fly OFF"), Ok(Some(Command::Fly(false))));
    assert!(parse("fly").is_err());
    assert!(parse("fly toggle").is_err());

    assert_eq!(parse("pos"), Ok(Some(Command::Pos)));
    assert_eq!(parse("help"), Ok(Some(Command::Help)));
    assert_eq!(parse("?"), Ok(Some(Command::Help)));
    assert_eq!(parse("/?"), Ok(Some(Command::Help)));
    assert!(!HELP.is_empty());
}

#[test]
fn tp_absoluto_relativo_y_resolve() {
    assert_eq!(
        parse("tp 10 64 -20.5"),
        Ok(Some(Command::Tp([
            TpCoord::Absolute(10.0),
            TpCoord::Absolute(64.0),
            TpCoord::Absolute(-20.5),
        ])))
    );
    assert_eq!(
        parse("tp ~ ~5 ~-2.5"),
        Ok(Some(Command::Tp([
            TpCoord::Relative(0.0),
            TpCoord::Relative(5.0),
            TpCoord::Relative(-2.5),
        ])))
    );
    assert_eq!(
        parse("tp 0 ~12.5 ~"),
        Ok(Some(Command::Tp([
            TpCoord::Absolute(0.0),
            TpCoord::Relative(12.5),
            TpCoord::Relative(0.0),
        ])))
    );

    assert!((TpCoord::Absolute(42.0).resolve(10.0) - 42.0).abs() < 1e-12);
    assert!((TpCoord::Relative(0.0).resolve(10.0) - 10.0).abs() < 1e-12);
    assert!((TpCoord::Relative(5.0).resolve(10.0) - 15.0).abs() < 1e-12);
    assert!((TpCoord::Relative(-2.5).resolve(10.0) - 7.5).abs() < 1e-12);

    assert!(parse("tp 1 2").is_err());
    assert!(parse("tp NaN 0 0").is_err());
    assert!(parse("tp 0 ~inf 0").is_err());
    assert!(parse("tp 0 0 ~abc").is_err());
}

#[test]
fn give_acepta_material_con_cantidad_opcional_y_valida_limites() {
    assert_eq!(
        parse("give arcilla"),
        Ok(Some(Command::Give {
            item: Item::Block(vx_core::CLAY),
            count: 1,
        }))
    );
    assert_eq!(
        parse("/GIVE Arena 5"),
        Ok(Some(Command::Give {
            item: Item::Block(vx_core::SAND),
            count: 5,
        }))
    );
    assert_eq!(
        parse("give cincel"),
        Ok(Some(Command::Give {
            item: Item::chisel(),
            count: 1,
        }))
    );
    assert!(parse("give").is_err());
    assert!(parse("give arcilla 0").is_err());
    assert!(parse("give arcilla 65").is_err());
    assert!(parse("give cincel 2").is_err());
    assert!(parse("give agua").is_err());
    assert!(parse("give desconocido").is_err());
}

#[test]
fn radius_valida_limites_sin_acotar() {
    assert_eq!(parse("radius 2"), Ok(Some(Command::Radius(2))));
    assert_eq!(parse("radius 8"), Ok(Some(Command::Radius(8))));
    assert_eq!(parse("radius 16"), Ok(Some(Command::Radius(16))));
    assert!(parse("radius 1").is_err());
    assert!(parse("radius 17").is_err());
    assert!(parse("radius 0").is_err());
    assert!(parse("radius -4").is_err());
    assert!(parse("radius 4.5").is_err());
}

#[test]
fn barra_inicial_espacios_linea_vacia_y_errores_generales() {
    assert_eq!(parse(""), Ok(None));
    assert_eq!(parse("   \t  "), Ok(None));
    assert_eq!(
        parse("/time set noche"),
        Ok(Some(Command::TimeSet(TimeOfDay::Clock(0))))
    );
    assert_eq!(
        parse("  /TIME   SET   06:00  "),
        Ok(Some(Command::TimeSet(TimeOfDay::Clock(360))))
    );

    let err = parse("xyz").expect_err("comando desconocido");
    assert!(err.contains("xyz"), "{err}");
    assert!(err.contains("help"), "{err}");

    // Argumentos de más en cualquier comando son error.
    assert!(parse("pos extra").is_err());
    assert!(parse("help extra").is_err());
    assert!(parse("preset alto extra").is_err());
    assert!(parse("fly on extra").is_err());
    assert!(parse("hud f3 extra").is_err());
    assert!(parse("radius 8 10").is_err());
    assert!(parse("tp 1 2 3 4").is_err());
    assert!(parse("time set noche extra").is_err());
    assert!(parse("time speed 2 extra").is_err());
    assert!(parse("clouds 2d extra").is_err());
    assert!(parse("clouds coverage 0.5 extra").is_err());
    assert!(parse("fog on extra").is_err());
    assert!(parse("fog biome on extra").is_err());
    assert!(parse("fog margin 10 extra").is_err());
    assert!(parse("fog scale 1 extra").is_err());
}

#[test]
fn edicion_filtra_control_respeta_utf8_y_limite() {
    let mut console = Console::new();
    assert!(!console.is_open());
    console.open();
    assert!(console.is_open());
    console.toggle();
    assert!(!console.is_open());
    console.toggle();
    assert!(console.is_open());
    console.close();
    assert!(!console.is_open());

    console.type_text("añ\n\r\t\u{7f}\0í");
    assert_eq!(console.input(), "añí");
    console.backspace();
    assert_eq!(console.input(), "añ");
    console.backspace();
    assert_eq!(console.input(), "a");
    console.clear_input();
    assert_eq!(console.input(), "");
    console.backspace();
    assert_eq!(console.input(), "");

    // Límite por caracteres (char), no por bytes: 205 'ñ' (410 bytes) se recortan a 200.
    let many_enyes = "ñ".repeat(MAX_INPUT + 5);
    console.type_text(&many_enyes);
    assert_eq!(console.input().chars().count(), MAX_INPUT);
    assert_eq!(console.input().len(), MAX_INPUT * 'ñ'.len_utf8());
    console.type_text("z");
    assert_eq!(console.input().chars().count(), MAX_INPUT);
}

#[test]
fn submit_registra_comando_error_y_vacia_entrada() {
    let mut console = Console::default();
    assert_eq!(console.submit(), None);
    console.type_text("   ");
    assert_eq!(console.submit(), None);
    assert_eq!(console.input(), "");
    assert_eq!(console.log().count(), 0);

    console.type_text("help");
    assert_eq!(console.submit(), Some(Ok(Command::Help)));
    assert_eq!(console.input(), "");
    // `help` no imprime la ayuda sola: solo anota la línea enviada.
    let lines: Vec<&str> = console.log().collect();
    assert_eq!(lines, vec!["> help"]);

    console.type_text("desconocido");
    let result = console.submit().expect("resultado");
    let err = result.expect_err("debe fallar");
    let lines: Vec<&str> = console.log().collect();
    assert_eq!(lines, vec!["> help", "> desconocido", err.as_str()]);
}

#[test]
fn historial_navega_no_duplica_y_respeta_limite() {
    let mut console = Console::new();
    // Sin historial, las flechas no cambian la línea.
    console.history_prev();
    console.history_next();
    assert_eq!(console.input(), "");

    console.type_text("pos");
    assert_eq!(console.submit(), Some(Ok(Command::Pos)));
    // Repetir el mismo comando seguido no duplica la entrada en el historial.
    console.type_text("pos");
    assert_eq!(console.submit(), Some(Ok(Command::Pos)));
    console.type_text("help");
    assert_eq!(console.submit(), Some(Ok(Command::Help)));

    console.history_prev();
    assert_eq!(console.input(), "help");
    console.history_prev();
    assert_eq!(console.input(), "pos");
    // En la entrada más antigua no se sale ni se vacía.
    console.history_prev();
    assert_eq!(console.input(), "pos");
    console.history_next();
    assert_eq!(console.input(), "help");
    // Al pasar de la más reciente vuelve a la línea vacía.
    console.history_next();
    assert_eq!(console.input(), "");
    console.history_next();
    assert_eq!(console.input(), "");

    // Límite de HISTORY (50): las entradas más viejas se descartan.
    let mut full = Console::new();
    for i in 0..(HISTORY + 10) {
        full.type_text(&format!("time set {i}"));
        assert!(full.submit().is_some());
    }
    for _ in 0..(HISTORY + 5) {
        full.history_prev();
    }
    assert_eq!(full.input(), "time set 10");
}

#[test]
fn registro_respeta_limite_de_lineas() {
    let mut console = Console::new();
    for i in 0..(LOG_LINES + 15) {
        console.print(format!("linea {i}"));
    }
    let lines: Vec<&str> = console.log().collect();
    assert_eq!(lines.len(), LOG_LINES);
    assert_eq!(lines.first(), Some(&"linea 15"));
    assert_eq!(lines.last(), Some(&"linea 114"));
}

#[test]
fn locate_rio_y_lod_se_analizan_con_sus_limites() {
    assert_eq!(
        parse("locate rio"),
        Ok(Some(Command::LocateRiver {
            radius: None,
            min_width: None
        }))
    );
    assert_eq!(
        parse("/locate río 8192"),
        Ok(Some(Command::LocateRiver {
            radius: Some(8192),
            min_width: None
        }))
    );
    assert_eq!(
        parse("locate rio 16384 31"),
        Ok(Some(Command::LocateRiver {
            radius: Some(16384),
            min_width: Some(31)
        })),
    );
    assert!(parse("locate rio 100 0").is_err());
    assert!(parse("locate rio 100 36").is_err());
    assert!(parse("locate rio 100 31 extra").is_err());
    assert!(parse("locate rio 0").is_err());
    assert!(parse("locate rio 20000").is_err());
    assert!(parse("locate rio 100 extra").is_err());

    assert_eq!(parse("lod"), Ok(Some(Command::Lod(LodCommand::Status))));
    assert_eq!(parse("lod auto"), Ok(Some(Command::Lod(LodCommand::Auto))));
    assert_eq!(
        parse("lod recargar"),
        Ok(Some(Command::Lod(LodCommand::Reload)))
    );
    assert_eq!(
        parse("lod x2 20"),
        Ok(Some(Command::Lod(LodCommand::X2(RingTarget::Radius(20)))))
    );
    assert_eq!(
        parse("lod x2 off"),
        Ok(Some(Command::Lod(LodCommand::X2(RingTarget::Off))))
    );
    assert_eq!(
        parse("lod x4 auto"),
        Ok(Some(Command::Lod(LodCommand::X4(RingTarget::Auto))))
    );
    assert_eq!(
        parse("lod horizonte 4096"),
        Ok(Some(Command::Lod(LodCommand::Horizon(
            HorizonCommand::Radius(4096)
        ))))
    );
    assert_eq!(
        parse("lod horizonte off"),
        Ok(Some(Command::Lod(LodCommand::Horizon(HorizonCommand::Off))))
    );
    assert_eq!(
        parse("lod horizonte recargar"),
        Ok(Some(Command::Lod(LodCommand::Horizon(
            HorizonCommand::Reload
        ))))
    );
    assert_eq!(
        parse("lod vista 2500"),
        Ok(Some(Command::Lod(LodCommand::View(Some(2500)))))
    );
    assert_eq!(
        parse("lod vista auto"),
        Ok(Some(Command::Lod(LodCommand::View(None))))
    );

    assert!(parse("lod x2 0").is_err());
    assert!(parse("lod x4 99").is_err());
    assert!(parse("lod horizonte 512").is_err());
    assert!(parse("lod vista 32").is_err());
    assert!(parse("lod desconocido").is_err());
    assert!(
        HELP.len() < 18,
        "HELP debe caber entero en CONSOLE_LINES=18"
    );
}
