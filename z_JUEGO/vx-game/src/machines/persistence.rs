//! La barra y los depósitos viajan juntos en la misma publicación atómica.
//! Las marcas de tick son relativas a una sesión y nunca se guardan.
use super::*;
use std::{fmt::Write, io, path::Path, str::FromStr};

const INVALID: &str = "Registro de mecanismos inválido";

fn number<T: FromStr>(fields: &mut std::str::Split<'_, char>) -> Result<T, &'static str> {
    fields.next().and_then(|v| v.parse().ok()).ok_or(INVALID)
}

impl Machines {
    pub(crate) fn append_save(&self, text: &mut String) -> io::Result<()> {
        for (id, unit) in &self.units {
            let [x, y, z] = unit.at;
            let axis = unit.axis.index();
            // Materializar una copia mantiene el guardado repetible incluso con la cola llena.
            let dt = self.industry.calendar.pending(*id);
            let mut projected;
            let state = if dt == 0 {
                &unit.system
            } else {
                projected = unit.system.clone();
                projected.project(dt);
                &projected
            };
            let data = match state {
                System::Zone(r) => format!("z|{r}"),
                System::Plant(f) => {
                    let mut line = format!("f|{}", f.encode());
                    if let Some(style) = self.styles.get(id) {
                        let _ =
                            write!(line, "|{}|{}|{}", style.id, style.model.name(), style.speed);
                    }
                    line
                }
                System::Anchor(r) => format!("a|{r}"),
                System::Cart(len) => format!("c|{len}"),
                System::Tool(t) => {
                    if t.busy() {
                        return Err(io::Error::other("Operación mecánica sin confirmar"));
                    }
                    format!(
                        "{}|{}|{}|{}|{}|{}",
                        t.kind.name(),
                        t.phase,
                        t.fuel,
                        t.depth,
                        t.product,
                        t.count
                    )
                }
                System::Train(t) => format!(
                    "t|{}|{}|{}|{}|{}",
                    t.length(),
                    t.time(),
                    t.source,
                    t.destination,
                    t.cargo()
                ),
            };
            let _ = writeln!(text, "f11 = 1|{id}|{x}|{y}|{z}|{axis}|{data}");
        }
        Ok(())
    }

    #[cfg(test)]
    fn parse_save(text: &str) -> Result<BTreeMap<u32, Unit>, &'static str> {
        Self::parse_records(text, &mut BTreeMap::new())
    }

    pub(super) fn parse_records(
        text: &str,
        styles: &mut BTreeMap<u32, Style>,
    ) -> Result<BTreeMap<u32, Unit>, &'static str> {
        let mut piece_count = 0;
        let mut records = BTreeMap::new();
        let mut cells = std::collections::BTreeSet::new();
        let mut anchors = 0;
        for record in text.lines().filter_map(|line| {
            line.split_once('=')
                .filter(|(k, _)| k.trim() == "f11")
                .map(|(_, v)| v.trim())
        }) {
            let mut p = record.split('|');
            if record.len() > MAX_PARTS * 48 + 512
                || p.next() != Some("1")
                || records.len() >= LIMIT
            {
                return Err(INVALID);
            }
            let id: u32 = number(&mut p)?;
            let at = [number(&mut p)?, number(&mut p)?, number(&mut p)?];
            if id == 0 || !valid(at) {
                return Err(INVALID);
            }
            let axis = Axis::new(number(&mut p)?).ok_or(INVALID)?;
            let system = match p.next().ok_or(INVALID)? {
                "z" => {
                    let radius = number(&mut p)?;
                    if !(1..=16).contains(&radius) {
                        return Err(INVALID);
                    }
                    System::Zone(radius)
                }
                "f" => {
                    let factory = Factory::decode(p.next().ok_or(INVALID)?)?;
                    let r = factory.recipe();
                    if crate::inventory::Item::block(r.input).is_none()
                        || crate::inventory::Item::block(r.output).is_none()
                        || factory.parts().get(&at) != Some(&Kind::Motor)
                        || factory.parts().keys().any(|&cell| {
                            distance(at.map(f64::from), cell) > ((MAX_PARTS + 1) as f64).powi(2)
                        })
                    {
                        return Err(INVALID);
                    }
                    if let Some(name) = p.next() {
                        let model = Kind::parse(p.next().ok_or(INVALID)?).ok_or(INVALID)?;
                        let speed = number(&mut p)?;
                        if name.is_empty()
                            || name.len() > 32
                            || !name
                                .bytes()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
                            || !matches!(model, Kind::Gear | Kind::Mill | Kind::Drill)
                            || speed > 400
                        {
                            return Err(INVALID);
                        }
                        styles.insert(
                            id,
                            Style {
                                id: name.to_owned(),
                                model,
                                speed,
                            },
                        );
                    }
                    System::Plant(factory)
                }
                "a" => {
                    let r = number(&mut p)?;
                    anchors += 1;
                    if !(1..=2).contains(&r) || anchors > MAX_ANCHORS {
                        return Err(INVALID);
                    }
                    System::Anchor(r)
                }
                "c" => {
                    let len = number(&mut p)?;
                    if !(2..=8).contains(&len) {
                        return Err(INVALID);
                    }
                    System::Cart(len)
                }
                "t" => System::Train(
                    Shuttle::restore(
                        number(&mut p)?,
                        number(&mut p)?,
                        number(&mut p)?,
                        number(&mut p)?,
                        number(&mut p)?,
                    )
                    .ok_or(INVALID)?,
                ),
                name => {
                    let mut t = Tool::new(Kind::parse(name).ok_or(INVALID)?);
                    t.phase = number(&mut p)?;
                    t.fuel = number(&mut p)?;
                    t.depth = number(&mut p)?;
                    t.product = number(&mut p)?;
                    t.count = number(&mut p)?;
                    if t.phase >= 100 || t.fuel > CAPACITY || t.count > CAPACITY || t.depth > 32 {
                        return Err(INVALID);
                    }
                    match t.kind {
                        Kind::Drill
                            if t.product == 0 && t.count == 0
                                || crate::inventory::Item::block(t.product).is_some() => {}
                        Kind::Harvester | Kind::Piston
                            if t.depth == 0
                                && t.product == 0
                                && (t.kind != Kind::Piston || t.count == 0) => {}
                        _ => return Err(INVALID),
                    }
                    System::Tool(t)
                }
            };
            let unit = Unit { at, axis, system };
            let mut ok = true;
            unit.cells(|cell, kind| {
                piece_count += 1;
                ok &= piece_count <= CELL_LIMIT && valid(cell) && cells.insert(cell);
                if kind == Kind::Rail {
                    ok &= cells.insert(above(cell));
                }
            });
            if !ok || p.next().is_some() || records.insert(id, unit).is_some() {
                return Err(INVALID);
            }
        }
        Ok(records)
    }
    pub(crate) fn open(&mut self, dir: Option<&Path>, world: &mut Streamer) -> Result<(), String> {
        let mut styles = BTreeMap::new();
        let units = match dir {
            Some(dir) => {
                let text = match std::fs::read_to_string(dir.join(crate::player_save::FILE_NAME)) {
                    Ok(s) => s,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
                    Err(e) => return Err(e.to_string()),
                };
                Self::parse_records(&text, &mut styles)?
            }
            None => {
                for (&id, unit) in &mut self.units {
                    let dt = self.industry.calendar.take(id);
                    if dt > 0 {
                        unit.system.project(dt);
                    }
                }
                styles = std::mem::take(&mut self.styles);
                std::mem::take(&mut self.units)
            }
        };
        *self = Self {
            styles,
            catalog: std::mem::take(&mut self.catalog),
            ..Self::default()
        };
        for (id, unit) in units {
            self.register(id, unit, world);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reopening_never_uses_elapsed_wall_time() {
        let mut game = Machines::default();
        let mut plant = Factory::default();
        for (i, k) in [
            Kind::Motor,
            Kind::Shaft,
            Kind::Gear,
            Kind::Mill,
            Kind::Belt,
            Kind::Chest,
            Kind::Core,
        ]
        .into_iter()
        .enumerate()
        {
            plant.insert([i as i32, 0, 0], k).unwrap();
        }
        plant.input = 1440;
        plant.fuel = 1440;
        plant.advance(137);
        let mut train = Shuttle::new(12).unwrap();
        train.source = 24;
        train.advance(25);
        for (i, system) in [
            System::Plant(plant),
            System::Anchor(1),
            System::Train(train),
            System::Cart(3),
            System::Tool(Tool::new(Kind::Drill)),
        ]
        .into_iter()
        .enumerate()
        {
            game.units.insert(
                i as u32 + 1,
                Unit {
                    at: [0, 0, i as i32 * 4],
                    axis: Axis::new(0).unwrap(),
                    system,
                },
            );
        }
        let mut saved = String::new();
        game.append_save(&mut saved).unwrap();
        let loaded = Machines {
            units: Machines::parse_save(&saved).unwrap(),
            ..Default::default()
        };
        let mut after = String::new();
        loaded.append_save(&mut after).unwrap();
        assert_eq!(saved, after);
        assert!(loaded.last_tick.is_none());
        assert!(Machines::parse_save(&saved.repeat(2)).is_err());
        assert!(Machines::parse_save("f11 = 1|1|0|0|0|0|a|999").is_err());
        assert!(Machines::parse_save("posicion = 0 0 0").unwrap().is_empty());
    }
}
