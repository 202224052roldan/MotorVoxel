//! Fábrica modular de F11: una red mecánica con motor, molino, cintas y cofre.
//!
//! Una `Factory` es una red conexa de piezas en coordenadas absolutas. El motor es único
//! y mueve, por adyacencia ortogonal, la red de ejes y engranajes; el molino necesita un
//! eje o engranaje con energía. El molino convierte la receta vigente: por defecto una
//! piedra en una arena cada 100 ticks de mundo a 20 Hz, con resultado por una o varias
//! cintas contiguas al cofre.
//!
//! Todo el estado es entero. `input`, `fuel` y `output` son contadores limitados por la
//! capacidad de la receta (1440 por defecto; hasta 16384). Cada ciclo consume
//! `input_amount` de entrada y `energy` de combustible y produce `output_amount` de
//! salida. No hay inventario en tránsito: los consumos se descuentan al completar el
//! ciclo y el único estado parcial es `progress`, los ticks trabajados del ciclo actual.
//!
//! La receta por defecto (piedra a arena) se guarda con el formato VXF1 de siempre; una
//! receta alternativa usa VXF2, que incluye sus siete campos numéricos. La conectividad se
//! invalida al insertar o quitar piezas y se recalcula de forma perezosa al consultar; el
//! avance no vuelve a analizar la red en estado estable. No hay reloj real ni deuda de
//! ticks: los ticks que no se pueden trabajar se descartan.

use super::Kind;
use crate::tex::TileMap;
use crate::{AIR, ID_SPACE, SAND, STONE};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::OnceLock;

/// Número máximo de piezas de una fábrica.
pub const MAX_PARTS: usize = 16_384;

/// Coordenada máxima, en valor absoluto, de una pieza.
pub const MAX_COORD: i32 = 10_000_000;

/// Capacidad de la receta por defecto para `input`, `fuel` y `output`.
pub const CAPACITY: u16 = 1440;

/// Capacidad máxima que admite una receta.
const MAX_RECIPE_CAPACITY: u16 = 16_384;

/// Duración en ticks de la receta por defecto.
pub const CYCLE_TICKS: u64 = 100;

/// Ticks de mundo por segundo (20 Hz).
pub const TICKS_PER_SECOND: u64 = 20;

/// Unidades de trabajo que aporta una madera; la conversión la hace el juego.
pub const FUEL_PER_WOOD: u16 = 8;

/// Último valor válido de `progress` con la receta por defecto.
const MAX_PROGRESS: u16 = (CYCLE_TICKS as u16) - 1;

const HEADER: &str = "VXF1";
const HEADER_V2: &str = "VXF2";

/// Las siete piezas que entiende la fábrica y sus etiquetas ASCII de guardado.
const PIECES: [(Kind, &str); 7] = [
    (Kind::Motor, "motor"),
    (Kind::Shaft, "eje"),
    (Kind::Gear, "engranaje"),
    (Kind::Mill, "molino"),
    (Kind::Belt, "cinta"),
    (Kind::Chest, "cofre"),
    (Kind::Core, "nucleo"),
];

const DIRECTIONS: [[i32; 3]; 6] = [
    [1, 0, 0],
    [-1, 0, 0],
    [0, 1, 0],
    [0, -1, 0],
    [0, 0, 1],
    [0, 0, -1],
];

/// Receta de producción de una fábrica.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recipe {
    /// Bloque de entrada (`BlockId`).
    pub input: u16,
    /// Bloque producido (`BlockId`).
    pub output: u16,
    /// Unidades de entrada que consume cada ciclo.
    pub input_amount: u16,
    /// Unidades producidas por cada ciclo.
    pub output_amount: u16,
    /// Unidades de combustible que consume cada ciclo.
    pub energy: u16,
    /// Duración de un ciclo en ticks de mundo.
    pub duration_ticks: u16,
    /// Capacidad de los depósitos de entrada, combustible y salida.
    pub capacity: u16,
}

impl Default for Recipe {
    fn default() -> Self {
        Self {
            input: STONE,
            output: SAND,
            input_amount: 1,
            output_amount: 1,
            energy: 1,
            duration_ticks: CYCLE_TICKS as u16,
            capacity: CAPACITY,
        }
    }
}

impl Recipe {
    /// Valida cantidades, capacidad, bloques y duración.
    ///
    /// # Errors
    ///
    /// Devuelve error si la capacidad sale de 1..=16384, si alguna cantidad o coste es
    /// cero o supera la capacidad, si la duración es cero o si algún bloque no es un
    /// bloque registrado distinto de aire. El máximo de duración es `u16::MAX`.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.capacity == 0 || self.capacity > MAX_RECIPE_CAPACITY {
            return Err("capacidad de receta fuera de rango");
        }
        if self.input_amount == 0
            || self.input_amount > self.capacity
            || self.output_amount == 0
            || self.output_amount > self.capacity
            || self.energy == 0
            || self.energy > self.capacity
        {
            return Err("cantidad de receta fuera de rango");
        }
        if self.duration_ticks == 0 {
            return Err("duración de receta fuera de rango");
        }
        if !valid_recipe_block(self.input) || !valid_recipe_block(self.output) {
            return Err("bloque de receta no permitido");
        }
        Ok(())
    }
}

