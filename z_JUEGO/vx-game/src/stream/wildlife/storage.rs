//! Instantáneas de fauna. El hilo de simulación entrega datos y nunca abre archivos.
use super::population::{origin, prefix, LAST_SERIAL};
use super::{location, regional::Region};
use super::{Animal, Bodies, Life, Population, Wildlife, WILD};
use crate::stream::{profiles, simulation::SimulationCommand, Streamer};
use std::collections::BTreeSet;
use std::fmt::Write;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;
use vx_core::save::store::StoreError;
use vx_core::sim::schedule::Level;
use vx_core::sim::{FIXED_ONE as B, TICK_HZ};

const MAX_BYTES: usize = 64 * 1024 * 1024;
const INVALID: &str = "Datos inválidos en fauna.v1";
const WAIT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(in crate::stream) struct Host {
    pub(in crate::stream) sample: Option<Box<super::benchmark::Sample>>,
    pub enabled: bool,
    pub levels: super::Counts,
    path: Option<PathBuf>,
    writing: Option<JoinHandle<Result<(), StoreError>>>,
}

impl Streamer {
    pub(crate) fn enable_wildlife(&mut self, dir: Option<&Path>) -> Result<(), String> {
        let catalog = profiles::load()?;
        let path = dir.map(|d| d.join("fauna.v1"));
        let mut state = Wildlife::new(self.world_key().seed(), &catalog);
        state.population.world = Some(self.world_key().kind());
        if let Some(path) = &path {
            match std::fs::File::open(path) {
                Ok(file) => {
                    let mut text = String::new();
                    file.take((MAX_BYTES + 1) as u64)
                        .read_to_string(&mut text)
                        .map_err(|e| e.to_string())?;
                    state.restore(&text).map_err(String::from)?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        if !state.enabled() {
            return Ok(());
        }
        let count = state.population.resting
            + state
                .population
                .remote
                .active
                .values()
                .map(Region::len)
                .sum::<usize>();
        let host = self.ensure_sim()?;
        if !host.send(SimulationCommand::Wildlife(Box::new(state))) {
            return Err("Simulación no disponible".into());
        }
        host.wildlife.enabled = true;
        host.wildlife.path = path;
        println!("[fauna] población natural activa · {count} individuos recuperados");
        Ok(())
    }

    pub(in crate::stream) fn checkpoint_wildlife(
        &mut self,
        closing: bool,
    ) -> Result<(), StoreError> {
        let Some(host) = &mut self.sim else {
            return Ok(());
        };
        let Some(path) = host.wildlife.path.clone() else {
            return Ok(());
        };
        if let Some(job) = &host.wildlife.writing {
            if !closing && !job.is_finished() {
                return Ok(());
            }
        }
        if let Some(job) = host.wildlife.writing.take() {
            let result = job
                .join()
                .map_err(|_| StoreError::Worker("Falló el escritor de fauna"))?;
            if let Err(error) = result {
                eprintln!("[fauna] Se reintenta el guardado. {error}");
            }
        }
        let (reply, rx) = mpsc::channel();
        if !host.send(SimulationCommand::CaptureWildlife {
            reply,
            freeze: closing,
        }) {
            return Err(StoreError::Worker(
                "Simulación no disponible al guardar fauna",
            ));
        }
        let write = move || {
            let state = rx
                .recv_timeout(WAIT)
                .map_err(|_| StoreError::Worker("No llegó la captura de fauna"))?;
            let text = state.encode();
            if text.len() > MAX_BYTES {
                return Err(StoreError::Invalid(
                    "La población excede el tamaño de fauna.v1",
                ));
            }
            crate::atomic_write::write(&path, text.as_bytes())
                .map_err(|source| StoreError::Io { path, source })
        };
        if closing {
            return write();
        }
        host.wildlife.writing = Some(
            std::thread::Builder::new()
                .name("vx-fauna".into())
                .spawn(write)
                .map_err(|e| StoreError::Message(e.to_string()))?,
        );
        Ok(())
    }
}

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    })
}

