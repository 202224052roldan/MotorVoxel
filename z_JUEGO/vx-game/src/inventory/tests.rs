use std::collections::BTreeSet;

use vx_core::boxels::is_solid;
use vx_core::tex::{foliage, TileMap};
use vx_core::{block_id, material_of, AIR, WATER};

use super::*;

#[test]
fn catalog_matches_vx_core_tilemap_solid_materials() {
    let tiles = TileMap::new();
    let expected: Vec<_> = tiles
        .defs()
        .iter()
        .filter(|def| is_solid(def.block))
        .map(|def| def.block)
        .collect();
    let actual: Vec<_> = BLOCK_CATALOG.iter().map(|entry| entry.block).collect();
    assert_eq!(actual, expected);
    assert_eq!(BLOCK_CATALOG.len(), 41);
    assert_eq!(
        BLOCK_CATALOG.last().map(|entry| entry.block),
        Some(vx_core::TORCH)
    );

    let mut slugs = BTreeSet::new();
    for entry in BLOCK_CATALOG {
        assert!(
            entry.slug.is_ascii()
                && !entry.slug.is_empty()
                && !entry.slug.contains(char::is_whitespace),
            "slug inválido: {:?}",
            entry.slug
        );
        assert!(slugs.insert(entry.slug), "slug duplicado: {:?}", entry.slug);
        assert!(
            entry.short.chars().count() <= 6,
            "etiqueta corta > 6 chars: {:?}",
            entry.short
        );
        assert!(!entry.display.is_empty());

        // La variante con estado (F13-P5) debe resolver al mismo bloque del catálogo.
        let mat = material_of(entry.block);
        let with_state = block_id(mat, 17);
        assert_eq!(block_entry(with_state), Some(entry));
        assert_eq!(Item::block(with_state), Some(Item::Block(entry.block)));
        assert!(is_placeable_block(with_state));
    }

    assert_eq!(all_items().count(), BLOCK_CATALOG.len() + 1);
    assert_eq!(all_items().last(), Some(Item::chisel()));
}

#[test]
fn non_solid_and_unregistered_blocks_are_rejected() {
    for invalid in [AIR, WATER, foliage::BLOCK, block_id(250, 0)] {
        assert_eq!(block_entry(invalid), None);
        assert!(!is_placeable_block(invalid));
        assert_eq!(Item::block(invalid), None);
    }
}

#[test]
fn parse_item_accepts_slugs_accents_aliases_and_ids() {
    for entry in BLOCK_CATALOG {
        assert_eq!(Item::parse(entry.slug), Ok(Item::Block(entry.block)));
        assert_eq!(Item::parse(entry.display), Ok(Item::Block(entry.block)));

        let mat_str = material_of(entry.block).to_string();
        assert_eq!(Item::parse(&mat_str), Ok(Item::Block(entry.block)));

        let prefixed = format!("bloque:{}", entry.slug);
        assert_eq!(Item::parse(&prefixed), Ok(Item::Block(entry.block)));
    }

    assert_eq!(Item::parse("cincel"), Ok(Item::chisel()));
    assert_eq!(Item::parse("herramienta:cincel"), Ok(Item::chisel()));
    assert_eq!(Item::parse("chisel"), Ok(Item::chisel()));

    assert_eq!(
        Item::parse("  Hierba Fría  "),
        Ok(Item::Block(vx_core::GRASS_COLD))
    );
    assert_eq!(
        Item::parse("Estrato Óxido"),
        Ok(Item::Block(vx_core::STRATA_RUST))
    );
    assert_eq!(
        Item::parse("mineral de oro"),
        Ok(Item::Block(vx_core::GOLD_ORE))
    );
    assert_eq!(
        Item::parse("tronco-abedul"),
        Ok(Item::Block(vx_core::WOOD_BIRCH))
    );
    assert_eq!(Item::parse("cesped"), Ok(Item::Block(vx_core::GRASS)));
    assert_eq!(Item::parse("madera"), Ok(Item::Block(vx_core::WOOD)));
    assert_eq!(Item::parse("stone"), Ok(Item::Block(vx_core::STONE)));
    assert_eq!(Item::parse("glass"), Ok(Item::Block(GLASS)));
    assert_eq!(Item::parse("arcilla"), Ok(Item::Block(vx_core::CLAY)));
    assert_eq!(Item::parse("clay"), Ok(Item::Block(vx_core::CLAY)));
    assert_eq!(Item::parse("antorcha"), Ok(Item::Block(vx_core::TORCH)));
    assert_eq!(Item::parse("torch"), Ok(Item::Block(vx_core::TORCH)));

    assert_eq!(Item::parse(""), Err(ItemParseError::Empty));
    assert_eq!(Item::parse("   "), Err(ItemParseError::Empty));
    assert_eq!(Item::parse("bloque:"), Err(ItemParseError::Empty));
    assert_eq!(
        Item::parse("bloque:cincel"),
        Err(ItemParseError::ScopeMismatch)
    );
    assert_eq!(
        Item::parse("herramienta:piedra"),
        Err(ItemParseError::ScopeMismatch)
    );
    assert_eq!(
        Item::parse("herramienta:1"),
        Err(ItemParseError::ScopeMismatch)
    );
    assert_eq!(Item::parse("0"), Err(ItemParseError::NonPlaceable("aire")));
    assert_eq!(Item::parse("5"), Err(ItemParseError::NonPlaceable("agua")));
    assert_eq!(
        Item::parse("16"),
        Err(ItemParseError::NonPlaceable("hierba alta"))
    );
    assert_eq!(
        Item::parse("agua"),
        Err(ItemParseError::NonPlaceable("agua"))
    );
    assert_eq!(
        Item::parse("hierba alta"),
        Err(ItemParseError::NonPlaceable("hierba alta"))
    );
    assert_eq!(Item::parse("diamante"), Err(ItemParseError::Unknown));
    assert_eq!(Item::parse("250"), Err(ItemParseError::Unknown));
}

