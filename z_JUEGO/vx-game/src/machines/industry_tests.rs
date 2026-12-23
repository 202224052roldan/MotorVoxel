use super::*;
use crate::inventory::{Hotbar, Item, Slot};
use vx_core::{GRAVEL, STONE, WOOD};

fn worker() -> FirstPerson {
    FirstPerson::new([3.5, 40., 7.5], 0., -0.35)
}

fn plant(at: Cell) -> Unit {
    let axis = Axis::new(0).unwrap();
    let mut f = Factory::default();
    for (i, kind) in [Kind::Motor, Kind::Gear, Kind::Mill, Kind::Belt, Kind::Chest]
        .into_iter()
        .enumerate()
    {
        f.insert(axis.step(at, i as i32), kind).unwrap();
    }
    f.input = 100;
    f.fuel = 100;
    Unit {
        at,
        axis,
        system: System::Plant(f),
    }
}

fn factory(workshop: &Machines, id: u32) -> &Factory {
    let System::Plant(f) = &workshop.units[&id].system else {
        panic!()
    };
    f
}

fn zone(at: Cell, r: u8) -> Unit {
    Unit {
        at,
        axis: Axis::new(0).unwrap(),
        system: System::Zone(r),
    }
}

#[test]
fn zone_overlap_is_once_negative_edges_and_no_catch_up_after_removal() {
    let mut world = Streamer::workshop_fixture();
    let mut w = Machines::default();
    let mut p = worker();
    p.player.teleport([1_000_000., 40., 7.5]);
    w.register(1, plant([-32, 40, 0]), &mut world);
    w.register(2, plant([-33, 40, 8]), &mut world);
    w.register(3, zone([0, 40, 20], 1), &mut world);
    w.register(4, zone([1, 40, 20], 1), &mut world);
    w.advance(0, &mut world, &p);
    assert_eq!(w.industry.calendar.event_count(), 1);
    w.advance(137, &mut world, &p);
    assert_eq!(factory(&w, 1).output, 0);
    assert_eq!(w.industry.calendar.pending(1), 137);
    w.unregister(3, &mut world);
    assert_eq!(factory(&w, 1).output, 1);
    w.advance(200, &mut world, &p);
    w.unregister(4, &mut world);
    assert_eq!(factory(&w, 1).output, 2);
    assert_eq!(factory(&w, 2).output, 0);
    w.advance(40_000, &mut world, &p);
    p.player.teleport([0., 40., 0.]);
    w.advance(80_000, &mut world, &p);
    assert_eq!(factory(&w, 1).output, 2);
    w.advance(80_100, &mut world, &p);
    assert_eq!(factory(&w, 1).output, 3);
    assert_eq!(factory(&w, 2).output, 1);
    assert_eq!(world.anchor_count(), 0);
}

#[test]
fn deferred_save_does_not_consume_ticks_or_replay_time_on_reload() {
    let mut world = Streamer::workshop_fixture();
    let mut w = Machines::default();
    let p = worker();
    w.register(1, plant([1_000_000, 40, 0]), &mut world);
    w.register(2, zone([1_000_000, 40, 5], 16), &mut world);
    w.advance(0, &mut world, &p);
    w.advance(337, &mut world, &p);
    let mut snapshot = String::new();
    w.append_save(&mut snapshot).unwrap();
    assert_eq!(w.industry.calendar.pending(1), 337);
    let mut copy = Machines::default();
    let mut another = Streamer::workshop_fixture();
    for (id, unit) in Machines::parse_records(&snapshot, &mut copy.styles).unwrap() {
        copy.register(id, unit, &mut another);
    }
    copy.advance(1_000_000, &mut another, &p);
    assert_eq!(
        (factory(&copy, 1).output, factory(&copy, 1).progress),
        (3, 37)
    );
    copy.advance(1_000_063, &mut another, &p);
    copy.sync(1);
    assert_eq!(factory(&copy, 1).output, 4);
}

