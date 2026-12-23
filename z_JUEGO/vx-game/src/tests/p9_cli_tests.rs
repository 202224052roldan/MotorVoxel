use super::p6_cli_tests::fixture;
use super::*;
use vx_render::atmosphere::{
    quality_flags_from_list, DEFAULT_QUALITY_WHITE_POINT, QUALITY_ALL, QUALITY_AMBIENT,
    QUALITY_DITHER, QUALITY_FOG_HEIGHT, QUALITY_TONEMAP,
};

#[test]
fn sin_flag_de_calidad_la_configuracion_es_la_de_p7() {
    // Default apagado: ni bits, ni punto blanco, ni la implicación de atmósfera.
    let mut args = fixture();
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(args.lighting_quality.is_none());
    assert!(args.lighting_quality_features.is_none());
    assert!(!args.atmosphere);
    // Y el preset explícito "off" tampoco enciende nada.
    args.lighting_quality = Some("off".to_owned());
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(!args.atmosphere);
    assert!(args.lighting_quality_features.is_none());
}

#[test]
fn el_preset_alto_implica_atmosfera_y_enciende_todas_las_mejoras() {
    let mut args = fixture();
    args.lighting_quality = Some("high".to_owned());
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(
        args.atmosphere,
        "--lighting-quality high necesita la ruta de P7"
    );
    assert!(args.skylight, "la atmósfera implica la ruta iluminada");
    assert_eq!(args.lighting_quality_features, Some(QUALITY_ALL));
    let config = atmosphere_config(&args).expect("configuración P9");
    assert_eq!(config.quality_flags, QUALITY_ALL);
    // El tonemap del preset llega con su punto blanco, no inerte.
    assert!(config.quality_active(QUALITY_TONEMAP));
    assert_eq!(config.quality_white_point, DEFAULT_QUALITY_WHITE_POINT);
    assert!(config.quality_active(QUALITY_FOG_HEIGHT));
}

#[test]
fn cada_mejora_se_puede_apagar_sola_con_la_lista() {
    let mut args = fixture();
    args.lighting_quality = Some("high".to_owned());
    args.lighting_quality_features =
        Some(quality_flags_from_list("ambient,dither").expect("lista de dos mejoras"));
    assert!(resolve_light_args(&mut args).is_ok());
    let config = atmosphere_config(&args).expect("subconjunto");
    assert_eq!(config.quality_flags, QUALITY_AMBIENT | QUALITY_DITHER);
    assert!(config.quality_active(QUALITY_AMBIENT));
    assert!(config.quality_active(QUALITY_DITHER));
    // Todo lo demás queda apagado: el tonemap no lleva punto blanco y es inerte.
    assert!(!config.quality_active(QUALITY_TONEMAP));
    assert_eq!(config.quality_white_point, 0.0);
    assert!(!config.quality_active(QUALITY_FOG_HEIGHT));

    // Lista vacía = ninguna mejora (para comparar el camino de P7 con el mismo
    // binario y las mismas banderas de atmósfera).
    let mut args = fixture();
    args.lighting_quality = Some("high".to_owned());
    args.lighting_quality_features = Some(quality_flags_from_list("").expect("vacía"));
    assert!(resolve_light_args(&mut args).is_ok());
    let config = atmosphere_config(&args).expect("ninguna");
    assert_eq!(config.quality_flags, 0);
}

#[test]
fn la_lista_de_mejoras_sin_preset_es_un_error_y_los_nombres_se_validan() {
    let mut args = fixture();
    args.lighting_quality_features = Some(QUALITY_AMBIENT);
    assert!(
        resolve_light_args(&mut args).is_err(),
        "mejoras sueltas sin --lighting-quality high no se pueden configurar"
    );
    // El parseo de nombres rechaza lo desconocido y no acepta mayúsculas.
    assert!(quality_flags_from_list("ambient,inexistente").is_err());
    assert!(quality_flags_from_list("Tonemap").is_err());
    assert_eq!(
        quality_flags_from_list("torch, sundisc").expect("dos"),
        vx_render::atmosphere::QUALITY_TORCH | vx_render::atmosphere::QUALITY_SUN_DISC
    );
}

