//! Interfaz en pantalla del juego (z_JUEGO, jugador 3/4): mira, panel de diagnóstico (F3) y
//! consola de comandos, dibujados con la interfaz superpuesta de `vx_render::overlay`.
//!
//! Cada frame se rehace la lista de vértices entera: son unos pocos cientos de rectángulos,
//! más barato que llevar la cuenta de qué cambió.

use vx_render::overlay::{Overlay, OverlayVertex, Rgba, GLYPH_SIZE};

use crate::console::Console;
use crate::inventory::Hotbar;
use crate::ui::{truncate, Menu};

const WHITE: Rgba = [240, 240, 240, 255];
const OUTLINE: Rgba = [0, 0, 0, 150];
const PANEL: Rgba = [0, 0, 0, 120];
const CONSOLE_BG: Rgba = [0, 0, 0, 170];
const PROMPT: Rgba = [255, 230, 120, 255];
const MUTED: Rgba = [200, 200, 200, 255];
const SLOT_BG: Rgba = [0, 0, 0, 150];
const SLOT_BORDER: Rgba = [90, 90, 90, 220];
const SELECTED: Rgba = [255, 230, 120, 255];
const NOTICE_BG: Rgba = [0, 0, 0, 185];
/// Líneas del registro que enseña la consola abierta.
const CONSOLE_LINES: usize = 18;
/// Margen y relleno en píxeles (por unidad de escala).
const MARGIN: f32 = 4.0;

/// Datos opcionales del HUD que no son texto de depuración ni el menú.
#[derive(Clone, Copy, Default)]
pub struct HudExtras<'a> {
    /// Aviso de guardado (se ve aunque el HUD esté oculto).
    pub save_warning: Option<&'a str>,
    /// Barra rápida del jugador.
    pub hotbar: Option<&'a Hotbar>,
    /// Muestra miniaturas y el acceso al inventario en el modo creativo.
    pub creative: bool,
    /// Aviso breve del bucle jugable (recogida, colocación o barra llena).
    pub notice: Option<&'a str>,
}

/// Qué se enseña en pantalla.
pub struct Hud {
    /// `hud off` oculta la mira y el panel de diagnóstico.
    pub visible: bool,
    /// Panel de diagnóstico (F3).
    pub debug: bool,
    pub wardrobe: Vec<String>,
    overlay: Overlay,
}

impl Default for Hud {
    fn default() -> Self {
        Self {
            visible: true,
            debug: true,
            wardrobe: Vec::new(),
            overlay: Overlay::new(),
        }
    }
}

/// Escala del texto: 8 px por glifo en ventanas bajas y 16 px desde 720 de alto.
pub fn text_scale(height: u32) -> u32 {
    if height >= 720 {
        2
    } else {
        1
    }
}

impl Hud {
    /// Atajo sin pantalla modal: lo usan los tests del HUD.
    #[cfg(test)]
    pub fn build(
        &mut self,
        size: (u32, u32),
        crosshair: bool,
        debug_lines: &[String],
        console: Option<&Console>,
    ) -> &[OverlayVertex] {
        self.build_with(
            size,
            crosshair,
            debug_lines,
            console,
            None,
            HudExtras::default(),
        )
    }