#[test]
fn slot_invariants_and_tool_stack_limit() {
    let stone = Item::Block(vx_core::STONE);
    assert_eq!(Slot::finite(stone, 0), None);
    let max_slot = Slot::finite(stone, BLOCK_MAX_STACK).expect("pila máxima válida");
    assert_eq!(max_slot.count(), Some(BLOCK_MAX_STACK));
    assert!(!max_slot.is_unlimited());
    assert_eq!(Slot::finite(stone, BLOCK_MAX_STACK + 1), None);

    let chisel = Item::chisel();
    let tool_slot = Slot::finite(chisel, 1).expect("herramienta con cantidad 1");
    assert_eq!(tool_slot.count(), Some(1));
    assert_eq!(Slot::finite(chisel, 2), None);
}

#[test]
fn hotbar_default_has_ten_slots_and_chisel_in_slot_ten() {
    let bar = Hotbar::default();
    assert_eq!(bar.len(), 10);
    assert_eq!(bar.selected_index(), 0);
    let expected = [
        Item::Block(vx_core::STONE),
        Item::Block(vx_core::DIRT),
        Item::Block(vx_core::GRASS),
        Item::Block(vx_core::SAND),
        Item::Block(vx_core::WOOD),
        Item::Block(PLANKS),
        Item::Block(BRICK),
        Item::Block(GLASS),
        Item::Block(vx_core::LEAVES),
        Item::chisel(),
    ];
    for (i, item) in expected.into_iter().enumerate() {
        let slot = bar.slot(i).expect("ranura inicial ocupada");
        assert_eq!(slot.item(), item);
        assert!(slot.is_unlimited());
    }
    assert_eq!(bar.selected_item(), Some(Item::Block(vx_core::STONE)));
}

#[test]
fn selection_keys_and_scroll_wrap_across_ten_slots() {
    let mut bar = Hotbar::default();
    assert!(bar.select_number_key(9));
    assert_eq!(bar.selected_index(), 8);
    assert_eq!(bar.selected_item(), Some(Item::Block(vx_core::LEAVES)));

    assert!(bar.select_number_key(0));
    assert_eq!(bar.selected_index(), 9);
    assert_eq!(bar.selected_item(), Some(Item::chisel()));

    assert!(bar.select_number_key(1));
    assert_eq!(bar.selected_index(), 0);

    assert!(!bar.select_number_key(10));
    assert!(!bar.select(10));
    assert_eq!(bar.selected_index(), 0);

    bar.scroll(-1);
    assert_eq!(bar.selected_index(), 9);
    bar.scroll(1);
    assert_eq!(bar.selected_index(), 0);
    bar.scroll(23);
    assert_eq!(bar.selected_index(), 3);
    bar.scroll(-35);
    assert_eq!(bar.selected_index(), 8);
}