#[test]
fn los_presets_fijan_sus_valores_y_respetan_lo_que_se_pasa_a_mano() {
    use crate::graphics::GraphicsPreset;
    // Bajo: radio 4, sin mejoras de luz ni perspectiva aérea, ruta iluminada.
    let mut args = fixture();
    args.kind = WorldKind::VerticalScenic;
    apply_preset(&mut args, GraphicsPreset::Low, |_| false);
    assert_eq!(args.radius, 4);
    assert!(args.skylight && args.atmosphere);
    assert_eq!(args.lighting_quality, None);
    assert!(args.no_aerial);
    assert!(resolve_light_args(&mut args).is_ok());
    let config = atmosphere_config(&args).expect("bajo");
    assert_eq!(config.quality_flags, 0);
    assert_eq!(config.aerial_half_distance, 0.0);
    assert_eq!(args.stream_budget_ms, DEFAULT_STREAM_BUDGET_MS);

    // Alto: radio 8 y todas las mejoras.
    let mut args = fixture();
    args.kind = WorldKind::VerticalScenic;
    apply_preset(&mut args, GraphicsPreset::High, |_| false);
    assert!(resolve_light_args(&mut args).is_ok());
    assert_eq!(args.radius, 8);
    assert_eq!(args.stream_budget_ms, 8.0);
    let config = atmosphere_config(&args).expect("alto");
    assert_eq!(config.quality_flags, QUALITY_ALL);
    assert!(config.aerial_half_distance > 0.0);
    // Sin luces dinámicas no se tocan el tier ni la oclusión.
    assert_eq!(args.lights_per_section, 8);
    assert!(!args.light_occlusion);

    // Ultra con antorcha: tier 32 y oclusión de luces.
    let mut args = fixture();
    args.hand_light = true;
    apply_preset(&mut args, GraphicsPreset::Ultra, |_| false);
    assert!(resolve_light_args(&mut args).is_ok());
    assert_eq!(args.lights_per_section, 32);
    assert!(args.light_occlusion);

    // Lo que se pasa a mano manda: radio y calidad explícitos se conservan.
    let mut args = fixture();
    args.radius = 10;
    args.lighting_quality = Some("off".to_owned());
    args.stream_budget_ms = 3.0;
    apply_preset(&mut args, GraphicsPreset::Ultra, |flag| {
        flag == "--radius" || flag == "--lighting-quality" || flag == "--stream-budget-ms"
    });
    assert_eq!(args.radius, 10);
    assert_eq!(args.stream_budget_ms, 3.0);
    assert_eq!(args.lighting_quality.as_deref(), Some("off"));
}

#[test]
fn pitch_fija_el_angulo_vertical_y_conserva_ojo_y_rumbo() {
    let eye = Vec3::new(10.0, 540.0, -20.0);
    let look = eye + Vec3::new(80.0, -40.0, 60.0);
    for deg in [-85.0f32, -20.0, 0.0, 15.0, 45.0, 85.0] {
        let pitched = pitch_look(eye, look, deg);
        let dir = (pitched - eye).normalize();
        assert!((dir.y.asin().to_degrees() - deg).abs() < 1.0e-3, "{deg}");
        // El rumbo horizontal es el de la mirada original (80, 60).
        let flat = Vec3::new(dir.x, 0.0, dir.z).normalize();
        assert!((flat - Vec3::new(0.8, 0.0, 0.6)).length() < 1.0e-4, "{deg}");
    }
    // Mirada vertical: rumbo +X en vez de un vector nulo.
    let up = pitch_look(eye, eye + Vec3::Y, 30.0) - eye;
    assert!(up.x > 0.0 && up.z.abs() < 1.0e-4);
    // Fuera del tope se recorta; la cámara resultante es finita.
    let steep = pitch_look(eye, look, 120.0) - eye;
    assert!((steep.normalize().y.asin().to_degrees() - MAX_PITCH_DEG).abs() < 1.0e-3);
    let camera = camera_looking(
        eye,
        pitch_look(eye, look, 85.0),
        16.0 / 9.0,
        3000.0,
        vx_render::horizon::Depth::Standard,
    );
    assert!(camera.view_proj.iter().flatten().all(|v| v.is_finite()));
}

/// La geometría que justifica [`camera_near`]: la esquina del plano cercano queda siempre
/// dentro del hueco más pequeño al que puede llegar el ojo, tanto contra un techo
/// (`HEIGHT − EYE_HEIGHT = 0,18` bloques) como contra una pared (`HALF_WIDTH = 0,30`).
#[test]
fn el_plano_cercano_no_atraviesa_paredes_ni_techos() {
    use crate::player::{EYE_HEIGHT, HALF_WIDTH, HEIGHT};

    // Debe coincidir con el campo vertical de `camera_looking`.
    let fovy = 80f32.to_radians();
    let tan_half = (fovy * 0.5).tan();
    let ceiling = HEIGHT - EYE_HEIGHT;
    for depth in [
        vx_render::horizon::Depth::Reverse,
        vx_render::horizon::Depth::Standard,
    ] {
        let near = camera_near(depth);
        assert!(near > 0.0, "{depth:?}");
        for aspect in [16.0f32 / 9.0, 21.0f32 / 9.0] {
            let corner = near * (1.0 + tan_half * tan_half * (1.0 + aspect * aspect)).sqrt();
            let corner = f64::from(corner);
            assert!(
                corner < HALF_WIDTH,
                "{depth:?} en {aspect}: la esquina ({corner}) llega a la pared ({HALF_WIDTH})"
            );
            assert!(
                corner < ceiling,
                "{depth:?} en {aspect}: la esquina ({corner}) llega al techo ({ceiling})"
            );
        }
    }
}

#[test]
fn pitch_se_valida_en_la_linea_de_ordenes() {
    assert_eq!(parse_pitch("15"), Some(15.0));
    assert_eq!(parse_pitch("-85"), Some(-85.0));
    assert_eq!(parse_pitch("85.5"), None);
    assert_eq!(parse_pitch("NaN"), None);
    assert_eq!(parse_pitch("arriba"), None);
}