fn number<T: std::str::FromStr>(s: &str) -> Result<T, &'static str> {
    s.parse().map_err(|_| INVALID)
}

impl Wildlife {
    pub(super) fn new(seed: u32, catalog: &profiles::Catalog) -> Self {
        let population = Population {
            seed,
            profiles: catalog
                .values()
                .filter(|p| p.population.is_some())
                .cloned()
                .collect(),
            ..Default::default()
        };
        Self {
            population,
            ..Default::default()
        }
    }

    pub(in crate::stream) fn capture(
        &mut self,
        bodies: &Bodies,
        reply: &mpsc::Sender<Self>,
        freeze: bool,
    ) {
        self.frozen |= freeze;
        let _ = reply.send(self.snapshot(bodies));
    }

    pub(super) fn encode(&self) -> String {
        let mut text = format!("VXFAUNA1 {} {}\n", self.population.seed, self.now);
        for ([x, z], n) in &self.population.serials {
            let _ = writeln!(text, "P {x} {z} {n}");
        }
        for ([x, y, z], at) in &self.food.empty {
            if *at > self.now {
                let _ = writeln!(text, "R {x} {y} {z} {at}");
            }
        }
        for cells in self.population.remote.fields.values() {
            for [x, y, z] in cells {
                let _ = writeln!(text, "G {x} {y} {z}");
            }
        }
        for ([x, z], habitat) in &self.population.remote.native {
            for p in habitat {
                let _ = writeln!(text, "H {x} {z} {}", p.name);
            }
        }
        let mut write_animal = |a: &Animal, suffix: &str| {
            let [x, y, z] = a.feet;
            let [vx, vy, vz] = a.velocity;
            let Life {
                age,
                health,
                young,
                cooldown,
            } = a.life;
            if health == 0 {
                return;
            }
            let _ = writeln!(
                    text,
                    "A {} {} {x} {y} {z} {vx} {vy} {vz} {age} {health} {young} {cooldown} {} {}{suffix}",
                    a.id, a.profile.name, a.hunger, a.subsecond
                );
        };
        for group in self.population.sleeping.values() {
            for a in group.values() {
                write_animal(a, "");
            }
        }
        for region in self.population.remote.active.values() {
            let suffix = format!(" {} {}", region.level.name(), region.last);
            let mut members: Vec<_> = region.members().collect();
            members.sort_unstable_by_key(|a| a.id);
            for a in members {
                write_animal(&a, &suffix);
            }
        }
        let sum = checksum(text.as_bytes());
        let _ = writeln!(text, "# {sum}");
        text
    }