/// Estado estructural de la red; se recalcula al consultar tras una edición.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ChainState {
    #[default]
    Empty,
    MultipleMotors,
    MissingMotor,
    MultipleMills,
    MissingMill,
    MultipleChests,
    MissingChest,
    MissingBelt,
    Disconnected,
    Unpowered,
    SplitBelts,
    OpenBelts,
    Ready,
}

impl ChainState {
    fn label(self) -> &'static str {
        match self {
            Self::Empty => "fábrica vacía",
            Self::MultipleMotors => "varios motores",
            Self::MissingMotor => "sin motor",
            Self::MultipleMills => "varios molinos",
            Self::MissingMill => "sin molino",
            Self::MultipleChests => "varios cofres",
            Self::MissingChest => "sin cofre",
            Self::MissingBelt => "sin cintas",
            Self::Disconnected => "red desconectada",
            Self::Unpowered => "molino sin energía",
            Self::SplitBelts => "cintas desconectadas",
            Self::OpenBelts => "cintas sin conexión",
            Self::Ready => "en marcha",
        }
    }
}

/// Red de una fábrica modular y su estado de trabajo.
///
/// Los campos públicos son los contadores y el avance; `input`, `fuel` y `output` deben
/// caber en la capacidad de la receta y `progress` en 0..=duración-1. Las piezas se
/// modifican con [`Factory::insert`] y [`Factory::remove`].
#[derive(Clone, Debug, Default)]
pub struct Factory {
    /// Entrada disponible (0..=capacidad de la receta).
    pub input: u16,
    /// Combustible disponible en unidades de trabajo (0..=capacidad de la receta).
    pub fuel: u16,
    /// Salida producida (0..=capacidad de la receta).
    pub output: u16,
    /// Ticks trabajados del ciclo actual (0..=duración-1).
    pub progress: u16,
    parts: BTreeMap<[i32; 3], Kind>,
    recipe: Recipe,
    /// Un único análisis por topología, también al consultar una fábrica dormida.
    network: OnceLock<ChainState>,
    motors: usize,
    cores: usize,
}

/// La igualdad es semántica: no compara cachés ni contadores derivados de las piezas.
impl PartialEq for Factory {
    fn eq(&self, other: &Self) -> bool {
        self.input == other.input
            && self.fuel == other.fuel
            && self.output == other.output
            && self.progress == other.progress
            && self.recipe == other.recipe
            && self.parts == other.parts
    }
}

impl Eq for Factory {}

impl Factory {
    /// La distancia suspende únicamente las redes sin núcleo.
    pub fn remote(&self) -> bool {
        self.cores > 0
    }

    /// Receta de producción vigente.
    pub fn recipe(&self) -> Recipe {
        self.recipe
    }