#[test]
fn la_hora_del_dia_sale_de_los_flags() {
    use vx_core::sim::daytime::{format_clock, START_MINUTE};
    let args = fixture();
    let time = daytime_from_args(&args);
    assert_eq!(time.clock_minutes(0), START_MINUTE);
    assert_eq!(time.day_ticks(), 30_000);
    let mut args = fixture();
    args.time_of_day = Some(22 * 60 + 30);
    args.day_length = Some(2);
    let time = daytime_from_args(&args);
    assert_eq!(format_clock(time.clock_minutes(0)), "22:30");
    assert_eq!(time.day_ticks(), 2_400);
    assert!(time.is_night(0));
    // El tick sale de microsegundos enteros; congelada, siempre 0.
    let elapsed = std::time::Duration::from_micros(3 * vx_core::sim::TICK_US + 7);
    assert_eq!(daytime_tick(elapsed, false), 3);
    assert_eq!(daytime_tick(elapsed, true), 0);
    let report = daytime_report(&time, 0, true);
    assert!(report.starts_with("[time] 22:30 | noche |"), "{report}");
    assert!(report.ends_with("| congelada"), "{report}");
}

#[test]
fn el_ciclo_de_dia_y_noche_va_por_defecto() {
    // C6: con la atmósfera, el ciclo corre sin flags; --no-day-night lo apaga.
    let mut args = fixture();
    args.atmosphere = true;
    assert!(day_night_enabled(&args), "sin flags, el ciclo corre");
    args.no_day_night = true;
    assert!(!day_night_enabled(&args), "--no-day-night: mediodía fijo");
    let mut args = fixture();
    args.atmosphere = true;
    args.time_of_day = Some(23 * 60);
    assert!(day_night_enabled(&args));
    assert!(day_night_requested(&args), "--time lo pide");
    args.atmosphere = false;
    assert!(
        !day_night_enabled(&args),
        "sin atmósfera no hay cielo que cambiar"
    );
    // A las 12:00 congeladas, el cielo es el de pleno día (imagen de siempre).
    let mut args = fixture();
    args.time_of_day = Some(12 * 60);
    let sky = daylight_sky(&daytime_from_args(&args), std::time::Duration::ZERO, true);
    assert!(sky.full_day);
    assert_eq!(sky.sun_direction, vx_render::atmosphere::SUN_DIRECTION);
    args.time_of_day = Some(0);
    let sky = daylight_sky(&daytime_from_args(&args), std::time::Duration::ZERO, true);
    assert!(!sky.full_day);
    assert!(
        sky.sun_direction[1] < 0.0,
        "a medianoche el sol está bajo el horizonte"
    );
}

#[test]
fn los_presets_encienden_las_nubes_en_los_mundos_de_biomas() {
    use vx_render::clouds::CloudMode;
    // B6: Bajo y Medio con la capa 2D; Alto y Ultra con volumétricas (en GL el backend
    // las cambia por la capa 2D con detalle).
    for (preset, mode, detail) in [
        (graphics::GraphicsPreset::Low, CloudMode::Layer, false),
        (graphics::GraphicsPreset::Medium, CloudMode::Layer, true),
        (graphics::GraphicsPreset::High, CloudMode::Volumetric, true),
        (graphics::GraphicsPreset::Ultra, CloudMode::Volumetric, true),
    ] {
        let mut args = fixture();
        args.kind = WorldKind::VerticalScenic;
        apply_preset(&mut args, preset, |_| false);
        assert_eq!(args.clouds, Some(mode), "{preset:?}");
        assert_eq!(args.cloud_detail, detail, "{preset:?}");
    }
    // `--clouds 2d` manda sobre el preset de Ultra.
    let mut args = fixture();
    args.kind = WorldKind::VerticalScenic;
    args.clouds = Some(CloudMode::Layer);
    apply_preset(&mut args, graphics::GraphicsPreset::Ultra, |flag| {
        flag == "--clouds"
    });
    assert_eq!(args.clouds, Some(CloudMode::Layer));
    // `--cloud-dmax` pide volumétricas si no se eligió modo.
    let mut args = fixture();
    args.cloud_d_max = Some(3200.0);
    assert!(resolve_light_args(&mut args).is_ok());
    assert_eq!(args.clouds, Some(CloudMode::Volumetric));
    assert!(args.atmosphere);
    // `--clouds off` manda sobre el preset.
    let mut args = fixture();
    args.kind = WorldKind::VerticalScenic;
    args.clouds = Some(CloudMode::Off);
    apply_preset(&mut args, graphics::GraphicsPreset::High, |flag| {
        flag == "--clouds"
    });
    assert_eq!(args.clouds, Some(CloudMode::Off));
    // En los mundos clásicos y = 800 no tiene sentido: el preset no las enciende.
    let mut args = fixture();
    apply_preset(&mut args, graphics::GraphicsPreset::High, |_| false);
    assert_eq!(args.clouds, None);
    // `--cloud-coverage` implica la capa y la atmósfera.
    let mut args = fixture();
    args.cloud_coverage = Some(0.3);
    assert!(resolve_light_args(&mut args).is_ok());
    assert_eq!(args.clouds, Some(CloudMode::Layer));
    assert!(args.atmosphere);
    // `--clouds volumetric` también pide la atmósfera; Ultra usa el ruido de 128³.
    let mut args = fixture();
    args.clouds = Some(CloudMode::Volumetric);
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(args.atmosphere);
    let mut args = fixture();
    args.kind = WorldKind::VerticalScenic;
    apply_preset(&mut args, graphics::GraphicsPreset::Ultra, |_| false);
    assert_eq!(args.cloud_volume_size, 128);
    apply_preset(&mut args, graphics::GraphicsPreset::High, |_| false);
    assert_eq!(args.cloud_volume_size, 64);
}

