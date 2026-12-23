use super::noise::probe;
use super::*;

/// FNV-1a de 64 bits: huella estable de un nivel del mapa.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[test]
fn el_mapa_es_determinista_y_depende_de_la_semilla() {
    let a = weather_map_sized(20_261_027, 64);
    let b = weather_map_sized(20_261_027, 64);
    assert_eq!(a, b);
    assert_ne!(fnv(&a.levels[0]), fnv(&weather_map_sized(1, 64).levels[0]));
}

#[test]
fn la_cadena_de_mips_esta_completa() {
    let map = weather_map_sized(3, 64);
    assert_eq!(map.levels.len(), 7); // 64 → 1
    for (index, level) in map.levels.iter().enumerate() {
        let side = 64 >> index;
        assert_eq!(level.len(), side * side * 4, "nivel {index}");
    }
    // El mapa real: 10 niveles y ~1,33 MiB.
    assert_eq!(WEATHER_MAP_MIPS, WEATHER_MAP_SIZE.ilog2() + 1);
}

#[test]
fn el_ruido_es_periodico_en_el_borde() {
    for period in [2, 4, 16, 64] {
        for step in 0..32 {
            let v = step as f32 / 32.0;
            let left = probe::perlin(0.0, v, period, 9);
            let right = probe::perlin(1.0, v, period, 9);
            assert!((left - right).abs() < 1.0e-5, "perlin p{period} v{v}");
            let left = probe::worley_inv(0.0, v, period, 9);
            let right = probe::worley_inv(1.0, v, period, 9);
            assert!((left - right).abs() < 1.0e-5, "worley p{period} v{v}");
        }
    }
}

#[test]
fn la_cobertura_usa_todo_el_rango() {
    // Si el histograma se amontona, `--cloud-coverage` no barre de despejado a cubierto.
    let map = weather_map_sized(42, 128);
    let red: Vec<u8> = map.levels[0]
        .chunks_exact(4)
        .map(|texel| texel[0])
        .collect();
    let low = red.iter().filter(|&&v| v < 64).count();
    let high = red.iter().filter(|&&v| v > 160).count();
    assert!(low > red.len() / 20, "pocas zonas despejadas: {low}");
    assert!(high > red.len() / 20, "pocas zonas densas: {high}");
}

#[test]
fn el_uniform_valida_y_empaqueta() {
    let config = CloudConfig::new(5, true);
    let frame = CloudFrame {
        light_direction: crate::atmosphere::SUN_DIRECTION,
        offsets: [0.1, 0.2, 0.3, 0.4],
        coverage: 0.5,
        radius: 2000.0,
    };
    let uniform = config.uniform(&frame, [1.0, 2.0, 3.0]).expect("válido");
    assert_eq!(uniform.params, [CLOUD_ALTITUDE, 2000.0, 0.5, 0.92]);
    assert_eq!(uniform.offsets, frame.offsets);
    assert_eq!(uniform.sun_step[2], 1.0);
    assert_eq!(uniform.eye, [1.0, 2.0, 3.0, 0.0]);
    assert_eq!(size_of::<CloudUniform>(), 64);

    let bad = CloudFrame {
        coverage: 1.5,
        ..frame
    };
    assert!(config.uniform(&bad, [0.0; 3]).is_err());
    let bad = CloudFrame {
        offsets: [f32::NAN; 4],
        ..frame
    };
    assert!(config.uniform(&bad, [0.0; 3]).is_err());
    assert!(config.uniform(&frame, [f32::INFINITY, 0.0, 0.0]).is_err());
    let low = CloudConfig::new(5, false)
        .uniform(&frame, [0.0; 3])
        .expect("bajo");
    assert_eq!(low.sun_step[2], 0.0);
}

