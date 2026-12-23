//! Índices derivados. Los núcleos de zona cubren la columna del motor, con
//! independencia de las columnas de las cintas. El reloj sólo pertenece al motor.
use super::*;
use std::collections::BTreeSet;

type Column = [i32; 2];
type Pieces = BTreeMap<u32, Vec<(Cell, Kind)>>;
const EVENT_BUDGET: usize = 256;

fn column([x, _, z]: Cell) -> Column {
    [x.div_euclid(32), z.div_euclid(32)]
}

fn square([x, z]: Column, radius: i32) -> impl Iterator<Item = Column> {
    (x - radius..=x + radius).flat_map(move |i| (z - radius..=z + radius).map(move |j| [i, j]))
}

fn nearby(eye: [f64; 3]) -> impl Iterator<Item = Column> {
    // Un bloque de margen para una pieza en movimiento sobre la frontera.
    square(column(eye.map(|v| v.floor() as i32)), 5)
}

#[derive(Default)]
pub(super) struct Industry {
    pub calendar: Calendar,
    scene: BTreeMap<Column, Pieces>,
    motors: BTreeMap<Column, BTreeSet<u32>>,
    hubs: BTreeMap<Column, BTreeMap<u32, u8>>,
    tools: BTreeMap<Column, BTreeSet<u32>>,
    near: BTreeSet<u32>,
    player: Option<[f64; 3]>,
    confirmations: BTreeMap<u64, u32>,
    crops: BTreeSet<u32>,
}

fn remove_index(map: &mut BTreeMap<Column, BTreeSet<u32>>, col: Column, id: u32) {
    if let Some(ids) = map.get_mut(&col) {
        ids.remove(&id);
        if ids.is_empty() {
            map.remove(&col);
        }
    }
}

impl Industry {
    pub fn add_cell(&mut self, id: u32, cell: Cell, kind: Kind) {
        self.scene
            .entry(column(cell))
            .or_default()
            .entry(id)
            .or_default()
            .push((cell, kind));
    }

    pub fn drop_cell(&mut self, id: u32, cell: Cell) {
        let key = column(cell);
        if let Some(bucket) = self.scene.get_mut(&key) {
            bucket.remove(&id);
            if bucket.is_empty() {
                self.scene.remove(&key);
            }
        }
    }

    pub fn remove_part(&mut self, id: u32, cell: Cell) {
        if let Some(parts) = self
            .scene
            .get_mut(&column(cell))
            .and_then(|b| b.get_mut(&id))
        {
            parts.retain(|(p, _)| *p != cell);
            if parts.is_empty() {
                self.drop_cell(id, cell);
            }
        }
    }

    /// Las coberturas superpuestas habilitan una única simulación por fábrica.
    fn covered(&self, at: Cell) -> bool {
        if self.hubs.is_empty() {
            return false;
        }
        let [x, z] = column(at);
        (x - 16..=x + 16).any(|i| {
            self.hubs
                .range([i, z - 16]..=[i, z + 16])
                .any(|(&[_, j], hubs)| {
                    let d = (i - x).abs().max((j - z).abs());
                    hubs.values().any(|&radius| d <= i32::from(radius))
                })
        })
    }

    pub fn detach(&mut self, id: u32, unit: &Unit) {
        self.calendar.stop(id);
        self.near.remove(&id);
        let col = column(unit.at);
        match &unit.system {
            System::Plant(_) => remove_index(&mut self.motors, col, id),
            System::Zone(_) => {
                if let Some(hubs) = self.hubs.get_mut(&col) {
                    hubs.remove(&id);
                    if hubs.is_empty() {
                        self.hubs.remove(&col);
                    }
                }
            }
            System::Tool(t) => {
                remove_index(&mut self.tools, col, id);
                if let Some(seq) = t.pending {
                    self.confirmations.remove(&seq);
                }
                self.crops.remove(&id);
            }
            _ => {}
        }
    }
}

