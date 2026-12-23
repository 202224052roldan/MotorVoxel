//! Ajustes persistentes del jugador (`ajustes.txt`).
//!
//! El archivo es de texto, una `clave = valor` por línea y `#` para comentarios, en una
//! carpeta portátil: dentro de `--save-dir` si la sesión guarda partida y, si no, en el
//! directorio de trabajo. Aquí no hay rutas absolutas: todo sale de `std::path`.
//!
//! - **Se lee al arrancar.** Los flags de la línea de órdenes mandan sobre el archivo; el
//!   reparto lo hace `resolve_settings` en `main`.
//! - **Se escribe desde la pantalla de ajustes** (al pulsar «Hecho» o Esc para volver) y
//!   antes de un reinicio pedido desde esa pantalla.
//! - **Parser tolerante:** una clave desconocida o un valor que no se entiende se ignora con
//!   un aviso en el log y nunca hace fallar el arranque. Un valor fuera de rango se recorta.
//!
//! Solo guarda preferencias del cliente: no entra en la simulación ni en la partida, así que
//! no afecta al determinismo ni al multijugador.

use std::path::{Path, PathBuf};

use vx_render::clouds::CloudMode;

use crate::graphics::{parse_choice, GraphicsChoice, GraphicsPreset};

/// Nombre del archivo de ajustes.
pub const FILE_NAME: &str = "ajustes.txt";
/// Campo de visión vertical de serie, en grados (el de la cámara del juego).
pub const DEFAULT_FOV: f32 = 80.0;
/// Rango del campo de visión vertical, en grados.
pub const FOV_RANGE: (f32, f32) = (60.0, 110.0);
/// Sensibilidad del ratón de serie: multiplicador de `first_person::MOUSE_SENSITIVITY`.
pub const DEFAULT_SENSITIVITY: f32 = 1.0;
/// Rango de la sensibilidad del ratón, como multiplicador de la de serie.
pub const SENSITIVITY_RANGE: (f32, f32) = (0.2, 3.0);
/// Rango del radio de detalle en columnas: el mismo que el comando `radius`.
pub const RADIUS_RANGE: (i32, i32) = (crate::console::MIN_RADIUS, crate::console::MAX_RADIUS);

/// Preferencias del jugador que se conservan entre sesiones.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Preset gráfico elegido en la pantalla de ajustes; `None` = no se fija desde el archivo.
    pub graphics: Option<GraphicsPreset>,
    /// Radio de detalle en columnas elegido; `None` = el del preset o el de serie.
    pub radius: Option<i32>,
    /// Campo de visión vertical en grados.
    pub fov: f32,
    /// Sensibilidad del ratón como multiplicador de la de serie.
    pub sensitivity: f32,
    /// Modo de nubes; `None` = el que fije el preset.
    pub clouds: Option<CloudMode>,
    /// La niebla está encendida.
    pub fog: bool,
    /// El HUD está visible.
    pub hud: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            graphics: None,
            radius: None,
            fov: DEFAULT_FOV,
            sensitivity: DEFAULT_SENSITIVITY,
            clouds: None,
            fog: true,
            hud: true,
        }
    }
}

impl Settings {
    /// Ruta del archivo: dentro de `--save-dir` si lo hay y, si no, en el directorio actual.
    pub fn path_for(save_dir: Option<&Path>) -> PathBuf {
        match save_dir {
            Some(dir) => dir.join(FILE_NAME),
            None => PathBuf::from(FILE_NAME),
        }
    }

    /// Resumen de una línea para el log del arranque.
    pub fn summary(&self) -> String {
        format!(
            "calidad {} | distancia {} | campo de visión {:.0}° | sensibilidad x{:.2} | nubes {} | niebla {} | hud {}",
            self.graphics.map_or("sin fijar", GraphicsPreset::name),
            self.radius
                .map_or_else(|| "sin fijar".to_owned(), |radius| radius.to_string()),
            self.fov,
            self.sensitivity,
            self.clouds.map_or("sin fijar", CloudMode::name),
            if self.fog { "sí" } else { "no" },
            if self.hud { "sí" } else { "no" },
        )
    }