#[test]
fn el_disco_no_pasa_del_plano_lejano() {
    let radius = CloudFrame::radius_for(3000.0, 384.0, CLOUD_ALTITUDE);
    let distance = (radius * radius + 416.0 * 416.0).sqrt();
    assert!(distance <= 3000.0 * FAR_FRACTION + 0.5, "{distance}");
    // Cámara más lejos que el plano lejano: no se dibuja nada.
    assert_eq!(CloudFrame::radius_for(300.0, 0.0, CLOUD_ALTITUDE), 0.0);
    assert_eq!(CloudFrame::radius_for(f32::NAN, 0.0, CLOUD_ALTITUDE), 0.0);
    assert_eq!(
        CloudFrame::radius_for(1.0e6, 0.0, CLOUD_ALTITUDE),
        MAX_CLOUD_RADIUS
    );
}

#[test]
fn el_paso_al_sol_apunta_al_sol_y_esta_acotado() {
    let [x, z] = sun_step_uv();
    let [sx, _, sz] = crate::atmosphere::SUN_DIRECTION;
    assert!(x * sx + z * sz > 0.0);
    let blocks = (x * x + z * z).sqrt() * LAYER_PERIODS[0];
    assert!((24.0..=120.0).contains(&blocks), "{blocks}");
}

#[test]
fn los_modos_se_leen_de_la_linea_de_ordenes() {
    assert_eq!(CloudMode::parse("off"), Some(CloudMode::Off));
    assert_eq!(CloudMode::parse("2d"), Some(CloudMode::Layer));
    assert_eq!(CloudMode::parse("layer"), Some(CloudMode::Layer));
    assert_eq!(CloudMode::parse("volumetric"), Some(CloudMode::Volumetric));
    assert_eq!(CloudMode::parse("3d"), None);
    assert_eq!(CloudMode::Layer.name(), "2d");
    assert!(CloudMode::Volumetric.enabled() && !CloudMode::Off.enabled());
    let config = CloudConfig::volumetric(1, 128);
    assert_eq!(config.volume_size, Some(128));
    assert!(config.detail);
    assert_eq!(CloudConfig::new(1, false).volume_size, None);
    assert_eq!(config.volume_d_max, volumetric::CLOUD_D_MAX);
    assert_eq!(
        config.with_d_max(3200.0).expect("en rango").volume_d_max,
        3200.0
    );
    assert!(config.with_d_max(100.0).is_err());
    assert!(config.with_d_max(f32::NAN).is_err());
}

#[test]
fn el_ruido_3d_es_periodico_y_determinista() {
    use super::volume::{perlin3, volume_seed, volume_texel, worley3, VolumeKind};
    let seed = volume_seed(20_261_027);
    for period in [4, 8, 16, 32] {
        for step in 0..16 {
            let t = step as f32 / 16.0;
            for (a, b) in [
                ([0.0, t, 0.3], [1.0, t, 0.3]),
                ([t, 0.0, 0.7], [t, 1.0, 0.7]),
                ([0.2, t, 0.0], [0.2, t, 1.0]),
            ] {
                assert!(
                    (perlin3(a, period, seed) - perlin3(b, period, seed)).abs() < 1.0e-5,
                    "perlin p{period}"
                );
                assert!(
                    (worley3(a, period, seed) - worley3(b, period, seed)).abs() < 1.0e-5,
                    "worley p{period}"
                );
            }
        }
    }
    assert_eq!(
        volume_texel(seed, 64, VolumeKind::Shape, 3, 40, 17),
        volume_texel(seed, 64, VolumeKind::Shape, 3, 40, 17)
    );
    assert_ne!(
        volume_texel(seed, 64, VolumeKind::Shape, 3, 40, 17),
        volume_texel(seed ^ 1, 64, VolumeKind::Shape, 3, 40, 17)
    );
    for value in volume_texel(seed, 32, VolumeKind::Erosion, 5, 6, 7) {
        assert!((0.0..=1.0).contains(&value));
    }
}

#[test]
fn el_tipo_de_nube_usa_todo_el_rango() {
    // Canal B estirado: debe producir estratos (< 64) y torres (> 191), no solo cúmulos.
    let map = weather_map_sized(42, 128);
    let blue: Vec<u8> = map.levels[0]
        .chunks_exact(4)
        .map(|texel| texel[2])
        .collect();
    let low = blue.iter().filter(|&&v| v < 64).count();
    let high = blue.iter().filter(|&&v| v > 191).count();
    assert!(low > blue.len() / 20, "pocos estratos en canal B: {low}");
    assert!(high > blue.len() / 20, "pocas torres en canal B: {high}");
    assert_eq!(volumetric::stretch_cloud_type(0.30), 0.0);
    assert!((volumetric::stretch_cloud_type(0.50) - 0.5).abs() < 1.0e-5);
    assert_eq!(volumetric::stretch_cloud_type(0.70), 1.0);
}

