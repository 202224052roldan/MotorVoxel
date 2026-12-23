use super::*;
use crate::inventory::{Hotbar, Item, Slot};
use vx_core::{AIR, STONE, WOOD};
use winit::keyboard::KeyCode;

fn operator() -> FirstPerson {
    FirstPerson::new([3.5, 40., 7.5], 0., -0.35)
}

fn supplied() -> (Machines, Streamer, FirstPerson) {
    let mut world = Streamer::workshop_fixture();
    let mut workshop = Machines::default();
    let mut player = operator();
    workshop
        .place(Kind::Motor, 1, [6, 40, 7], &player, &mut world)
        .unwrap();
    let mut bar = Hotbar::starter();
    bar.select(0);
    for (material, quantity) in [(STONE, 16), (WOOD, 2)] {
        let item = Item::block(material).unwrap();
        bar.set_slot(0, Slot::finite(item, quantity));
        workshop
            .command(Request::Load(quantity), &mut player, &mut world, &mut bar)
            .unwrap();
        assert_eq!(bar.selected_item(), None);
    }
    (workshop, world, player)
}

fn state(m: &Machines) -> String {
    let mut text = String::new();
    m.append_save(&mut text).unwrap();
    text
}

#[test]
fn crossing_ten_thousand_blocks_and_back_keeps_the_same_production() {
    let (mut workshop, mut world, mut player) = supplied();
    let (mut nearby, mut second, watcher) = supplied();
    workshop.advance(0, &mut world, &player);
    workshop.advance(37, &mut world, &player);
    player.player.teleport([10003.5, 40., 7.5]);
    let mut unloaded = Streamer::new(1, vx_core::gen::WorldKind::Plain, 42, 1);
    let cam = Camera {
        eye: player.player.pos.map(|v| v as f32),
        ..Camera::identity()
    };
    assert!(workshop.render(&cam).iter().all(|b| b.matrices.is_empty()));
    assert_eq!(unloaded.stats().columns, 0);
    workshop.advance(36_037, &mut unloaded, &player);
    player.player.teleport(watcher.player.pos);
    workshop.advance(36_038, &mut world, &player);
    for t in 0..=36_038 {
        nearby.advance(t, &mut second, &watcher);
    }
    assert_eq!(state(&workshop), state(&nearby));
    let System::Plant(f) = &workshop.units[&1].system else {
        panic!()
    };
    assert_eq!((f.output, f.input, f.fuel), (16, 0, 0));
    assert_eq!(unloaded.stats().columns, 0);
}

#[test]
fn a_core_controls_distance_and_the_anchor_only_requests_terrain() {
    let (mut w, mut world, mut p) = supplied();
    w.place(Kind::Anchor, 1, [4, 40, 10], &p, &mut world)
        .unwrap();
    assert_eq!(world.anchor_count(), 1);
    let System::Plant(f) = &mut w.units.get_mut(&1).unwrap().system else {
        panic!()
    };
    f.remove([6, 41, 7]);
    p.player.teleport([10_000., 40., 7.5]);
    w.advance(0, &mut world, &p);
    w.advance(500, &mut world, &p);
    let System::Plant(f) = &w.units[&1].system else {
        panic!()
    };
    assert_eq!(f.output, 0);
    w.unregister(2, &mut world);
    assert_eq!(world.anchor_count(), 0);
}

#[test]
fn drill_collects_only_confirmed_rock_and_piston_moves_atomically() {
    let mut world = Streamer::workshop_fixture();
    let mut drill = Tool::new(Kind::Drill);
    drill.fuel = 2;
    let axis = Axis::new(0).unwrap();
    drill.tick(100, [6, 40, 7], axis, &mut world, &operator());
    assert!(drill.busy());
    assert_eq!(drill.count, 0);
    for (seq, ok) in world.workshop_confirm() {
        assert!(ok);
        drill.confirm(seq, ok);
    }
    assert_eq!((drill.count, drill.product, drill.fuel), (1, STONE, 1));
    assert_eq!(world.machine_block([6, 39, 7]), Some(AIR));
    assert!(world.push_block([5, 39, 7], [6, 39, 7]).is_some());
    let confirmations = world.workshop_confirm();
    assert_eq!(confirmations.len(), 1);
    assert!(confirmations[0].1);
    assert_eq!(world.machine_block([5, 39, 7]), Some(AIR));
    assert_eq!(world.machine_block([6, 39, 7]), Some(STONE));
    assert!(world.push_block([6, 39, 7], [7, 39, 7]).is_none());
}

