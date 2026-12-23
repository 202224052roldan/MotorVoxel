//! Miniaturas del atlas activo y composición del inventario en píxeles físicos.

use super::{Creative, Layout, Rect, Target, KEYS, TABS};
use crate::inventory::{Hotbar, Item};
use std::sync::OnceLock;
use vx_core::tex::{TileMap, FACE_POS_X, FACE_POS_Y, FACE_POS_Z};
use vx_render::overlay::{Overlay, Rgba};

const INK: Rgba = [16, 25, 33, 255];
const PANEL: Rgba = [27, 39, 50, 255];
const RIM: Rgba = [70, 87, 99, 255];
const CELL: Rgba = [43, 58, 71, 255];
const HOVER: Rgba = [56, 78, 88, 255];
const PAPER: Rgba = [243, 245, 231, 255];
const MUTED: Rgba = [171, 192, 201, 255];
const MINT: Rgba = [106, 225, 193, 255];
const GOLD: Rgba = [255, 200, 105, 255];

/// Tres caras con el mismo mapa de capas que usa el terreno. También se usa en la barra del HUD.
pub(crate) fn icon(o: &mut Overlay, item: Item, [x, y]: [f32; 2], side: f32) {
    static MAP: OnceLock<TileMap> = OnceLock::new();
    let Some(block) = item.as_block() else {
        // Cincel de acero con mango de madera, alineado a la cuadrícula de 16 píxeles.
        let u = side / 16.;
        for i in 0..12 {
            let color = match i {
                0..=5 => [166, 90, 49, 255],
                6 => GOLD,
                7..=9 => [135, 159, 177, 255],
                _ => [220, 233, 239, 255],
            };
            let a = x + (i as f32 - 7.) * u;
            let b = y + (4. - i as f32) * u;
            o.rect(a, b + u, 3. * u, 3. * u, INK);
            o.rect(a, b, 3. * u, 3. * u, color);
            o.rect(a, b, u, u, [255, 246, 219, 180]);
        }
        return;
    };
    let map = MAP.get_or_init(TileMap::new);
    let half = side * 0.5;
    let (r, rise) = if block == vx_core::TORCH {
        (half * 0.23, half * 0.12)
    } else {
        (half * 0.93, half * 0.43)
    };
    let top = y - half;
    let a = [x - r, top + rise];
    let b = [x + r, top + rise];
    let c = [x, top + 2. * rise];
    let bottom = [x, y + half];
    let foot = y + half - rise;
    o.tile(map.layer(block, FACE_POS_Y), [[x, top], b, c, a], [255; 4]);
    o.tile(
        map.layer(block, FACE_POS_Z),
        [a, c, bottom, [x - r, foot]],
        [222, 225, 228, 255],
    );
    o.tile(
        map.layer(block, FACE_POS_X),
        [b, c, bottom, [x + r, foot]],
        [166, 175, 185, 255],
    );
}

fn fill(o: &mut Overlay, r: Rect, color: Rgba) {
    o.rect(r.x.round(), r.y.round(), r.w.round(), r.h.round(), color);
}

fn inset(r: Rect, d: f32) -> Rect {
    Rect {
        x: r.x + d,
        y: r.y + d,
        w: r.w - 2. * d,
        h: r.h - 2. * d,
    }
}

/// El texto usa escalas enteras para conservar la cuadrícula de la fuente.
fn label(o: &mut Overlay, r: Rect, text: &str, color: Rgba, scale: u32) {
    let width = Overlay::text_width(text, 1);
    let scale = scale.min((r.w / width) as u32).max(1);
    if width > r.w || r.h < 8. {
        return;
    }
    let x = r.x + (r.w - width * scale as f32) * 0.5;
    let y = r.y + (r.h - 8. * scale as f32) * 0.5;
    o.text(x.round(), y.round(), scale, color, text);
}

fn card(o: &mut Overlay, r: Rect, item: Option<Item>, edge: Rgba, is_active: bool) {
    fill(o, r, edge);
    fill(
        o,
        inset(r, (r.w * 0.026).round().max(1.)),
        if is_active { HOVER } else { CELL },
    );
    if let Some(item) = item {
        let (cx, cy) = (r.x + r.w / 2., r.y + r.h / 2.);
        o.rect(
            cx - r.w * 0.24,
            cy + r.h * 0.29,
            r.w * 0.48,
            r.h * 0.07,
            [9, 17, 23, 125],
        );
        icon(o, item, [cx, cy], r.h * if is_active { 0.79 } else { 0.68 });
    }
}

