//! Configuración local, leída una vez por partida. No se consulta el disco al dibujar.
use std::path::PathBuf;
use toml_edit::Document;
use vx_core::sim::weather::front::regional::Regional;
const TICK_HZ: u64 = vx_core::sim::TICK_HZ as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Settings {
    pub region: Regional,
    pub buildup: u64,
    pub thaw: u64,
    pub depth_mm: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            region: Regional::default(),
            buildup: 120 * TICK_HZ,
            thaw: 300 * TICK_HZ,
            depth_mm: 160,
        }
    }
}

impl Settings {
    pub(super) fn load(day_minutes: Option<u64>) -> Self {
        let path = PathBuf::from("assets").join("clima.toml");
        let file = if path.is_file() {
            Some(path)
        } else {
            std::env::current_exe().ok().and_then(|exe| {
                exe.ancestors()
                    .skip(1)
                    .take(3)
                    .map(|base| base.join(&path))
                    .find(|p| p.is_file())
            })
        };
        let mut settings = file.map_or_else(Self::default, |path| {
            std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|src| Self::parse(&src))
                .unwrap_or_else(|error| {
                    eprintln!(
                        "[clima] {} inválido ({error}). Se usan los valores predeterminados.",
                        path.display()
                    );
                    Self::default()
                })
        });
        if let Some(minutes) = day_minutes {
            let cal = &mut settings.region.calendar;
            cal.day_ticks = minutes.clamp(1, 240) * 60 * TICK_HZ;
            cal.transition_ticks = cal.transition_ticks.min(cal.day_ticks / 2);
            cal.rain_ticks = cal.rain_ticks.min(cal.day_ticks);
            cal.storm_ticks = cal.storm_ticks.min(cal.rain_ticks);
        }
        settings
    }

    fn parse(text: &str) -> Result<Self, String> {
        let doc =
            Document::parse(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
        let mut result = Self::default();
        let calendar = &mut result.region.calendar;
        let motion = &mut result.region.motion;
        for (section, item) in doc.iter() {
            if !matches!(section, "calendario" | "frentes" | "nieve") {
                return Err(format!("sección desconocida {section}"));
            }
            for (name, field) in item
                .as_table()
                .ok_or_else(|| format!("se esperaba una tabla en {section}"))?
                .iter()
            {
                let read = |min: u64, max: u64| -> Result<u64, String> {
                    field
                        .as_integer()
                        .and_then(|n| u64::try_from(n).ok())
                        .filter(|n| (min..=max).contains(n))
                        .ok_or_else(|| {
                            format!("{section}.{name} debe ser un entero entre {min} y {max}")
                        })
                };
                match (section, name) {
                    ("calendario", "dias_por_ciclo") => calendar.cycle_days = read(1, 32)? as u32,
                    ("calendario", "dias_soleados") => calendar.clear_days = read(0, 32)? as u32,
                    ("calendario", "dias_lluviosos") => calendar.wet_days = read(0, 32)? as u32,
                    ("calendario", "lluvia_segundos") => {
                        calendar.rain_ticks = read(1, 14400)? * TICK_HZ
                    }
                    ("calendario", "tormenta_segundos") => {
                        calendar.storm_ticks = read(0, 14400)? * TICK_HZ
                    }
                    ("calendario", "transicion_segundos") => {
                        calendar.transition_ticks = read(1, 7200)? * TICK_HZ
                    }
                    ("frentes", "rumbo_grados") => motion.bearing_deg = read(0, 359)? as u16,
                    ("frentes", "velocidad_cm_s") => motion.speed_cm_s = read(25, 10000)? as u32,
                    ("frentes", "ancho_bloques") => motion.width_blocks = read(64, 65536)? as u32,
                    ("nieve", "acumulacion_segundos") => result.buildup = read(1, 3600)? * TICK_HZ,
                    ("nieve", "deshielo_segundos") => result.thaw = read(1, 3600)? * TICK_HZ,
                    ("nieve", "espesor_mm") => result.depth_mm = read(0, 185)? as u16,
                    _ => return Err(format!("clave desconocida {section}.{name}")),
                }
            }
        }
        if calendar.clear_days + calendar.wet_days > calendar.cycle_days {
            return Err("hay más días especiales que días en el ciclo".into());
        }
        if calendar.storm_ticks > calendar.rain_ticks {
            return Err("la tormenta debe caber en la lluvia prolongada".into());
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plantilla_y_parciales() {
        assert_eq!(
            Settings::parse(include_str!("../../../../assets/clima.toml")).unwrap(),
            Settings::default()
        );
        let val = Settings::parse(
            "[calendario]\nlluvia_segundos=540\n[frentes]\nrumbo_grados=90\n[nieve]\nespesor_mm=0",
        )
        .unwrap();
        assert_eq!(val.region.calendar.rain_ticks, 540 * TICK_HZ);
        assert_eq!(val.region.motion.bearing_deg, 90);
        assert_eq!(val.depth_mm, 0);
    }

    #[test]
    fn rechaza_claves_erroneas_y_duraciones_imposibles() {
        for bad in [
            "[nieve]\nespesor_mm=-1",
            "[calendario]\ndias_soleados=5",
            "[calendario]\nlluvia_segundos=10\ntormenta_segundos=12",
            "[frentes]\nvelocidad_cm_s=0",
            "[nube]\n",
            "[nieve]\nacumulacion_segundos=true",
            "[nieve]\nerror=1",
        ] {
            assert!(Settings::parse(bad).is_err(), "{bad}");
        }
    }
}
