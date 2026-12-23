//! Filas y dibujo de la interfaz: títulos, botones, selectores cíclicos, deslizadores,
//! casillas sí/no y avisos, con su disposición centrada.
//!
//! Todo se pinta con los rectángulos y el texto de 8 px de `vx_render::overlay`: no hay
//! texturas, fuentes ni pases nuevos. La fuente es monoespaciada, así que las medidas se
//! llevan en glifos y todo cuadra sin medir píxeles.
//!
//! El estilo es propio y sobrio: panel oscuro con borde fino, texto claro y un acento cálido
//! para el foco, el valor de los deslizadores y la selección.

use vx_render::overlay::{Overlay, Rgba};

use super::scale_for;

/// Identificador estable de una fila interactiva. Se usa para conservar el foco cuando la
/// pantalla se rehace con valores nuevos.
pub type Id = &'static str;

/// Ancho del contenido en glifos de 8 px (40 columnas con escala 1).
pub const CONTENT_COLUMNS: u32 = 40;

/// Velo oscuro de las pantallas con menú.
pub const DIM: Rgba = [0, 0, 0, 150];
/// Fondo del panel.
pub const PANEL: Rgba = [14, 16, 21, 238];
/// Borde del panel y filetes.
pub const BORDER: Rgba = [96, 104, 120, 255];
/// Título de la pantalla.
pub const TITLE: Rgba = [240, 240, 244, 255];
/// Texto normal.
pub const TEXT: Rgba = [226, 229, 235, 255];
/// Texto secundario: avisos y valores.
pub const MUTED: Rgba = [164, 171, 184, 255];
/// Fondo de la fila con el foco.
pub const FOCUS_BG: Rgba = [240, 196, 96, 34];
/// Fondo de la fila bajo el ratón.
pub const HOVER_BG: Rgba = [255, 255, 255, 18];
/// Barra del foco, perilla del deslizador y relleno del carril.
pub const ACCENT: Rgba = [240, 196, 96, 255];
/// Relleno del carril ya recorrido.
pub const TRACK_FILL: Rgba = [240, 196, 96, 120];
/// Fondo del carril del deslizador.
pub const TRACK: Rgba = [62, 66, 76, 255];

/// Una fila de la pantalla.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// Título centrado con un filete debajo.
    Title { text: String },
    /// Aviso de una o varias líneas; se parte al ancho del panel y no recibe el foco.
    Text { text: String },
    /// Botón que se activa con Intro/Espacio o con el ratón.
    Button { id: Id, label: String },
    /// Selector cíclico `< valor >`: las flechas piden un paso y el llamante decide el valor.
    Choice {
        id: Id,
        label: String,
        value: String,
    },
    /// Casilla sí/no: Intro, las flechas o el ratón la alternan.
    Toggle { id: Id, label: String, value: bool },
    /// Deslizador con el valor ya formateado y su posición en `0.0..=1.0`.
    Slider {
        id: Id,
        label: String,
        value: String,
        fraction: f32,
    },
    /// Barra de progreso de solo lectura con etiqueta, texto de estado y fracción en `0.0..=1.0`.
    Progress {
        label: String,
        value: String,
        fraction: f32,
    },
    /// Campo de texto: la pantalla decide qué se escribe y muestra el valor en curso. Al
    /// activarlo, el llamante abre su editor (el de la consola) y rehace las filas con cada
    /// pulsación.
    Field {
        id: Id,
        label: String,
        value: String,
    },
    /// Fila de lista sin identificador estático: se enfoca y se activa **por posición**.
    ///
    /// La usan las listas que crecen con datos del usuario (los mundos de `mundos/`). El
    /// detalle se dibuja a la derecha, en tono apagado y recortado al ancho del panel.
    Item { label: String, detail: String },
}