#[test]
fn modular_cart_carries_player_and_stops_at_obstacle() {
    let mut world = Streamer::workshop_fixture();
    let mut w = Machines::default();
    let mut p = operator();
    w.place(Kind::Cab, 3, [6, 40, 7], &p, &mut world).unwrap();
    w.place(Kind::Piston, 0, [10, 40, 7], &p, &mut world)
        .unwrap();
    p.set_captured(true);
    p.key(KeyCode::KeyW, true, false);
    w.mounted = Some(1);
    p.player.teleport(w.units[&1].seat(&p, &world).unwrap());
    w.drive_at(5, &mut p, &mut world);
    assert_eq!(w.units[&1].at, [7, 40, 7]);
    assert_eq!(p.player.pos, [7.5, 43., 7.5]);
    w.drive_at(10, &mut p, &mut world);
    assert_eq!(w.units[&1].at, [7, 40, 7]);
}

#[test]
fn saving_keeps_the_bar_factory_and_anchor_on_the_same_tick() {
    use crate::player_save::{load, save_with_machines, SavedClock, FILE_NAME};
    use std::{fs, time::SystemTime};
    let (mut w, mut world, mut p) = supplied();
    w.place(Kind::Anchor, 1, [4, 40, 10], &p, &mut world)
        .unwrap();
    w.advance(1, &mut world, &p);
    w.advance(138, &mut world, &p);
    let mut bar = Hotbar::starter();
    w.command(Request::Take, &mut p, &mut world, &mut bar)
        .unwrap();
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("vx-taller-{}-{stamp}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    save_with_machines(&dir, &p, &bar, SavedClock::default(), &w).unwrap();
    let loaded = load(&dir).unwrap().unwrap();
    let mut restored = Machines::default();
    let mut fresh = Streamer::workshop_fixture();
    restored.open(Some(&dir), &mut fresh).unwrap();
    fs::remove_file(dir.join(FILE_NAME)).unwrap();
    fs::remove_dir(dir).unwrap();
    assert_eq!(loaded.hotbar.unwrap().to_text(), bar.to_text());
    assert_eq!(fresh.anchor_count(), 1);
    restored.advance(999_999, &mut fresh, &loaded.play);
    assert_eq!(state(&w), state(&restored));
    restored.advance(1_000_062, &mut fresh, &loaded.play);
    let System::Plant(f) = &restored.units[&1].system else {
        panic!()
    };
    assert_eq!((f.output, f.progress), (1, 0));
}

#[test]
fn rail_reserves_clearance_and_moves_real_sand_between_stations() {
    use crate::building::{full_block_shape, full_cell_origin};
    let mut world = Streamer::workshop_fixture();
    let mut w = Machines::default();
    let mut p = operator();
    w.place(Kind::Engine, 8, [6, 40, 7], &p, &mut world)
        .unwrap();
    let mut bar = Hotbar::starter();
    bar.select(0);
    let sand = Item::block(vx_core::SAND).unwrap();
    bar.set_slot(0, Slot::finite(sand, 16));
    w.command(Request::Load(16), &mut p, &mut world, &mut bar)
        .unwrap();
    assert_eq!(bar.selected_item(), None);
    let mut origin = full_cell_origin([8, 41, 6]);
    origin[2] += 2;
    assert!(world
        .place_shape(origin, &full_block_shape(), STONE)
        .is_err());
    assert_eq!(world.machine_block([8, 41, 6]), Some(AIR));
    assert!(w
        .place(Kind::Piston, 0, [8, 41, 7], &p, &mut world)
        .is_err());
    w.advance(0, &mut world, &p);
    w.advance(44, &mut world, &p);
    p.player.teleport([11.5, 40., 7.5]);
    w.command(Request::Take, &mut p, &mut world, &mut bar)
        .unwrap();
    assert_eq!(bar.selected_slot().and_then(Slot::count), Some(16));
    w.command(Request::Remove, &mut p, &mut world, &mut bar)
        .unwrap();
    assert!(world.machine_tracks.is_empty());
}

#[test]
fn machine_commands_validate_limits() {
    for line in [
        "maq tren 3",
        "maq ancla 3",
        "maq cargar 0",
        "maq carro 9",
        "maq eje sobra",
    ] {
        assert!(crate::console::parse(line).is_err());
    }
    for line in [
        "/maq fabrica",
        "maq tren 10",
        "maq ancla 2",
        "maq cargar 8",
        "maq carro",
        "maq montar",
    ] {
        assert!(crate::console::parse(line).is_ok());
    }
}