    /// Rehace la interfaz del frame y, si hay una pantalla modal, dibuja su menú encima del
    /// HUD. El menú trae su propio velo oscuro, así que el HUD queda atenuado debajo.
    ///
    /// `crosshair` = el jugador tiene el ratón capturado; `debug_lines` = líneas del panel F3;
    /// `console` = la consola, si está abierta; `menu` = la pantalla modal, si la hay.
    /// Los avisos de guardado son visibles aunque se oculte el HUD.
    pub fn build_with(
        &mut self,
        size: (u32, u32),
        crosshair: bool,
        debug_lines: &[String],
        console: Option<&Console>,
        menu: Option<&Menu>,
        extras: HudExtras<'_>,
    ) -> &[OverlayVertex] {
        self.overlay.clear();
        let (w, h) = (size.0 as f32, size.1 as f32);
        let scale = text_scale(size.1);
        let unit = scale as f32;
        let line = (GLYPH_SIZE * scale) as f32 + 2.0 * unit;
        if self.visible && crosshair {
            self.crosshair(w, h, unit);
        }
        if self.visible && self.debug {
            let mut y = MARGIN * unit;
            for text in debug_lines {
                let width = Overlay::text_width(text, scale);
                self.overlay.rect(
                    MARGIN * unit - unit,
                    y - unit,
                    width + 2.0 * unit,
                    line,
                    PANEL,
                );
                self.overlay
                    .text_shadowed(MARGIN * unit, y, scale, WHITE, text);
                y += line;
            }
        }
        // La consola se dibuja encima de la barra rápida: al abrirse la tapa.
        let hotbar_top = if self.visible {
            extras
                .hotbar
                .map(|hotbar| self.draw_hotbar(hotbar, w, h, scale, extras.notice, extras.creative))
        } else {
            None
        };
        let console_open = console.is_some_and(Console::is_open);
        let console_top = console
            .filter(|console| console.is_open())
            .map_or(h, |console| self.console(console, w, h, scale, line));
        // El aviso de guardado no tapa la barra rápida ni la consola.
        let bottom = if console_open {
            console_top
        } else {
            hotbar_top.unwrap_or(h)
        };
        if let Some(warning) = extras.save_warning.filter(|_| bottom >= line) {
            self.draw_save_warning(warning, w, bottom, scale, line);
        }
        if !console_open && !self.wardrobe.is_empty() {
            let scale = if w >= 850. && h >= 540. { 2 } else { 1 };
            let s = scale as f32;
            let x = (w - 204. * s).max(0.);
            self.overlay.rect(x, 10. * s, 196. * s, 190. * s, PANEL);
            for (i, label) in self.wardrobe.iter().enumerate() {
                let color = if label.starts_with('>') || i == 0 {
                    PROMPT
                } else {
                    WHITE
                };
                self.overlay.text_shadowed(
                    x + 5. * s,
                    (16. + 11. * i as f32) * s,
                    scale,
                    color,
                    label,
                );
            }
        }
        if let Some(menu) = menu {
            menu.draw(&mut self.overlay, size);
        }
        self.overlay.vertices()
    }

    /// Coloca el aviso al pie de la pantalla o encima de la consola abierta.
    fn draw_save_warning(&mut self, warning: &str, w: f32, bottom: f32, scale: u32, line: f32) {
        let unit = scale as f32;
        let margin = MARGIN * unit;
        let glyph = (GLYPH_SIZE * scale) as f32;
        let columns = ((w - 2.0 * margin) / glyph) as usize;
        if columns == 0 {
            return;
        }
        let text = truncate(&format!("Aviso de guardado: {warning}"), columns);
        let y = (bottom - margin - line).max(0.0);
        let width = Overlay::text_width(&text, scale) + 2.0 * unit;
        self.overlay.rect(margin - unit, y, width, line, CONSOLE_BG);
        self.overlay.text(margin, y + unit, scale, PROMPT, &text);
    }

    /// Cruz de 2 unidades de grosor con un borde oscuro para que se vea sobre la nieve.
    fn crosshair(&mut self, w: f32, h: f32, unit: f32) {
        let (cx, cy) = ((w * 0.5).floor(), (h * 0.5).floor());
        let (arm, thick) = (7.0 * unit, unit);
        for (pad, color) in [(unit, OUTLINE), (0.0, WHITE)] {
            self.overlay.rect(
                cx - arm - pad,
                cy - thick - pad,
                2.0 * (arm + pad),
                2.0 * (thick + pad),
                color,
            );
            self.overlay.rect(
                cx - thick - pad,
                cy - arm - pad,
                2.0 * (thick + pad),
                2.0 * (arm + pad),
                color,
            );
        }
    }