impl Machines {
    pub(super) fn attach_schedule(&mut self, id: u32) {
        let unit = &self.units[&id];
        let col = column(unit.at);
        match unit.system {
            System::Plant(_) => {
                self.industry.motors.entry(col).or_default().insert(id);
                if self
                    .industry
                    .player
                    .is_some_and(|p| distance(p, unit.at) <= NEAR * NEAR)
                {
                    self.industry.near.insert(id);
                }
            }
            System::Tool(_) => {
                self.industry.tools.entry(col).or_default().insert(id);
            }
            System::Zone(radius) => {
                self.industry
                    .hubs
                    .entry(col)
                    .or_default()
                    .insert(id, radius);
                self.refresh_zone(unit.at, radius);
            }
            _ => {}
        }
        self.plan(id);
    }

    pub(super) fn motors_in(&self, at: Cell, radius: u8) -> Vec<u32> {
        square(column(at), i32::from(radius))
            .filter_map(|col| self.industry.motors.get(&col))
            .flatten()
            .copied()
            .collect()
    }

    pub(super) fn refresh_zone(&mut self, at: Cell, radius: u8) {
        if self.last_tick.is_none() {
            return;
        }
        for id in self.motors_in(at, radius) {
            self.sync(id);
            self.plan(id);
        }
    }

    pub(super) fn enabled(&self, id: u32, f: &Factory) -> bool {
        f.remote() || self.industry.near.contains(&id) || self.industry.covered(self.units[&id].at)
    }

    /// Se llama tras cambiar recursos, cobertura o conexiones. Primero se ha
    /// liquidado el intervalo anterior, para evitar cobrar material retroactivamente.
    pub(super) fn plan(&mut self, id: u32) {
        if self.last_tick.is_none() {
            return;
        }
        let delay = match &self.units[&id].system {
            System::Plant(f) if self.enabled(id, f) => f.ticks_until_blocked().map(Some),
            System::Train(t) => Some(t.ticks_until_idle()),
            _ => None,
        };
        if let Some(t) = delay {
            self.industry.calendar.start(id, t);
        } else {
            self.industry.calendar.stop(id);
        }
    }

    pub(super) fn sync(&mut self, id: u32) {
        let dt = self.industry.calendar.take(id);
        if dt > 0 {
            if let Some(unit) = self.units.get_mut(&id) {
                unit.system.project(dt);
            }
        }
    }

    fn update_range(&mut self, pos: [f64; 3]) {
        if self.industry.player == Some(pos) {
            return;
        }
        let in_range: BTreeSet<_> = nearby(pos)
            .filter_map(|col| self.industry.motors.get(&col))
            .flatten()
            .copied()
            .filter(|id| distance(pos, self.units[id].at) <= NEAR * NEAR)
            .collect();
        let previous = std::mem::replace(&mut self.industry.near, in_range);
        self.industry.player = Some(pos);
        let changed: Vec<_> = previous
            .symmetric_difference(&self.industry.near)
            .copied()
            .collect();
        for id in changed {
            self.sync(id);
            self.plan(id);
        }
    }