    // Se valida en una población privada. Si falla, nunca se adjunta el escritor a este mundo.
    pub(super) fn restore(&mut self, text: &str) -> Result<(), &'static str> {
        let (data, end) = text.rsplit_once("# ").ok_or(INVALID)?;
        if text.len() > MAX_BYTES || number::<u64>(end.trim())? != checksum(data.as_bytes()) {
            return Err(INVALID);
        }
        let mut lines = data.lines();
        let mut header = lines.next().ok_or(INVALID)?.split_whitespace();
        if header.next() != Some("VXFAUNA1")
            || number::<u32>(header.next().ok_or(INVALID)?)? != self.population.seed
        {
            return Err("Versión o semilla incompatible en fauna.v1");
        }
        self.now = number(header.next().ok_or(INVALID)?)?;
        if header.next().is_some() || self.now > u64::MAX / 2 {
            return Err(INVALID);
        }
        let mut ids = BTreeSet::new();
        for line in lines {
            let fields: Vec<_> = line.split_whitespace().collect();
            match fields.as_slice() {
                ["P", x, z, n] => {
                    let plot = [number::<i32>(x)?, number::<i32>(z)?];
                    let n = number(n)?;
                    if plot.iter().any(|v| !(-(1 << 18)..(1 << 18)).contains(v))
                        || !(1..=LAST_SERIAL).contains(&n)
                        || self.population.serials.insert(plot, n).is_some()
                    {
                        return Err(INVALID);
                    }
                }
                ["R", x, y, z, t] => {
                    let cell = [number(x)?, number(y)?, number(z)?];
                    let at = number(t)?;
                    if at <= self.now
                        || at > self.now + super::pasture::REGROW
                        || self.food.empty.contains_key(&cell)
                    {
                        return Err(INVALID);
                    }
                    self.food.insert(cell, at);
                }
                ["H", x, z, name] => {
                    let plot = [number(x)?, number(z)?];
                    if !self.population.serials.contains_key(&plot) {
                        return Err(INVALID);
                    }
                    let profile = self
                        .population
                        .profiles
                        .iter()
                        .find(|p| p.name == *name)
                        .ok_or(INVALID)?;
                    let native = self.population.remote.native.entry(plot).or_default();
                    if native.last().is_some_and(|p| p.name >= profile.name) {
                        return Err(INVALID);
                    }
                    native.push(profile.clone());
                }
                ["G", x, y, z] => {
                    let cell = [number::<i32>(x)?, number(y)?, number(z)?];
                    let plot = [cell[0].div_euclid(32), cell[2].div_euclid(32)];
                    let cells = self.population.remote.fields.entry(plot).or_default();
                    if !self.population.serials.contains_key(&plot)
                        || cells.len() >= 25
                        || cells.contains(&cell)
                        || cell.iter().any(|v| v.checked_mul(B).is_none())
                    {
                        return Err(INVALID);
                    }
                    cells.push(cell);
                }
                ["A", id, name, x, y, z, vx, vy, vz, age, health, young, cooldown, hunger, frac, tail @ ..] =>
                {
                    let id: u64 = number(id)?;
                    let plot = origin(id);
                    let serial = id & u64::from(LAST_SERIAL);
                    if id < WILD
                        || (id & !u64::from(LAST_SERIAL)) != prefix(plot)
                        || serial == 0
                        || serial > u64::from(*self.population.serials.get(&plot).ok_or(INVALID)?)
                        || !ids.insert(id)
                    {
                        return Err(INVALID);
                    }
                    let profile = self
                        .population
                        .profiles
                        .iter()
                        .find(|p| p.name == *name)
                        .ok_or("Falta una especie guardada en perfiles.toml")?
                        .clone();
                    let feet = [number::<i32>(x)?, number(y)?, number(z)?];
                    let velocity = [number::<i32>(vx)?, number(vy)?, number(vz)?];
                    let life = Life {
                        age: number(age)?,
                        health: number::<u16>(health)?.min(profile.species.health),
                        young: number(young)?,
                        cooldown: number(cooldown)?,
                    };
                    let hunger = number(hunger)?;
                    let subsecond = number(frac)?;
                    if life.health == 0
                        || hunger > 100
                        || subsecond >= TICK_HZ
                        || velocity.iter().any(|v| v.unsigned_abs() > (60 * B) as u32)
                        || super::animal_body(feet, life.young, profile.model).is_none()
                    {
                        return Err(INVALID);
                    }
                    let a = Animal {
                        id,
                        profile,
                        feet,
                        velocity,
                        life,
                        hunger,
                        subsecond,
                    };
                    if tail.is_empty() {
                        self.population.store(a);
                    } else {
                        let [kind, stamp] = tail else {
                            return Err(INVALID);
                        };
                        let level = match *kind {
                            "L1" => Level::L1,
                            "L2" => Level::L2,
                            _ => return Err(INVALID),
                        };
                        let last = number::<u64>(stamp)?;
                        if last > self.now || self.now - last >= u64::from(level.period()) {
                            return Err(INVALID);
                        }
                        let remote = &mut self.population.remote;
                        let plot = location(feet);
                        remote.index(&a);
                        if !remote.active.contains_key(&plot) {
                            remote.insert(plot, Region::new(level, last));
                        }
                        let region = remote.active.get_mut(&plot).ok_or(INVALID)?;
                        if region.level != level || region.last != last {
                            return Err(INVALID);
                        }
                        region.add(a);
                    }
                }
                _ => return Err(INVALID),
            }
        }
        Ok(())
    }
}