#[test]
fn give_add_consume_and_pick_behaviour() {
    let mut bar = Hotbar::empty();
    let stone = Item::Block(vx_core::STONE);
    let crystal = Item::Block(vx_core::CRYSTAL);

    // Apilar en barra vacía llena en orden y respeta el límite de pila.
    assert_eq!(bar.add_finite(stone, 70), 0);
    assert_eq!(bar.slot(0).and_then(Slot::count), Some(64));
    assert_eq!(bar.slot(1).and_then(Slot::count), Some(6));

    // Consumir en ranura 0 reduce la pila; en ranura 1 la vacía al llegar a 0.
    assert!(bar.select(1));
    assert!(!bar.consume_selected(7));
    assert_eq!(bar.slot(1).and_then(Slot::count), Some(6));
    assert!(bar.consume_selected(6));
    assert_eq!(bar.slot(1), None);

    // `give_unlimited` reutiliza y asciende a ilimitado si el objeto ya estaba en la barra.
    let idx = bar.give_unlimited(stone);
    assert_eq!(idx, 0);
    assert_eq!(bar.selected_index(), 0);
    assert!(bar.slot(0).expect("ranura 0").is_unlimited());
    assert!(bar.consume_selected(10));
    assert!(bar.slot(0).expect("sigue ilimitada").is_unlimited());

    // `add_finite` nunca pisa ranuras ilimitadas y devuelve el sobrante cuando se llena todo.
    assert_eq!(bar.add_finite(stone, 20), 0);
    assert!(bar.slot(0).expect("ranura 0 intacta").is_unlimited());
    assert_eq!(bar.slot(1).and_then(Slot::count), Some(20));

    // `pick_or_insert` selecciona la ranura existente sin duplicar.
    assert_eq!(bar.give_unlimited(crystal), 2);
    assert!(bar.select(5));
    assert_eq!(bar.pick_or_insert(crystal), 2);
    assert_eq!(bar.selected_index(), 2);

    // Llenando las 10 ranuras, `give_unlimited` sustituye la selección actual.
    let mut full = Hotbar::default();
    assert!(full.select(4));
    assert_eq!(full.give_unlimited(crystal), 4);
    assert_eq!(full.selected_item(), Some(crystal));

    // Con la barra llena, `add_finite` devuelve el sobrante íntegro si no hay hueco.
    assert_eq!(full.add_finite(Item::Block(vx_core::ICE), 15), 15);
}