    /// Cambia la receta si la fábrica está vacía; repetir la receta vigente siempre vale.
    ///
    /// # Errors
    ///
    /// Devuelve error si la receta no valida o si la fábrica tiene piezas, entradas,
    /// combustible, salida o avance pendientes.
    pub fn set_recipe(&mut self, recipe: Recipe) -> Result<(), &'static str> {
        recipe.validate()?;
        if recipe == self.recipe {
            return Ok(());
        }
        if !self.parts.is_empty() {
            return Err("la fábrica ya está montada");
        }
        self.replace_processor(recipe)
    }

    /// Cambia el proceso conservando la topología y su análisis de conectividad.
    ///
    /// # Errors
    /// La receta debe ser válida. Para cambiar de proceso hay que retirar las
    /// existencias y terminar o descartar el avance del ciclo anterior.
    pub fn replace_processor(&mut self, recipe: Recipe) -> Result<(), &'static str> {
        if recipe == self.recipe {
            return Ok(());
        }
        recipe.validate()?;
        if self.input != 0 || self.fuel != 0 || self.output != 0 || self.progress != 0 {
            return Err("Vacía los depósitos antes de cambiar de receta");
        }
        self.recipe = recipe;
        Ok(())
    }

    /// Ticks que faltan hasta que falten entrada, combustible o espacio para otro ciclo.
    ///
    /// Devuelve `None` si la red ya está bloqueada o no es válida. Los ticks cuentan el
    /// avance parcial de `progress`.
    pub fn ticks_until_blocked(&self) -> Option<u64> {
        if !self.can_cycle() || self.current_network() != ChainState::Ready {
            return None;
        }
        let recipe = self.recipe;
        let cycles = self.available_cycles();
        let duration = u64::from(recipe.duration_ticks);
        let progress = u64::from(self.progress.min(recipe.duration_ticks - 1));
        Some(cycles * duration - progress)
    }

    fn current_network(&self) -> ChainState {
        *self
            .network
            .get_or_init(|| ChainState::analyze(&self.parts))
    }

    fn has_output_room(&self) -> bool {
        u32::from(self.output) + u32::from(self.recipe.output_amount)
            <= u32::from(self.recipe.capacity)
    }

    fn can_cycle(&self) -> bool {
        self.input >= self.recipe.input_amount
            && self.fuel >= self.recipe.energy
            && self.has_output_room()
    }

    fn available_cycles(&self) -> u64 {
        let recipe = self.recipe;
        let by_input = u64::from(self.input / recipe.input_amount);
        let by_fuel = u64::from(self.fuel / recipe.energy);
        let room = u32::from(recipe.capacity).saturating_sub(u32::from(self.output));
        let by_output = u64::from(room / u32::from(recipe.output_amount));
        by_input.min(by_fuel).min(by_output)
    }

    /// Mapa de piezas, ordenado por posición.
    pub fn parts(&self) -> &BTreeMap<[i32; 3], Kind> {
        &self.parts
    }

    /// Añade una pieza de la red.
    ///
    /// # Errors
    ///
    /// Devuelve error si el tipo no es uno de los siete permitidos, la posición sale del
    /// límite, ya hay una pieza ahí, la fábrica supera [`MAX_PARTS`] o se intenta añadir un
    /// segundo motor. Un fallo no modifica la fábrica.
    pub fn insert(&mut self, pos: [i32; 3], kind: Kind) -> Result<(), &'static str> {
        if piece_label(kind).is_none() {
            return Err("tipo de pieza no permitido");
        }
        if !in_bounds(pos) {
            return Err("posición fuera de rango");
        }
        if self.parts.contains_key(&pos) {
            return Err("posición ocupada");
        }
        if kind == Kind::Motor && self.motors > 0 {
            return Err("solo se permite un motor");
        }
        if self.parts.len() >= MAX_PARTS {
            return Err("demasiadas piezas");
        }
        self.parts.insert(pos, kind);
        if kind == Kind::Motor {
            self.motors += 1;
        }
        if kind == Kind::Core {
            self.cores += 1;
        }
        self.network.take();
        Ok(())
    }

    /// Quita la pieza de una posición y devuelve su tipo si existía.
    pub fn remove(&mut self, pos: [i32; 3]) -> Option<Kind> {
        let kind = self.parts.remove(&pos)?;
        if kind == Kind::Motor {
            self.motors -= 1;
        }
        if kind == Kind::Core {
            self.cores -= 1;
        }
        self.network.take();
        Some(kind)
    }

    /// Avanza la fábrica `ticks` ticks de mundo, en bloque y con aritmética entera.
    ///
    /// Sin conexión, combustible, entrada o hueco en la salida no se trabaja. Los ticks
    /// que sobran cuando la fábrica se bloquea se descartan: al reanudar no se cobran.
    /// Al completar cada ciclo se consumen `input_amount` y `energy` y se producen
    /// `output_amount`; un intento a medias solo deja avance en `progress`.
    pub fn advance(&mut self, ticks: u64) {
        if ticks == 0 {
            return;
        }
        let recipe = self.recipe;
        if self.progress >= recipe.duration_ticks {
            // El campo es público; se sanea para no desbordar el cálculo del bloque.
            self.progress = recipe.duration_ticks - 1;
        }
        if !self.can_cycle() {
            return;
        }
        if self.current_network() != ChainState::Ready {
            return;
        }
        let cycles = self.available_cycles();
        let duration = u64::from(recipe.duration_ticks);
        let progress = u64::from(self.progress);
        let productive = cycles * duration - progress;
        let worked = ticks.min(productive);
        let total = progress + worked;
        let completed = total / duration;
        let input_used = completed * u64::from(recipe.input_amount);
        let fuel_used = completed * u64::from(recipe.energy);
        let produced = completed * u64::from(recipe.output_amount);
        // Los cocientes de `available_cycles` garantizan que estos consumos y productos
        // caben en los contadores `u16`; el tope de capacidad acota `completed`.
        self.input -= input_used as u16;
        self.fuel -= fuel_used as u16;
        self.output += produced as u16;
        self.progress = (total % duration) as u16;
    }

    /// Estado legible en español: red, recursos y salida.
    ///
    /// El orden de prioridad es red, combustible, entrada y salida llena.
    pub fn status(&self) -> &'static str {
        let network = self.current_network();
        if network != ChainState::Ready {
            return network.label();
        }
        if self.fuel < self.recipe.energy {
            return "sin combustible";
        }
        if self.input < self.recipe.input_amount {
            return "sin entrada";
        }
        if !self.has_output_room() {
            return "salida llena";
        }
        "en marcha"
    }

    /// Indica si la red está completa y hay combustible, entrada y hueco para trabajar.
    pub fn running(&self) -> bool {
        self.can_cycle() && self.current_network() == ChainState::Ready
    }

    /// Codifica todo el estado en una línea ASCII canónica, sin `|` ni saltos de línea.
    ///
    /// La receta por defecto usa VXF1 con el mismo formato de siempre. Cualquier otra
    /// receta usa VXF2, que añade sus siete campos numéricos antes de `parts`. Las piezas
    /// van ordenadas por posición, con las etiquetas del juego (`motor`, `eje`, ...),
    /// separadas con `/`.
    pub fn encode(&self) -> String {
        let mut text = if self.recipe == Recipe::default() {
            format!(
                "{HEADER};input={};fuel={};output={};progress={};parts=",
                self.input, self.fuel, self.output, self.progress
            )
        } else {
            let recipe = self.recipe;
            format!(
                "{HEADER_V2};input={};fuel={};output={};progress={};recipe_input={};recipe_output={};recipe_input_amount={};recipe_output_amount={};recipe_energy={};recipe_duration_ticks={};recipe_capacity={};parts=",
                self.input,
                self.fuel,
                self.output,
                self.progress,
                recipe.input,
                recipe.output,
                recipe.input_amount,
                recipe.output_amount,
                recipe.energy,
                recipe.duration_ticks,
                recipe.capacity
            )
        };
        for (index, (pos, kind)) in self.parts.iter().enumerate() {
            if index > 0 {
                text.push('/');
            }
            // `parts` solo contiene las siete piezas permitidas: insert y decode lo filtran.
            let label = piece_label(*kind).expect("solo se guardan piezas permitidas");
            text.push_str(label);
            text.push('@');
            text.push_str(&pos[0].to_string());
            text.push(',');
            text.push_str(&pos[1].to_string());
            text.push(',');
            text.push_str(&pos[2].to_string());
        }
        text
    }

    /// Decodifica una línea producida por [`Factory::encode`].
    ///
    /// # Errors
    ///
    /// Rechaza texto no ASCII, `|` o saltos de línea, campos o piezas desconocidas,
    /// piezas fuera de los siete tipos permitidos, posiciones duplicadas o fuera de rango,
    /// más de un motor, más de [`MAX_PARTS`] piezas, recetas inválidas y contadores fuera
    /// de rango. VXF1 se decodifica con la receta por defecto; VXF2 valida la receta que
    /// incluye.
    pub fn decode(text: &str) -> Result<Self, &'static str> {
        if !text.is_ascii() {
            return Err("texto no ASCII");
        }
        if text.contains("|") || text.contains("\n") || text.contains("\r") {
            return Err("formato inválido");
        }
        let mut fields = text.split(";");
        let header = fields.next();
        let v2 = if header == Some(HEADER) {
            false
        } else if header == Some(HEADER_V2) {
            true
        } else {
            return Err("cabecera inválida");
        };
        let input = parse_field(fields.next(), "input=")?;
        let fuel = parse_field(fields.next(), "fuel=")?;
        let output = parse_field(fields.next(), "output=")?;
        let progress = parse_field(fields.next(), "progress=")?;
        let recipe = if v2 {
            let recipe = Recipe {
                input: parse_field(fields.next(), "recipe_input=")?,
                output: parse_field(fields.next(), "recipe_output=")?,
                input_amount: parse_field(fields.next(), "recipe_input_amount=")?,
                output_amount: parse_field(fields.next(), "recipe_output_amount=")?,
                energy: parse_field(fields.next(), "recipe_energy=")?,
                duration_ticks: parse_field(fields.next(), "recipe_duration_ticks=")?,
                capacity: parse_field(fields.next(), "recipe_capacity=")?,
            };
            recipe.validate()?;
            recipe
        } else {
            Recipe::default()
        };
        let max_progress = if v2 {
            recipe.duration_ticks - 1
        } else {
            MAX_PROGRESS
        };
        if input > recipe.capacity
            || fuel > recipe.capacity
            || output > recipe.capacity
            || progress > max_progress
        {
            return Err("valor fuera de rango");
        }
        let parts_text = fields
            .next()
            .and_then(|field| field.strip_prefix("parts="))
            .ok_or("campo de piezas inválido")?;
        if fields.next().is_some() {
            return Err("campos sobrantes");
        }
        let mut parts = BTreeMap::new();
        let mut motors = 0usize;
        let mut cores = 0usize;
        if !parts_text.is_empty() {
            for piece in parts_text.split("/") {
                if parts.len() >= MAX_PARTS {
                    return Err("demasiadas piezas");
                }
                let (label, coords) = piece.split_once("@").ok_or("pieza inválida")?;
                let kind = piece_from_label(label).ok_or("pieza no permitida")?;
                let pos = parse_position(coords)?;
                if parts.insert(pos, kind).is_some() {
                    return Err("pieza duplicada");
                }
                if kind == Kind::Motor {
                    motors += 1;
                    if motors > 1 {
                        return Err("solo se permite un motor");
                    }
                }
                if kind == Kind::Core {
                    cores += 1;
                }
            }
        }
        let factory = Self {
            input,
            fuel,
            output,
            progress,
            parts,
            recipe,
            network: OnceLock::new(),
            motors,
            cores,
        };
        Ok(factory)
    }
}