impl Row {
    pub fn title(text: impl Into<String>) -> Self {
        Self::Title { text: text.into() }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    pub fn button(id: Id, label: impl Into<String>) -> Self {
        Self::Button {
            id,
            label: label.into(),
        }
    }

    pub fn choice(id: Id, label: impl Into<String>, value: impl Into<String>) -> Self {
        Self::Choice {
            id,
            label: label.into(),
            value: value.into(),
        }
    }

    pub fn toggle(id: Id, label: impl Into<String>, value: bool) -> Self {
        Self::Toggle {
            id,
            label: label.into(),
            value,
        }
    }

    pub fn slider(
        id: Id,
        label: impl Into<String>,
        value: impl Into<String>,
        fraction: f32,
    ) -> Self {
        Self::Slider {
            id,
            label: label.into(),
            value: value.into(),
            fraction: fraction.clamp(0.0, 1.0),
        }
    }

    pub fn progress(label: impl Into<String>, value: impl Into<String>, fraction: f32) -> Self {
        Self::Progress {
            label: label.into(),
            value: value.into(),
            fraction: fraction.clamp(0.0, 1.0),
        }
    }

    pub fn field(id: Id, label: impl Into<String>, value: impl Into<String>) -> Self {
        Self::Field {
            id,
            label: label.into(),
            value: value.into(),
        }
    }

    pub fn item(label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::Item {
            label: label.into(),
            detail: detail.into(),
        }
    }

    /// Identificador de la fila, si se puede enfocar y tiene uno estático. Las filas de lista
    /// no lo tienen: el menú las distingue por su posición.
    pub fn id(&self) -> Option<Id> {
        match self {
            Self::Title { .. } | Self::Text { .. } | Self::Item { .. } | Self::Progress { .. } => {
                None
            }
            Self::Button { id, .. }
            | Self::Choice { id, .. }
            | Self::Toggle { id, .. }
            | Self::Slider { id, .. }
            | Self::Field { id, .. } => Some(*id),
        }
    }
}

/// Un rectángulo en píxeles, con el origen arriba a la izquierda como los eventos de ventana.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    /// ¿El punto cae dentro? El borde derecho e inferior no cuenta, como en las listas.
    pub fn contains(&self, point: [f32; 2]) -> bool {
        point[0] >= self.x
            && point[0] < self.x + self.w
            && point[1] >= self.y
            && point[1] < self.y + self.h
    }
}

/// Medidas de la interfaz para una ventana: escala entera y distancias en píxeles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    /// Escala entera de la fuente (1, 2 o 3).
    pub scale: u32,
    /// Píxeles por unidad de escala.
    pub unit: f32,
    /// Lado de un glifo.
    pub glyph: f32,
    /// Alto de una línea de texto con su respiro.
    pub line: f32,
}

impl Metrics {
    /// Medidas para una ventana de `size` píxeles físicos.
    pub fn new(size: (u32, u32)) -> Self {
        let scale = scale_for(size);
        let unit = scale as f32;
        Self {
            scale,
            unit,
            glyph: 8.0 * unit,
            line: 11.0 * unit,
        }
    }

    /// Disposición completa: el panel centrado, el área de contenido y un rectángulo con su
    /// texto ya recortado o partido por fila. La usan el dibujo y el *hit-testing*.
    pub fn layout(&self, rows: &[Row], size: (u32, u32)) -> Layout {
        let (inner_w, inner_x, columns) = self.frame(size);
        let pad = 4.0 * self.unit;
        let measured = self.measure(rows, columns);
        let content_h: f32 = measured.iter().map(|measured| measured.height).sum();
        let panel_h = content_h + 2.0 * pad;
        let panel_y = ((size.1 as f32 - panel_h) * 0.5).max(4.0 * self.unit);
        let panel = Rect {
            x: inner_x - pad,
            y: panel_y,
            w: inner_w + 2.0 * pad,
            h: panel_h,
        };

        let mut y = panel_y + pad;
        let mut placed = Vec::with_capacity(rows.len());
        for measured in measured {
            placed.push(RowBox {
                area: Rect {
                    x: inner_x,
                    y,
                    w: inner_w,
                    h: measured.height,
                },
                lines: measured.lines,
                detail: measured.detail,
            });
            y += measured.height;
        }
        Layout {
            panel,
            inner: Rect {
                x: inner_x,
                y: panel_y + pad,
                w: inner_w,
                h: content_h,
            },
            rows: placed,
            columns,
            first_row: 0,
        }
    }

    /// Filas que caben desde `start` sin salirse por abajo de la ventana. Es la ventana del
    /// desplazamiento: se mide igual que se dibuja, así que lo que se ve y lo que se pulsa
    /// coinciden. Siempre cabe al menos una fila (aunque sea alta) para no quedarse en blanco.
    pub fn rows_that_fit(&self, rows: &[Row], size: (u32, u32), start: usize) -> usize {
        let total = rows.len();
        if start >= total {
            return 0;
        }
        let (_, _, columns) = self.frame(size);
        let pad = 4.0 * self.unit;
        // El panel no se pega a los bordes de la ventana: quedan 4 unidades arriba y abajo.
        let available = (size.1 as f32 - 8.0 * self.unit - 2.0 * pad).max(0.0);
        let mut height = 0.0;
        let mut count = 0;
        for measured in self.measure(&rows[start..], columns) {
            if count > 0 && height + measured.height > available {
                break;
            }
            height += measured.height;
            count += 1;
        }
        count.max(1)
    }

