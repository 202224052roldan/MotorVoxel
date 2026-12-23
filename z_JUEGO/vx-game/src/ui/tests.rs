//! Tests de la base de interfaz: navegación, foco, ratón, arrastre y medidas. Sin GPU.

use super::menu::{Action, Menu, NavKey};
use super::widgets::{truncate, wrap};
use super::{scale_for, Row};

const SIZE: (u32, u32) = (1280, 720);

fn rows() -> Vec<Row> {
    vec![
        Row::title("Ajustes"),
        Row::choice("calidad", "Calidad gráfica", "alto"),
        Row::slider("campo_vision", "Campo de visión", "80°", 0.4),
        Row::toggle("hud", "Mostrar HUD", true),
        Row::text("La calidad se aplica al reiniciar el mundo."),
        Row::button("hecho", "Hecho"),
    ]
}

fn center(area: super::widgets::Rect) -> [f32; 2] {
    [area.x + area.w * 0.5, area.y + area.h * 0.5]
}

#[test]
fn el_foco_empieza_en_la_primera_fila_y_recorre_solo_las_interactivas() {
    let mut menu = Menu::new(rows());
    assert_eq!(menu.focused(), Some("calidad"));
    assert_eq!(menu.key(NavKey::Down), None);
    assert_eq!(menu.focused(), Some("campo_vision"));
    assert_eq!(menu.key(NavKey::Next), None);
    assert_eq!(menu.focused(), Some("hud"));
    assert_eq!(menu.key(NavKey::Prev), None);
    assert_eq!(menu.focused(), Some("campo_vision"));
    // El aviso de texto no recibe el foco: de «hud» se pasa a «hecho».
    menu.key(NavKey::Down);
    menu.key(NavKey::Down);
    assert_eq!(menu.focused(), Some("hecho"));
    // Y por abajo se da la vuelta.
    menu.key(NavKey::Down);
    assert_eq!(menu.focused(), Some("calidad"));
    menu.key(NavKey::Up);
    assert_eq!(menu.focused(), Some("hecho"));
    assert_eq!(menu.key(NavKey::Back), Some(Action::Back));
}

#[test]
fn intro_y_flechas_activan_pasos_y_alternan() {
    let mut menu = Menu::new(rows());
    // Selector cíclico: las flechas piden un paso y no cambian el foco.
    assert_eq!(
        menu.key(NavKey::Right),
        Some(Action::Step {
            id: "calidad",
            delta: 1
        })
    );
    assert_eq!(
        menu.key(NavKey::Left),
        Some(Action::Step {
            id: "calidad",
            delta: -1
        })
    );
    assert_eq!(menu.focused(), Some("calidad"));
    // Intro sobre un selector avanza (cíclico).
    assert_eq!(
        menu.key(NavKey::Accept),
        Some(Action::Step {
            id: "calidad",
            delta: 1
        })
    );
    menu.key(NavKey::Down);
    // Deslizador: pasos con las flechas; Intro no hace nada.
    assert_eq!(
        menu.key(NavKey::Right),
        Some(Action::Step {
            id: "campo_vision",
            delta: 1
        })
    );
    assert_eq!(menu.key(NavKey::Accept), None);
    menu.key(NavKey::Down);
    // Casilla: Intro y las flechas la alternan.
    assert_eq!(menu.key(NavKey::Accept), Some(Action::Activate("hud")));
    assert_eq!(menu.key(NavKey::Left), Some(Action::Activate("hud")));
    menu.key(NavKey::Down);
    // Botón: Intro lo activa.
    assert_eq!(menu.key(NavKey::Accept), Some(Action::Activate("hecho")));
}

#[test]
fn el_foco_se_conserva_al_rehacer_las_filas() {
    let mut menu = Menu::new(rows());
    menu.key(NavKey::Down);
    assert_eq!(menu.focused(), Some("campo_vision"));
    let mut updated = rows();
    updated[2] = Row::slider("campo_vision", "Campo de visión", "90°", 0.6);
    menu.set_rows(updated);
    assert_eq!(menu.focused(), Some("campo_vision"));
    // Si la fila enfocada desaparece, el foco vuelve a la primera.
    menu.set_rows(vec![Row::title("Otra"), Row::button("volver", "Volver")]);
    assert_eq!(menu.focused(), Some("volver"));
}

#[test]
fn el_raton_resalta_y_activa_sin_mover_el_foco_hasta_pulsar() {
    let mut menu = Menu::new(rows());
    let layout = menu.layout(SIZE);
    let target = layout.rows[3].area;
    assert_eq!(menu.pointer_moved(center(target), SIZE), None);
    assert_eq!(menu.focused(), Some("calidad"), "el hover no mueve el foco");
    assert_eq!(menu.hovered(), Some("hud"));
    assert_eq!(
        menu.press(center(target), SIZE),
        Some(Action::Activate("hud"))
    );
    assert_eq!(menu.focused(), Some("hud"));
    // Un clic fuera del panel no hace nada ni cambia el foco.
    assert_eq!(menu.press([1.0, 1.0], SIZE), None);
    assert_eq!(menu.focused(), Some("hud"));
    // Pasar por encima de un aviso de texto no resalta nada interactivo.
    let text_row = layout.rows[4].area;
    menu.pointer_moved(center(text_row), SIZE);
    assert_eq!(menu.hovered(), None);
}