#[test]
fn text_roundtrip_and_player_save_subset() {
    let default_bar = Hotbar::default();
    let parsed_default = Hotbar::from_text(&default_bar.to_text()).expect("ida y vuelta default");
    assert_eq!(parsed_default, default_bar);

    let empty_bar = Hotbar::empty();
    let parsed_empty = Hotbar::from_text(&empty_bar.to_text()).expect("ida y vuelta empty");
    assert_eq!(parsed_empty, empty_bar);

    for selected in 0..HOTBAR_SLOTS {
        let mut mixed = Hotbar::empty();
        assert!(mixed.select(selected));
        assert!(mixed.set_slot(0, Some(Slot::unlimited(Item::Block(vx_core::STONE)))));
        assert!(mixed.set_slot(2, Slot::finite(Item::Block(vx_core::CRYSTAL), 12)));
        assert!(mixed.set_slot(5, Slot::finite(Item::chisel(), 1)));
        assert!(mixed.set_slot(7, Slot::finite(Item::Block(vx_core::TORCH), 4)));
        assert!(mixed.set_slot(9, Some(Slot::unlimited(Item::chisel()))));

        let roundtrip = Hotbar::from_text(&mixed.to_text()).expect("ida y vuelta mixta");
        assert_eq!(roundtrip, mixed);
    }

    // Subconjunto dentro de `jugador.txt`: archivo previo sin claves `hotbar_*` devuelve None.
    let old_player_save =
        "# Posición de los pies y mirada en radianes.\nposicion = 10 420 -3\nmirada = 1.5 -0.2\nvuelo = si\n";
    assert_eq!(Hotbar::from_kv_subset(old_player_save), Ok(None));

    // Archivo `jugador.txt` con claves de barra rápida las recupera ignorando posición/hora.
    let combined = format!("{old_player_save}hora = 12:30\n{}", default_bar.to_text());
    assert_eq!(
        Hotbar::from_kv_subset(&combined),
        Ok(Some(default_bar.clone()))
    );

    // Validación estricta de errores.
    assert_eq!(Hotbar::from_text(""), Err(InventoryParseError::Empty));
    assert_eq!(
        Hotbar::from_text("linea sin igual"),
        Err(InventoryParseError::Syntax)
    );
    assert_eq!(
        Hotbar::from_text("posicion = 1 2 3"),
        Err(InventoryParseError::UnknownKey)
    );
    assert_eq!(
        Hotbar::from_text("hotbar_seleccion = 0"),
        Err(InventoryParseError::InvalidSelection)
    );
    assert_eq!(
        Hotbar::from_text("hotbar_seleccion = 11"),
        Err(InventoryParseError::InvalidSelection)
    );
    assert_eq!(
        Hotbar::from_text("hotbar_0 = piedra"),
        Err(InventoryParseError::SlotIndexOutOfRange)
    );
    assert_eq!(
        Hotbar::from_text("hotbar_11 = piedra"),
        Err(InventoryParseError::SlotIndexOutOfRange)
    );
    assert_eq!(
        Hotbar::from_text("hotbar_1 = piedra\nhotbar_1 = arena"),
        Err(InventoryParseError::DuplicateKey)
    );
    assert_eq!(
        Hotbar::from_text("hotbar_1 = piedra 0"),
        Err(InventoryParseError::InvalidCount)
    );
    assert_eq!(
        Hotbar::from_text("hotbar_1 = cincel 2"),
        Err(InventoryParseError::InvalidCount)
    );
    assert_eq!(
        Hotbar::from_text("hotbar_1 = piedra 1 2"),
        Err(InventoryParseError::InvalidSlot)
    );
}

#[test]
fn starter_es_finito_deja_huecos_y_conserva_el_cincel_ilimitado() {
    let bar = Hotbar::starter();
    assert_eq!(bar.len(), HOTBAR_SLOTS);
    assert_eq!(bar.selected_item(), Some(Item::Block(vx_core::STONE)));
    assert_eq!(bar.slot(0).and_then(Slot::count), Some(16));
    assert_eq!(bar.slot(1).and_then(Slot::count), Some(16));
    assert_eq!(bar.slot(9).map(Slot::item), Some(Item::chisel()));
    assert!(bar.slot(9).expect("cincel").is_unlimited());
    for index in 2..9 {
        assert!(
            bar.slot(index).is_none(),
            "ranura {index} debe empezar vacía"
        );
    }
    // 7 huecos libres × 64 + lo que falta en la pila de piedra.
    assert_eq!(bar.room_for(Item::Block(vx_core::STONE)), 48 + 7 * 64);
    assert_eq!(bar.room_for(Item::chisel()), u32::MAX);
}

#[test]
fn room_consume_at_y_seleccion_por_objeto() {
    let mut bar = Hotbar::starter();
    let stone = Item::Block(vx_core::STONE);
    assert_eq!(bar.slot_index_of(stone), Some(0));
    assert!(bar.select_item(Item::Block(vx_core::DIRT)));
    assert_eq!(bar.selected_index(), 1);
    assert!(!bar.select_item(Item::Block(vx_core::CLAY)));

    assert!(bar.consume_at(0, 5));
    assert_eq!(bar.slot(0).and_then(Slot::count), Some(11));
    assert!(bar.consume_at(0, 11));
    assert_eq!(bar.slot(0), None);
    assert!(!bar.consume_at(0, 1));
    assert!(bar.consume_at(9, 1), "el Cincel ilimitado nunca se agota");
    assert!(bar.slot(9).expect("cincel").is_unlimited());
}