#[test]
fn el_clima_y_las_nubes_comparten_periodos() {
    use vx_core::sim::weather::{LAYER_PERIODS, LAYER_ROTATION_Q16, Q16};
    for (core, render) in LAYER_PERIODS.iter().zip(vx_render::clouds::LAYER_PERIODS) {
        assert_eq!(*core as f32, render);
    }
    for (core, render) in LAYER_ROTATION_Q16
        .iter()
        .zip(vx_render::clouds::LAYER_ROTATION)
    {
        assert!((*core as f32 / Q16 as f32 - render).abs() < 1.0e-4);
    }
}

#[test]
fn el_frame_de_nubes_sale_del_tick_entero() {
    let weather = vx_core::sim::weather::Weather::new(20_261_027);
    let elapsed = std::time::Duration::from_micros(123 * vx_core::sim::TICK_US + 25_000);
    let frame = cloud_frame(
        &weather,
        elapsed,
        3000.0,
        [0.0, 384.0, 0.0],
        None,
        vx_render::atmosphere::SUN_DIRECTION,
    );
    assert_eq!(frame.offsets, weather.layer_offsets_uv(123, 0.5));
    assert_eq!(frame.coverage, f32::from(weather.coverage(123)) / 255.0);
    assert!(frame.radius > 2000.0);
    let fixed = cloud_frame(
        &weather,
        elapsed,
        3000.0,
        [0.0, 384.0, 0.0],
        Some(0.25),
        vx_render::atmosphere::SUN_DIRECTION,
    );
    assert_eq!(fixed.coverage, 0.25);
}

#[test]
fn gpu_nubes_en_stats_solo_sale_con_nubes_activas() {
    use vx_render::clouds::CloudMode;
    let mut stats = StatsWindow::new(8);
    assert_eq!(format_gpu_clouds_field(None, &stats), "");
    assert_eq!(format_gpu_clouds_field(Some(CloudMode::Off), &stats), "");
    assert_eq!(
        format_gpu_clouds_field(Some(CloudMode::Layer), &stats),
        " | GPU nubes sin muestras"
    );
    assert_eq!(
        format_gpu_clouds_field(Some(CloudMode::Volumetric), &stats),
        " | GPU nubes sin muestras"
    );
    stats.push(0.20);
    stats.push(0.25);
    stats.push(0.30);
    assert_eq!(
        format_gpu_clouds_field(Some(CloudMode::Layer), &stats),
        " | GPU nubes p50 0.250 ms (n=3)"
    );
    assert_eq!(
        format_gpu_clouds_field(Some(CloudMode::Volumetric), &stats),
        " | GPU nubes p50 0.250 ms (n=3)"
    );
    assert_eq!(format_gpu_clouds_field(Some(CloudMode::Off), &stats), "");
}

#[test]
fn gpu_nubes_con_desglose_muestra_los_tres_tramos_en_volumetric() {
    use vx_render::clouds::CloudMode;
    let mut total = StatsWindow::new(8);
    let mut passes: [StatsWindow; 3] = std::array::from_fn(|_| StatsWindow::new(8));
    for sample in [1.58, 1.62, 1.66] {
        total.push(sample);
    }
    // Sin muestras de tramos (o en 2D), mantiene el formato corto exacto.
    assert_eq!(
        format_gpu_clouds_field_with_passes(Some(CloudMode::Volumetric), &total, Some(&passes)),
        " | GPU nubes p50 1.620 ms (n=3)"
    );
    for (window, samples) in
        passes
            .iter_mut()
            .zip([[0.85, 0.90, 0.95], [0.18, 0.20, 0.22], [0.48, 0.50, 0.52]])
    {
        for ms in samples {
            window.push(ms);
        }
    }
    assert_eq!(
        format_gpu_clouds_field_with_passes(Some(CloudMode::Layer), &total, Some(&passes)),
        " | GPU nubes p50 1.620 ms (n=3)"
    );
    assert_eq!(
        format_gpu_clouds_field_with_passes(Some(CloudMode::Volumetric), &total, Some(&passes)),
        " | GPU nubes p50 1.620 ms (n=3) (raymarch 0.900 / reproy 0.200 / comp 0.500)"
    );
    assert_eq!(
        format_gpu_clouds_field_with_passes(Some(CloudMode::Off), &total, Some(&passes)),
        ""
    );
}

