//! Base de interfaces del juego: filas de widgets, navegación con teclado y ratón y
//! disposición centrada sobre la interfaz superpuesta de `vx_render::overlay`.
//!
//! La lógica y el dibujo van separados:
//!
//! - [`Menu`] guarda las filas, el foco, lo que hay bajo el ratón y el deslizador que se
//!   arrastra; traduce teclas ([`NavKey`]) y clics a [`Action`] sin tocar la GPU.
//! - [`Menu::layout`] calcula la disposición una vez y la usan el dibujo y el *hit-testing*,
//!   así que se pulsa exactamente lo que se ve.
//! - [`Menu::draw`] escribe rectángulos y texto en el overlay del HUD y no conoce el estado
//!   del juego.
//!
//! Una pantalla nueva solo aporta sus filas ([`Row`]) y traduce las [`Action`] a su modelo.
//! La pantalla de inicio, la lista de mundos y el formulario de «Crear mundo» son filas de
//! esto: botones, campos de texto, selectores, casillas y filas de lista ([`Row::Item`],
//! identificadas por su posición). Cuando la lista no cabe, `Menu::set_scrollable` la
//! convierte en una ventana que sigue al foco y se desplaza con la rueda y las páginas.
//!
//! La escala es entera y sale del tamaño de la ventana:
//! `clamp(min(ancho / 640, alto / 360), 1, 3)`, así que el texto de 8 px se dibuja a 1×,
//! 2× o 3× y nunca a medias.

pub(crate) mod creative;
mod menu;
pub(crate) mod screens;
mod widgets;

pub use menu::{Action, Menu, NavKey};
pub(crate) use widgets::truncate;
pub use widgets::{Id, Row};

/// Escala entera de la interfaz para una ventana de `size` píxeles físicos.
///
/// Con 1280×720 sale 2 y con 1920×1080, 3. Una ventana estrecha manda por el ancho para que
/// el panel siga cabiendo; el mínimo es 1 y el máximo 3.
pub fn scale_for(size: (u32, u32)) -> u32 {
    (size.0 / 640).min(size.1 / 360).clamp(1, 3)
}

#[cfg(test)]
mod tests;