impl ChainState {
    fn analyze(parts: &BTreeMap<[i32; 3], Kind>) -> Self {
        if parts.is_empty() {
            return Self::Empty;
        }
        let mut motors = 0usize;
        let mut mills = 0usize;
        let mut chests = 0usize;
        let mut belts = 0usize;
        let mut motor = None;
        let mut mill = None;
        let mut chest = None;
        let mut belt = None;
        for (&pos, &kind) in parts {
            match kind {
                Kind::Motor => {
                    motors += 1;
                    motor = Some(pos);
                }
                Kind::Mill => {
                    mills += 1;
                    mill = Some(pos);
                }
                Kind::Chest => {
                    chests += 1;
                    chest = Some(pos);
                }
                Kind::Belt => {
                    belts += 1;
                    if belt.is_none() {
                        belt = Some(pos);
                    }
                }
                _ => {}
            }
        }
        if motors == 0 {
            return Self::MissingMotor;
        }
        if motors > 1 {
            return Self::MultipleMotors;
        }
        if mills == 0 {
            return Self::MissingMill;
        }
        if mills > 1 {
            return Self::MultipleMills;
        }
        if chests == 0 {
            return Self::MissingChest;
        }
        if chests > 1 {
            return Self::MultipleChests;
        }
        if belts == 0 {
            return Self::MissingBelt;
        }
        let Some(motor) = motor else {
            return Self::MissingMotor;
        };
        let Some(mill) = mill else {
            return Self::MissingMill;
        };
        let Some(chest) = chest else {
            return Self::MissingChest;
        };
        let Some(belt) = belt else {
            return Self::MissingBelt;
        };
        if !connected(parts) {
            return Self::Disconnected;
        }
        if !powered(parts, motor, mill) {
            return Self::Unpowered;
        }
        let mut seen = BTreeSet::new();
        let mut queue = VecDeque::new();
        seen.insert(belt);
        queue.push_back(belt);
        let mut touches_mill = false;
        let mut touches_chest = false;
        while let Some(pos) = queue.pop_front() {
            if adjacent(pos, mill) {
                touches_mill = true;
            }
            if adjacent(pos, chest) {
                touches_chest = true;
            }
            for delta in DIRECTIONS {
                let next = shifted(pos, delta);
                if matches!(parts.get(&next), Some(Kind::Belt)) && seen.insert(next) {
                    queue.push_back(next);
                }
            }
        }
        if seen.len() != belts {
            return Self::SplitBelts;
        }
        if !touches_mill || !touches_chest {
            return Self::OpenBelts;
        }
        Self::Ready
    }
}