#[test]
fn el_tamano_de_raymarch_es_un_cuarto_por_eje() {
    use volumetric::*;
    assert_eq!(raymarch_size(1920, 1080), (480, 270));
    assert_eq!(raymarch_size(1280, 720), (320, 180));
    assert_eq!(raymarch_size(1366, 768), (342, 192));
    assert_eq!(raymarch_size(0, 0), (1, 1));
    assert_eq!(size_of::<VolumetricUniform>(), 32);
    let high = VolumetricUniform::new((1920, 1080), (480, 270), false, 7);
    assert_eq!(high.steps, [PRIMARY_STEPS_HIGH, LIGHT_STEPS_HIGH, 0, 7]);
    let ultra = VolumetricUniform::new((1920, 1080), (480, 270), true, 12);
    assert_eq!(ultra.steps, [PRIMARY_STEPS_ULTRA, LIGHT_STEPS_ULTRA, 1, 12]);
}

#[test]
fn interseccion_rayo_banda_cubre_abajo_dentro_arriba_y_horizontal() {
    use volumetric::{intersect_band, CLOUD_BAND_MAX, CLOUD_BAND_MIN, CLOUD_D_MAX};
    // Desde el suelo mirando arriba: entra en 600 y sale en 780.
    let (a, b) = intersect_band(400.0, 0.5, CLOUD_BAND_MIN, CLOUD_BAND_MAX, CLOUD_D_MAX)
        .expect("debe cortar");
    assert!((a - 400.0).abs() < 1.0e-3 && (b - 760.0).abs() < 1.0e-3);
    // Desde el suelo mirando abajo: no corta.
    assert_eq!(
        intersect_band(400.0, -0.5, CLOUD_BAND_MIN, CLOUD_BAND_MAX, CLOUD_D_MAX),
        None
    );
    // Desde y = 540 mirando casi horizontal: salida acotada por D_max.
    let (a, b) = intersect_band(540.0, 0.05, CLOUD_BAND_MIN, CLOUD_BAND_MAX, CLOUD_D_MAX)
        .expect("corte parcial");
    assert!((a - 1200.0).abs() < 1.0e-3 && (b - CLOUD_D_MAX).abs() < 1.0e-3);
    // Dentro de la banda: empieza en 0.
    let (a, b) = intersect_band(700.0, 0.2, CLOUD_BAND_MIN, CLOUD_BAND_MAX, CLOUD_D_MAX)
        .expect("desde dentro");
    assert_eq!(a, 0.0);
    assert!((b - 400.0).abs() < 1.0e-3);
    // Horizontal dentro vs fuera de la banda.
    assert_eq!(
        intersect_band(650.0, 0.0, CLOUD_BAND_MIN, CLOUD_BAND_MAX, CLOUD_D_MAX),
        Some((0.0, CLOUD_D_MAX))
    );
    assert_eq!(
        intersect_band(540.0, 0.0, CLOUD_BAND_MIN, CLOUD_BAND_MAX, CLOUD_D_MAX),
        None
    );
    // Por encima de y = 800 mirando abajo vs mirando arriba.
    let (a, b) = intersect_band(850.0, -0.5, CLOUD_BAND_MIN, CLOUD_BAND_MAX, CLOUD_D_MAX)
        .expect("desde encima mirando abajo");
    assert!((a - 140.0).abs() < 1.0e-3 && (b - 500.0).abs() < 1.0e-3);
    assert_eq!(
        intersect_band(850.0, 0.5, CLOUD_BAND_MIN, CLOUD_BAND_MAX, CLOUD_D_MAX),
        None
    );
}