    /// Ancho del contenido, su origen y sus columnas de texto.
    fn frame(&self, size: (u32, u32)) -> (f32, f32, usize) {
        // El panel no se pega a los bordes aunque la ventana sea pequeña.
        let max_inner = (size.0 as f32 - 16.0 * self.unit).max(8.0 * self.glyph);
        let inner_w = (CONTENT_COLUMNS as f32 * self.glyph).min(max_inner);
        let inner_x = (size.0 as f32 - inner_w) * 0.5;
        let columns = ((inner_w / self.glyph).floor() as usize).max(4);
        (inner_w, inner_x, columns)
    }

    /// Texto, detalle y alto de cada fila. Los avisos ocupan tantas líneas como salgan y las
    /// filas con valor a la derecha se recortan para que no se pisen.
    fn measure(&self, rows: &[Row], columns: usize) -> Vec<Measured> {
        rows.iter()
            .map(|row| {
                let (lines, detail) = match row {
                    Row::Text { text } => (wrap(text, columns), None),
                    Row::Title { text } => (vec![truncate(text, columns)], None),
                    Row::Button { label, .. } => (vec![truncate(label, columns)], None),
                    Row::Choice { label, value, .. } => {
                        let value_columns = value.chars().count() + 4;
                        (
                            vec![truncate(label, label_columns(columns, value_columns))],
                            None,
                        )
                    }
                    Row::Toggle { label, .. } => {
                        (vec![truncate(label, label_columns(columns, 5))], None)
                    }
                    Row::Slider { label, value, .. } | Row::Progress { label, value, .. } => {
                        let value_columns = value.chars().count();
                        (
                            vec![truncate(label, label_columns(columns, value_columns))],
                            None,
                        )
                    }
                    Row::Field { label, value, .. } => {
                        // El valor se dibuja a la derecha, entre corchetes.
                        let value_columns = value.chars().count() + 4;
                        (
                            vec![truncate(label, label_columns(columns, value_columns))],
                            None,
                        )
                    }
                    Row::Item { label, detail } => {
                        let detail_columns = detail.chars().count().min(columns / 2);
                        (
                            vec![truncate(label, label_columns(columns, detail_columns + 2))],
                            Some(truncate(detail, detail_columns)),
                        )
                    }
                };
                let height = self.row_height(row, lines.len());
                Measured {
                    lines,
                    detail,
                    height,
                }
            })
            .collect()
    }

    /// Alto de una fila según su tipo y sus líneas de texto.
    fn row_height(&self, row: &Row, lines: usize) -> f32 {
        let base = match row {
            Row::Title { .. } => self.line + 2.0 * self.unit,
            Row::Slider { .. } | Row::Progress { .. } => 2.0 * self.line,
            _ => lines.max(1) as f32 * self.line,
        };
        base + 6.0 * self.unit
    }
}

/// Una fila medida antes de colocarla: sus líneas, su detalle a la derecha y su alto.
struct Measured {
    lines: Vec<String>,
    detail: Option<String>,
    height: f32,
}

/// Columnas que puede ocupar la etiqueta de una fila con valor a la derecha.
fn label_columns(columns: usize, value_columns: usize) -> usize {
    columns.saturating_sub(value_columns + 2).max(4)
}

/// Una fila colocada: su rectángulo y las líneas de texto que le tocan.
#[derive(Clone, Debug, PartialEq)]
pub struct RowBox {
    pub area: Rect,
    pub lines: Vec<String>,
    /// Detalle alineado a la derecha (solo las filas de lista lo traen).
    pub detail: Option<String>,
}

/// Disposición de una pantalla completa.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// Panel con su borde.
    pub panel: Rect,
    /// Área de contenido (dentro del relleno).
    pub inner: Rect,
    /// Una entrada por fila, en orden.
    pub rows: Vec<RowBox>,
    /// Columnas de texto que caben a lo ancho del contenido.
    pub columns: usize,
    /// Índice de la primera fila dibujada dentro del menú completo (0 sin desplazamiento).
    pub first_row: usize,
}

impl Layout {
    /// Índice de la fila que contiene el punto, si hay alguna.
    pub fn row_at(&self, point: [f32; 2]) -> Option<usize> {
        self.rows.iter().position(|row| row.area.contains(point))
    }
}

