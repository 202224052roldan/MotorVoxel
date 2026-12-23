//! Inventario creativo. La página es modal y solo vuelve a subir geometría si cambia.
mod draw;
#[cfg(test)]
mod tests;

use super::{screens::Screen, widgets::Rect};
use crate::{
    building::hotbar_digit_key,
    catalog::{Catalog, COLS, TABS},
    inventory::{Hotbar, HOTBAR_SLOTS},
    App,
};
use vx_render::overlay::{Overlay, OverlayVertex};
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};

pub(crate) use draw::icon;
pub(crate) const KEYS: [&str; HOTBAR_SLOTS] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Search,
    Clear,
    Close,
    Tab(usize),
    Item(usize),
    Slot(usize),
    Page(i32),
    Equip,
}

/// El dibujo y los clics comparten cada rectángulo, incluso tras redimensionar.
struct Layout {
    panel: Rect,
    unit: f32,
}

impl Layout {
    fn new((w, h): (u32, u32)) -> Self {
        let (w, h) = (w as f32, h as f32);
        let unit = (w / 980.).min(h / 600.).min(2.5);
        let panel = Rect {
            x: ((w - 920. * unit) / 2.).round(),
            y: ((h - 548. * unit) / 2.).round(),
            w: 920. * unit,
            h: 548. * unit,
        };
        Self { panel, unit }
    }

    fn region(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        let u = self.unit;
        Rect {
            x: self.panel.x + x * u,
            y: self.panel.y + y * u,
            w: w * u,
            h: h * u,
        }
    }

    fn rect(&self, target: Target) -> Rect {
        match target {
            Target::Search => self.region(452., 14., 402., 36.),
            Target::Clear => self.region(818., 14., 36., 36.),
            Target::Close => self.region(866., 14., 36., 36.),
            Target::Tab(i) => self.region(18. + i as f32 * 178., 64., 172., 36.),
            Target::Item(i) => self.region(
                18. + (i % COLS) as f32 * 91.,
                114. + (i / COLS) as f32 * 85.,
                85.,
                79.,
            ),
            Target::Slot(i) => self.region(18. + i as f32 * 89., 432., 83., 76.),
            Target::Page(dir) => self.region(if dir < 0 { 231. } else { 401. }, 370., 40., 32.),
            Target::Equip => self.region(681., 350., 206., 38.),
        }
    }

    fn hit(&self, pos: [f32; 2], catalog: &Catalog) -> Option<Target> {
        use Target::*;
        [Close, Clear, Search, Page(-1), Page(1), Equip]
            .into_iter()
            .filter(|&t| t != Clear || !catalog.query().is_empty())
            .chain((0..TABS.len()).map(Tab))
            .chain((0..catalog.items().len()).map(Item))
            .chain((0..HOTBAR_SLOTS).map(Slot))
            .find(|&t| self.rect(t).contains(pos))
    }
}

#[derive(Default)]
pub(crate) struct Creative {
    catalog: Catalog,
    searching: bool,
    hover: Option<Target>,
    overlay: Overlay,
    drawn: Option<(u32, u32)>,
    warning: Option<String>,
}

impl Creative {
    pub(crate) fn update(
        &mut self,
        size: (u32, u32),
        bar: &Hotbar,
        warning: Option<&str>,
    ) -> Option<&[OverlayVertex]> {
        if self.drawn == Some(size) && self.warning.as_deref() == warning {
            return None;
        }
        self.warning = warning.map(str::to_owned);
        self.drawn = Some(size);
        self.draw(size, bar);
        Some(self.overlay.vertices())
    }

    pub(crate) fn pointer(&mut self, size: (u32, u32), pos: [f32; 2]) {
        let hit = Layout::new(size).hit(pos, &self.catalog);
        if hit != self.hover {
            self.hover = hit;
            self.drawn = None;
            if let Some(Target::Item(index)) = hit {
                self.catalog.set_focus(index);
            }
        }
    }

    fn equip(&self, bar: &mut Hotbar, key: Option<u8>) {
        if let Some(&item) = self.catalog.items().get(self.catalog.focus()) {
            if let Some(key) = key {
                bar.select_number_key(key);
            }
            bar.equip_creative(item);
        }
    }

