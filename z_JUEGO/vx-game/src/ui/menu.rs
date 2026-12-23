//! Menú de la interfaz: filas, foco, navegación con teclado y ratón, desplazamiento y dibujo.
//!
//! Este módulo no conoce ni el juego ni la biblioteca de ventanas: recibe [`NavKey`] ya
//! traducidas y posiciones de ratón en píxeles físicos, y devuelve [`Action`]. Así la
//! navegación se prueba sin GPU y sin crear una ventana.
//!
//! El foco se guarda por identificador para las filas fijas y por posición para las filas de
//! lista ([`Row::Item`]), de modo que una pantalla puede rehacerse con valores nuevos (un
//! deslizador que cambia) sin que el foco salte de sitio, y una lista que crece con datos del
//! usuario (los mundos) puede tener filas sin identificador estático.
//!
//! `set_scrollable` convierte el menú en una lista con ventana: solo se colocan las filas que
//! caben, la ventana sigue al foco y `scroll_by` desplaza con la rueda. La disposición y el
//! *hit-testing* salen de la misma ventana, así que se pulsa exactamente lo que se ve.

use vx_render::overlay::Overlay;

use super::widgets::{self, Id, Metrics, Row, DIM};

/// Tecla de navegación, independiente de la biblioteca de ventanas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavKey {
    /// Flecha arriba.
    Up,
    /// Flecha abajo.
    Down,
    /// Flecha izquierda: paso negativo en el valor.
    Left,
    /// Flecha derecha: paso positivo en el valor.
    Right,
    /// Tabulador: siguiente fila.
    Next,
    /// Mayús+Tabulador: fila anterior.
    Prev,
    /// Intro o espacio: activa la fila.
    Accept,
    /// Esc: la pantalla debe volver o cerrarse.
    Back,
}

/// Lo que pide una interacción con el menú.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// Botón, campo o casilla pulsados: decide quien pinta la pantalla.
    Activate(Id),
    /// Fila de lista pulsada, por su orden entre las filas de lista del menú (0 = la primera).
    /// Las filas de lista no tienen identificador estático porque salen de los datos (los
    /// mundos); la pantalla traduce ese orden directamente a su dato.
    ActivateItem(usize),
    /// Paso de `delta` unidades (‑1 o 1) en un selector o deslizador.
    Step { id: Id, delta: i32 },
    /// Posición `0.0..=1.0` de un deslizador pulsado o arrastrado.
    SetFraction { id: Id, fraction: f32 },
    /// Esc: volver a la pantalla anterior o cerrar el menú.
    Back,
}

/// Fila con el foco o bajo el ratón: las fijas por identificador y las de lista por posición.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    Id(Id),
    Item(usize),
}

/// Estado de un menú: filas, foco, resaltado, arrastre y ventana de desplazamiento.
#[derive(Clone, Debug, Default)]
pub struct Menu {
    rows: Vec<Row>,
    focus: Option<Focus>,
    hover: Option<Focus>,
    drag: Option<Id>,
    pointer: Option<[f32; 2]>,
    /// La lista no cabe: se dibuja solo una ventana de filas y se puede desplazar.
    scrollable: bool,
    /// Primera fila que quiere verse; la ventana la ajusta para no perder el foco.
    scroll: usize,
}

impl Menu {
    /// Menú con sus filas; el foco empieza en la primera interactiva.
    pub fn new(rows: Vec<Row>) -> Self {
        let mut menu = Self::default();
        menu.set_rows(rows);
        menu
    }

    /// Activa el desplazamiento de la lista (o lo apaga y vuelve al principio).
    pub fn set_scrollable(&mut self, scrollable: bool) {
        self.scrollable = scrollable;
        if !scrollable {
            self.scroll = 0;
        }
    }

    /// Olvida el foco, el resaltado y el arrastre: la próxima `set_rows` empieza en la primera
    /// fila interactiva. Se usa al cambiar de pantalla, donde un identificador repetido no
    /// debe arrastrar el foco de una pantalla a otra.
    pub fn reset_focus(&mut self) {
        self.focus = None;
        self.hover = None;
        self.drag = None;
        self.scroll = 0;
    }