/// Dibuja el fondo del panel y su borde.
pub fn draw_panel(overlay: &mut Overlay, layout: &Layout, scale: u32) {
    let unit = scale as f32;
    let panel = layout.panel;
    overlay.rect(panel.x, panel.y, panel.w, panel.h, PANEL);
    let border = unit;
    overlay.rect(panel.x, panel.y, panel.w, border, BORDER);
    overlay.rect(panel.x, panel.y + panel.h - border, panel.w, border, BORDER);
    overlay.rect(panel.x, panel.y, border, panel.h, BORDER);
    overlay.rect(panel.x + panel.w - border, panel.y, border, panel.h, BORDER);
}

/// Dibuja una fila. `focused` y `hovered` solo cambian el fondo y el acento; el texto y los
/// valores salen de la fila tal como la construyó la pantalla.
pub fn draw_row(
    overlay: &mut Overlay,
    row: &Row,
    placed: &RowBox,
    metrics: &Metrics,
    focused: bool,
    hovered: bool,
) {
    let (unit, scale, glyph, line) = (metrics.unit, metrics.scale, metrics.glyph, metrics.line);
    let area = placed.area;
    if focused {
        overlay.rect(
            area.x - 2.0 * unit,
            area.y,
            area.w + 4.0 * unit,
            area.h,
            FOCUS_BG,
        );
        overlay.rect(area.x - 2.0 * unit, area.y, 2.0 * unit, area.h, ACCENT);
    } else if hovered {
        overlay.rect(
            area.x - 2.0 * unit,
            area.y,
            area.w + 4.0 * unit,
            area.h,
            HOVER_BG,
        );
    }

    match row {
        Row::Title { .. } => {
            let text = placed.lines.first().map_or("", String::as_str);
            let width = Overlay::text_width(text, scale);
            let x = area.x + (area.w - width) * 0.5;
            let y = area.y + (area.h - glyph) * 0.5;
            put_text(overlay, x, y, scale, TITLE, text);
            overlay.rect(area.x, area.y + area.h - 2.0 * unit, area.w, unit, BORDER);
        }
        Row::Text { .. } => {
            let block = placed.lines.len() as f32 * line;
            let top = area.y + (area.h - block) * 0.5;
            for (index, text) in placed.lines.iter().enumerate() {
                let y = top + index as f32 * line + (line - glyph) * 0.5;
                put_text(overlay, area.x, y, scale, MUTED, text);
            }
        }
        Row::Button { .. } => {
            let text = placed.lines.first().map_or("", String::as_str);
            let width = Overlay::text_width(text, scale);
            let x = area.x + (area.w - width) * 0.5;
            let y = area.y + (area.h - glyph) * 0.5;
            put_text(overlay, x, y, scale, TEXT, text);
        }
        Row::Choice { value, .. } => {
            let text = placed.lines.first().map_or("", String::as_str);
            let y = area.y + (area.h - glyph) * 0.5;
            put_text(overlay, area.x, y, scale, TEXT, text);
            let value = format!("< {value} >");
            let x = area.x + area.w - Overlay::text_width(&value, scale);
            put_text(overlay, x, y, scale, ACCENT, &value);
        }
        Row::Toggle { value, .. } => {
            let text = placed.lines.first().map_or("", String::as_str);
            let y = area.y + (area.h - glyph) * 0.5;
            put_text(overlay, area.x, y, scale, TEXT, text);
            let value = if *value { "[sí]" } else { "[no]" };
            let x = area.x + area.w - Overlay::text_width(value, scale);
            put_text(overlay, x, y, scale, ACCENT, value);
        }
        Row::Slider {
            value, fraction, ..
        } => {
            let text = placed.lines.first().map_or("", String::as_str);
            let block = 2.0 * line;
            let top = area.y + (area.h - block) * 0.5;
            let y = top + (line - glyph) * 0.5;
            put_text(overlay, area.x, y, scale, TEXT, text);
            let x = area.x + area.w - Overlay::text_width(value, scale);
            put_text(overlay, x, y, scale, ACCENT, value);

            // Carril: la mitad inferior de la fila, con el tramo recorrido y la perilla.
            let track_h = 2.0 * unit;
            let track_y = top + line + (line - track_h) * 0.5;
            overlay.rect(area.x, track_y, area.w, track_h, TRACK);
            let fraction = fraction.clamp(0.0, 1.0);
            overlay.rect(area.x, track_y, area.w * fraction, track_h, TRACK_FILL);
            let knob_w = 3.0 * unit;
            let knob_h = 6.0 * unit;
            let knob_x =
                (area.x + area.w * fraction - knob_w * 0.5).clamp(area.x, area.x + area.w - knob_w);
            overlay.rect(
                knob_x,
                track_y + track_h * 0.5 - knob_h * 0.5,
                knob_w,
                knob_h,
                ACCENT,
            );
        }
        Row::Progress {
            value, fraction, ..
        } => {
            let text = placed.lines.first().map_or("", String::as_str);
            let block = 2.0 * line;
            let top = area.y + (area.h - block) * 0.5;
            let y = top + (line - glyph) * 0.5;
            put_text(overlay, area.x, y, scale, TEXT, text);
            let x = area.x + area.w - Overlay::text_width(value, scale);
            put_text(overlay, x, y, scale, ACCENT, value);

            let track_h = 4.0 * unit;
            let track_y = top + line + (line - track_h) * 0.5;
            overlay.rect(area.x, track_y, area.w, track_h, TRACK);
            let fraction = fraction.clamp(0.0, 1.0);
            overlay.rect(area.x, track_y, area.w * fraction, track_h, ACCENT);
        }
        Row::Field { value, .. } => {
            let text = placed.lines.first().map_or("", String::as_str);
            let y = area.y + (area.h - glyph) * 0.5;
            put_text(overlay, area.x, y, scale, TEXT, text);
            // El valor va entre corchetes y con subrayado: se lee como una línea de entrada.
            let value = format!("[ {value} ]");
            let x = area.x + area.w - Overlay::text_width(&value, scale);
            let color = if focused { ACCENT } else { TEXT };
            put_text(overlay, x, y, scale, color, &value);
            let underline = if focused { ACCENT } else { BORDER };
            overlay.rect(
                area.x,
                area.y + area.h - 2.0 * unit,
                area.w,
                unit,
                underline,
            );
        }
        Row::Item { .. } => {
            let text = placed.lines.first().map_or("", String::as_str);
            let y = area.y + (area.h - glyph) * 0.5;
            put_text(overlay, area.x, y, scale, TEXT, text);
            if let Some(detail) = &placed.detail {
                let x = area.x + area.w - Overlay::text_width(detail, scale);
                put_text(overlay, x, y, scale, MUTED, detail);
            }
        }
    }
}