#[test]
fn alto_y_ultra_activan_el_anillo_sin_ao_y_se_puede_anular() {
    // Alto y Ultra traen el anillo exterior sin AO a 4 columnas; Bajo y Medio no.
    for (preset, expected) in [
        (graphics::GraphicsPreset::Low, None),
        (graphics::GraphicsPreset::Medium, None),
        (graphics::GraphicsPreset::High, Some(4)),
        (graphics::GraphicsPreset::Ultra, Some(4)),
    ] {
        let mut args = fixture();
        args.kind = WorldKind::VerticalScenic;
        apply_preset(&mut args, preset, |_| false);
        resolve_far_no_ao_args(&mut args);
        assert_eq!(args.far_no_ao_radius, expected, "{preset:?}");
    }
    // Lo que se pasa a mano manda sobre el preset.
    let mut args = fixture();
    args.kind = WorldKind::VerticalScenic;
    args.far_no_ao_radius = Some(6);
    apply_preset(&mut args, graphics::GraphicsPreset::Ultra, |flag| {
        flag == "--far-no-ao-radius"
    });
    resolve_far_no_ao_args(&mut args);
    assert_eq!(args.far_no_ao_radius, Some(6));
    // `--full-ao` lo apaga, venga del preset o de la línea de órdenes.
    let mut args = fixture();
    args.kind = WorldKind::VerticalScenic;
    args.full_ao = true;
    apply_preset(&mut args, graphics::GraphicsPreset::Ultra, |_| false);
    resolve_far_no_ao_args(&mut args);
    assert_eq!(args.far_no_ao_radius, None);
    // Con un radio que no deja secciones más allá del anillo, el preset no lo activa.
    let mut args = fixture();
    args.kind = WorldKind::VerticalScenic;
    args.radius = 4;
    apply_preset(&mut args, graphics::GraphicsPreset::High, |flag| {
        flag == "--radius"
    });
    resolve_far_no_ao_args(&mut args);
    assert_eq!(args.far_no_ao_radius, None);
}

#[test]
fn el_preset_ve_las_luces_implicadas_y_respeta_la_lista_de_mejoras() {
    use crate::graphics::GraphicsPreset;
    // F1: `--lighting-preset full` crea las luces después; el preset ya las cuenta.
    let mut args = fixture();
    args.lighting_preset = Some("full".to_owned());
    apply_preset(&mut args, GraphicsPreset::Ultra, |_| false);
    assert!(resolve_light_args(&mut args).is_ok());
    assert_eq!(args.lights_per_section, 32);
    assert!(args.light_occlusion);
    let mut args = fixture();
    args.light_occlusion = true;
    apply_preset(&mut args, GraphicsPreset::High, |flag| {
        flag == "--light-occlusion"
    });
    assert!(resolve_light_args(&mut args).is_ok());
    assert_eq!(args.lights_per_section, 16);

    // F2: la lista de mejoras sin `--lighting-quality` funciona con un preset.
    let mut args = fixture();
    args.lighting_quality_features = Some(QUALITY_AMBIENT);
    apply_preset(&mut args, GraphicsPreset::High, |flag| {
        flag == "--lighting-quality-features"
    });
    assert!(resolve_light_args(&mut args).is_ok());
    assert_eq!(args.lighting_quality_features, Some(QUALITY_AMBIENT));
    // F3: el log dice lo aplicado.
    assert_eq!(applied_quality_names(&args), "ambient");
    let mut args = fixture();
    args.lighting_quality = Some("off".to_owned());
    apply_preset(&mut args, GraphicsPreset::High, |flag| {
        flag == "--lighting-quality"
    });
    assert_eq!(applied_quality_names(&args), "apagadas");
}

#[test]
fn la_tecla_n_devuelve_la_niebla_tras_fog_off() {
    // F5: con --fog-off se arranca en el último paso y el siguiente es la niebla normal.
    let mut args = fixture();
    args.kind = WorldKind::VerticalScenic;
    args.radius = 6;
    args.fog_off = true;
    assert!(resolve_light_args(&mut args).is_ok());
    let start = initial_fog_step(&args);
    assert_eq!(FOG_STEPS[start].0, 0.0);
    assert_eq!(atmosphere_config(&args).expect("arranque").fog_density, 0.0);
    let normal =
        atmosphere_config_for_step(&args, (start + 1) % FOG_STEPS.len()).expect("niebla normal");
    let reference = AtmosphereConfig::for_stream_radius(6).expect("referencia");
    assert_eq!(normal.fog_density, reference.fog_density);
    // Sin --fog-off el paso inicial es la niebla configurada.
    args.fog_off = false;
    args.fog_scale = Some(0.5);
    assert_eq!(initial_fog_step(&args), 0);
    let half = atmosphere_config_for_step(&args, 1).expect("poca");
    assert_eq!(half.fog_density, reference.fog_density * 0.5 * 0.35);
}

#[test]
fn el_error_de_fog_start_no_desborda_con_radios_enormes() {
    // F11: el mensaje se calcula con aritmética saturada.
    let mut args = fixture();
    args.atmosphere = true;
    args.fog_start = Some(10.0);
    for radius in [100_000_000, i32::MAX, i32::MIN, -5] {
        args.radius = radius;
        assert!(atmosphere_config(&args).is_err(), "{radius}");
    }
}