    /// Cambia las filas conservando el foco si su fila sigue estando; si no, vuelve a la
    /// primera interactiva. Es lo que se llama al cambiar un valor o al cambiar de pantalla.
    pub fn set_rows(&mut self, rows: Vec<Row>) {
        self.rows = rows;
        let keep = self.focus.filter(|focus| self.valid(*focus));
        self.focus = keep.or_else(|| self.first_focus());
        let keep_hover = self.hover.filter(|focus| self.valid(*focus));
        self.hover = keep_hover;
        let keep_drag = self
            .drag
            .filter(|id| self.rows.iter().any(|row| row.id() == Some(*id)));
        self.drag = keep_drag;
        self.scroll = self.scroll.min(self.rows.len().saturating_sub(1));
    }

    /// Identificador de la fila con el foco, si tiene uno estático (lo consultan los tests).
    #[cfg(test)]
    pub fn focused(&self) -> Option<Id> {
        match self.focus {
            Some(Focus::Id(id)) => Some(id),
            _ => None,
        }
    }

    /// Índice de la fila con el foco (lo consultan los tests del desplazamiento).
    #[cfg(test)]
    pub fn focused_index(&self) -> Option<usize> {
        self.index_of(self.focus)
    }

    /// Identificador de la fila bajo el ratón (lo consultan los tests).
    #[cfg(test)]
    pub fn hovered(&self) -> Option<Id> {
        match self.hover {
            Some(Focus::Id(id)) => Some(id),
            _ => None,
        }
    }

    /// Índice de la fila bajo el ratón (lo consultan los tests de las listas).
    #[cfg(test)]
    pub fn hovered_index(&self) -> Option<usize> {
        self.index_of(self.hover)
    }

    /// Disposición de este menú para una ventana: solo las filas de la ventana visible.
    pub fn layout(&self, size: (u32, u32)) -> widgets::Layout {
        let (start, count) = self.window(size);
        let metrics = Metrics::new(size);
        let mut layout = metrics.layout(&self.rows[start..start + count], size);
        layout.first_row = start;
        layout
    }

    /// Dibuja el velo, el panel, las filas visibles y, si hace falta, la barra de scroll.
    pub fn draw(&self, overlay: &mut Overlay, size: (u32, u32)) {
        let metrics = Metrics::new(size);
        let layout = self.layout(size);
        overlay.rect(0.0, 0.0, size.0 as f32, size.1 as f32, DIM);
        widgets::draw_panel(overlay, &layout, metrics.scale);
        let start = layout.first_row;
        let focus = self.index_of(self.focus);
        let hover = self.index_of(self.hover);
        for (offset, (row, placed)) in self.rows[start..start + layout.rows.len()]
            .iter()
            .zip(&layout.rows)
            .enumerate()
        {
            let index = start + offset;
            widgets::draw_row(
                overlay,
                row,
                placed,
                &metrics,
                focus == Some(index),
                hover == Some(index),
            );
        }
        widgets::draw_scrollbar(overlay, &layout, &metrics, start, self.rows.len());
    }

    /// Tecla de navegación. Mover el foco no devuelve nada; los cambios de valor sí.
    pub fn key(&mut self, key: NavKey) -> Option<Action> {
        match key {
            NavKey::Up | NavKey::Prev => {
                self.move_focus(-1);
                None
            }
            NavKey::Down | NavKey::Next => {
                self.move_focus(1);
                None
            }
            NavKey::Left => self.step(-1),
            NavKey::Right => self.step(1),
            NavKey::Accept => self.accept(),
            NavKey::Back => Some(Action::Back),
        }
    }

    /// Una página de foco arriba o abajo (Av Pág / Re Pág): tantas filas como caben.
    pub fn page(&mut self, direction: i32, size: (u32, u32)) {
        if !self.scrollable {
            return;
        }
        let (_, count) = self.window(size);
        let step = direction.signum() as isize * count.max(1) as isize;
        self.move_focus(step);
    }