    /// Interpreta el contenido del archivo. `warn` recibe un aviso por cada clave
    /// desconocida o valor que no se entiende; las líneas vacías y los comentarios no avisan.
    pub fn parse(text: &str, warn: &mut impl FnMut(&str)) -> Self {
        let mut settings = Self::default();
        for (index, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                warn(&format!("línea {}: falta '='; se ignora", index + 1));
                continue;
            };
            let key = key.trim().to_lowercase();
            let value = value.trim();
            let lower = value.to_lowercase();
            match key.as_str() {
                "calidad" => match parse_choice(&lower) {
                    Some(GraphicsChoice::Fixed(preset)) => settings.graphics = Some(preset),
                    _ => warn(&format!(
                        "calidad desconocida: {value}; válidas: bajo, medio, alto, ultra"
                    )),
                },
                "distancia" => match value.parse::<i32>() {
                    Ok(radius) => {
                        settings.radius = Some(radius.clamp(RADIUS_RANGE.0, RADIUS_RANGE.1))
                    }
                    Err(_) => warn(&format!("distancia no numérica: {value}")),
                },
                "campo_vision" => match value.parse::<f32>() {
                    Ok(fov) if fov.is_finite() => {
                        settings.fov = round_to(fov.clamp(FOV_RANGE.0, FOV_RANGE.1), 1.0);
                    }
                    _ => warn(&format!("campo_vision no numérico: {value}")),
                },
                "sensibilidad" => match value.parse::<f32>() {
                    Ok(sensitivity) if sensitivity.is_finite() => {
                        settings.sensitivity = round_to(
                            sensitivity.clamp(SENSITIVITY_RANGE.0, SENSITIVITY_RANGE.1),
                            100.0,
                        );
                    }
                    _ => warn(&format!("sensibilidad no numérica: {value}")),
                },
                "nubes" => match parse_clouds(&lower) {
                    Some(mode) => settings.clouds = Some(mode),
                    None => warn(&format!(
                        "nubes desconocidas: {value}; válidas: off, 2d, volumetric"
                    )),
                },
                "niebla" => match parse_switch(value) {
                    Some(on) => settings.fog = on,
                    None => warn(&format!("niebla debe ser si o no: {value}")),
                },
                "hud" => match parse_switch(value) {
                    Some(on) => settings.hud = on,
                    None => warn(&format!("hud debe ser si o no: {value}")),
                },
                other => warn(&format!("clave desconocida: {other}; se ignora")),
            }
        }
        settings
    }

    /// Texto del archivo, con la cabecera de ayuda y una clave por línea en orden fijo.
    pub fn to_text(&self) -> String {
        let mut text = String::from(
            "# Ajustes de Voxelcraft. Se escriben desde la pantalla de ajustes (Esc > Ajustes).\n\
             # Formato: clave = valor. Las líneas que empiezan por # se ignoran.\n\
             # calidad: bajo | medio | alto | ultra (se aplica al reiniciar el mundo)\n\
             # distancia: columnas de detalle 2..=16 (se aplica al reiniciar el mundo)\n\
             # campo_vision: grados 60..=110 (al momento)\n\
             # sensibilidad: multiplicador del ratón 0.2..=3.0 (al momento)\n\
             # nubes: off | 2d | volumetric (al momento si el backend puede)\n\
             # niebla y hud: si | no\n",
        );
        if let Some(preset) = self.graphics {
            text.push_str(&format!("calidad = {}\n", preset.name()));
        }
        if let Some(radius) = self.radius {
            text.push_str(&format!("distancia = {radius}\n"));
        }
        text.push_str(&format!("campo_vision = {:.0}\n", self.fov));
        text.push_str(&format!("sensibilidad = {:.2}\n", self.sensitivity));
        if let Some(clouds) = self.clouds {
            text.push_str(&format!("nubes = {}\n", clouds.name()));
        }
        text.push_str(&format!(
            "niebla = {}\n",
            if self.fog { "si" } else { "no" }
        ));
        text.push_str(&format!("hud = {}\n", if self.hud { "si" } else { "no" }));
        text
    }

    /// Escribe el archivo, creando la carpeta si hace falta.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        let text = self.to_text();
        crate::atomic_write::write(path, text.as_bytes())
    }

    /// Lee el archivo. Si no existe devuelve los valores de serie sin avisar; si falla por
    /// otra cosa, avisa y devuelve también los de serie.
    pub fn load(path: &Path, warn: &mut impl FnMut(&str)) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text, warn),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => {
                warn(&format!("no se pudo leer {}: {error}", path.display()));
                Self::default()
            }
        }
    }
}

/// Interpreta un sí/no del archivo o de `--hud` (`si`, `on`, `true`, `1`…).
pub fn parse_switch(value: &str) -> Option<bool> {
    match value.trim().to_lowercase().as_str() {
        "si" | "sí" | "on" | "true" | "1" => Some(true),
        "no" | "off" | "false" | "0" => Some(false),
        _ => None,
    }
}

/// Modo de nubes del archivo: los nombres del flag y un par de alias en español.
fn parse_clouds(value: &str) -> Option<CloudMode> {
    CloudMode::parse(value).or(match value {
        "apagadas" | "apagado" | "ninguna" | "sin" => Some(CloudMode::Off),
        "volumetricas" | "volumétricas" => Some(CloudMode::Volumetric),
        "capa" => Some(CloudMode::Layer),
        _ => None,
    })
}

/// Redondea a múltiplos de `1 / factor` para que escribir y leer den el mismo valor.
fn round_to(value: f32, factor: f32) -> f32 {
    (value * factor).round() / factor
}

#[cfg(test)]
mod tests;
