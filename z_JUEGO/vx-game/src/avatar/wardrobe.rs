//! Perfil cosmético separado del inventario y del guardado autoritativo.
use super::{arg, App, FirstPerson, Layer, Path};
use std::path::PathBuf;
use winit::keyboard::KeyCode;

const LABELS: [&str; 13] = [
    "Cuerpo",
    "Piel",
    "Pelo",
    "Interior",
    "Camisa",
    "Pantalón",
    "Botas",
    "Abrigo",
    "Sombrero",
    "Armadura",
    "Mochila",
    "Accesorios",
    "Herramienta",
];

#[derive(Clone)]
pub(super) struct Wardrobe {
    pub layers: u16,
    pub pending: Option<f64>,
    pub grid: Option<u16>,
    path: Option<PathBuf>,
    open: bool,
    row: usize,
    restore_third: bool,
}
impl Wardrobe {
    pub fn load(args: &[String], dir: Option<&Path>, play: &mut FirstPerson) -> Self {
        let path = dir.map(|p| p.join("personaje.txt"));
        let mut state = Self {
            layers: 4095,
            pending: None,
            grid: None,
            path,
            open: false,
            row: 0,
            restore_third: false,
        };
        if let Some(text) = state
            .path
            .as_ref()
            .and_then(|p| super::read_limited(p, 128).ok())
            .and_then(|b| String::from_utf8(b).ok())
        {
            let mut fields = text.split_whitespace();
            if fields.next() == Some("v1") {
                state.pending = fields
                    .next()
                    .and_then(|s| s.parse().ok())
                    .filter(|h| (0.25..=7.).contains(h));
                if let Some(bits) = fields.next().and_then(|s| s.parse::<u16>().ok()) {
                    state.layers = (bits & 4095) | 1;
                }
                if let Some(distance) = fields
                    .next()
                    .and_then(|s| s.parse::<f32>().ok())
                    .filter(|v| (1.2..=4.).contains(v))
                {
                    play.perspective.distance = distance;
                }
            }
        }
        if let Some(h) = arg(args, "--estatura").and_then(|s| s.parse().ok()) {
            state.pending = Some(h);
        }
        state.grid = arg(args, "--rejilla-personaje").and_then(|s| s.parse().ok());
        play.perspective.third = args.iter().any(|s| s == "--tercera-persona");
        state
    }
    fn save(&self, play: &FirstPerson) -> std::io::Result<()> {
        if let Some(path) = &self.path {
            let data = format!(
                "v1 {} {} {}\n",
                play.player.height(),
                self.layers,
                play.perspective.distance
            );
            crate::atomic_write::write(path, data.as_bytes())?;
        }
        Ok(())
    }
    fn panel(&self, play: &FirstPerson) -> Vec<String> {
        let mut lines = vec![
            "PERSONAJE   F6 cerrar".to_string(),
            "Arriba/abajo  Elegir".into(),
            "Izq./der.     Cambiar".into(),
        ];
        for row in 0..=12 {
            let mark = if self.row == row { ">" } else { " " };
            lines.push(match row {
                0 => format!("{mark} Altura       {:.3}", play.player.height()),
                1 => format!("{mark} Cámara       {:.2}x", play.perspective.distance),
                _ => format!(
                    "{mark} {:<13}{}",
                    LABELS[row - 1],
                    if self.layers & Layer::ALL[row - 1].bit() != 0 {
                        "Sí"
                    } else {
                        "No"
                    }
                ),
            });
        }
        lines
    }
}
impl App {
    pub fn wardrobe_key(&mut self, key: KeyCode) -> bool {
        let (Some(play), Some(avatar), Some(world)) = (
            self.play.as_mut(),
            self.avatar.as_mut(),
            self.streamer.as_ref(),
        ) else {
            return false;
        };
        let w = &mut avatar.wardrobe;
        if key == KeyCode::F6 || (key == KeyCode::Escape && w.open) {
            w.open = !w.open;
            if w.open {
                w.restore_third = play.perspective.third;
                play.perspective.third = true;
            } else {
                play.perspective.third = w.restore_third;
                self.hud.wardrobe.clear();
                return true;
            }
        } else if !w.open {
            return false;
        }
        let mut error = None;
        match key {
            KeyCode::ArrowUp => w.row = (w.row + 12) % 13,
            KeyCode::ArrowDown => w.row = (w.row + 1) % 13,
            KeyCode::ArrowLeft | KeyCode::ArrowRight => {
                let delta = if key == KeyCode::ArrowLeft { -1. } else { 1. };
                match w.row {
                    0 => {
                        let steps = f64::from(vx_core::boxels::STEPS);
                        let h = play.player.height() * steps;
                        let new = if delta > 0. {
                            h.floor() + 1.
                        } else {
                            h.ceil() - 1.
                        };
                        if !play.player.try_resize(new / steps, world) {
                            error = Some("Altura fuera de límites o espacio insuficiente".into());
                        }
                    }
                    1 => {
                        play.perspective.distance =
                            (play.perspective.distance + delta as f32 * 0.1).clamp(1.2, 4.)
                    }
                    _ => {
                        let old = w.layers;
                        w.layers ^= Layer::ALL[w.row - 1].bit();
                        if let Err(e) = avatar.rebuild() {
                            avatar.wardrobe.layers = old;
                            error = Some(e);
                        }
                    }
                }
                if error.is_none() {
                    if let Err(e) = avatar.wardrobe.save(play) {
                        error = Some(format!("No se guardó el perfil. {e}"));
                    }
                }
            }
            KeyCode::F6 => {}
            _ => return false,
        }
        self.hud.wardrobe = avatar.wardrobe.panel(play);
        if let Some(e) = error {
            self.hotbar_message(e);
        }
        true
    }
}