#[test]
fn las_opciones_de_niebla_implican_atmosfera_y_conservan_el_borde() {
    // Sin opciones la niebla es la de siempre.
    let mut args = fixture();
    args.kind = WorldKind::VerticalScenic;
    args.radius = 6;
    args.atmosphere = true;
    assert!(resolve_light_args(&mut args).is_ok());
    let base = atmosphere_config(&args).expect("base");
    assert_eq!(base.fog_start, 0.0);

    assert_eq!(
        base.aerial_half_distance, 144.0,
        "perspectiva aérea a 3/4 del radio"
    );
    args.no_aerial = true;
    assert_eq!(
        atmosphere_config(&args)
            .expect("sin perspectiva")
            .aerial_half_distance,
        0.0
    );
    // Los mundos clásicos no la encienden.
    let mut classic = fixture();
    classic.atmosphere = true;
    classic.kind = WorldKind::Plain;
    assert_eq!(
        atmosphere_config(&classic)
            .expect("clásico")
            .aerial_half_distance,
        0.0
    );

    // --fog-off: sin bruma, pero el margen del borde sigue puesto.
    let mut args = fixture();
    args.kind = WorldKind::VerticalScenic;
    args.radius = 6;
    args.fog_off = true;
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(args.atmosphere, "--fog-off pide la atmósfera");
    let off = atmosphere_config(&args).expect("sin niebla");
    assert_eq!(off.fog_density, 0.0);
    assert_eq!(
        off.aerial_half_distance, 0.0,
        "sin niebla no hay bruma pastel"
    );
    assert_eq!(off.fog_margin, 32.0);
    assert_eq!(off.vertical_fog_width, 32.0);

    // --fog-start y --fog-scale se combinan.
    let mut args = fixture();
    args.kind = WorldKind::VerticalScenic;
    args.radius = 6;
    args.fog_start = Some(96.0);
    args.fog_scale = Some(0.5);
    assert!(resolve_light_args(&mut args).is_ok());
    let config = atmosphere_config(&args).expect("tramo y mitad");
    assert_eq!(config.fog_start, 96.0);
    let reference = AtmosphereConfig::for_stream_radius_from(6, 96.0).expect("referencia");
    assert_eq!(config.fog_density, reference.fog_density * 0.5);

    // Un tramo que deja el borde sin niebla se rechaza con el máximo en el mensaje.
    args.fog_start = Some(170.0);
    let error = atmosphere_config(&args).expect_err("tramo excesivo");
    assert!(error.contains("160"), "{error}");

    // --fog-off y --fog-scale a la vez es ambiguo.
    let mut args = fixture();
    args.fog_off = true;
    args.fog_scale = Some(2.0);
    assert!(resolve_light_args(&mut args).is_err());
}

#[test]
fn los_mundos_verticales_llevan_margenes_de_niebla_por_defecto() {
    // D13-5: el corte de la ventana vertical se funde con el cielo por defecto; el
    // horizontal recupera el margen de P8 como requisito de F13 (spec §6.2).
    let mut args = fixture();
    args.atmosphere = true;
    args.kind = WorldKind::VerticalBiomes;
    args.radius = 6;
    assert!(resolve_light_args(&mut args).is_ok());
    let config = atmosphere_config(&args).expect("configuración vertical");
    assert_eq!(config.fog_margin, 32.0, "margen horizontal de una columna");
    assert_eq!(config.fog_margin_start, 192.0, "radio 6 -> borde 6*32");
    assert_eq!(
        config.vertical_fog_start, 192.0,
        "radio 6 -> ventana M=13 -> media ventana de 6 secciones = 192 bloques"
    );
    assert_eq!(config.vertical_fog_width, 32.0, "rampa de una sección");

    // La ventana explícita manda y la niebla vertical la sigue (el streamer usa la
    // misma función para fijar la ventana de malla).
    args.vertical_window = 5;
    assert_eq!(vertical_window_sections(&args), 5);
    let config = atmosphere_config(&args).expect("configuración M=5");
    assert_eq!(config.vertical_fog_start, 64.0);

    // --fog-margin 0 apaga el margen horizontal, no la niebla vertical.
    args.fog_margin = Some(0.0);
    let config = atmosphere_config(&args).expect("margen horizontal apagado");
    assert_eq!(config.fog_margin, 0.0);
    assert_eq!(config.vertical_fog_width, 32.0);

    // Los mundos clásicos no cambian: sin márgenes nuevos.
    let mut args = fixture();
    args.atmosphere = true;
    args.kind = WorldKind::Plain;
    let config = atmosphere_config(&args).expect("clásico");
    assert_eq!(config.fog_margin, 0.0);
    assert_eq!(config.vertical_fog_width, 0.0);
}

#[test]
fn la_ventana_vertical_efectiva_es_la_misma_para_streamer_y_niebla() {
    let mut args = fixture();
    args.kind = WorldKind::VerticalBiomes;
    // Por defecto: 2*radio+1 con tope 15; explícita: la del CLI (impar 1..=15).
    for (radius, expected) in [(1, 3), (2, 5), (3, 7), (6, 13), (7, 15), (10, 15)] {
        args.radius = radius;
        args.vertical_window = 0;
        assert_eq!(vertical_window_sections(&args), expected, "radio {radius}");
    }
    // Siempre impar, para cualquier radio por defecto y cualquier ventana explícita
    // que acepte el CLI.
    for radius in 1..=32 {
        args.radius = radius;
        for explicit in [0, 1, 3, 5, 7, 9, 11, 13, 15] {
            args.vertical_window = explicit;
            let m = vertical_window_sections(&args);
            assert!((1..=15).contains(&m), "radio {radius} ventana {explicit}");
            assert_eq!(m % 2, 1, "radio {radius} ventana {explicit}: {m}");
        }
    }
}