#[test]
fn event_overflow_resolves_on_demand_and_cancel_does_not_leave_stale_entries() {
    let mut world = Streamer::workshop_fixture();
    let mut w = Machines::default();
    let p = worker();
    for i in 1..=300 {
        w.register(
            i,
            plant([2048 + (i as i32 % 20) * 6, 40, i as i32 / 20]),
            &mut world,
        );
    }
    w.register(301, zone([2048, 45, 0], 16), &mut world);
    w.advance(1, &mut world, &p);
    w.advance(10001, &mut world, &p);
    assert_eq!(w.industry.calendar.event_count(), 44);
    w.sync(300);
    assert_eq!(factory(&w, 300).output, 100);
    w.unregister(299, &mut world);
    w.register(299, plant([2048, 50, 0]), &mut world);
    w.advance(10002, &mut world, &p);
    assert_eq!(factory(&w, 299).output, 0);
    assert_eq!(w.industry.calendar.event_count(), 1);
    assert_eq!(w.occupied.len(), 1501);
}

#[test]
fn zone_distributes_wood_once_and_keeps_existing_stocks() {
    let mut world = Streamer::workshop_fixture();
    let mut w = Machines::default();
    let mut p = worker();
    w.register(1, zone([6, 40, 7], 1), &mut world);
    w.register(2, plant([9, 40, 12]), &mut world);
    w.register(3, plant([9, 40, 18]), &mut world);
    let mut bar = Hotbar::empty();
    bar.set_slot(0, Slot::finite(Item::block(WOOD).unwrap(), 1));
    w.command(Request::Use, &mut p, &mut world, &mut bar)
        .unwrap();
    assert!(w
        .command(Request::Use, &mut p, &mut world, &mut bar)
        .is_err());
    assert_eq!(factory(&w, 2).fuel, 104);
    assert_eq!(factory(&w, 3).fuel, 104);
    assert_eq!(bar.selected_item(), None);
}

#[test]
fn profile_controls_inventory_and_survives_absent_catalog() {
    let mut world = Streamer::workshop_fixture();
    let mut w = Machines::default();
    let mut p = worker();
    let mut bar = Hotbar::empty();
    w.catalog = catalog::Catalog::load(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/maquinas"),
    )
    .unwrap();
    w.place(Kind::Motor, 1, [6, 40, 7], &p, &mut world).unwrap();
    let order = |name: &str| Request::parse(name.split_whitespace()).unwrap();
    w.command(order("receta trituradora"), &mut p, &mut world, &mut bar)
        .unwrap();
    for (block, n) in [(STONE, 4), (WOOD, 1)] {
        bar.set_slot(0, Slot::finite(Item::block(block).unwrap(), n));
        w.command(Request::Load(n), &mut p, &mut world, &mut bar)
            .unwrap();
    }
    assert!(w
        .command(order("receta molino"), &mut p, &mut world, &mut bar)
        .is_err());
    w.advance(0, &mut world, &p);
    w.advance(250, &mut world, &p);
    let mut saved = String::new();
    w.append_save(&mut saved).unwrap();
    let mut loaded = Machines::default();
    let mut fresh = Streamer::workshop_fixture();
    for (id, unit) in Machines::parse_records(&saved, &mut loaded.styles).unwrap() {
        loaded.register(id, unit, &mut fresh);
    }
    assert_eq!(loaded.styles[&1].id, "trituradora");
    let f = factory(&loaded, 1);
    assert_eq!((f.input, f.output, f.fuel, f.progress), (2, 4, 4, 50));
    loaded
        .command(Request::Take, &mut p, &mut fresh, &mut bar)
        .unwrap();
    assert_eq!(bar.selected_item(), Item::block(GRAVEL));
    assert_eq!(bar.selected_slot().and_then(Slot::count), Some(4));
    for s in ["nucleo 0", "nucleo 17", "receta x y", "receta /", "receta"] {
        assert!(Request::parse(s.split_whitespace()).is_err());
    }
}
