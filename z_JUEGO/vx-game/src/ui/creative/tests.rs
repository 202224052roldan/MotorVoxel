use super::*;
use crate::inventory::{all_items, Item, Slot};
use vx_core::tex::{TileMap, FACE_POS_X, FACE_POS_Y, FACE_POS_Z};
use winit::keyboard::KeyCode;

fn press(menu: &mut Creative, bar: &mut Hotbar, key: Key, code: KeyCode) -> bool {
    menu.key(&key, PhysicalKey::Code(code), false, bar)
}

#[test]
fn solo_el_mundo_creativo_abre_el_inventario_y_entrega_objetos_ilimitados() {
    let mut app = App::new(crate::p6_cli_tests::fixture());
    app.play = Some(crate::first_person::FirstPerson::new([0., 10., 0.], 0., 0.));
    app.open_creative();
    assert!(app.screen.is_none());
    app.args.creative = true;
    app.hotbar = Hotbar::creative();
    let ice = Item::Block(vx_core::ICE);
    app.give_item(ice, 3);
    assert_eq!(app.hotbar.selected_slot(), Some(Slot::unlimited(ice)));
    app.open_pause();
    app.ui_activate("inventario");
    assert_eq!(app.screen, Some(Screen::Creative));
    app.ui_back();
    assert!(app.screen.is_none());
}

#[test]
fn clics_y_paginacion_comparten_coordenadas_con_el_dibujo() {
    for size in [
        (640, 360),
        (800, 600),
        (1280, 720),
        (1920, 1080),
        (900, 1200),
    ] {
        let layout = Layout::new(size);
        let mut menu = Creative::default();
        let mut bar = Hotbar::creative();
        let center = |t| {
            let r = layout.rect(t);
            [r.x + r.w / 2., r.y + r.h / 2.]
        };
        for t in [Target::Slot(6), Target::Page(1), Target::Item(0)] {
            let hit = layout.hit(center(t), &menu.catalog);
            assert_eq!(hit, Some(t));
            assert!(!menu.click(hit, &mut bar));
        }
        assert_eq!(bar.selected_index(), 6);
        assert_eq!(
            bar.selected_item(),
            all_items().nth(crate::catalog::PAGE_SIZE)
        );
        assert!(bar.selected_slot().is_some_and(Slot::is_unlimited));
        let vertices = menu.update(size, &bar, None).unwrap();
        assert!(vertices.iter().all(|v| v.pos[0] >= 0.
            && v.pos[0] <= size.0 as f32
            && v.pos[1] >= 0.
            && v.pos[1] <= size.1 as f32));
        assert!(menu.click(Some(Target::Close), &mut bar));
    }
}

#[test]
fn el_buscador_captura_la_i_y_los_numeros_luego_se_puede_equipar_y_vaciar() {
    let mut menu = Creative::default();
    let mut bar = Hotbar::creative();
    let initial = bar.clone();
    menu.click(Some(Target::Search), &mut bar);
    for c in "hielo".chars() {
        assert!(!press(
            &mut menu,
            &mut bar,
            Key::Character(c.to_string().into()),
            KeyCode::KeyI
        ));
    }
    assert_eq!(menu.catalog.items(), &[Item::Block(vx_core::ICE)]);
    press(
        &mut menu,
        &mut bar,
        Key::Character("3".into()),
        KeyCode::Digit3,
    );
    assert_eq!(menu.catalog.total(), 0);
    assert_eq!(bar, initial);
    press(
        &mut menu,
        &mut bar,
        Key::Named(NamedKey::Backspace),
        KeyCode::Backspace,
    );
    press(
        &mut menu,
        &mut bar,
        Key::Named(NamedKey::Enter),
        KeyCode::Enter,
    );
    press(
        &mut menu,
        &mut bar,
        Key::Character("3".into()),
        KeyCode::Digit3,
    );
    assert_eq!(bar.selected_index(), 2);
    assert_eq!(
        bar.selected_slot(),
        Some(Slot::unlimited(Item::Block(vx_core::ICE)))
    );
    press(
        &mut menu,
        &mut bar,
        Key::Named(NamedKey::Delete),
        KeyCode::Delete,
    );
    assert_eq!(bar.slot(2), None);
    assert!(press(
        &mut menu,
        &mut bar,
        Key::Character("i".into()),
        KeyCode::KeyI
    ));
}

#[test]
fn las_miniaturas_usan_las_tres_caras_del_atlas_activo() {
    let tiles = TileMap::new();
    let mut o = Overlay::new();
    for item in all_items() {
        let Some(block) = item.as_block() else {
            continue;
        };
        o.clear();
        icon(&mut o, item, [32., 32.], 60.);
        assert_eq!(o.vertices().len(), 18);
        for (face, dir) in o
            .vertices()
            .chunks_exact(6)
            .zip([FACE_POS_Y, FACE_POS_Z, FACE_POS_X])
        {
            let layer = tiles.try_layer(block, dir).expect("material registrado");
            for vertex in face {
                let band = (-vertex.uv[0] * 0.5).floor();
                assert_eq!(band, f32::from(layer) + 1.);
                assert!(matches!(-vertex.uv[0] - 2. * band, 0. | 1.));
                assert!(matches!(vertex.uv[1], 0. | 1.));
            }
        }
    }
}

#[test]
fn un_inventario_inmovil_no_reconstruye_ni_sube_vertices() {
    let bar = Hotbar::creative();
    let mut menu = Creative::default();
    let size = (1280, 720);
    let initial = menu.update(size, &bar, None).unwrap();
    println!("Inventario de 1280x720 con {} vértices y {} bytes. Se comprueban otros 600 fotogramas inmóviles.", initial.len(), std::mem::size_of_val(initial));
    assert!(initial.len() < 4096, "{} vértices", initial.len());
    for _ in 0..600 {
        assert!(menu.update(size, &bar, None).is_none());
    }
    let r = Layout::new(size).rect(Target::Item(4));
    menu.pointer(size, [r.x + 3., r.y + 3.]);
    assert!(menu.update(size, &bar, None).is_some());
    menu.pointer(size, [r.x + 4., r.y + 5.]);
    assert!(menu.update(size, &bar, None).is_none());
    assert!(menu.update(size, &bar, Some("Error de guardado")).is_some());
    assert!(menu.update((640, 360), &bar, None).is_some());
    menu.turn(1);
    assert!(menu.update((640, 360), &bar, None).is_some());
}
