//! Medición reproducible del camino real de registro, calendario, consulta y guardado.
//! Sin GPU, sin ventana y sin abrir una partida.
use super::*;
use std::time::Instant;
use vx_core::gen::WorldKind;

pub(crate) fn run() -> Result<(), String> {
    for n in [1_000, 10_000, 100_000] {
        measure(n)?;
    }
    Ok(())
}

fn measure(n: u32) -> Result<(), String> {
    let mut workshop = Machines::default();
    let mut world = Streamer::new_lit_with_emissions_and_hydro(
        1,
        WorldKind::Plain,
        42,
        1,
        Default::default(),
        None,
    );
    let observer = FirstPerson::new([-1_000_000., 40., 0.], 0., 0.);
    let axis = Axis::new(0).ok_or("Rumbo inválido")?;
    let started = Instant::now();
    for id in 1..=n {
        let at = [(id % 500) as i32 * 64, 40, (id / 500) as i32 * 64];
        let mut f = Factory::default();
        for (i, k) in [
            Kind::Motor,
            Kind::Shaft,
            Kind::Gear,
            Kind::Mill,
            Kind::Belt,
            Kind::Chest,
        ]
        .into_iter()
        .enumerate()
        {
            f.insert(axis.step(at, i as i32), k)?;
        }
        f.insert(above(at), Kind::Core)?;
        f.fuel = 100;
        f.input = 100;
        workshop.register(
            id,
            Unit {
                at,
                axis,
                system: System::Plant(f),
            },
            &mut world,
        );
    }
    workshop.advance(0, &mut world, &observer);
    let registration = started.elapsed();
    let start = Instant::now();
    for tick in 1..=5000 {
        workshop.advance(tick, &mut world, &observer);
    }
    let sleeping = start.elapsed();
    if workshop.industry.calendar.event_count() != n as usize {
        return Err("El calendario perdió eventos".into());
    }
    let start = Instant::now();
    let mut check = 0u64;
    for id in 1..=n {
        workshop.sync(id);
        if let System::Plant(f) = &workshop.units[&id].system {
            check += u64::from(f.output);
        }
    }
    let query = start.elapsed();
    if check != u64::from(n) * 50 {
        return Err("Producción remota diferente de la esperada".into());
    }
    let start = Instant::now();
    let mut tick = 10_000;
    while workshop.industry.calendar.event_count() > 0 {
        workshop.advance(tick, &mut world, &observer);
        tick += 1;
        if tick > 10_000 + u64::from(n) {
            return Err("La cola no progresa".into());
        }
    }
    let drain = start.elapsed();
    if !workshop
        .units
        .values()
        .all(|unit| matches!(&unit.system,System::Plant(f) if (f.output,f.input,f.fuel)==(100,0,0)))
    {
        return Err("Inventario final incorrecto".into());
    }
    let start = Instant::now();
    let mut saved = String::new();
    workshop
        .append_save(&mut saved)
        .map_err(|e| e.to_string())?;
    let encode = start.elapsed();
    let piece_count = workshop.occupied.len();
    drop(workshop);
    let start = Instant::now();
    let mut loaded = Machines::default();
    let records = Machines::parse_records(&saved, &mut loaded.styles)?;
    for (id, unit) in records {
        loaded.register(id, unit, &mut world);
    }
    loaded.advance(999_999, &mut world, &observer);
    let reload = start.elapsed();
    if loaded.units.len() != n as usize
        || loaded.occupied.len() != piece_count
        || !loaded
            .units
            .values()
            .all(|unit| matches!(&unit.system,System::Plant(f) if f.output==100))
    {
        return Err("La reapertura cambió la producción".into());
    }
    println!("[F11] {n} fábricas · {piece_count} piezas · registro {registration:?} · 5000 ticks dormidas {sleeping:?} · consultar todas {query:?} · {} tandas {drain:?} · codificar {} bytes {encode:?} · recargar {reload:?} · producción {}",tick-10_000,saved.len(),100*n);
    Ok(())
}
