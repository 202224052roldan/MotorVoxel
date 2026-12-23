//! Tests del archivo de ajustes: ida y vuelta, claves raras, rangos y ruta portátil.

use std::path::Path;

use super::*;
use crate::graphics::GraphicsPreset;

fn sample() -> Settings {
    Settings {
        graphics: Some(GraphicsPreset::High),
        radius: Some(9),
        fov: 95.0,
        sensitivity: 2.5,
        clouds: Some(CloudMode::Volumetric),
        fog: false,
        hud: false,
    }
}

#[test]
fn escribir_y_leer_da_el_mismo_resultado() {
    let settings = sample();
    let text = settings.to_text();
    assert!(text.starts_with('#'), "lleva cabecera de ayuda");
    let mut warned = Vec::new();
    let read = Settings::parse(&text, &mut |message| warned.push(message.to_owned()));
    assert_eq!(read, settings);
    assert!(warned.is_empty(), "{warned:?}");
    // Los valores de serie también sobreviven a la ida y vuelta.
    let empty = Settings::default();
    let read = Settings::parse(&empty.to_text(), &mut |_| {});
    assert_eq!(read, empty);
}

#[test]
fn las_claves_raras_y_los_valores_invalidos_solo_avisan() {
    let text = [
        "calidad = alto",
        "# un comentario no avisa",
        "",
        "tonteria = 3",
        "distancia = muchas",
        "campo_vision = nada",
        "sensibilidad = NaN",
        "nubes = triangulos",
        "niebla = quizas",
        "hud = 2",
        "linea sin igual",
    ]
    .join("\n");
    let mut warned = Vec::new();
    let read = Settings::parse(&text, &mut |message| warned.push(message.to_owned()));
    // Solo se aplica lo válido; el resto se queda en los valores de serie.
    assert_eq!(
        read,
        Settings {
            graphics: Some(GraphicsPreset::High),
            ..Settings::default()
        }
    );
    assert_eq!(warned.len(), 8, "{warned:?}");
    for expected in [
        "tonteria",
        "distancia",
        "campo_vision",
        "sensibilidad",
        "nubes",
        "niebla",
        "hud",
        "falta",
    ] {
        assert!(
            warned.iter().any(|message| message.contains(expected)),
            "falta el aviso de {expected}: {warned:?}"
        );
    }
}

#[test]
fn los_valores_fuera_de_rango_se_recortan() {
    let text = [
        "distancia = 99",
        "campo_vision = 200",
        "sensibilidad = 0.01",
        "nubes = Volumetric",
        "niebla = NO",
        "hud = si",
    ]
    .join("\n");
    let read = Settings::parse(&text, &mut |_| {});
    assert_eq!(read.radius, Some(RADIUS_RANGE.1));
    assert_eq!(read.fov, FOV_RANGE.1);
    assert_eq!(read.sensitivity, SENSITIVITY_RANGE.0);
    assert_eq!(
        read.clouds,
        Some(CloudMode::Volumetric),
        "no distingue mayúsculas"
    );
    assert!(!read.fog);
    assert!(read.hud);

    // Por abajo también se recorta.
    let text = ["distancia = 0", "campo_vision = 12", "sensibilidad = 9"].join("\n");
    let read = Settings::parse(&text, &mut |_| {});
    assert_eq!(read.radius, Some(RADIUS_RANGE.0));
    assert_eq!(read.fov, FOV_RANGE.0);
    assert_eq!(read.sensitivity, SENSITIVITY_RANGE.1);
}

#[test]
fn el_archivo_vive_junto_a_la_partida_o_en_el_directorio_actual() {
    assert_eq!(Settings::path_for(None), Path::new(FILE_NAME).to_path_buf());
    assert_eq!(
        Settings::path_for(Some(Path::new("partidas"))),
        Path::new("partidas").join(FILE_NAME)
    );
}

#[test]
fn se_guarda_y_se_lee_del_disco() {
    let dir = std::env::temp_dir().join(format!("vx-game-ajustes-{}", std::process::id()));
    let path = Settings::path_for(Some(&dir));
    let settings = sample();
    settings.save(&path).expect("se escribe el archivo");
    assert!(path.exists());
    let mut warned = Vec::new();
    let read = Settings::load(&path, &mut |message| warned.push(message.to_owned()));
    assert_eq!(read, settings);
    assert!(warned.is_empty(), "{warned:?}");

    // La segunda escritura también reemplaza el archivo existente, incluso en Windows.
    let updated = Settings {
        fog: true,
        hud: true,
        ..Settings::default()
    };
    updated.save(&path).expect("se reescribe el archivo");
    assert_eq!(
        std::fs::read_to_string(&path).expect("contenido nuevo"),
        updated.to_text()
    );

    // Un archivo que no existe no es un error: se arranca con los valores de serie.
    let missing = dir.join("no-existe.txt");
    assert_eq!(Settings::load(&missing, &mut |_| {}), Settings::default());
    let _ = std::fs::remove_dir_all(&dir);
}