#[test]
fn profundidad_a_distancia_funciona_en_z_estandar_e_invertida() {
    use crate::atmosphere::AtmosphereFrameUniform;
    use crate::horizon::Depth;
    use crate::Camera;
    use volumetric::{depth_to_scene_t, nearest_depth_in_block};

    // Cámara sencilla mirando a -Z desde el origen con perspectiva RH (near=0.3, far=4000).
    let near = 0.3_f32;
    let far = 4000.0_f32;
    let f = 1.0_f32 / (0.6_f32).tan();
    let base = Camera {
        view_proj: [
            [f / (16.0 / 9.0), 0.0, 0.0, 0.0],
            [0.0, f, 0.0, 0.0],
            [0.0, 0.0, far / (near - far), -1.0],
            [0.0, 0.0, near * far / (near - far), 0.0],
        ],
        eye: [0.0, 0.0, 0.0],
    };
    let dir = [0.0, 0.0, -1.0];

    for depth_mode in [Depth::Standard, Depth::Reverse] {
        let reversed = depth_mode == Depth::Reverse;
        let cam = depth_mode.perspective(base, near, far);
        let frame = AtmosphereFrameUniform::from_camera_at_time(cam, 1920, 1080, 0.0);

        // El clear del cielo devuelve infinito (sin corte de terreno).
        assert!(
            depth_to_scene_t(
                [0.0, 0.0],
                depth_mode.clear(),
                reversed,
                frame.inv_view_proj,
                cam.eye,
                dir
            ) > 1.0e8
        );

        // Proyectar un punto a distancia conocida t y recuperarla exactamente.
        for expected_t in [40.0_f32, 350.0, 1800.0] {
            let pz = -expected_t;
            let clip_z = cam.view_proj[2][2] * pz + cam.view_proj[3][2];
            let clip_w = cam.view_proj[2][3] * pz + cam.view_proj[3][3];
            let ndc_z = clip_z / clip_w;
            let recovered = depth_to_scene_t(
                [0.0, 0.0],
                ndc_z,
                reversed,
                frame.inv_view_proj,
                cam.eye,
                dir,
            );
            // En Z estándar f32 a 1800 bloques queda ~0,05 % de precisión (motivo de reverse-Z).
            let tolerance = if reversed { 0.05 } else { expected_t * 0.001 };
            assert!(
                (recovered - expected_t).abs() < tolerance,
                "{depth_mode:?} t={expected_t}: recuperado {recovered} (tol {tolerance})"
            );
        }
    }

    // Bloque 4×4: elige la profundidad más cercana (mínimo en estándar, máximo en invertida).
    assert_eq!(nearest_depth_in_block(&[1.0, 0.92, 0.99, 1.0], false), 0.92);
    assert_eq!(nearest_depth_in_block(&[0.0, 0.08, 0.01, 0.0], true), 0.08);
}

#[test]
fn perfil_vertical_y_fase_hg_cumplen_las_propiedades_fisicas() {
    use volumetric::{
        distance_weights, dual_hg, height_profile, hg_phase, two_octave_scatter, CLOUD_D_MAX,
        HG_G1, HG_G2,
    };

    // Perfil vertical: 0 en suelo y techo de banda; estratos planos, torres altas.
    assert_eq!(height_profile(0.0, 0.5), 0.0);
    assert_eq!(height_profile(1.0, 1.0), 0.0);
    assert!(height_profile(0.2, 0.0) > 0.5);
    assert_eq!(height_profile(0.45, 0.0), 0.0, "estratos no llegan arriba");
    assert!(
        height_profile(0.5, 0.5) > 0.2,
        "cúmulos llegan a media banda"
    );
    assert!(height_profile(0.8, 1.0) > 0.2, "torres alcanzan el techo");

    // Henyey-Greenstein: pico frontal > lateral; lóbulo trasero > lateral en g2 < 0.
    let fwd = hg_phase(0.95, HG_G1);
    let side = hg_phase(0.0, HG_G1);
    assert!(fwd > side * 10.0, "pico frontal {fwd} vs lateral {side}");
    assert!(hg_phase(-0.9, HG_G2) > hg_phase(0.0, HG_G2));
    assert!(dual_hg(0.9, HG_G1, HG_G2) > dual_hg(0.0, HG_G1, HG_G2));

    // Dispersión múltiple de dos octavas: monotónica en tau y conserva energía en nubes densas.
    let bright = two_octave_scatter(0.2, 0.5);
    let shaded = two_octave_scatter(3.0, 0.5);
    assert!(bright > shaded && shaded > 0.05);

    // Transición alrededor de D_max: 100 % volumétrica cerca, 100 % 2D lejos.
    assert_eq!(distance_weights(1000.0, 1000.0, CLOUD_D_MAX), (1.0, 0.0));
    let (v_mid, f_mid) = distance_weights(CLOUD_D_MAX * 0.9, CLOUD_D_MAX * 0.9, CLOUD_D_MAX);
    assert!(v_mid > 0.0 && v_mid < 1.0 && f_mid > 0.0 && f_mid < 1.0);
    assert_eq!(
        distance_weights(CLOUD_D_MAX, CLOUD_D_MAX * 1.2, CLOUD_D_MAX),
        (0.0, 1.0)
    );
}