#[test]
fn la_ventana_por_defecto_cubre_la_distancia_de_niebla() {
    // D13-5 (look): por defecto el suelo bajo el ojo se malla tan lejos como se ve en
    // horizontal; mirar abajo desde un pico no puede ser solo niebla. Hasta radio 7 la
    // media ventana llega al borde de la niebla (radio·32); desde radio 8 el tope de 15
    // deja 224 bloques, que siguen siendo más que la ventana antigua (96).
    let mut args = fixture();
    args.kind = WorldKind::VerticalBiomes;
    for radius in 1..=32 {
        args.radius = radius;
        let half_blocks = (vertical_window_sections(&args) - 1) / 2 * 32;
        assert!(
            half_blocks >= (radius * 32).min(224),
            "radio {radius}: media ventana {half_blocks}"
        );
    }
}

#[test]
fn la_niebla_vertical_cubre_el_corte_de_la_ventana_del_streamer() {
    // Contrato de §6.2 con la ventana real del streamer (mesh_half = floor(M/2)):
    // con la cámara en cualquier offset [0, 32) de su sección, los cortes están a
    // (mesh_half + offset)·32 y (mesh_half + 1 - offset)·32 del ojo; la rampa de una
    // sección llega a f=1 en el mínimo (mesh_half·32), así que ningún corte queda
    // dentro de la zona visible. La ventana residente es centro ± mesh_half.
    for (radius, explicit, m) in [
        (2, 0, 5),
        (6, 0, 13),
        (10, 0, 15),
        (6, 3, 3),
        (6, 7, 7),
        (6, 15, 15),
    ] {
        let mut args = fixture();
        args.kind = WorldKind::VerticalBiomes;
        args.radius = radius;
        args.vertical_window = explicit;
        assert_eq!(vertical_window_sections(&args), m);
        let streamer = Streamer::new(1, WorldKind::VerticalBiomes, 20261027, radius)
            .with_vertical_window(vertical_window_sections(&args));
        assert_eq!(streamer.mesh_half(), (m - 1) / 2, "M={m}");
        let start = (streamer.mesh_half() * 32) as f32;
        args.atmosphere = true;
        let config = atmosphere_config(&args).expect("configuración vertical");
        assert_eq!(config.vertical_fog_start, start, "M={m}");
        assert_eq!(config.vertical_fog_width, 32.0);
        for offset in [0.0f32, 7.0, 16.0, 31.0] {
            let down = offset + start;
            let up = start + 32.0 - offset;
            assert_eq!(
                vx_render::atmosphere::vertical_fog_factor(down, start, 32.0),
                1.0,
                "M={m} offset={offset} abajo"
            );
            assert_eq!(
                vx_render::atmosphere::vertical_fog_factor(up, start, 32.0),
                1.0,
                "M={m} offset={offset} arriba"
            );
        }
    }
}

/// F8-P7: --sim-ticks depende de que exista hilo de simulación; sin esa validación no
/// pararía nunca.
#[test]
fn las_banderas_de_simulacion_validan_sus_dependencias() {
    let mut args = fixture();
    assert!(
        validate_sim_args(&args).is_ok(),
        "sin banderas no hay nada que validar"
    );

    args.max_ticks = Some(100);
    assert!(
        validate_sim_args(&args).is_err(),
        "ticks sin hilo de simulación nunca llegarían al tope"
    );
    args.water = true;
    assert!(
        validate_sim_args(&args).is_ok(),
        "el agua también lanza el hilo"
    );
    args.water = false;
    args.save_dir = Some(std::path::PathBuf::from("target/tmp/mundo"));
    assert!(validate_sim_args(&args).is_ok(), "el guardado también");
}

/// F8-P5.2/D7: `--sim-blocks` lanza el hilo `vx-sim` (la cascada vive en `Phase::Blocks`),
/// así que `--sim-ticks` ya tiene un reloj que contar sin agua ni guardado.
#[test]
fn sim_blocks_habilita_sim_ticks_sin_otras_fuentes_de_hilo() {
    let mut args = fixture();
    args.max_ticks = Some(100);
    assert!(
        validate_sim_args(&args).is_err(),
        "sin hilo de simulación --sim-ticks no pararía nunca"
    );
    args.sim_blocks = true;
    assert!(
        validate_sim_args(&args).is_ok(),
        "--sim-blocks lanza el hilo de simulación"
    );
}

#[test]
fn far_no_ao_radius_valida_y_se_ignora_sin_ruta_iluminada() {
    assert_eq!(parse_far_no_ao_radius("0"), None);
    assert_eq!(parse_far_no_ao_radius("-2"), None);
    assert_eq!(parse_far_no_ao_radius("abc"), None);
    assert_eq!(parse_far_no_ao_radius("1"), Some(1));
    assert_eq!(parse_far_no_ao_radius("6"), Some(6));

    // En ruta legacy (sin --skylight) se ignora sin fallar.
    let mut legacy = fixture();
    legacy.radius = 8;
    legacy.far_no_ao_radius = Some(4);
    resolve_far_no_ao_args(&mut legacy);
    assert_eq!(legacy.far_no_ao_radius, None);

    // Un valor 0 puesto a mano también se desactiva.
    let mut cero = fixture();
    cero.skylight = true;
    cero.far_no_ao_radius = Some(0);
    resolve_far_no_ao_args(&mut cero);
    assert_eq!(cero.far_no_ao_radius, None);

    // En ruta iluminada se conserva (también cuando la activa --atmosphere).
    let mut lit = fixture();
    lit.radius = 12;
    lit.atmosphere = true;
    lit.far_no_ao_radius = Some(5);
    resolve_light_args(&mut lit).expect("atmosphere activa skylight");
    resolve_far_no_ao_args(&mut lit);
    assert!(lit.skylight);
    assert_eq!(lit.far_no_ao_radius, Some(5));
}