    /// Barra rápida de 10 ranuras con la selección, el nombre/cantidad del objeto activo y el
    /// aviso breve del bucle jugable, todo con rectángulos y texto del overlay existente.
    fn draw_hotbar(
        &mut self,
        hotbar: &Hotbar,
        w: f32,
        h: f32,
        scale: u32,
        notice: Option<&str>,
        creative: bool,
    ) -> f32 {
        let unit = scale as f32;
        let gap = 2.0 * unit;
        let available = (w - 8.0 * unit - 9.0 * gap).max(10.0);
        let side = (34.0 * unit).min(available / 10.0).max(8.0);
        let total = 10.0 * side + 9.0 * gap;
        let x0 = ((w - total) * 0.5).max(0.0);
        let y0 = (h - side - 6.0 * unit).max(0.0);
        let thickness = unit.max(1.0);

        self.overlay.rect(
            x0 - 2.0 * unit,
            y0 - 2.0 * unit,
            total + 4.0 * unit,
            side + 4.0 * unit,
            PANEL,
        );
        for index in 0..hotbar.len() {
            let x = x0 + index as f32 * (side + gap);
            let selected = index == hotbar.selected_index();
            self.overlay.rect(x, y0, side, side, SLOT_BG);
            let border = if selected { SELECTED } else { SLOT_BORDER };
            for (bx, by, bw, bh) in [
                (x, y0, side, thickness),
                (x, y0 + side - thickness, side, thickness),
                (x, y0, thickness, side),
                (x + side - thickness, y0, thickness, side),
            ] {
                self.overlay.rect(bx, by, bw, bh, border);
            }
            if creative {
                if let Some(slot) = hotbar.slot(index) {
                    crate::ui::creative::icon(
                        &mut self.overlay,
                        slot.item(),
                        [x + side * 0.5, y0 + side * 0.5],
                        side * 0.72,
                    );
                }
                self.overlay.text_shadowed(
                    x + 2. * unit,
                    y0 + 2. * unit,
                    1,
                    if selected { SELECTED } else { MUTED },
                    crate::ui::creative::KEYS[index],
                );
                continue;
            }
            let Some(slot) = hotbar.slot(index) else {
                continue;
            };
            let max_columns = ((side - 2.0) / GLYPH_SIZE as f32).floor() as usize;
            let label: String = slot
                .item()
                .short_label()
                .chars()
                .take(max_columns.max(1))
                .collect();
            let label_width = Overlay::text_width(&label, 1);
            if label_width <= side {
                self.overlay.text(
                    x + (side - label_width) * 0.5,
                    y0 + 2.0 * unit,
                    1,
                    WHITE,
                    &label,
                );
            }
            let count = match slot.count() {
                Some(count) => count.to_string(),
                None => String::from("inf"),
            };
            let count_width = Overlay::text_width(&count, 1);
            if count_width + unit <= side {
                self.overlay.text(
                    x + side - count_width - unit,
                    y0 + side - GLYPH_SIZE as f32 - unit,
                    1,
                    MUTED,
                    &count,
                );
            }
        }

        let line = (GLYPH_SIZE * scale) as f32 + 2.0 * unit;
        let active = if creative {
            let name = hotbar
                .selected_item()
                .map_or("Ranura vacía", |item| item.display_name());
            format!("{name}  ·  I Inventario")
        } else {
            match hotbar.selected_slot() {
                Some(slot) => match slot.count() {
                    Some(count) => format!("{} ×{count}", slot.item().display_name()),
                    None => format!("{} (ilimitado)", slot.item().display_name()),
                },
                None => String::from("Ranura vacía"),
            }
        };
        let y_active = (y0 - 2.0 * unit - line).max(0.0);
        let active_width = Overlay::text_width(&active, scale);
        let x_active = ((w - active_width) * 0.5).max(0.0);
        self.overlay.rect(
            x_active - unit,
            y_active - unit,
            active_width + 2.0 * unit,
            line,
            NOTICE_BG,
        );
        self.overlay
            .text_shadowed(x_active, y_active, scale, WHITE, &active);

        let mut top = y_active;
        if let Some(notice) = notice {
            let y = (y_active - line - 2.0 * unit).max(0.0);
            let glyph = (GLYPH_SIZE * scale) as f32;
            let columns = (((w - 2.0 * MARGIN * unit) / glyph).floor() as usize).max(4);
            let text = truncate(notice, columns);
            let width = Overlay::text_width(&text, scale);
            let x = ((w - width) * 0.5).max(0.0);
            self.overlay
                .rect(x - unit, y - unit, width + 2.0 * unit, line, NOTICE_BG);
            self.overlay.text_shadowed(x, y, scale, PROMPT, &text);
            top = y;
        }
        top
    }