#[test]
fn la_capa_lejana_en_centro_de_banda_no_flota_sobre_el_horizonte_desde_y850() {
    use volumetric::{
        far_layer_attenuation, CLOUD_BAND_MID, CLOUD_D_MAX, CLOUD_FADE_START_FRACTION,
    };
    // Desde y = 850, un rayo rasante por encima de montañas a y = 780 (dir_y = -0,015) corta
    // y = 690 más allá del radio de vista de 8192 bloques: no pinta línea flotante en el cielo.
    let t_over_peaks = (CLOUD_BAND_MID - 850.0) / -0.015;
    assert!(t_over_peaks > MAX_CLOUD_RADIUS, "{t_over_peaks}");
    // A -2,9° (dir_y = -0,05) el plano y = 690 enlaza en D_max justo con el centro de la banda.
    // (Con el D_max de 2500 anterior a la calibración de B6 era -3,7°, dir_y = -0,064.)
    let t_link = (CLOUD_BAND_MID - 850.0) / -0.05;
    assert!((t_link - CLOUD_D_MAX).abs() < 10.0, "{t_link}");
    assert!(t_link > CLOUD_D_MAX * CLOUD_FADE_START_FRACTION);
    // Contacto suave contra laderas y bloqueo total si el terreno está delante.
    assert_eq!(far_layer_attenuation(3000.0, 2900.0, -0.05), 0.0);
    let soft = far_layer_attenuation(3000.0, 3030.0, -0.05);
    assert!(soft > 0.0 && soft < 0.6, "contacto suave {soft}");
    assert!((far_layer_attenuation(3000.0, 4000.0, -0.05) - 1.0).abs() < 1.0e-5);
    assert_eq!(far_layer_attenuation(3000.0, 4000.0, 0.0), 0.0);
}