#[test]
fn view_radius_desacopla_far_y_niebla_y_valida_limites() {
    // Sin `--view-radius`, el far y la niebla son bit a bit los de siempre.
    assert_eq!(camera_far(None), 3000.0);
    let mut base = fixture();
    base.kind = WorldKind::VerticalScenic;
    base.radius = 6;
    base.atmosphere = true;
    let base_cfg = atmosphere_config(&base).expect("base");
    let expected_base = AtmosphereConfig::for_stream_radius(6)
        .expect("radio 6")
        .with_aerial(aerial_half_distance(6))
        .expect("aerial")
        .with_fog_margin(32.0)
        .expect("margen")
        .with_vertical_fog(192.0, 32.0)
        .expect("vertical");
    assert_eq!(base_cfg, expected_base);

    // Con `--view-radius B`: far = max(3000, B * 1.5) y la niebla cierra en B.
    assert_eq!(camera_far(Some(1024)), 3000.0);
    assert_eq!(camera_far(Some(2000)), 3000.0);
    assert_eq!(camera_far(Some(4096)), 6144.0);
    assert_eq!(camera_far(Some(8192)), 12288.0);
    assert_eq!(camera_far(Some(16_384)), 24576.0);

    let mut wide = base;
    wide.view_radius = Some(4096);
    assert!(validate_view_radius_args(&wide).is_ok());
    let wide_cfg = atmosphere_config(&wide).expect("wide");
    assert_eq!(wide_cfg.fog_margin_start, 4096.0);
    assert!(wide_cfg.fog_density < base_cfg.fog_density);
    let at_b = vx_render::atmosphere::fog_factor(4096.0, wide_cfg.fog_density);
    assert!((at_b - 0.9).abs() < 1.0e-4, "niebla exp en B: {at_b}");
    assert_eq!(
        vx_render::atmosphere::fog_factor_with_margin(
            4096.0,
            wide_cfg.fog_density,
            wide_cfg.fog_margin_start,
            wide_cfg.fog_margin,
        ),
        1.0,
        "el margen horizontal debe cerrar en B"
    );
    assert_eq!(wide_cfg.aerial_half_distance, 3072.0);
    assert_eq!(
        wide_cfg.vertical_fog_start, base_cfg.vertical_fog_start,
        "la niebla vertical sigue anclada a la ventana de detalle"
    );

    // Validación de rango: [(radio + 1) * 32 ..= 16 384].
    assert_eq!(parse_view_radius("0"), None);
    assert_eq!(parse_view_radius("-10"), None);
    assert_eq!(parse_view_radius("abc"), None);
    assert_eq!(parse_view_radius("4096"), Some(4096));

    let mut check = fixture();
    check.radius = 6; // borde de detalle = 7 * 32 = 224
    check.view_radius = Some(223);
    assert!(validate_view_radius_args(&check).is_err());
    check.view_radius = Some(224);
    assert!(validate_view_radius_args(&check).is_ok());
    check.view_radius = Some(16_384);
    assert!(validate_view_radius_args(&check).is_ok());
    check.view_radius = Some(16_385);
    assert!(validate_view_radius_args(&check).is_err());
}

#[test]
fn lod_volumetric_valida_requisitos_y_ajusta_view_radius_por_defecto() {
    // Sin ruta iluminada se ignora sin tocar view_radius.
    let mut legacy = fixture();
    legacy.kind = WorldKind::VerticalScenic;
    legacy.skylight = false;
    legacy.lod_volumetric = true;
    resolve_lod_volumetric_args(&mut legacy);
    assert!(!legacy.lod_volumetric);
    assert_eq!(legacy.view_radius, None);

    // En mundos no verticales de biomas también se ignora.
    let mut plain = fixture();
    plain.kind = WorldKind::Plain;
    plain.skylight = true;
    plain.lod_volumetric = true;
    resolve_lod_volumetric_args(&mut plain);
    assert!(!plain.lod_volumetric);
    assert_eq!(plain.view_radius, None);

    // En VerticalScenic con skylight fija view_radius = 3*R*32 + 32 si no se dio uno.
    let mut ok = fixture();
    ok.kind = WorldKind::VerticalScenic;
    ok.skylight = true;
    ok.radius = 8;
    ok.lod_volumetric = true;
    resolve_lod_volumetric_args(&mut ok);
    assert!(ok.lod_volumetric);
    assert_eq!(ok.view_radius, Some(800));
    assert!(validate_view_radius_args(&ok).is_ok());

    // Si el usuario pasó --view-radius explícito, se respeta.
    let mut explicit = fixture();
    explicit.kind = WorldKind::VerticalBiomes;
    explicit.skylight = true;
    explicit.radius = 8;
    explicit.view_radius = Some(1024);
    explicit.lod_volumetric = true;
    resolve_lod_volumetric_args(&mut explicit);
    assert!(explicit.lod_volumetric);
    assert_eq!(explicit.view_radius, Some(1024));

    // Tope máximo respetado para radios extremos.
    assert_eq!(
        lod_volumetric_default_view_radius(500),
        MAX_VIEW_RADIUS_BLOCKS
    );
}