    /// Desplaza la ventana `rows` filas (rueda del ratón). Si el foco se quedara fuera de la
    /// ventana nueva, se lleva a la primera o la última fila visible: el foco nunca
    /// desaparece. Devuelve si la ventana se movió.
    pub fn scroll_by(&mut self, rows: isize, size: (u32, u32)) -> bool {
        if !self.scrollable || rows == 0 {
            return false;
        }
        let total = self.rows.len();
        if total == 0 {
            return false;
        }
        let metrics = Metrics::new(size);
        let (start, count) = self.window(size);
        let target = (start as isize + rows).clamp(0, (total - 1) as isize) as usize;
        let mut new_start = target.min(total.saturating_sub(count));
        let mut new_count = self.chunk(&metrics, size, new_start);
        if new_start + new_count > total {
            new_start = total.saturating_sub(new_count);
            new_count = self.chunk(&metrics, size, new_start);
        }
        if new_start == start {
            return false;
        }
        self.scroll = new_start;
        if let Some(focus) = self.index_of(self.focus) {
            if focus < new_start {
                self.focus = self.focus_of_row(new_start);
            } else if focus >= new_start + new_count {
                self.focus = self.focus_of_row(new_start + new_count - 1);
            }
        }
        true
    }

    /// Puntero en movimiento: actualiza el resaltado y, si se está arrastrando un
    /// deslizador, devuelve su nueva posición (aunque el puntero se salga de la fila).
    pub fn pointer_moved(&mut self, position: [f32; 2], size: (u32, u32)) -> Option<Action> {
        self.pointer = Some(position);
        let layout = self.layout(size);
        self.hover = layout
            .row_at(position)
            .and_then(|index| self.focus_of_row(layout.first_row + index));
        let drag = self.drag?;
        let index = self.rows.iter().position(|row| row.id() == Some(drag))?;
        if !matches!(self.rows[index], Row::Slider { .. }) {
            self.drag = None;
            return None;
        }
        // El carril está donde se dibuja la fila. Si la ventana la dejó fuera (lista larga),
        // no hay arrastre hasta que vuelva a verse.
        let layout = self.layout(size);
        let offset = index.checked_sub(layout.first_row)?;
        let area = layout.rows.get(offset)?.area;
        Some(Action::SetFraction {
            id: drag,
            fraction: fraction_at(area, position[0]),
        })
    }

    /// Botón del ratón pulsado: enfoca la fila, activa botones, campos y casillas y empieza el
    /// arrastre de un deslizador.
    pub fn press(&mut self, position: [f32; 2], size: (u32, u32)) -> Option<Action> {
        self.pointer = Some(position);
        let layout = self.layout(size);
        let index = layout.first_row + layout.row_at(position)?;
        let row = self.rows.get(index)?;
        match row {
            Row::Slider { id, .. } => {
                let id = *id;
                self.focus = Some(Focus::Id(id));
                self.hover = Some(Focus::Id(id));
                self.drag = Some(id);
                Some(Action::SetFraction {
                    id,
                    fraction: fraction_at(layout.rows[index - layout.first_row].area, position[0]),
                })
            }
            Row::Button { id, .. }
            | Row::Toggle { id, .. }
            | Row::Choice { id, .. }
            | Row::Field { id, .. } => {
                let id = *id;
                self.focus = Some(Focus::Id(id));
                self.hover = Some(Focus::Id(id));
                Some(Action::Activate(id))
            }
            Row::Item { .. } => {
                self.focus = Some(Focus::Item(index));
                self.hover = Some(Focus::Item(index));
                Some(Action::ActivateItem(self.item_ordinal(index)))
            }
            _ => None,
        }
    }

    /// Botón del ratón soltado: termina el arrastre.
    pub fn release(&mut self) {
        self.drag = None;
    }

    /// Fila con el foco, si la hay.
    fn focused_row(&self) -> Option<&Row> {
        self.rows.get(self.index_of(self.focus)?)
    }

    /// Índice de una fila enfocable según su tipo.
    fn focus_of_row(&self, index: usize) -> Option<Focus> {
        match self.rows.get(index)? {
            Row::Item { .. } => Some(Focus::Item(index)),
            row => row.id().map(Focus::Id),
        }
    }

    /// Índice de la fila de un foco, si sigue existiendo.
    fn index_of(&self, focus: Option<Focus>) -> Option<usize> {
        match focus? {
            Focus::Id(id) => self.rows.iter().position(|row| row.id() == Some(id)),
            Focus::Item(index) => (index < self.rows.len()).then_some(index),
        }
    }