    pub(super) fn advance(&mut self, now: u64, world: &mut Streamer, play: &FirstPerson) {
        let previous = self.last_tick.replace(now);
        if self.units.is_empty() {
            return;
        }
        let Some(previous) = previous else {
            // Al abrir ya conocemos todas las coberturas, sin importar el orden del guardado.
            for id in self.units.keys().copied().collect::<Vec<_>>() {
                self.plan(id);
            }
            self.update_range(play.player.pos);
            return;
        };
        let dt = now.saturating_sub(previous);
        if dt == 0 {
            self.update_range(play.player.pos);
            return;
        }
        self.industry.calendar.advance(dt);
        // El intervalo transcurrido conserva la cobertura anterior. Volver no da
        // derecho a trabajar retroactivamente si el motor estuvo sin núcleo.
        self.update_range(play.player.pos);
        for _ in 0..EVENT_BUDGET {
            let Some(id) = self.industry.calendar.pop_due() else {
                break;
            };
            self.sync(id);
            self.plan(id);
        }
        // La consulta local necesita el inventario exacto incluso si se agotó el presupuesto.
        for &id in &self.industry.near {
            let dt = self.industry.calendar.take(id);
            if dt > 0 {
                if let Some(unit) = self.units.get_mut(&id) {
                    unit.system.project(dt);
                }
            }
        }
        if self.industry.tools.is_empty() {
            return;
        }
        // La autoridad recibe las operaciones físicas en orden estable de identificador.
        let active: BTreeSet<_> = world
            .machine_columns()
            .filter_map(|col| self.industry.tools.get(col))
            .flatten()
            .copied()
            .collect();
        for id in active {
            let Some(Unit {
                at,
                axis,
                system: System::Tool(t),
            }) = self.units.get_mut(&id)
            else {
                continue;
            };
            t.tick(dt, *at, *axis, world, play);
            if let Some(seq) = t.pending {
                self.industry.confirmations.insert(seq, id);
            }
            if t.crop.is_some() {
                self.industry.crops.insert(id);
            }
        }
    }

    pub(crate) fn confirm(&mut self, seq: u64, ok: bool) {
        if let Some(id) = self.industry.confirmations.remove(&seq) {
            if let Some(Unit {
                system: System::Tool(t),
                ..
            }) = self.units.get_mut(&id)
            {
                t.confirm(seq, ok);
            }
        }
    }

    pub(crate) fn settle(&mut self) {
        self.industry.crops.retain(|id| {
            if let Some(Unit {
                system: System::Tool(t),
                ..
            }) = self.units.get_mut(id)
            {
                t.settle();
                t.crop.is_some()
            } else {
                false
            }
        });
    }

    pub(crate) fn render(&mut self, camera: &Camera) -> &[CharacterBatch] {
        if self.units.is_empty() {
            return &[];
        }
        self.visuals.begin(camera);
        let mut trains = BTreeSet::new();
        for col in nearby(camera.eye.map(f64::from)) {
            let Some(bucket) = self.industry.scene.get(&col) else {
                continue;
            };
            for (&id, pieces) in bucket {
                let Some(unit) = self.units.get(&id) else {
                    continue;
                };
                // La cámara proyecta una pose sin consumir ticks de la simulación.
                let elapsed = self.industry.calendar.pending(id);
                let yaw = -f32::from(unit.axis.index()) * std::f32::consts::FRAC_PI_2;
                let phase = match &unit.system {
                    System::Plant(f) => {
                        let duration = f.recipe().duration_ticks;
                        let work = if elapsed == 0 {
                            0
                        } else {
                            elapsed.min(f.ticks_until_blocked().unwrap_or(0))
                        };
                        let phase = (u64::from(f.progress) + work) % u64::from(duration);
                        phase as f32 / f32::from(duration)
                    }
                    System::Tool(t) => f32::from(t.phase) / 100.,
                    _ => 0.,
                };
                for &(cell, kind) in pieces {
                    let (model, animation) = if kind == Kind::Mill {
                        self.styles.get(&id).map_or((kind, phase), |s| {
                            (s.model, phase * f32::from(s.speed) / 100.)
                        })
                    } else {
                        (kind, phase)
                    };
                    self.visuals.piece(model, position(cell), yaw, animation);
                }
                if matches!(unit.system, System::Train(_)) && trains.insert(id) {
                    unit.paint_train(&mut self.visuals, yaw, elapsed);
                }
            }
        }
        self.visuals.batches()
    }
}

impl System {
    pub(super) fn project(&mut self, ticks: u64) {
        match self {
            Self::Plant(f) => f.advance(ticks),
            Self::Train(t) => t.advance(ticks),
            _ => {}
        }
    }
}