#[test]
fn el_deslizador_se_pulsa_y_se_arrastra() {
    let mut menu = Menu::new(rows());
    let layout = menu.layout(SIZE);
    let area = layout.rows[2].area;
    let left = [area.x, area.y + area.h * 0.5];
    assert_eq!(
        menu.press(left, SIZE),
        Some(Action::SetFraction {
            id: "campo_vision",
            fraction: 0.0
        })
    );
    // Al arrastrar sigue respondiendo aunque el puntero salga de la fila por arriba.
    let middle = [area.x + area.w * 0.5, area.y - 100.0];
    match menu.pointer_moved(middle, SIZE) {
        Some(Action::SetFraction { id, fraction }) => {
            assert_eq!(id, "campo_vision");
            assert!((fraction - 0.5).abs() < 0.01, "{fraction}");
        }
        other => panic!("se esperaba arrastre, llegó {other:?}"),
    }
    // Al soltar se deja de arrastrar y pasar el ratón ya solo resalta.
    menu.release();
    assert_eq!(menu.pointer_moved([area.x + area.w, area.y], SIZE), None);
}

#[test]
fn el_panel_queda_centrado_y_dentro_de_la_ventana() {
    for size in [(640, 360), (800, 600), (1280, 720), (1920, 1080)] {
        let menu = Menu::new(rows());
        let layout = menu.layout(size);
        let panel = layout.panel;
        assert!(panel.x >= 0.0 && panel.y >= 0.0, "{size:?}");
        assert!(panel.x + panel.w <= size.0 as f32 + 0.5, "{size:?}");
        assert!(panel.y + panel.h <= size.1 as f32 + 0.5, "{size:?}");
        assert!(
            (panel.x - (size.0 as f32 - panel.w) * 0.5).abs() < 0.01,
            "centrado en horizontal: {size:?}"
        );
        // Filas en orden, dentro del panel y sin solaparse.
        let mut previous = f32::MIN;
        let mut bottom = panel.y;
        for row in &layout.rows {
            assert!(row.area.y >= previous, "{size:?}");
            assert!(
                row.area.y + row.area.h <= panel.y + panel.h + 0.01,
                "{size:?}"
            );
            previous = row.area.y;
            bottom = row.area.y + row.area.h;
        }
        assert!(bottom <= panel.y + panel.h + 0.01);
        // El contenido cabe en la ventana con escala 1 o 2 en pantallas pequeñas.
        assert!(layout.columns >= 8, "{size:?}");
    }
}

#[test]
fn la_escala_es_entera_y_crece_con_la_ventana() {
    assert_eq!(scale_for((320, 200)), 1);
    assert_eq!(scale_for((640, 360)), 1);
    assert_eq!(scale_for((800, 600)), 1);
    assert_eq!(scale_for((1280, 720)), 2);
    assert_eq!(scale_for((1920, 1080)), 3);
    assert_eq!(scale_for((2560, 1440)), 3);
}

#[test]
fn el_texto_se_recorta_y_se_parte_por_palabras() {
    assert_eq!(truncate("abcdef", 6), "abcdef");
    assert_eq!(truncate("abcdef", 5), "abc..");
    assert_eq!(truncate("abc", 0), "");
    assert_eq!(truncate("abc", 2), "ab");

    assert_eq!(wrap("uno dos tres", 7), vec!["uno dos", "tres"]);
    assert_eq!(wrap("", 10), vec![String::new()]);
    assert_eq!(
        wrap("supercalifragilistico", 8),
        vec!["supercal", "ifragili", "stico"]
    );
}

fn lista(count: usize) -> Vec<Row> {
    (0..count)
        .map(|index| Row::item(format!("mundo {index}"), "paisaje"))
        .collect()
}

#[test]
fn las_filas_de_lista_se_enfocan_y_activan_por_posicion() {
    let mut menu = Menu::new(vec![
        Row::title("Tus mundos"),
        Row::item("Aldea", "Paisaje"),
        Row::item("Playa", "Clásico · con ríos"),
        Row::text("Intro entra en el mundo."),
        Row::button("volver", "Volver"),
    ]);
    // Las filas de lista no tienen identificador estático: el foco las distingue por índice.
    assert_eq!(menu.focused(), None);
    assert_eq!(menu.focused_index(), Some(1));
    assert_eq!(menu.key(NavKey::Down), None);
    assert_eq!(menu.focused_index(), Some(2));
    // La acción lleva el orden entre filas de lista (0 = la primera), no la fila del menú.
    assert_eq!(menu.key(NavKey::Accept), Some(Action::ActivateItem(1)));
    // El texto del medio no recibe el foco: de la última lista se pasa al botón.
    assert_eq!(menu.key(NavKey::Down), None);
    assert_eq!(menu.focused(), Some("volver"));
    // Y el clic activa la fila que se ve.
    let layout = menu.layout(SIZE);
    let area = layout.rows[1].area;
    let point = [area.x + 2.0, area.y + area.h * 0.5];
    assert_eq!(menu.press(point, SIZE), Some(Action::ActivateItem(0)));
    assert_eq!(menu.focused_index(), Some(1));
    assert_eq!(menu.hovered_index(), Some(1));
}