fn piece_label(kind: Kind) -> Option<&'static str> {
    PIECES
        .iter()
        .find_map(|(candidate, label)| (*candidate == kind).then_some(*label))
}

fn piece_from_label(label: &str) -> Option<Kind> {
    PIECES
        .iter()
        .find_map(|(kind, candidate)| (*candidate == label).then_some(*kind))
}

/// Un bloque de receta debe existir en el catálogo y no ser aire.
fn valid_recipe_block(block: u16) -> bool {
    block != AIR && usize::from(block) < ID_SPACE && recipe_catalog().is_registered(block)
}

fn recipe_catalog() -> &'static TileMap {
    static CATALOG: OnceLock<TileMap> = OnceLock::new();
    CATALOG.get_or_init(TileMap::new)
}

fn parse_field(field: Option<&str>, prefix: &str) -> Result<u16, &'static str> {
    let value = field
        .and_then(|field| field.strip_prefix(prefix))
        .ok_or("campo inválido")?;
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("campo inválido");
    }
    value.parse().map_err(|_| "valor fuera de rango")
}

fn parse_position(text: &str) -> Result<[i32; 3], &'static str> {
    let mut coords = text.split(",");
    let x = parse_coordinate(coords.next())?;
    let y = parse_coordinate(coords.next())?;
    let z = parse_coordinate(coords.next())?;
    if coords.next().is_some() {
        return Err("pieza inválida");
    }
    Ok([x, y, z])
}

fn parse_coordinate(text: Option<&str>) -> Result<i32, &'static str> {
    let Some(text) = text else {
        return Err("pieza inválida");
    };
    let digits = text.strip_prefix("-").unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("pieza inválida");
    }
    let value = text.parse::<i32>().map_err(|_| "pieza inválida")?;
    if !(-MAX_COORD..=MAX_COORD).contains(&value) {
        return Err("coordenada fuera de rango");
    }
    Ok(value)
}

fn in_bounds(pos: [i32; 3]) -> bool {
    pos.iter()
        .all(|&coord| (-MAX_COORD..=MAX_COORD).contains(&coord))
}

fn shifted(pos: [i32; 3], delta: [i32; 3]) -> [i32; 3] {
    [pos[0] + delta[0], pos[1] + delta[1], pos[2] + delta[2]]
}

fn adjacent(a: [i32; 3], b: [i32; 3]) -> bool {
    a[0].abs_diff(b[0]) + a[1].abs_diff(b[1]) + a[2].abs_diff(b[2]) == 1
}

