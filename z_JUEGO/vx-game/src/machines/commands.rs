//! Construcción por piezas sobre la cara apuntada y operación desde la barra.
use super::*;
use crate::{
    building::{adjacent_voxel, REACH_BLOCKS},
    inventory::{Hotbar, Item},
    App,
};
use vx_core::{
    sim::machines::factory::FUEL_PER_WOOD, SAND, STONE, WOOD, WOOD_ACACIA, WOOD_BIRCH, WOOD_DEAD,
    WOOD_JUNGLE, WOOD_PALM, WOOD_PINE,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Request {
    Help,
    Recipes,
    RecipeId([u8; 32]),
    Burn(u16),
    Place(Kind, u16),
    Info,
    Use,
    Load(u16),
    Take,
    Empty,
    Resize(i8),
    Remove,
    Ride,
}

impl Request {
    pub(crate) fn parse(mut args: std::str::SplitWhitespace<'_>) -> Result<Self, String> {
        use Request::*;
        let name = args.next().unwrap_or("ayuda").to_lowercase();
        let mut count = |default, min, max| -> Result<u16, String> {
            let n = args.next().map_or(Ok(default), |s| {
                s.parse::<u16>().map_err(|_| "Cantidad inválida")
            })?;
            (min..=max)
                .contains(&n)
                .then_some(n)
                .ok_or_else(|| format!("Usa un valor de {min} a {max}"))
        };
        let request = match name.as_str() {
            "ayuda" => Help,
            "recetas" => Recipes,
            "receta" => {
                let mut id = [0; 32];
                let word = args.next().ok_or("Usa /maq receta <id>")?;
                if word.len() > 32
                    || !word
                        .bytes()
                        .all(|v| v.is_ascii_lowercase() || v.is_ascii_digit() || v == b'_')
                {
                    return Err("Identificador de receta inválido".into());
                }
                id[..word.len()].copy_from_slice(word.as_bytes());
                RecipeId(id)
            }
            "quemar" => Burn(count(1, 1, 16384)?),
            "estado" => Info,
            "usar" => Use,
            "cargar" => Load(count(1, 1, 16_384)?),
            "retirar" => Take,
            "vaciar" => Empty,
            "ampliar" => Resize(1),
            "acortar" => Resize(-1),
            "quitar" => Remove,
            "montar" => Ride,
            "fabrica" | "fábrica" => Place(Kind::Motor, 1),
            "tren" => Place(Kind::Engine, count(8, 4, 128)?),
            "carro" => Place(Kind::Cab, count(3, 2, 8)?),
            "ancla" => Place(Kind::Anchor, count(1, 1, 2)?),
            "nucleo" | "núcleo" => Place(Kind::Core, count(1, 1, 16)?),
            "pistón" => Place(Kind::Piston, 0),
            name => match Kind::parse(name) {
                Some(k) if matches!(k.behavior(), Behavior::Factory | Behavior::Terrain) => {
                    Place(k, 0)
                }
                _ => return Err("Mecanismo desconocido. Usa /maq ayuda".into()),
            },
        };
        if args.next().is_some() {
            return Err("Sobran argumentos en /maq".into());
        }
        Ok(request)
    }
}

impl App {
    pub(crate) fn machine_command(&mut self, request: Request) {
        if request == Request::Recipes {
            self.console.print("molino · piedra a arena");
            for profile in self.machines.catalog.iter() {
                let r = profile.recipe;
                self.console.print(format!(
                    "{} · {} · {} {} a {} {} · {} energía / {} ticks",
                    profile.id,
                    profile.name,
                    r.input_amount,
                    block_name(r.input),
                    r.output_amount,
                    block_name(r.output),
                    r.energy,
                    r.duration_ticks
                ));
            }
            return;
        }
        if request == Request::Help {
            for line in [
                "/maq fabrica · línea completa. O coloca piezas contiguas",
                "/maq motor | eje | engranaje | molino | cinta | cofre",
                "/maq nucleo 1..16 · cobertura remota y reparto de madera",
                "/maq recetas | receta <id> · elige el proceso con la fábrica vacía",
                "/maq ancla 1..2 | piston | taladro | segadora",
                "/maq carro 2..8 | ampliar | acortar | montar · WASD mover",
                "/maq tren 4..128 · arena de origen a destino",
                "/maq cargar N · material seleccionado | quemar N · madera",
                "/maq estado | retirar | quitar · R usa la pieza sin Cincel",
                "/maq vaciar · recupera bloques y descarta energía y grano",
            ] {
                self.console.print(line);
            }
            return;
        }
        if !self.can_edit_terrain() {
            return;
        }
        let Some(play) = &mut self.play else {
            return;
        };
        let Some(world) = &mut self.streamer else {
            return;
        };
        let result = if !self.pending_edits.is_empty() {
            Err("Espera la confirmación de las ediciones")
        } else {
            self.machines
                .command(request, play, world, &mut self.hotbar)
        };
        let line = result.unwrap_or_else(str::to_owned);
        if self.console.is_open() {
            self.console.print(line.clone());
        }
        self.hotbar_message(line);
        self.build_tool.sync_from_hotbar(&self.hotbar);
    }
}

impl Machines {
    /// Muestra desechable sin partida en disco. Espera al terreno, igual que una colocación.
    pub(crate) fn enable_demo(&mut self, play: &mut FirstPerson) {
        if self.units.is_empty() {
            self.demo = true;
            play.yaw = 0.;
            play.pitch = -0.20;
        }
    }

    pub(crate) fn prepare_demo(&mut self, world: &mut Streamer, play: &mut FirstPerson) {
        if !self.demo {
            return;
        }
        let [x, y, z] = play.player.pos.map(|v| v.floor() as i32);
        if !valid([x, y, z]) {
            return;
        }
        let observer = FirstPerson::new(play.player.pos, std::f64::consts::FRAC_PI_2, 0.);
        for h in 0..=5 {
            let at = [x + 4, y + h, z - 2];
            let feet = [f64::from(x) - 0.5, f64::from(at[1]) + 1., f64::from(z) + 1.];
            let [px, py, pz] = feet;
            let r = play.player.half_width();
            if crate::player::obstructed(
                world,
                [px - r, py, pz - r],
                [px + r, py + play.player.body_height(), pz + r],
            ) {
                continue;
            }
            if self.place(Kind::Motor, 1, at, &observer, world).is_ok() {
                self.demo = false;
                // Sólo en el ejemplo, apoyar la fila cuando la costa está escalonada.
                for z in at[2]..at[2] + 6 {
                    for depth in 1..=6 {
                        let p = [at[0], at[1] - depth, z];
                        if world.machine_block(p) != Some(vx_core::AIR) || tools::overlaps(play, p)
                        {
                            break;
                        }
                        let _ = world.place_shape(
                            crate::building::full_cell_origin(p),
                            &crate::building::full_block_shape(),
                            STONE,
                        );
                    }
                }
                play.player.teleport(feet);
                play.player.set_flying(true);
                play.pitch = -0.38;
                if let Some(Unit {
                    system: System::Plant(f),
                    ..
                }) = self.units.get_mut(&1)
                {
                    f.input = 64;
                    f.fuel = 64;
                    println!("[F11] Molino en {at:?} · {}", f.status());
                    self.plan(1);
                }
                break;
            }
        }
    }
    pub(crate) fn hint(
        &mut self,
        play: &FirstPerson,
        world: &Streamer,
        chisel: bool,
    ) -> Option<String> {
        if self.units.is_empty() {
            return None;
        }
        if self.mounted.is_some() {
            return Some("Carro · WASD mover · Espacio bajar".into());
        }
        let (id, cell) = self.target(play, world).1?;
        self.sync(id);
        let kind = self.occupied.get(&cell)?.1;
        let name = if kind == Kind::Mill {
            self.styles.get(&id).map_or(kind.name(), |s| s.id.as_str())
        } else {
            kind.name()
        };
        let report = self.units.get(&id)?.report();
        Some(hint_line(chisel, name, &report))
    }
    // Recorre sólo las celdas de la mira hasta el primer impacto real del terreno.
    fn target(&self, play: &FirstPerson, world: &Streamer) -> (Option<Cell>, Option<(u32, Cell)>) {
        let (eye, dir) = play.view_ray();
        let hit = world.select_shape_within(eye, dir, REACH_BLOCKS);
        let end = hit.as_ref().map_or(REACH_BLOCKS, |h| h.distance);
        let mut before = None;
        let mut best = None;
        let mut p = eye.map(|v| v.floor() as i32);
        let mut next = [f64::INFINITY; 3];
        for i in 0..3 {
            if dir[i] != 0. {
                let edge = f64::from(p[i]) + if dir[i] > 0. { 1. } else { 0. };
                next[i] = (edge - f64::from(eye[i])) / f64::from(dir[i]);
            }
        }
        let mut entry = 0.;
        loop {
            let t = next[0].min(next[1]).min(next[2]);
            if let Some(&(id, kind)) = self.occupied.get(&p) {
                // El riel ocupa sólo los 4/32 inferiores. Se puede apuntar al andén por encima.
                let low = if dir[1] < 0. { t.min(end) } else { entry };
                let height = f64::from(eye[1]) + low * f64::from(dir[1]) - f64::from(p[1]);
                if kind != Kind::Rail || height <= 0.125 {
                    best = Some((id, p));
                    break;
                }
            }
            if !t.is_finite() || t > end {
                break;
            }
            entry = t;
            before = Some(p);
            for i in 0..3 {
                if next[i] == t {
                    p[i] = p[i].saturating_add(if dir[i] > 0. { 1 } else { -1 });
                    next[i] += 1. / f64::from(dir[i]).abs();
                }
            }
        }
        let cell = if best.is_some() {
            before
        } else {
            hit.and_then(|h| adjacent_voxel(h.voxel, h.normal))
        };
        (cell, best)
    }

    pub(super) fn place(
        &mut self,
        k: Kind,
        n: u16,
        at: Cell,
        play: &FirstPerson,
        world: &mut Streamer,
    ) -> Result<String, &'static str> {
        if !valid(at) {
            return Err("Fuera del mundo");
        }
        let axis = Axis::new(
            (play.yaw / std::f64::consts::FRAC_PI_2)
                .round()
                .rem_euclid(4.) as u8,
        )
        .ok_or("Rumbo inválido")?;
        if k.behavior() == Behavior::Factory && k != Kind::Motor {
            return self.add_part(k, at, play, world);
        }
        let id = self.free_id().ok_or("Límite de mecanismos alcanzado")?;
        let unit = Unit {
            at,
            axis,
            system: match k {
                Kind::Motor => {
                    let mut plant = Factory::default();
                    plant.insert(at, Kind::Motor)?;
                    if n > 0 {
                        for (i, part) in
                            [Kind::Shaft, Kind::Gear, Kind::Mill, Kind::Belt, Kind::Chest]
                                .into_iter()
                                .enumerate()
                        {
                            plant.insert(axis.step(at, 1 + i as i32), part)?;
                        }
                        plant.insert(above(at), Kind::Core)?;
                    }
                    System::Plant(plant)
                }
                Kind::Core if (1..=16).contains(&n) => System::Zone(n as u8),
                Kind::Anchor => {
                    if world.anchor_count() >= MAX_ANCHORS {
                        return Err("Máximo de cuatro anclas");
                    }
                    System::Anchor(u32::from(n))
                }
                Kind::Drill | Kind::Piston | Kind::Harvester => System::Tool(Tool::new(k)),
                Kind::Cab => System::Cart(n as u8),
                Kind::Engine => System::Train(Shuttle::new(n).ok_or("Longitud inválida")?),
                _ => return Err("Pieza sin montaje propio"),
            },
        };
        if !self.room(&unit, None, world, play) {
            return Err("Hace falta espacio libre y terreno cargado");
        }
        let status = unit.report();
        self.register(id, unit, world);
        Ok(format!("#{id} · {status}"))
    }

    fn add_part(
        &mut self,
        k: Kind,
        at: Cell,
        play: &FirstPerson,
        world: &mut Streamer,
    ) -> Result<String, &'static str> {
        let mut found = None;
        for axis in 0..3 {
            for sign in [-1, 1] {
                let mut near = at;
                near[axis] += sign;
                if let Some(&(id, _)) = self.occupied.get(&near) {
                    if matches!(self.units[&id].system, System::Plant(_)) {
                        if found.is_some_and(|v| v != id) {
                            return Err("Separa las dos redes");
                        }
                        found = Some(id);
                    }
                }
            }
        }
        let id = found.ok_or("Coloca la pieza junto a una red con motor")?;
        if self.occupied.len() >= CELL_LIMIT
            || self.occupied.contains_key(&at)
            || world.machine_block(at) != Some(vx_core::AIR)
            || world.crop_at(at).is_some()
            || tools::overlaps(play, at)
        {
            return Err("Hace falta espacio libre y terreno cargado");
        }
        if distance(self.units[&id].at.map(f64::from), at) > ((MAX_PARTS + 1) as f64).powi(2) {
            return Err("Pieza demasiado lejos del motor");
        }
        self.sync(id);
        let Some(Unit {
            system: System::Plant(f),
            ..
        }) = self.units.get_mut(&id)
        else {
            return Err("Motor ausente");
        };
        f.insert(at, k)?;
        self.occupied.insert(at, (id, k));
        self.industry.add_cell(id, at, k);
        world.machine_solids.insert(at);
        self.plan(id);
        Ok(format!("#{id} · {}", self.units[&id].report()))
    }

    pub(super) fn command(
        &mut self,
        request: Request,
        play: &mut FirstPerson,
        world: &mut Streamer,
        hotbar: &mut Hotbar,
    ) -> Result<String, &'static str> {
        if request == Request::Ride && self.mounted.take().is_some() {
            return Ok("Has bajado del carro".into());
        }
        let (place, target) = self.target(play, world);
        if let Request::Place(k, n) = request {
            return self.place(k, n, place.ok_or("Apunta a una cara cercana")?, play, world);
        }
        let (id, cell) = target.ok_or("Apunta al mecanismo")?;
        if let System::Zone(r) = self.units[&id].system {
            if matches!(
                request,
                Request::Load(_) | Request::Use | Request::Burn(_) | Request::Info
            ) {
                return self.zone_command(cell, r, request, hotbar);
            }
        }
        self.sync(id);
        let unit = self.units.get_mut(&id).ok_or("Mecanismo ausente")?;
        if let Request::RecipeId(key) = request {
            let name = std::str::from_utf8(&key)
                .map_err(|_| "Receta inválida")?
                .trim_end_matches(char::from(0));
            let System::Plant(f) = &mut unit.system else {
                return Err("Apunta a una fábrica");
            };
            if name == "molino" {
                f.replace_processor(Recipe::default())?;
                self.styles.remove(&id);
            } else {
                let p = self
                    .catalog
                    .get(name)
                    .ok_or("Usa /maq recetas para ver los perfiles disponibles")?;
                f.replace_processor(p.recipe)?;
                self.styles.insert(
                    id,
                    Style {
                        id: p.id.clone(),
                        model: p.model,
                        speed: p.speed,
                    },
                );
            }
            self.plan(id);
            return Ok(format!("{name} · {}", self.units[&id].report()));
        }
        if let Request::Resize(change) = request {
            let mut next = unit.clone();
            let System::Cart(length) = &mut next.system else {
                return Err("Apunta al carro");
            };
            *length = length.saturating_add_signed(change);
            if !(2..=8).contains(length) {
                return Err("El carro admite de 2 a 8 módulos");
            }
            if !self.room(&next, Some(id), world, play) {
                return Err("No cabe otro módulo");
            }
            let line = next.report();
            self.register(id, next, world);
            return Ok(line);
        }
        if request == Request::Empty {
            unit.empty(hotbar)?;
            self.plan(id);
            return Ok(self.units[&id].report());
        }
        if request == Request::Remove {
            if self.mounted == Some(id) {
                return Err("Primero baja del carro");
            }
            if let System::Plant(f) = &mut unit.system {
                if cell != unit.at {
                    f.remove(cell);
                    self.occupied.remove(&cell);
                    world.machine_solids.remove(&cell);
                    self.industry.remove_part(id, cell);
                    self.plan(id);
                    return Ok("Pieza retirada".into());
                }
                if f.input + f.output > 0 || f.fuel > 0 || f.progress > 0 {
                    return Err("Usa /maq vaciar antes de retirar el motor");
                }
            }
            if matches!(&unit.system,System::Train(t) if t.source+t.destination+t.cargo()>0)
                || matches!(&unit.system,System::Tool(t) if t.busy() || t.count+t.fuel>0)
            {
                return Err("Espera al trabajo en curso o usa /maq vaciar");
            }
            self.styles.remove(&id);
            self.unregister(id, world);
            return Ok("Mecanismo retirado".into());
        }
        if request == Request::Ride
            || (request == Request::Use && matches!(unit.system, System::Cart(_)))
        {
            let seat = unit.seat(play, world)?;
            self.mounted = Some(id);
            play.player.teleport(seat);
            self.last_move = world.game_tick();
            return Ok("Carro · WASD para mover · /maq montar para bajar".into());
        }
        if request != Request::Info {
            unit.exchange(cell, request, hotbar)?;
        }
        let status = unit.report();
        if request != Request::Info {
            self.plan(id);
        }
        let detail = if let System::Plant(f) = &self.units[&id].system {
            if !self.enabled(id, f) {
                " · fuera de alcance".into()
            } else if let Some(t) = f.ticks_until_blocked() {
                let r = f.recipe();
                let cycles = t.div_ceil(u64::from(r.duration_ticks));
                let limit = if u64::from(f.input / r.input_amount) == cycles {
                    "entrada"
                } else if u64::from(f.fuel / r.energy) == cycles {
                    "energía"
                } else {
                    "salida"
                };
                format!(
                    " · +{} en {} s · límite {limit}",
                    cycles * u64::from(r.output_amount),
                    t.div_ceil(20)
                )
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        Ok(format!("#{id} · {status}{detail}"))
    }
    /// Reparto puntual determinista. Las reservas pertenecen al motor después de
    /// la entrega, incluso si se desmonta el núcleo o se solapan dos coberturas.
    fn zone_command(
        &mut self,
        at: Cell,
        radius: u8,
        request: Request,
        bar: &mut Hotbar,
    ) -> Result<String, &'static str> {
        let ids = self.motors_in(at, radius);
        let mut slots = Vec::new();
        let mut running = 0;
        let mut total = 0u64;
        for &id in &ids {
            self.sync(id);
            if let System::Plant(f) = &self.units[&id].system {
                running += usize::from(f.running());
                let room = f.recipe().capacity - f.fuel;
                if room > 0 {
                    slots.push((room, id));
                }
                total += u64::from(room);
            }
        }
        if request == Request::Info {
            return Ok(format!(
                "Radio {radius} · {running}/{} fábricas en marcha · espacio para {total} energía",
                ids.len()
            ));
        }
        let n = match request {
            Request::Burn(n) | Request::Load(n) => n,
            _ => 1,
        };
        if !is_wood(bar.selected_item().and_then(Item::as_block)) {
            return Err("Selecciona madera para repartir energía");
        }
        let mut remaining = u64::from(n) * u64::from(FUEL_PER_WOOD);
        if total < remaining {
            return Err("Sin suficiente espacio en los motores de la zona");
        }
        if !bar.consume_selected(n) {
            return Err("Falta madera en la ranura");
        }
        // Llenar primero los depósitos con menos espacio permite repartir el resto en una pasada.
        slots.sort_unstable();
        for (index, &(space, id)) in slots.iter().enumerate() {
            if remaining == 0 {
                break;
            }
            let amount = remaining
                .div_ceil((slots.len() - index) as u64)
                .min(u64::from(space));
            if let Some(Unit {
                system: System::Plant(f),
                ..
            }) = self.units.get_mut(&id)
            {
                f.fuel += amount as u16;
                remaining -= amount;
                self.plan(id);
            }
        }
        Ok(format!(
            "Energía repartida · {} unidades",
            u32::from(n) * u32::from(FUEL_PER_WOOD)
        ))
    }
}