#[test]
fn el_campo_de_texto_se_activa_con_intro_o_clic() {
    let mut menu = Menu::new(vec![
        Row::field("nombre", "Nombre", "Mundo nuevo"),
        Row::button("crear", "Crear"),
    ]);
    assert_eq!(menu.focused(), Some("nombre"));
    assert_eq!(menu.key(NavKey::Accept), Some(Action::Activate("nombre")));
    // Las flechas no cambian el texto de un campo: la edición la abre Intro.
    assert_eq!(menu.key(NavKey::Right), None);
    let layout = menu.layout(SIZE);
    let area = layout.rows[0].area;
    let point = [area.x + 2.0, area.y + area.h * 0.5];
    assert_eq!(menu.press(point, SIZE), Some(Action::Activate("nombre")));
}

#[test]
fn la_lista_larga_se_desplaza_y_sigue_al_foco() {
    let size = (640, 220);
    let mut menu = Menu::new(lista(40));
    menu.set_scrollable(true);
    let first = menu.layout(size);
    assert!(first.rows.len() < 40, "solo caben unas pocas filas");
    assert_eq!(first.first_row, 0);
    assert_eq!(first.rows[0].area.y, first.panel.y + 4.0);
    // Bajar hasta el final: la ventana acompaña y el foco sigue dentro.
    for _ in 0..39 {
        menu.key(NavKey::Down);
    }
    assert_eq!(menu.focused_index(), Some(39));
    let layout = menu.layout(size);
    assert!(layout.first_row > 0);
    assert!(
        layout.first_row + layout.rows.len() > 39,
        "el foco tiene que estar en la ventana"
    );
    assert!(layout.panel.y + layout.panel.h <= size.1 as f32 + 0.01);
    for row in &layout.rows {
        assert!(row.area.y + row.area.h <= layout.panel.y + layout.panel.h + 0.01);
    }
    // Y volver arriba devuelve la ventana al principio.
    for _ in 0..39 {
        menu.key(NavKey::Up);
    }
    assert_eq!(menu.focused_index(), Some(0));
    assert_eq!(menu.layout(size).first_row, 0);
}

#[test]
fn la_rueda_desplaza_y_no_pierde_el_foco() {
    let size = (640, 220);
    let mut menu = Menu::new(lista(40));
    menu.set_scrollable(true);
    assert_eq!(menu.layout(size).first_row, 0);
    assert!(menu.scroll_by(5, size));
    let layout = menu.layout(size);
    assert!(layout.first_row > 0);
    let focus = menu.focused_index().expect("hay foco");
    assert!(
        focus >= layout.first_row && focus < layout.first_row + layout.rows.len(),
        "el foco se queda en la ventana"
    );
    // El clic en la ventana desplazada pulsa la fila correcta, no la de la posición física.
    let area = layout.rows[0].area;
    let point = [area.x + 1.0, area.y + area.h * 0.5];
    assert_eq!(
        menu.press(point, size),
        Some(Action::ActivateItem(layout.first_row))
    );
    // Sin lista desplazable no hay scroll: se ven todas (aunque el panel no quepa).
    let mut fixed = Menu::new(lista(40));
    assert!(!fixed.scroll_by(3, size));
    assert_eq!(fixed.layout(size).rows.len(), 40);
}

#[test]
fn una_pagina_mueve_el_foco_lo_que_cabe() {
    let size = (640, 220);
    let mut menu = Menu::new(lista(40));
    menu.set_scrollable(true);
    let visible = menu.layout(size).rows.len();
    menu.page(1, size);
    assert_eq!(menu.focused_index(), Some(visible));
    // La ventana se ha movido con el foco.
    let layout = menu.layout(size);
    assert!(layout.first_row + layout.rows.len() > visible);
}

#[test]
fn la_barra_de_progreso_no_recibe_foco_y_se_dibuja() {
    let row = Row::progress("evaluando valles y orillas", "65%", 1.4);
    assert!(
        matches!(row, Row::Progress { fraction, .. } if (fraction - 1.0).abs() < f32::EPSILON),
        "Row::progress debe acotar fraction a 0.0..=1.0"
    );
    let mut menu = Menu::new(vec![
        Row::title("Preparando ríos"),
        row,
        Row::button("cancelar", "Cancelar"),
    ]);
    assert_eq!(menu.focused(), Some("cancelar"));
    menu.key(NavKey::Down);
    assert_eq!(menu.focused(), Some("cancelar"));

    let mut overlay = vx_render::overlay::Overlay::new();
    menu.draw(&mut overlay, SIZE);
    assert!(!overlay.vertices().is_empty());
}