fn connected(parts: &BTreeMap<[i32; 3], Kind>) -> bool {
    let Some(&start) = parts.keys().next() else {
        return true;
    };
    let mut seen = BTreeSet::new();
    let mut queue = VecDeque::new();
    seen.insert(start);
    queue.push_back(start);
    while let Some(pos) = queue.pop_front() {
        for delta in DIRECTIONS {
            let next = shifted(pos, delta);
            if parts.contains_key(&next) && seen.insert(next) {
                queue.push_back(next);
            }
        }
    }
    seen.len() == parts.len()
}

fn powered(parts: &BTreeMap<[i32; 3], Kind>, motor: [i32; 3], mill: [i32; 3]) -> bool {
    let mut driven = BTreeSet::new();
    let mut queue = VecDeque::new();
    queue.push_back(motor);
    while let Some(pos) = queue.pop_front() {
        for delta in DIRECTIONS {
            let next = shifted(pos, delta);
            if matches!(parts.get(&next), Some(Kind::Shaft | Kind::Gear)) && driven.insert(next) {
                queue.push_back(next);
            }
        }
    }
    DIRECTIONS
        .iter()
        .any(|delta| driven.contains(&shifted(mill, *delta)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Kind::{Belt, Chest, Core, Gear, Mill, Motor, Shaft};

    fn chain() -> Factory {
        let mut factory = Factory::default();
        for (index, kind) in [Motor, Shaft, Gear, Mill, Belt, Chest]
            .into_iter()
            .enumerate()
        {
            factory.insert([index as i32, 0, 0], kind).unwrap();
        }
        factory
    }

    fn example() -> Factory {
        let mut factory = Factory::default();
        for (index, kind) in [Motor, Shaft, Gear, Mill, Belt, Chest, Core]
            .into_iter()
            .enumerate()
        {
            factory.insert([index as i32, 0, 0], kind).unwrap();
        }
        factory
    }

    fn supplied(input: u16, fuel: u16) -> Factory {
        let mut factory = chain();
        factory.input = input;
        factory.fuel = fuel;
        factory
    }

    #[test]
    fn allowed_pieces_bounds_and_single_motor() {
        for (kind, label) in PIECES {
            let mut factory = Factory::default();
            assert_eq!(factory.insert([0, 0, 0], kind), Ok(()));
            assert!(factory.encode().contains(&format!("{label}@0,0,0")));
            assert_eq!(factory.remove([0, 0, 0]), Some(kind));
            assert!(factory.parts().is_empty());
            assert_eq!(factory.remove([0, 0, 0]), None);
        }
        for kind in [
            Kind::Anchor,
            Kind::Piston,
            Kind::Drill,
            Kind::Harvester,
            Kind::Platform,
            Kind::Wheel,
            Kind::Cab,
            Kind::Rail,
            Kind::Station,
            Kind::Engine,
            Kind::Wagon,
        ] {
            assert!(Factory::default().insert([0, 0, 0], kind).is_err());
        }
        let mut factory = Factory::default();
        assert!(factory.insert([MAX_COORD + 1, 0, 0], Shaft).is_err());
        assert!(factory.insert([0, -MAX_COORD - 1, 0], Shaft).is_err());
        assert!(factory.insert([0, 0, 0], Motor).is_ok());
        assert!(factory.insert([0, 0, 0], Shaft).is_err());
        assert!(factory.insert([1, 0, 0], Motor).is_err());
        assert_eq!(factory.parts().len(), 1);

        let mut full = Factory::default();
        full.insert([0, 0, 0], Motor).unwrap();
        for index in 1..MAX_PARTS as i32 {
            full.insert([index, 0, 0], Shaft).unwrap();
        }
        assert_eq!(full.parts().len(), MAX_PARTS);
        assert!(full.insert([MAX_PARTS as i32, 0, 0], Shaft).is_err());
        assert_eq!(full.remove([MAX_PARTS as i32 - 1, 0, 0]), Some(Shaft));
        assert!(full.insert([MAX_PARTS as i32, 0, 0], Shaft).is_ok());
    }

    #[test]
    fn assembly_by_parts_on_any_axis() {
        let pieces = [
            ([0, 0, 0], Motor),
            ([0, 1, 0], Shaft),
            ([1, 1, 0], Gear),
            ([2, 1, 0], Mill),
            ([2, 1, 1], Belt),
            ([2, 2, 1], Belt),
            ([3, 2, 1], Chest),
            ([0, 0, 1], Core),
        ];
        let mut factory = Factory::default();
        for &(pos, kind) in pieces.iter().rev() {
            factory.insert(pos, kind).unwrap();
        }
        factory.input = 1;
        factory.fuel = 1;
        assert!(factory.running());
        factory.advance(CYCLE_TICKS);
        assert_eq!((factory.input, factory.fuel, factory.output), (0, 0, 1));

        let mut forward = Factory::default();
        for &(pos, kind) in &pieces {
            forward.insert(pos, kind).unwrap();
        }
        forward.input = 1;
        forward.fuel = 1;
        forward.advance(CYCLE_TICKS);
        assert_eq!(factory, forward);
    }

    #[test]
    fn structural_statuses() {
        let mut factory = Factory::default();
        assert_eq!(factory.status(), "fábrica vacía");
        factory.insert([0, 0, 0], Mill).unwrap();
        assert_eq!(factory.status(), "sin motor");

        let mut factory = Factory::default();
        factory.insert([0, 0, 0], Motor).unwrap();
        assert_eq!(factory.status(), "sin molino");

        let mut factory = Factory::default();
        for (index, kind) in [Motor, Mill, Belt, Chest].into_iter().enumerate() {
            factory.insert([index as i32, 0, 0], kind).unwrap();
        }
        assert_eq!(factory.status(), "molino sin energía");

        let mut factory = example();
        factory.insert([0, 0, 20], Core).unwrap();
        assert_eq!(factory.status(), "red desconectada");

        let mut factory = chain();
        factory.insert([3, 1, 0], Mill).unwrap();
        assert_eq!(factory.status(), "varios molinos");
        factory.remove([3, 1, 0]);
        factory.insert([5, 1, 0], Chest).unwrap();
        assert_eq!(factory.status(), "varios cofres");
        factory.remove([5, 1, 0]);
        factory.remove([4, 0, 0]);
        assert_eq!(factory.status(), "sin cintas");
    }

    #[test]
    fn exact_cycle_and_fuel_units() {
        let mut factory = supplied(2, 2);
        factory.advance(99);
        assert_eq!(
            (
                factory.input,
                factory.fuel,
                factory.output,
                factory.progress
            ),
            (2, 2, 0, 99)
        );
        assert!(factory.running());
        factory.advance(1);
        assert_eq!(
            (
                factory.input,
                factory.fuel,
                factory.output,
                factory.progress
            ),
            (1, 1, 1, 0)
        );
        factory.advance(CYCLE_TICKS);
        assert_eq!(
            (
                factory.input,
                factory.fuel,
                factory.output,
                factory.progress
            ),
            (0, 0, 2, 0)
        );
        factory.advance(100_000);
        assert_eq!(factory.output, 2);
        assert_eq!(factory.status(), "sin combustible");

        let mut eight = supplied(8, FUEL_PER_WOOD);
        eight.advance(u64::from(FUEL_PER_WOOD) * CYCLE_TICKS);
        assert_eq!(eight.output, FUEL_PER_WOOD);
        assert_eq!((eight.input, eight.fuel), (0, 0));
    }

    #[test]
    fn blocks_preserve_progress_without_debt() {
        let mut factory = supplied(1, 1);
        factory.advance(50);
        assert_eq!(factory.progress, 50);
        factory.fuel = 0;
        assert_eq!(factory.status(), "sin combustible");
        factory.advance(10_000);
        assert_eq!(
            (
                factory.input,
                factory.fuel,
                factory.output,
                factory.progress
            ),
            (1, 0, 0, 50)
        );
        factory.fuel = 1;
        factory.input = 0;
        assert_eq!(factory.status(), "sin entrada");
        factory.advance(10_000);
        assert_eq!(factory.progress, 50);
        factory.input = 1;
        factory.output = CAPACITY;
        assert_eq!(factory.status(), "salida llena");
        factory.advance(10_000);
        assert_eq!(
            (
                factory.input,
                factory.fuel,
                factory.output,
                factory.progress
            ),
            (1, 1, CAPACITY, 50)
        );
        factory.output = CAPACITY - 1;
        assert!(factory.running());
        factory.advance(49);
        assert_eq!(factory.progress, 99);
        factory.advance(1);
        assert_eq!(
            (
                factory.input,
                factory.fuel,
                factory.output,
                factory.progress
            ),
            (0, 0, CAPACITY, 0)
        );
    }

    #[test]
    fn cutting_the_network_preserves_work() {
        let mut factory = supplied(2, 2);
        factory.advance(50);
        assert_eq!(factory.remove([4, 0, 0]), Some(Belt));
        assert_eq!(factory.status(), "sin cintas");
        factory.advance(10_000);
        assert_eq!(factory.progress, 50);
        factory.insert([4, 0, 0], Belt).unwrap();
        assert!(factory.running());
        assert_eq!(factory.remove([3, 0, 0]), Some(Mill));
        assert_eq!(factory.status(), "sin molino");
        factory.advance(10_000);
        assert_eq!(factory.progress, 50);
        factory.insert([3, 0, 0], Mill).unwrap();
        factory.advance(50);
        assert_eq!(
            (
                factory.input,
                factory.fuel,
                factory.output,
                factory.progress
            ),
            (1, 1, 1, 0)
        );
        factory.advance(10_000);
        assert_eq!(
            (
                factory.input,
                factory.fuel,
                factory.output,
                factory.progress
            ),
            (0, 0, 2, 0)
        );
    }

    #[test]
    fn two_hours_block_equals_tick_by_tick() {
        let ticks: u64 = 2 * 60 * 60 * TICKS_PER_SECOND;
        assert_eq!(ticks, 144_000);
        let mut bulk = supplied(CAPACITY, CAPACITY);
        let mut stepwise = bulk.clone();
        bulk.advance(ticks);
        for _ in 0..ticks {
            stepwise.advance(1);
        }
        assert_eq!(bulk, stepwise);
        assert_eq!(
            (bulk.input, bulk.fuel, bulk.output, bulk.progress),
            (0, 0, CAPACITY, 0)
        );
        let mut maximum = supplied(CAPACITY, CAPACITY);
        maximum.advance(u64::MAX);
        assert_eq!(maximum, bulk);
    }

    #[test]
    fn save_mid_cycle_resumes_identically() {
        let mut original = supplied(3, 3);
        original.advance(150);
        assert_eq!(
            (
                original.input,
                original.fuel,
                original.output,
                original.progress
            ),
            (2, 2, 1, 50)
        );
        let saved = original.encode();
        let restored = Factory::decode(&saved).unwrap();
        assert_eq!(restored, original);
        assert_eq!(restored.encode(), saved);
        let mut continuous = original;
        continuous.advance(1_337);
        let mut resumed = restored;
        resumed.advance(1_337);
        assert_eq!(resumed, continuous);
    }

    #[test]
    fn codec_is_canonical_ascii_and_round_trips() {
        let mut factory = example();
        factory.input = 12;
        factory.fuel = 34;
        factory.output = 56;
        factory.progress = 78;
        let text = factory.encode();
        assert!(text.is_ascii());
        assert!(!text.contains("|"));
        assert!(!text.contains("\n"));
        assert!(!text.contains("\r"));
        let (state, pieces) = text.rsplit_once(";parts=").unwrap();
        assert_eq!(state, "VXF1;input=12;fuel=34;output=56;progress=78");
        assert_eq!(pieces.split("/").count(), factory.parts().len());
        assert_eq!(Factory::decode(&text).unwrap(), factory);
        assert_eq!(Factory::decode(&text).unwrap().encode(), text);

        let mut reordered = Factory::default();
        for (&pos, &kind) in factory.parts().iter().rev() {
            reordered.insert(pos, kind).unwrap();
        }
        reordered.input = 12;
        reordered.fuel = 34;
        reordered.output = 56;
        reordered.progress = 78;
        assert_eq!(reordered.encode(), text);

        let empty = Factory::default();
        assert_eq!(
            empty.encode(),
            "VXF1;input=0;fuel=0;output=0;progress=0;parts="
        );
        assert_eq!(Factory::decode(&empty.encode()).unwrap(), empty);
    }

    #[test]
    fn decode_rejects_limits_duplicates_and_garbage() {
        let empty = "VXF1;input=0;fuel=0;output=0;progress=0;parts=";
        assert!(Factory::decode("").is_err());
        assert!(Factory::decode(&format!("{empty}\n")).is_err());
        assert!(Factory::decode(&format!("{empty}|")).is_err());
        assert!(Factory::decode(&format!("{empty} ")).is_err());
        assert!(Factory::decode(&format!("{empty}ñ")).is_err());
        assert!(Factory::decode(&empty.replacen("VXF1", "VXF2", 1)).is_err());

        let state = |input: u16, fuel: u16, output: u16, progress: u16| {
            let factory = Factory {
                input,
                fuel,
                output,
                progress,
                ..Factory::default()
            };
            Factory::decode(&factory.encode())
        };
        assert!(state(CAPACITY + 1, 0, 0, 0).is_err());
        assert!(state(0, 0, CAPACITY + 1, 0).is_err());
        assert!(state(0, 0, 0, MAX_PROGRESS + 1).is_err());
        assert!(state(0, CAPACITY + 1, 0, 0).is_err());
        assert!(state(CAPACITY, CAPACITY, CAPACITY, MAX_PROGRESS).is_ok());

        let chained = chain().encode();
        assert!(Factory::decode(&format!("{chained}/eje@1,0,0")).is_err());
        assert!(
            Factory::decode("VXF1;input=0;fuel=0;output=0;progress=0;parts=ancla@0,0,0").is_err()
        );
        assert!(Factory::decode(
            "VXF1;input=0;fuel=0;output=0;progress=0;parts=motor@0,0,0/motor@1,0,0"
        )
        .is_err());
        assert!(
            Factory::decode("VXF1;input=0;fuel=0;output=0;progress=0;parts=eje@10000001,0,0")
                .is_err()
        );
        assert!(Factory::decode(
            "VXF1;input=0;fuel=0;output=0;progress=0;parts=eje@0,0,0/eje@0,0,0"
        )
        .is_err());

        let mut pieces = String::new();
        for index in 0..MAX_PARTS {
            if index > 0 {
                pieces.push('/');
            }
            pieces.push_str(&format!("eje@0,0,{index}"));
        }
        let limit = format!("VXF1;input=0;fuel=0;output=0;progress=0;parts={pieces}");
        assert!(Factory::decode(&limit).is_ok());
        assert!(Factory::decode(&format!("{limit}/eje@0,0,{MAX_PARTS}")).is_err());
    }
}

#[cfg(test)]
mod recipe_tests;