    /// ¿El foco sigue apuntando a una fila enfocable?
    fn valid(&self, focus: Focus) -> bool {
        match focus {
            Focus::Id(id) => self.rows.iter().any(|row| row.id() == Some(id)),
            Focus::Item(index) => matches!(self.rows.get(index), Some(Row::Item { .. })),
        }
    }

    /// Primer foco disponible: la primera fila enfocable del menú.
    fn first_focus(&self) -> Option<Focus> {
        (0..self.rows.len()).find_map(|index| self.focus_of_row(index))
    }

    /// Filas que caben desde `start`, sin salirse de la ventana ni de la lista.
    fn chunk(&self, metrics: &Metrics, size: (u32, u32), start: usize) -> usize {
        let total = self.rows.len();
        if start >= total {
            return 0;
        }
        metrics
            .rows_that_fit(&self.rows, size, start)
            .max(1)
            .min(total - start)
    }

    /// Ventana visible: `(primera fila, cuántas)`. Sin desplazamiento son todas; con él, las
    /// que caben desde `scroll` y, si el foco se salió, el desplazamiento mínimo que lo
    /// devuelve a la ventana.
    fn window(&self, size: (u32, u32)) -> (usize, usize) {
        let total = self.rows.len();
        if total == 0 {
            return (0, 0);
        }
        if !self.scrollable {
            return (0, total);
        }
        let metrics = Metrics::new(size);
        let mut start = self.scroll.min(total - 1);
        let mut count = self.chunk(&metrics, size, start);
        let Some(focus) = self.index_of(self.focus) else {
            return (start, count);
        };
        if focus < start {
            start = focus;
            count = self.chunk(&metrics, size, start);
        } else if focus >= start + count {
            // Foco al final de la ventana: como mucho una fila de más se queda fuera arriba.
            let mut new_start = (focus + 1).saturating_sub(count);
            loop {
                let visible = self.chunk(&metrics, size, new_start);
                if new_start + visible > focus || new_start == 0 {
                    break;
                }
                new_start -= 1;
            }
            start = new_start;
            count = self.chunk(&metrics, size, start);
            if focus >= start + count {
                start = focus;
                count = self.chunk(&metrics, size, start);
            }
        }
        (start, count)
    }

    /// Mueve el foco `delta` filas enfocables, dando la vuelta por los extremos.
    fn move_focus(&mut self, delta: isize) {
        let focuses: Vec<Focus> = (0..self.rows.len())
            .filter_map(|index| self.focus_of_row(index))
            .collect();
        if focuses.is_empty() {
            self.focus = None;
            return;
        }
        let current = self
            .focus
            .and_then(|focus| focuses.iter().position(|&other| other == focus))
            .unwrap_or(0) as isize;
        let len = focuses.len() as isize;
        self.focus = Some(focuses[(current + delta).rem_euclid(len) as usize]);
    }

    /// Paso de valor sobre la fila con el foco.
    fn step(&mut self, delta: i32) -> Option<Action> {
        match self.focused_row()? {
            Row::Toggle { id, .. } => Some(Action::Activate(id)),
            Row::Choice { id, .. } | Row::Slider { id, .. } => Some(Action::Step { id, delta }),
            // En un campo de texto las flechas no cambian el valor: la edición la abre Intro.
            _ => None,
        }
    }

    /// Intro o espacio sobre la fila con el foco.
    fn accept(&mut self) -> Option<Action> {
        let index = self.index_of(self.focus)?;
        match self.rows.get(index)? {
            Row::Button { id, .. } | Row::Toggle { id, .. } | Row::Field { id, .. } => {
                Some(Action::Activate(id))
            }
            Row::Choice { id, .. } => Some(Action::Step { id, delta: 1 }),
            Row::Item { .. } => Some(Action::ActivateItem(self.item_ordinal(index))),
            _ => None,
        }
    }

    /// Orden de la fila `index` entre las filas de lista (0 = la primera).
    fn item_ordinal(&self, index: usize) -> usize {
        self.rows[..=index]
            .iter()
            .filter(|row| matches!(row, Row::Item { .. }))
            .count()
            .saturating_sub(1)
    }
}

/// Posición `0.0..=1.0` de `x` dentro del carril de una fila.
fn fraction_at(area: widgets::Rect, x: f32) -> f32 {
    if area.w <= 0.0 {
        return 0.0;
    }
    ((x - area.x) / area.w).clamp(0.0, 1.0)
}