    /// Consola abierta: fondo en la parte de abajo, las últimas líneas del registro y la línea
    /// de entrada con el cursor. Lo que no cabe a lo ancho se corta por la izquierda en la
    /// entrada (se ve lo último que se escribe) y por la derecha en el registro. Devuelve
    /// el borde superior para colocar el aviso de guardado.
    fn console(&mut self, console: &Console, w: f32, h: f32, scale: u32, line: f32) -> f32 {
        let unit = scale as f32;
        let glyph = (GLYPH_SIZE * scale) as f32;
        let columns = (((w - 2.0 * MARGIN * unit) / glyph).floor() as usize).max(4);
        let log: Vec<&str> = console.log().collect();
        let shown = &log[log.len().saturating_sub(CONSOLE_LINES)..];
        let height = (shown.len() + 1) as f32 * line + 2.0 * MARGIN * unit;
        let top = (h - height).max(0.0);
        self.overlay.rect(0.0, top, w, height, CONSOLE_BG);
        let mut y = top + MARGIN * unit;
        for text in shown {
            let clipped: String = text.chars().take(columns).collect();
            let color = if text.starts_with("> ") { MUTED } else { WHITE };
            self.overlay.text(MARGIN * unit, y, scale, color, &clipped);
            y += line;
        }
        let input = format!("> {}_", console.input());
        let skip = input.chars().count().saturating_sub(columns);
        let visible: String = input.chars().skip(skip).collect();
        self.overlay.text(MARGIN * unit, y, scale, PROMPT, &visible);
        top
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(vertices: &[OverlayVertex]) -> ([f32; 2], [f32; 2]) {
        vertices
            .iter()
            .fold(([f32::MAX; 2], [f32::MIN; 2]), |(min, max), v| {
                (
                    [min[0].min(v.pos[0]), min[1].min(v.pos[1])],
                    [max[0].max(v.pos[0]), max[1].max(v.pos[1])],
                )
            })
    }

    #[test]
    fn la_mira_queda_centrada_y_solo_con_el_raton_capturado() {
        let mut hud = Hud {
            debug: false,
            ..Hud::default()
        };
        assert!(hud.build((1920, 1080), false, &[], None).is_empty());
        let vertices = hud.build((1920, 1080), true, &[], None).to_vec();
        assert_eq!(vertices.len(), 4 * 6);
        let (min, max) = bounds(&vertices);
        assert_eq!((min[0] + max[0]) * 0.5, 960.0);
        assert_eq!((min[1] + max[1]) * 0.5, 540.0);
    }

    #[test]
    fn hud_off_oculta_el_panel_y_la_mira_y_mantiene_la_consola() {
        let mut hud = Hud {
            visible: false,
            ..Hud::default()
        };
        let lines = vec!["fps 60".to_string()];
        assert!(hud.build((800, 600), true, &lines, None).is_empty());
        let mut console = Console::new();
        console.open();
        assert!(!hud
            .build((800, 600), true, &lines, Some(&console))
            .is_empty());
    }

    #[test]
    fn la_consola_va_abajo_y_dentro_de_la_ventana() {
        let mut hud = Hud {
            debug: false,
            ..Hud::default()
        };
        let mut console = Console::new();
        console.open();
        for i in 0..40 {
            console.print(format!("línea {i} {}", "x".repeat(300)));
        }
        console.type_text(&"y".repeat(150));
        let vertices = hud.build((1280, 720), false, &[], Some(&console)).to_vec();
        let (min, max) = bounds(&vertices);
        assert!(min[0] >= 0.0 && max[0] <= 1280.0, "{min:?} {max:?}");
        assert_eq!(max[1], 720.0, "pegada al borde de abajo");
        assert!(min[1] > 300.0, "ocupa solo la parte de abajo: {min:?}");
        // Cerrada no dibuja nada.
        console.close();
        assert!(hud
            .build((1280, 720), false, &[], Some(&console))
            .is_empty());
    }

    #[test]
    fn el_aviso_de_guardado_se_ve_aunque_el_panel_este_oculto() {
        let mut hud = Hud {
            visible: false,
            debug: false,
            ..Hud::default()
        };
        let vertices = hud.build_with(
            (800, 600),
            false,
            &[],
            None,
            None,
            HudExtras {
                save_warning: Some("Acceso denegado"),
                ..HudExtras::default()
            },
        );
        assert!(!vertices.is_empty());
        assert!(hud
            .build_with((800, 600), false, &[], None, None, HudExtras::default())
            .is_empty());
    }

    #[test]
    fn el_aviso_largo_de_guardado_cabe_encima_de_la_consola() {
        let mut hud = Hud::default();
        let mut console = Console::new();
        console.open();
        let size = (320, 240);
        let console_vertices = hud.build(size, false, &[], Some(&console));
        let console_top = bounds(console_vertices).0[1];
        let console_len = console_vertices.len();

        let message = "No se pudo escribir la región. ".repeat(20);
        let vertices = hud.build_with(
            size,
            false,
            &[],
            Some(&console),
            None,
            HudExtras {
                save_warning: Some(&message),
                ..HudExtras::default()
            },
        );
        let warning = &vertices[console_len..];
        assert!(!warning.is_empty());
        let (min, max) = bounds(warning);
        assert!(min[0] >= 0.0 && max[0] <= size.0 as f32, "{min:?} {max:?}");
        assert!(min[1] >= 0.0 && max[1] <= console_top, "{min:?} {max:?}");
    }

    #[test]
    fn el_panel_tiene_fondo_y_texto_por_linea() {
        let mut hud = Hud::default();
        let lines = vec!["ab".to_string(), "c".to_string()];
        let vertices = hud.build((640, 480), false, &lines, None);
        // Por línea: fondo + sombra y texto de cada glifo.
        assert_eq!(vertices.len(), 6 * ((1 + 2 * 2) + (1 + 2)));
        assert_eq!(text_scale(480), 1);
        assert_eq!(text_scale(1080), 2);
    }

    #[test]
    fn la_barra_rapida_dibuja_ranuras_y_aviso_dentro_de_la_ventana() {
        let mut hud = Hud {
            debug: false,
            ..Hud::default()
        };
        let bar = Hotbar::starter();
        let vertices = hud
            .build_with(
                (1280, 720),
                true,
                &[],
                None,
                None,
                HudExtras {
                    hotbar: Some(&bar),
                    notice: Some("Barra llena: no se puede recoger Arcilla"),
                    ..HudExtras::default()
                },
            )
            .to_vec();
        assert!(!vertices.is_empty());
        let (min, max) = bounds(&vertices);
        assert!(min[0] >= 0.0 && max[0] <= 1280.0, "{min:?} {max:?}");
        assert!(min[1] >= 0.0 && max[1] <= 720.0, "{min:?} {max:?}");

        // `hud off` esconde también la barra y el aviso.
        hud.visible = false;
        assert!(hud
            .build_with(
                (1280, 720),
                true,
                &[],
                None,
                None,
                HudExtras {
                    hotbar: Some(&bar),
                    notice: Some("aviso"),
                    ..HudExtras::default()
                },
            )
            .is_empty());
    }
}