#[test]
fn pending_edits_reservan_y_solo_aplican_al_confirmar() {
    let stone = Item::Block(vx_core::STONE);
    let clay = Item::Block(vx_core::CLAY);
    let mut bar = Hotbar::empty();
    assert!(bar.set_slot(0, Slot::finite(stone, 64)));
    assert!(bar.set_slot(1, Slot::finite(Item::Block(vx_core::DIRT), 1)));
    let mut pending = PendingEdits::default();

    // Reserva de ingreso: no toca la barra y un rechazo no deja rastro.
    let before = bar.clone();
    pending.reserve_grant(1, clay);
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending.resolve(&mut bar, 1, false),
        PendingOutcome::Rejected(clay)
    );
    assert_eq!(bar, before);

    // Aceptada: entra exactamente una unidad.
    pending.reserve_grant(2, clay);
    assert_eq!(
        pending.resolve(&mut bar, 2, true),
        PendingOutcome::Granted(clay)
    );
    assert_eq!(
        bar.slot_index_of(clay)
            .and_then(|index| bar.slot(index))
            .and_then(Slot::count),
        Some(1)
    );

    // Reserva de gasto: impide colocar dos veces la única unidad.
    pending.reserve_consume(3, 1, Item::Block(vx_core::DIRT));
    assert!(!pending.can_consume(&bar, 1));
    assert_eq!(
        pending.resolve(&mut bar, 3, false),
        PendingOutcome::Rejected(Item::Block(vx_core::DIRT))
    );
    assert_eq!(bar.slot(1).and_then(Slot::count), Some(1));
    pending.reserve_consume(4, 0, stone);
    assert_eq!(
        pending.resolve(&mut bar, 4, true),
        PendingOutcome::Consumed(stone)
    );
    assert_eq!(bar.slot(0).and_then(Slot::count), Some(63));

    // Barra llena: no hay hueco para un material nuevo.
    let mut full = Hotbar::empty();
    for index in 0..HOTBAR_SLOTS {
        assert!(full.set_slot(index, Slot::finite(stone, BLOCK_MAX_STACK)));
    }
    let mut pending = PendingEdits::default();
    assert!(!pending.can_grant(&full, clay));
    assert_eq!(pending.resolve(&mut full, 99, true), PendingOutcome::None);

    // Creativo: la ranura ilimitada ya representa el objeto y no se duplica.
    let mut creative = Hotbar::empty();
    assert!(creative.set_slot(0, Some(Slot::unlimited(clay))));
    pending.reserve_grant(10, clay);
    assert_eq!(
        pending.resolve(&mut creative, 10, true),
        PendingOutcome::Granted(clay)
    );
    assert!(creative.slot(0).expect("ranura creativa").is_unlimited());
    assert_eq!(creative.slots().iter().flatten().count(), 1);
}

#[test]
fn recogidas_de_distinto_material_reservan_la_misma_capacidad() {
    let stone = Item::Block(vx_core::STONE);
    let clay = Item::Block(vx_core::CLAY);
    let dirt = Item::Block(vx_core::DIRT);
    let mut bar = Hotbar::empty();
    for index in 0..HOTBAR_SLOTS - 1 {
        assert!(bar.set_slot(index, Slot::finite(stone, BLOCK_MAX_STACK)));
    }
    let mut pending = PendingEdits::default();
    assert!(pending.can_grant(&bar, clay));
    pending.reserve_grant(1, clay);
    assert_eq!(pending.room_for(&bar, dirt), 0);
    assert_eq!(pending.room_for(&bar, clay), u32::from(BLOCK_MAX_STACK) - 1);
    assert_eq!(
        pending.resolve(&mut bar, 1, false),
        PendingOutcome::Rejected(clay)
    );
    assert!(pending.can_grant(&bar, dirt));
}

#[test]
fn una_confirmacion_de_gasto_no_consume_otro_material() {
    let stone = Item::Block(vx_core::STONE);
    let clay = Item::Block(vx_core::CLAY);
    let mut bar = Hotbar::empty();
    assert!(bar.set_slot(0, Slot::finite(clay, 1)));
    let mut pending = PendingEdits::default();
    pending.reserve_consume(1, 0, stone);
    assert_eq!(
        pending.resolve(&mut bar, 1, true),
        PendingOutcome::ConsumeLost(stone)
    );
    assert_eq!(bar.slot(0).map(Slot::item), Some(clay));
}

#[test]
fn to_text_is_deterministic() {
    let mut bar = Hotbar::default();
    assert!(bar.select(7));
    assert!(bar.set_slot(3, Slot::finite(Item::Block(vx_core::ICE), 19)));
    assert_eq!(bar.to_text(), bar.to_text());
}
