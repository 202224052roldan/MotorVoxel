use super::*;

#[test]
fn light_occlusion_needs_moving_lights_and_brings_the_torch_if_there_are_none() {
    let mut args = fixture();
    args.light_occlusion = true;
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(
        args.hand_light,
        "sin otras luces, la antorcha es la luz que se ocluye"
    );
    assert!(args.skylight);

    let mut args = fixture();
    args.light_occlusion = true;
    args.lights = Some(8);
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(
        !args.hand_light,
        "con luces de estrés no se añade la antorcha"
    );
}

pub(super) fn fixture() -> Args {
    Args {
        save_dir: None,
        max_frames: None,
        max_ticks: None,
        width: 1,
        height: 1,
        radius: 1,
        view_radius: None,
        kind: WorldKind::Plain,
        vertical_window: 0,
        vertical_speed: 60.0,
        altitude: None,
        pitch: None,
        time_of_day: None,
        day_length: None,
        freeze_time: false,
        time_speed: None,
        day_night: false,
        no_day_night: false,
        seed: 20261027,
        workers: 1,
        dispatch: 1,
        results: 1,
        inflight: 1,
        stream_budget_ms: 0.0,
        skylight: false,
        blocklight: false,
        hand_light: false,
        lights: None,
        lights_per_section: 8,
        light_occlusion: false,
        atmosphere: false,
        fog_density: None,
        fog_margin: None,
        fog_start: None,
        fog_scale: None,
        fog_off: false,
        no_aerial: false,
        no_emissive: false,
        no_biome_fog: false,
        clouds: None,
        cloud_coverage: None,
        cloud_detail: true,
        cloud_volume_size: 64,
        cloud_d_max: None,
        no_view_priority: false,
        full_ao: false,
        far_no_ao_radius: None,
        lod_volumetric: false,
        graphics: None,
        graphics_preset: None,
        spawn_at: None,
        fly: false,
        fov: None,
        sensitivity: None,
        hud: None,
        lighting_preset: None,
        auto_quality: false,
        quality_target_ms: None,
        lighting_quality: None,
        lighting_quality_features: None,
        water: false,
        rivers: false,
        rivers_cache: None,
        sim_blocks: false,
        creative: false,
        textures: TextureSource::Classic,
    }
}

#[test]
fn los_valores_de_lights_y_tier_se_acotan_con_mensaje_claro() {
    for value in ["0", "1", "8", "16", "32"] {
        assert_eq!(
            parse_light_count(value),
            Some(value.parse().unwrap()),
            "--lights {value}"
        );
    }
    for value in ["33", "-1", "x", "", "99999999999999999999"] {
        assert_eq!(parse_light_count(value), None, "--lights {value}");
    }
    for value in ["1", "4", "8", "16", "32"] {
        assert_eq!(
            parse_per_section(value),
            Some(value.parse().unwrap()),
            "--lights-per-section {value}"
        );
    }
    for value in ["0", "33", "-1", "x", ""] {
        assert_eq!(
            parse_per_section(value),
            None,
            "--lights-per-section {value}"
        );
    }
    assert_eq!(MAX_STRESS_LIGHTS, 32);
}

#[test]
fn los_flags_de_luces_implican_la_ruta_iluminada_y_validan_combinaciones() {
    let mut args = fixture();
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(
        args.skylight,
        "la ruta iluminada es la de serie desde JG-11"
    );
    assert!(args.lights.is_none());

    args.lights = Some(0);
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(
        args.skylight,
        "--lights 0 es el control del camino de luces"
    );

    let mut args = fixture();
    args.hand_light = true;
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(args.skylight);

    let mut args = fixture();
    args.lights_per_section = 4;
    assert!(
        resolve_light_args(&mut args).is_err(),
        "el tier sin camino de luces debe rechazarse"
    );

    let mut args = fixture();
    args.lights_per_section = 4;
    args.hand_light = true;
    assert!(resolve_light_args(&mut args).is_ok());
}

#[test]
fn atmosfera_implica_skylight_y_valida_la_densidad_por_radio() {
    let mut args = fixture();
    args.atmosphere = true;
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(args.skylight);
    let config = atmosphere_config(&args).expect("configuración P7");
    assert!(config.fog_density.is_finite());

    args.fog_density = Some(0.001);
    assert!(resolve_light_args(&mut args).is_ok());
    assert_eq!(
        atmosphere_config(&args).expect("override").fog_density,
        0.001
    );
}

#[test]
fn fog_density_solo_se_acepta_con_atmosfera() {
    let mut args = fixture();
    args.fog_density = Some(0.001);
    assert!(resolve_light_args(&mut args).is_err());
}