    pub(crate) fn turn(&mut self, delta: i32) {
        self.catalog.turn(delta);
        self.drawn = None;
    }

    /// Solo cerrar devuelve true. El clic se consume antes de recapturar el ratón.
    fn click(&mut self, target: Option<Target>, bar: &mut Hotbar) -> bool {
        self.drawn = None;
        self.searching = matches!(target, Some(Target::Search | Target::Clear));
        match target {
            Some(Target::Close) => return true,
            Some(Target::Clear) => self.catalog.clear(),
            Some(Target::Tab(i)) => self.catalog.set_tab(i),
            Some(Target::Slot(i)) => {
                bar.select(i);
            }
            Some(Target::Item(i)) => {
                self.catalog.set_focus(i);
                self.equip(bar, None);
            }
            Some(Target::Equip) => self.equip(bar, None),
            Some(Target::Page(delta)) => self.turn(delta),
            _ => {}
        }
        false
    }

    fn key(&mut self, key: &Key, physical: PhysicalKey, backwards: bool, bar: &mut Hotbar) -> bool {
        use NamedKey::*;
        self.drawn = None;
        self.hover = None;
        if self.searching {
            match key {
                Key::Named(Escape) => {
                    self.catalog.clear();
                    self.searching = false;
                }
                Key::Named(Backspace) => self.catalog.backspace(),
                Key::Named(Enter) => self.searching = false,
                Key::Character(s) => {
                    for c in s.chars() {
                        self.catalog.input(c);
                    }
                }
                _ => {}
            }
            return false;
        }
        match key {
            Key::Named(Escape) => return true,
            Key::Named(Enter | Space) => self.equip(bar, None),
            Key::Named(ArrowRight) => self.catalog.step(1),
            Key::Named(ArrowLeft) => self.catalog.step(-1),
            Key::Named(ArrowUp) => self.catalog.step(-(COLS as i32)),
            Key::Named(ArrowDown) => self.catalog.step(COLS as i32),
            Key::Named(PageUp) => self.turn(-1),
            Key::Named(PageDown) => self.turn(1),
            Key::Named(Tab) => {
                let step = if backwards { TABS.len() - 1 } else { 1 };
                self.catalog
                    .set_tab((self.catalog.tab() + step) % TABS.len());
            }
            Key::Named(Delete) => {
                bar.clear_slot(bar.selected_index());
            }
            Key::Character(s) if s.as_str() == "/" => self.searching = true,
            _ if physical == PhysicalKey::Code(KeyCode::KeyI) => return true,
            _ => {
                if let PhysicalKey::Code(code) = physical {
                    if let Some(key) = hotbar_digit_key(code) {
                        self.equip(bar, Some(key));
                    }
                }
            }
        }
        false
    }
}

impl App {
    pub(crate) fn open_creative(&mut self) {
        if !self.args.creative || self.play.is_none() {
            return;
        }
        self.screen = Some(Screen::Creative);
        self.creative.drawn = None;
        self.creative.hover = None;
        self.creative.searching = false;
        self.pointer = None;
        self.rebuild_menu();
        self.set_capture(false);
    }

    pub(crate) fn creative_key(&mut self, event: &winit::event::KeyEvent) {
        if event.repeat
            && !matches!(
                event.logical_key,
                Key::Named(
                    NamedKey::Backspace
                        | NamedKey::ArrowUp
                        | NamedKey::ArrowDown
                        | NamedKey::ArrowLeft
                        | NamedKey::ArrowRight
                )
            )
        {
            return;
        }
        let close = self.creative.key(
            &event.logical_key,
            event.physical_key,
            self.modifiers.shift_key(),
            &mut self.hotbar,
        );
        self.finish_creative_action(close);
    }

    pub(crate) fn creative_click(&mut self, pos: [f32; 2]) {
        let target = Layout::new(self.viewport).hit(pos, &self.creative.catalog);
        let close = self.creative.click(target, &mut self.hotbar);
        self.finish_creative_action(close);
    }

    fn finish_creative_action(&mut self, close: bool) {
        self.build_tool.sync_from_hotbar(&self.hotbar);
        if close {
            self.ui_back();
        }
    }
}