impl Creative {
    pub(super) fn draw(&mut self, size: (u32, u32), bar: &Hotbar) {
        let l = Layout::new(size);
        let scale = (l.unit * 1.58).round().max(1.) as u32;
        let u = l.unit;
        let o = &mut self.overlay;
        let c = &self.catalog;
        let hovered = |t| self.hover == Some(t);
        o.clear();
        o.rect(0., 0., size.0 as f32, size.1 as f32, [6, 11, 18, 161]);
        let p = l.panel;
        o.rect(p.x, p.y + 6. * u, p.w, p.h, [5, 11, 16, 220]);
        fill(o, p, RIM);
        fill(o, inset(p, 2. * u), PANEL);
        fill(o, l.region(2., 2., 916., 2.), MINT);
        label(
            o,
            l.region(18., 13., 235., 38.),
            "Inventario",
            PAPER,
            scale + 1,
        );
        fill(o, l.region(269., 19., 133., 26.), [32, 72, 72, 255]);
        label(o, l.region(269., 19., 133., 26.), "CREATIVO", MINT, scale);
        let search = l.rect(Target::Search);
        fill(
            o,
            search,
            if self.searching {
                MINT
            } else if hovered(Target::Search) {
                MUTED
            } else {
                RIM
            },
        );
        fill(o, inset(search, 2. * u), INK);
        let query = if self.searching {
            format!("{}_", c.query())
        } else if c.query().is_empty() {
            String::from("/ Buscar material")
        } else {
            c.query().to_owned()
        };
        label(
            o,
            l.region(458., 14., 356., 36.),
            &query,
            if self.searching { PAPER } else { MUTED },
            scale,
        );
        if !c.query().is_empty() {
            label(
                o,
                l.rect(Target::Clear),
                "x",
                if hovered(Target::Clear) { GOLD } else { MUTED },
                scale,
            );
        }
        fill(
            o,
            l.rect(Target::Close),
            if hovered(Target::Close) {
                [156, 72, 64, 255]
            } else {
                CELL
            },
        );
        label(o, l.rect(Target::Close), "X", PAPER, scale);
        let tab_scale = scale.min((172. * u / 96.) as u32).max(1);
        for (i, name) in TABS.iter().enumerate() {
            let t = Target::Tab(i);
            let rect = l.rect(t);
            let active = i == c.tab();
            fill(
                o,
                rect,
                if active {
                    MINT
                } else if hovered(t) {
                    HOVER
                } else {
                    CELL
                },
            );
            label(o, rect, name, if active { INK } else { PAPER }, tab_scale);
        }
        for (i, &item) in c.items().iter().enumerate() {
            let active = c.focus() == i;
            card(
                o,
                l.rect(Target::Item(i)),
                Some(item),
                if active { MINT } else { RIM },
                active,
            );
        }
        let dest = KEYS[bar.selected_index()];
        fill(o, l.region(666., 114., 236., 288.), INK);
        if let Some(&item) = c.items().get(c.focus()) {
            icon(o, item, [p.x + 784. * u, p.y + 211. * u], 143. * u);
            let name = item.display_name();
            let title = l.region(671., 293., 226., 44.);
            if Overlay::text_width(name, scale) > title.w {
                if let Some((first, last)) = name.rsplit_once(' ') {
                    label(o, l.region(671., 291., 226., 22.), first, PAPER, scale);
                    label(o, l.region(671., 315., 226., 22.), last, PAPER, scale);
                } else {
                    label(o, title, name, PAPER, scale);
                }
            } else {
                label(o, title, name, PAPER, scale);
            }
            let button = l.rect(Target::Equip);
            fill(o, button, if hovered(Target::Equip) { PAPER } else { GOLD });
            label(o, button, &format!("Equipar en {dest}"), INK, scale);
        } else {
            label(
                o,
                l.region(18., 191., 631., 40.),
                "Sin resultados",
                PAPER,
                scale,
            );
            label(
                o,
                l.region(18., 236., 631., 30.),
                "Prueba otra palabra o pestaña",
                MUTED,
                scale,
            );
            label(o, l.region(666., 114., 236., 288.), "---", RIM, scale);
        }
        let pages = c.page_count();
        for (delta, text, enabled) in [(-1, "<", c.page() > 0), (1, ">", c.page() + 1 < pages)] {
            let t = Target::Page(delta);
            fill(
                o,
                l.rect(t),
                if enabled && hovered(t) { HOVER } else { CELL },
            );
            label(o, l.rect(t), text, if enabled { MINT } else { RIM }, scale);
        }
        label(
            o,
            l.region(271., 370., 130., 32.),
            &format!("{} / {pages}", c.page() + 1),
            PAPER,
            scale,
        );
        label(
            o,
            l.region(18., 370., 180., 32.),
            &format!("{} objetos", c.total()),
            MUTED,
            scale,
        );
        label(
            o,
            l.region(477., 370., 172., 32.),
            "Barra rápida",
            GOLD,
            scale,
        );
        fill(o, l.region(18., 415., 884., 2.), RIM);
        for (i, key) in KEYS.iter().enumerate() {
            let t = Target::Slot(i);
            let r = l.rect(t);
            let active = i == bar.selected_index();
            card(
                o,
                r,
                bar.slot(i).map(|s| s.item()),
                if active {
                    GOLD
                } else if hovered(t) {
                    PAPER
                } else {
                    RIM
                },
                active,
            );
            let badge = Rect {
                x: r.x,
                y: r.y,
                w: 18. * u,
                h: 18. * u,
            };
            fill(o, badge, if active { GOLD } else { INK });
            label(o, badge, key, if active { INK } else { PAPER }, scale);
        }
        let hint = if self.searching {
            "Intro aceptar   ·   Esc borrar búsqueda"
        } else {
            "Clic equipar  ·  1-0 asignar  ·  Supr vaciar  ·  Esc salir"
        };
        let footer = l.region(12., 512., 896., 32.);
        if let Some(warning) = &self.warning {
            label(
                o,
                footer,
                &crate::ui::truncate(warning, (footer.w / 8.) as usize),
                GOLD,
                scale,
            );
        } else {
            label(o, footer, hint, MUTED, scale);
        }
    }
}
