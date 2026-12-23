use super::p6_cli_tests::fixture;
use super::*;

#[test]
fn el_preset_full_activa_la_pila_sin_cambiar_el_default() {
    // Sin preset, solo la ruta iluminada de serie (JG-11); el resto sigue apagado.
    let mut args = fixture();
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(args.skylight, "la ruta iluminada es la de serie");
    assert!(!args.blocklight && !args.atmosphere && !args.hand_light);
    assert!(args.lights.is_none());

    // El preset activa la pila completa y un tier de luces por defecto.
    let mut args = fixture();
    args.lighting_preset = Some("full".to_owned());
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(args.skylight, "la pila implica la ruta iluminada de 12 B");
    assert!(args.blocklight, "la pila incluye emisores estáticos");
    assert!(args.atmosphere, "la pila incluye cielo y niebla");
    assert!(args.hand_light, "la pila incluye la antorcha");
    assert_eq!(
        args.lights,
        Some(8),
        "la pila arranca con las 8 luces medidas"
    );
    // El preset no pisa un tier explícito del usuario.
    let mut args = fixture();
    args.lighting_preset = Some("full".to_owned());
    args.lights_per_section = 16;
    assert!(resolve_light_args(&mut args).is_ok());
    assert_eq!(args.lights_per_section, 16);
}

#[test]
fn el_margen_de_niebla_requiere_atmosfera_y_se_valida() {
    let mut args = fixture();
    args.fog_margin = Some(32.0);
    assert!(
        resolve_light_args(&mut args).is_err(),
        "margen sin atmósfera"
    );

    let mut args = fixture();
    args.atmosphere = true;
    args.radius = 6;
    args.fog_margin = Some(32.0);
    assert!(resolve_light_args(&mut args).is_ok());
    let config = atmosphere_config(&args).expect("configuración con margen");
    assert_eq!(config.fog_margin, 32.0);
    assert_eq!(config.fog_margin_start, 192.0, "radio 6 -> borde 6*32");

    // Un margen mayor que el borde se rechaza (fundiría toda la escena).
    let mut args = fixture();
    args.atmosphere = true;
    args.fog_margin = Some(200.0);
    assert!(atmosphere_config(&args).is_err());
}

#[test]
fn la_degradacion_automatica_exige_camino_de_luces_y_umbral_explicito() {
    let mut args = fixture();
    args.auto_quality = true;
    assert!(
        resolve_light_args(&mut args).is_err(),
        "sin camino de luces no hay tier que degradar"
    );

    let mut args = fixture();
    args.lights = Some(32);
    args.auto_quality = true;
    assert!(
        resolve_light_args(&mut args).is_err(),
        "sin umbral explícito no se inventa uno"
    );

    let mut args = fixture();
    args.lights = Some(32);
    args.lights_per_section = 32;
    args.auto_quality = true;
    args.quality_target_ms = Some(4.0);
    assert!(resolve_light_args(&mut args).is_ok());
    assert!(args.skylight, "las luces implican la ruta iluminada");

    // Umbrales fuera de rango se rechazan con el error del controlador.
    for target in [0.1, 2_000.0] {
        let mut args = fixture();
        args.lights = Some(32);
        args.auto_quality = true;
        args.quality_target_ms = Some(target);
        assert!(resolve_light_args(&mut args).is_err(), "{target}");
    }

    // El umbral sin auto-quality es un error, no un parámetro muerto.
    let mut args = fixture();
    args.quality_target_ms = Some(4.0);
    assert!(resolve_light_args(&mut args).is_err());
}