fn is_wood(held: Option<u16>) -> bool {
    matches!(
        held,
        Some(WOOD | WOOD_PALM | WOOD_BIRCH | WOOD_PINE | WOOD_ACACIA | WOOD_JUNGLE | WOOD_DEAD)
    )
}

/// Línea del HUD de máquina. Con el Cincel, R rota la pieza y no debe ofrecerse para usar la máquina.
fn hint_line(chisel: bool, name: &str, report: &str) -> String {
    if chisel {
        format!("Cambia de ranura · {name} · {report}")
    } else {
        format!("R · {name} · {report}")
    }
}

fn block_name(block: u16) -> &'static str {
    Item::block(block).map_or("?", |item| item.display_name())
}

impl Unit {
    fn empty(&mut self, bar: &mut Hotbar) -> Result<(), &'static str> {
        let mut unload = |stock: &mut u16, block| {
            if let Some(item) = Item::block(block) {
                *stock = bar.add_finite(item, *stock);
            }
        };
        match &mut self.system {
            System::Plant(f) => {
                let recipe = f.recipe();
                unload(&mut f.input, recipe.input);
                unload(&mut f.output, recipe.output);
                // La madera se quemó al entrar. No se puede extraer como bloque de otro tipo.
                f.progress = 0;
                f.fuel = 0;
            }
            System::Train(t) => {
                unload(&mut t.source, SAND);
                unload(&mut t.destination, SAND);
            }
            System::Tool(t) if !t.busy() => {
                if t.kind == Kind::Drill {
                    unload(&mut t.count, t.product);
                } else {
                    t.count = 0;
                }
                t.fuel = 0;
            }
            System::Tool(_) => return Err("Espera al trabajo pendiente"),
            _ => return Err("No tiene depósito"),
        }
        Ok(())
    }
    fn report(&self) -> String {
        match &self.system {
            System::Plant(f) => format!(
                "{} · {} {} · energía {} · {} {} · {}%",
                f.status(),
                block_name(f.recipe().input),
                f.input,
                f.fuel,
                block_name(f.recipe().output),
                f.output,
                u32::from(f.progress) * 100 / u32::from(f.recipe().duration_ticks)
            ),
            System::Cart(n) => format!("Carro de {n} bloques · /maq montar"),
            System::Train(t) => format!(
                "Tren · origen {} · vagón {} · destino {}",
                t.source,
                t.cargo(),
                t.destination
            ),
            System::Zone(r) => format!("Núcleo industrial · radio {r} columnas"),
            System::Anchor(r) => format!("Ancla · radio {r} columnas"),
            System::Tool(t) => format!(
                "{} · energía {} · producción {} · profundidad {}",
                t.kind.name(),
                t.fuel,
                t.count,
                t.depth
            ),
        }
    }

    fn exchange(
        &mut self,
        cell: Cell,
        action: Request,
        bar: &mut Hotbar,
    ) -> Result<(), &'static str> {
        let held = bar.selected_item().and_then(Item::as_block);
        let wood = is_wood(held);
        let take = action == Request::Take
            || action == Request::Use
                && match &self.system {
                    System::Plant(f) => f.parts().get(&cell) == Some(&Kind::Chest),
                    System::Train(_) => cell != self.at,
                    System::Tool(_) => !wood,
                    _ => false,
                };
        let quantity = match action {
            Request::Load(n) | Request::Burn(n) => n,
            _ => 1,
        };
        if take {
            let (stock, material) = match &mut self.system {
                System::Plant(f) => {
                    let output = f.recipe().output;
                    (&mut f.output, output)
                }
                System::Train(t) if cell == self.axis.step(self.at, i32::from(t.length())) => {
                    (&mut t.destination, SAND)
                }
                System::Tool(t) if t.kind == Kind::Drill => (&mut t.count, t.product),
                System::Tool(t) if t.kind == Kind::Harvester => {
                    let amount = t.count.min(CAPACITY - t.fuel);
                    t.count -= amount;
                    t.fuel += amount;
                    return Ok(());
                }
                _ => return Err("Retira el producto en la salida"),
            };
            if *stock == 0 {
                return Err("Salida vacía");
            }
            let item = Item::block(material).ok_or("Material desconocido")?;
            let rest = bar.add_finite(item, *stock);
            if rest == *stock {
                return Err("Barra llena");
            }
            *stock = rest;
            return Ok(());
        }
        let burn = matches!(action, Request::Burn(_));
        if burn && !wood {
            return Err("Selecciona madera");
        }
        let capacity = if let System::Plant(f) = &self.system {
            f.recipe().capacity
        } else {
            CAPACITY
        };
        let (stock, mult) = match (&mut self.system, held) {
            (System::Plant(f), Some(block)) if block == f.recipe().input && !burn => {
                (&mut f.input, 1)
            }
            (System::Plant(f), _) if wood => (&mut f.fuel, FUEL_PER_WOOD.min(capacity)),
            (System::Tool(t), _) if wood => (&mut t.fuel, FUEL_PER_WOOD),
            (System::Train(t), Some(SAND)) if cell == self.at => (&mut t.source, 1),
            _ => return Err("Selecciona el insumo o madera. El tren carga arena en origen"),
        };
        if quantity > (capacity - *stock) / mult {
            return Err("Depósito lleno");
        }
        if !bar.consume_selected(quantity) {
            return Err("Falta material en la ranura");
        }
        *stock += quantity * mult;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::hint_line;

    #[test]
    fn chisel_hint_does_not_offer_the_machine_key() {
        assert_eq!(
            hint_line(false, "Molino", "en marcha"),
            "R · Molino · en marcha"
        );
        assert_eq!(
            hint_line(true, "Molino", "en marcha"),
            "Cambia de ranura · Molino · en marcha"
        );
    }
}