/// Barra de desplazamiento en el borde derecho del panel.
///
/// Solo se dibuja cuando no caben todas las filas: el carril ocupa el alto del contenido y la
/// perilla es proporcional a las filas visibles. `first_row` dice por dónde va la ventana.
pub fn draw_scrollbar(
    overlay: &mut Overlay,
    layout: &Layout,
    metrics: &Metrics,
    first_row: usize,
    total_rows: usize,
) {
    let visible = layout.rows.len();
    if visible == 0 || total_rows <= visible {
        return;
    }
    let unit = metrics.unit;
    let x = layout.panel.x + layout.panel.w - 2.5 * unit;
    let top = layout.inner.y;
    let height = layout.inner.h.max(1.0);
    overlay.rect(x, top, unit, height, TRACK);
    let fraction = visible as f32 / total_rows as f32;
    let knob_h = (height * fraction).max(2.0 * unit);
    let offset = (total_rows - visible) as f32;
    let travel = (height - knob_h).max(0.0);
    let y = top + travel * (first_row.min(total_rows - visible) as f32 / offset);
    overlay.rect(x, y, unit, knob_h, ACCENT);
}

/// Texto alineado al píxel: el atlas se lee con `textureLoad`, así que un origen entero da
/// glifos nítidos a cualquier escala.
fn put_text(overlay: &mut Overlay, x: f32, y: f32, scale: u32, color: Rgba, text: &str) {
    overlay.text(x.round(), y.round(), scale, color, text);
}

/// Recorta `text` a `columns` glifos. Si no cabe, termina en `..`.
pub fn truncate(text: &str, columns: usize) -> String {
    let count = text.chars().count();
    if count <= columns {
        return text.to_owned();
    }
    if columns < 3 {
        return text.chars().take(columns).collect();
    }
    let mut out: String = text.chars().take(columns - 2).collect();
    out.push_str("..");
    out
}

/// Parte `text` en líneas de como mucho `columns` glifos, por palabras. Una palabra más
/// larga que la columna se corta en trozos. Un texto vacío da una línea vacía, para que la
/// fila conserve su altura.
pub fn wrap(text: &str, columns: usize) -> Vec<String> {
    if columns == 0 {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        for chunk in chunks(word, columns) {
            let used = current.chars().count();
            let add = chunk.chars().count();
            if used > 0 && used + 1 + add > columns {
                lines.push(std::mem::take(&mut current));
            }
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(&chunk);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Trozos de `word` de como mucho `columns` glifos.
fn chunks(word: &str, columns: usize) -> Vec<String> {
    let chars: Vec<char> = word.chars().collect();
    chars
        .chunks(columns.max(1))
        .map(|chunk| chunk.iter().collect())
        .collect()
}