#[test]
fn reproyeccion_descarte_vecindad_y_pesos_bilaterales_en_cpu() {
    use crate::Camera;
    use volumetric::*;

    // Tamaño de historia a 1/2 resolución y ciclo Bayer 2×2 completo en 4 frames.
    assert_eq!(history_size(1920, 1080), (960, 540));
    assert_eq!(history_size(1366, 768), (683, 384));
    assert_eq!(history_size(0, 0), (1, 1));
    assert_eq!(size_of::<ReprojectUniform>(), 96);
    let cycle: Vec<[u32; 2]> = (0..4).map(bayer_subpixel).collect();
    assert_eq!(cycle, vec![[0, 0], [1, 1], [1, 0], [0, 1]]);

    // Cámara mirando a -Z desde el origen: un punto delante reproyecta al centro (0.5, 0.5),
    // uno detrás o fuera de pantalla devuelve None.
    let near = 0.3_f32;
    let far = 4000.0_f32;
    let f = 1.0_f32 / (0.6_f32).tan();
    let vp = [
        [f / (16.0 / 9.0), 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, far / (near - far), -1.0],
        [0.0, 0.0, near * far / (near - far), 0.0],
    ];
    let center = reproject_uv(vp, [0.0, 0.0, -500.0]).expect("centro en pantalla");
    assert!((center[0] - 0.5).abs() < 1.0e-5 && (center[1] - 0.5).abs() < 1.0e-5);
    assert_eq!(reproject_uv(vp, [0.0, 0.0, 50.0]), None);
    assert_eq!(reproject_uv(vp, [5000.0, 0.0, -100.0]), None);

    // Detección de salto / teletransporte y giro brusco de cámara.
    let cam = Camera {
        view_proj: vp,
        eye: [0.0, 400.0, 0.0],
    };
    assert!(!should_reset_history(cam.eye, [1.0, 400.0, -2.0], vp, vp));
    assert!(should_reset_history(cam.eye, [200.0, 400.0, 0.0], vp, vp));
    let mut flipped_vp = vp;
    flipped_vp[2][3] = 1.0; // gira 180° el vector frontal
    assert!(should_reset_history(cam.eye, cam.eye, vp, flipped_vp));

    // Criterio de profundidad en historia y pesos bilaterales.
    assert!(history_depth_compatible(
        SKY_DEPTH_SENTINEL,
        SKY_DEPTH_SENTINEL
    ));
    assert!(!history_depth_compatible(SKY_DEPTH_SENTINEL, 500.0));
    assert!(!history_depth_compatible(500.0, SKY_DEPTH_SENTINEL));
    assert!(history_depth_compatible(400.0, 420.0));
    assert!(!history_depth_compatible(400.0, 520.0));

    assert_eq!(
        bilateral_depth_weight(SKY_DEPTH_SENTINEL, SKY_DEPTH_SENTINEL),
        1.0
    );
    assert_eq!(bilateral_depth_weight(SKY_DEPTH_SENTINEL, 400.0), 0.0);
    assert_eq!(bilateral_depth_weight(400.0, SKY_DEPTH_SENTINEL), 0.0);
    let near_w = bilateral_depth_weight(400.0, 405.0);
    let far_w = bilateral_depth_weight(400.0, 600.0);
    assert!(near_w > 0.9 && far_w < 0.01, "near {near_w}, far {far_w}");

    // Recorte de vecindad 3×3 en (scatter.rgb, T) y mezcla temporal.
    let clamped = clamp_neighborhood(
        [0.9, 0.1, 0.5, 0.05],
        &[[0.2, 0.3, 0.4, 0.4], [0.6, 0.5, 0.6, 0.8]],
    );
    assert_eq!(clamped, [0.6, 0.3, 0.5, 0.4]);
    assert_eq!(temporal_blend_alpha(false, false, 10, 0.0), 1.0);
    assert_eq!(temporal_blend_alpha(true, true, 2, 0.0), 1.0);
    assert!((temporal_blend_alpha(true, true, 8, 0.0) - 0.25).abs() < 1.0e-5);
    assert_eq!(temporal_blend_alpha(true, false, 8, 0.0), 0.0);
    assert!(temporal_blend_alpha(true, true, 8, 10.0) > 0.5);
    assert!(temporal_blend_alpha(true, false, 8, 10.0) > 0.05);
}

#[test]
fn la_sombra_de_las_nubes_sigue_a_la_luz() {
    let sun = crate::atmosphere::SUN_DIRECTION;
    assert_eq!(sun_step_uv_for(sun), sun_step_uv());
    // Con la luz por el otro lado, la sombra se va al otro lado.
    let [x, z] = sun_step_uv_for([-sun[0], sun[1], -sun[2]]);
    let [sx, sz] = sun_step_uv();
    assert!(x * sx + z * sz < 0.0);
    // Una luz rasante o bajo el horizonte no da pasos fuera del rango.
    for light in [[1.0, 0.0, 0.0], [0.3, -0.9, 0.3]] {
        let [x, z] = sun_step_uv_for(light);
        let blocks = (x * x + z * z).sqrt() * LAYER_PERIODS[0];
        assert!((24.0..=120.0).contains(&blocks), "{light:?}: {blocks}");
    }
}
