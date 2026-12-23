//! F10.3. Leer y validar una sola vez, antes de entregar datos inmutables a la simulación.
use std::collections::BTreeMap;
use vx_core::gen::biome::BiomeId;
use vx_render::AnimalModel;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hunt {
    Pursuit,
    Ambush,
}
use std::sync::Arc;
use toml_edit::{Document, Item, Table, Value};
use vx_core::sim::behavior::{Condition, Intent, Machine, Species, Transition};
use vx_core::sim::FIXED_ONE;

const BUILTIN: &str = include_str!("../../../../entidades/perfiles.toml");
const MAX_BYTES: u64 = 256 * 1024;
const DEFAULT_SIMULATION_RADIUS: u32 = 64;
const DEFAULT_SIMULATION_BUDGET: usize = 8;

#[derive(Debug)]
pub(super) struct Behavior {
    pub states: Vec<String>,
    pub machine: Machine,
}

#[derive(Debug)]
pub(super) struct Profile {
    pub name: String,
    pub model: AnimalModel,
    pub hunt: Option<Hunt>,
    pub habitat: Option<BiomeId>,
    pub species: Species,
    pub behavior: Option<Arc<Behavior>>,
    pub population: Option<PopulationRules>,
    pub(super) simulation_radius: u32,
    pub(super) simulation_budget: usize,
}

#[derive(Debug)]
pub(super) struct PopulationRules {
    pub surfaces: Vec<vx_core::BlockId>,
    pub group_min: usize,
    pub group_max: usize,
    pub min_food: usize,
    pub limit: usize,
    pub maturity: u32,
    pub lifespan: u32,
    pub breeding_interval: u32,
    pub litter_max: usize,
    pub starvation_damage: u16,
}

fn population(item: &Item) -> Result<PopulationRules, String> {
    let t = item.as_table().ok_or("population debe ser una tabla")?;
    known(
        t,
        &[
            "surfaces",
            "group_min",
            "group_max",
            "min_food",
            "limit",
            "maturity",
            "lifespan",
            "breeding_interval",
            "litter_max",
            "starvation_damage",
        ],
    )?;
    let number = |key: &str, min: u32, max: u32| {
        t.get(key)
            .and_then(Item::as_integer)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| format!("population.{key} debe ser un entero entre {min} y {max}"))
    };
    let surfaces = t
        .get("surfaces")
        .and_then(Item::as_array)
        .filter(|a| (1..=5).contains(&a.len()))
        .ok_or("Faltan superficies de pastoreo")?
        .iter()
        .map(|v| match v.as_str() {
            Some("grass") => Ok(vx_core::GRASS),
            Some("meadow") => Ok(vx_core::GRASS_MEADOW),
            Some("cold") => Ok(vx_core::GRASS_COLD),
            Some("jungle") => Ok(vx_core::GRASS_JUNGLE),
            Some("dry") => Ok(vx_core::GRASS_DRY),
            _ => Err(String::from("Superficie de pastoreo desconocida")),
        })
        .collect::<Result<_, _>>()?;
    let min = number("group_min", 1, 8)?;
    let max = number("group_max", min, 8)?;
    let maturity = number("maturity", 1, 31_536_000)?;
    Ok(PopulationRules {
        surfaces,
        group_min: min as usize,
        group_max: max as usize,
        min_food: number("min_food", 1, 25)? as usize,
        limit: number("limit", max, 64)? as usize,
        maturity,
        lifespan: number("lifespan", maturity + 1, u32::MAX)?,
        breeding_interval: number("breeding_interval", 1, 31_536_000)?,
        litter_max: number("litter_max", 1, 8)? as usize,
        starvation_damage: number("starvation_damage", 1, 65535)? as u16,
    })
}

pub(super) type Catalog = BTreeMap<String, Arc<Profile>>;

pub(super) fn load() -> Result<Catalog, String> {
    let path = std::path::Path::new("entidades").join("perfiles.toml");
    match std::fs::File::open(&path) {
        Ok(file) => {
            use std::io::Read;
            let mut source = String::new();
            file.take(MAX_BYTES + 1)
                .read_to_string(&mut source)
                .map_err(|e| e.to_string())?;
            if source.len() as u64 > MAX_BYTES {
                return Err("perfiles.toml supera 256 KiB".into());
            }
            parse(&source)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => parse(BUILTIN),
        Err(e) => Err(format!("No se pudo leer {}: {e}", path.display())),
    }
}

fn known(table: &Table, keys: &[&str]) -> Result<(), String> {
    if let Some((key, _)) = table.iter().find(|(key, _)| !keys.contains(key)) {
        return Err(format!("campo desconocido {key}"));
    }
    Ok(())
}

fn name_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Las órdenes de consola son copiables y se conservan sin asignar memoria.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProfileName([u8; 32]);

impl ProfileName {
    pub fn new(name: &str) -> Option<Self> {
        if !name_valid(name) {
            return None;
        }
        let mut bytes = [0; 32];
        bytes[..name.len()].copy_from_slice(name.as_bytes());
        Some(Self(bytes))
    }

    pub fn as_str(&self) -> &str {
        // El constructor acepta solo ASCII y rellena con ceros.
        std::str::from_utf8(&self.0)
            .unwrap_or_default()
            .trim_end_matches('\0')
    }
}

pub(super) fn parse(source: &str) -> Result<Catalog, String> {
    let doc = Document::parse(source).map_err(|e| format!("TOML inválido: {e}"))?;
    let root = doc.as_table();
    known(root, &["behavior", "entity"])?;
    let mut behaviors = BTreeMap::new();
    if let Some(entries) = root.get("behavior") {
        for (name, item) in entries.as_table().ok_or("behavior debe ser una tabla")? {
            if name == "none" || !name_valid(name) {
                return Err(format!("Comportamiento inválido {name}"));
            }
            let behavior = compile(item.as_table().ok_or("Se esperaba [behavior.nombre]")?)
                .map_err(|e| format!("behavior.{name}: {e}"))?;
            behaviors.insert(name, Arc::new(behavior));
        }
    }
    let entities = root
        .get("entity")
        .and_then(Item::as_table)
        .ok_or("Falta [entity.nombre]")?;
    let mut profiles = Catalog::new();
    for (name, item) in entities {
        if !name_valid(name) {
            return Err(format!("Identificador de especie inválido {name}"));
        }
        let table = item.as_table().ok_or("Se esperaba [entity.nombre]")?;
        let profile =
            species(name, table, &behaviors).map_err(|e| format!("entity.{name}: {e}"))?;
        profiles.insert(name.to_owned(), Arc::new(profile));
    }
    if profiles.is_empty() {
        return Err("Faltan perfiles".into());
    }
    Ok(profiles)
}

fn species(
    name: &str,
    t: &Table,
    behaviors: &BTreeMap<&str, Arc<Behavior>>,
) -> Result<Profile, String> {
    known(
        t,
        &[
            "model",
            "hunt",
            "habitat",
            "health",
            "speed",
            "jump_height",
            "detection_radius",
            "flee_radius",
            "can_swim",
            "behavior",
            "keep_simulation_active",
            "simulation_radius",
            "simulation_budget",
            "population",
        ],
    )?;
    let boolean = |key: &str| {
        t.get(key)
            .and_then(Item::as_bool)
            .ok_or_else(|| format!("{key} debe ser booleano"))
    };
    let fixed = |key: &str, max: f64| {
        let value = t
            .get(key)
            .and_then(|i| i.as_float().or_else(|| i.as_integer().map(|x| x as f64)))
            .filter(|v| (0.0..=max).contains(v))
            .ok_or_else(|| format!("{key} debe estar entre 0 y {max}"))?;
        Ok::<i32, String>((value * f64::from(FIXED_ONE)).round() as i32)
    };
    let species = Species {
        health: t
            .get("health")
            .and_then(Item::as_integer)
            .filter(|n| (1..=65535).contains(n))
            .ok_or("health debe ser un entero de 1 a 65535")? as u16,
        speed: fixed("speed", 60.)?,
        jump_height: fixed("jump_height", 56.)? as u16,
        detection_radius: fixed("detection_radius", 512.)?,
        flee_radius: fixed("flee_radius", 512.)?,
        can_swim: boolean("can_swim")?,
        keep_simulation_active: boolean("keep_simulation_active")?,
    };
    if species.flee_radius >= species.detection_radius {
        return Err("flee_radius debe ser menor que detection_radius".into());
    }
    let behavior = match t.get("behavior").map(Item::as_str) {
        None | Some(Some("none")) => None,
        Some(Some(key)) => Some(
            behaviors
                .get(key)
                .ok_or_else(|| format!("behavior desconocido {key}"))?
                .clone(),
        ),
        Some(None) => return Err("behavior debe ser texto".into()),
    };
    let model = match t.get("model").map(Item::as_str) {
        None | Some(Some("rabbit")) => AnimalModel::Rabbit,
        Some(Some("wolf")) => AnimalModel::Wolf,
        Some(Some("lynx")) => AnimalModel::Lynx,
        _ => return Err("Modelo de animal desconocido".into()),
    };
    let hunt = match t.get("hunt").map(Item::as_str) {
        None => None,
        Some(Some("pursuit")) => Some(Hunt::Pursuit),
        Some(Some("ambush")) => Some(Hunt::Ambush),
        _ => return Err("Método de caza desconocido".into()),
    };
    let habitat = match t.get("habitat").map(Item::as_str) {
        None => None,
        Some(Some("deciduous_forest")) => Some(BiomeId::DeciduousForest),
        Some(Some("taiga")) => Some(BiomeId::Taiga),
        Some(Some("meadow")) => Some(BiomeId::Meadow),
        _ => return Err("Hábitat desconocido".into()),
    };
    let simulation_radius = match t.get("simulation_radius") {
        None => DEFAULT_SIMULATION_RADIUS,
        Some(item) => item
            .as_integer()
            .and_then(|v| u32::try_from(v).ok())
            .filter(|n| (1..=512).contains(n))
            .ok_or("simulation_radius debe ser un entero entre 1 y 512")?,
    };
    let simulation_budget = match t.get("simulation_budget") {
        None => DEFAULT_SIMULATION_BUDGET,
        Some(item) => item
            .as_integer()
            .and_then(|v| usize::try_from(v).ok())
            .filter(|n| (1..=32).contains(n))
            .ok_or("simulation_budget debe ser un entero entre 1 y 32")?,
    };
    Ok(Profile {
        model,
        hunt,
        habitat,
        name: name.to_owned(),
        species,
        behavior,
        population: t.get("population").map(population).transpose()?,
        simulation_radius,
        simulation_budget,
    })
}

fn compile(t: &Table) -> Result<Behavior, String> {
    known(t, &["initial", "states", "transitions"])?;
    let entries = t
        .get("states")
        .and_then(Item::as_table_like)
        .ok_or("Falta states")?;
    if !(1..=32).contains(&entries.len()) {
        return Err("Se admiten de 1 a 32 estados".into());
    }
    let mut states = Vec::new();
    let mut actions = Vec::new();
    for (key, item) in entries.iter() {
        if !name_valid(key) {
            return Err(format!("Estado inválido {key}"));
        }
        states.push(key.to_owned());
        actions.push(match item.as_str() {
            Some("Idle") => Intent::Idle,
            Some("Wander") => Intent::Wander,
            Some("Patrol") => Intent::Patrol,
            Some("Sniff") => Intent::Sniff,
            Some("MoveTo") => Intent::MoveTo,
            Some("Eat") => Intent::Eat,
            Some("Follow") => Intent::Follow,
            Some("Flee") => Intent::Flee,
            _ => return Err(format!("Acción inválida en {key}")),
        });
    }
    let index = |name: &str| {
        states
            .iter()
            .position(|s| s == name)
            .ok_or_else(|| format!("Estado desconocido {name}"))
    };
    let initial = index(
        t.get("initial")
            .and_then(Item::as_str)
            .ok_or("Falta initial")?,
    )?;
    let rows = t
        .get("transitions")
        .and_then(Item::as_array)
        .ok_or("Falta la lista transitions")?;
    if rows.len() > 64 {
        return Err("Máximo 64 transiciones".into());
    }
    let mut rules = Vec::new();
    for row in rows {
        let r = row.as_inline_table().ok_or("Transición inválida")?;
        if r.iter()
            .any(|(k, _)| !matches!(k, "from" | "to" | "when" | "value"))
        {
            return Err("Campo desconocido en transición".into());
        }
        let text = |key: &str| {
            r.get(key)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("Falta {key}"))
        };
        let from = match text("from")? {
            "*" => None,
            s => Some(index(s)?),
        };
        let to = index(text("to")?)?;
        let value = r.get("value").and_then(Value::as_integer);
        let condition = text("when")?;
        if r.contains_key("value") && !matches!(condition, "hungry" | "elapsed") {
            return Err(format!("{condition} no acepta value"));
        }
        let when = match condition {
            "danger" => Condition::Danger,
            "safe" => Condition::Safe,
            "player_visible" => Condition::PlayerVisible,
            "player_lost" => Condition::PlayerLost,
            "food_here" => Condition::FoodHere,
            "food_gone" => Condition::FoodGone,
            "fed" => Condition::Fed,
            "in_water" => Condition::InWater,
            "hungry" => Condition::Hungry(
                value
                    .filter(|v| (1..=100).contains(v))
                    .ok_or("hambre de 1 a 100")? as u8,
            ),
            "elapsed" => Condition::Elapsed(
                value
                    .filter(|v| (1..=i64::from(u32::MAX)).contains(v))
                    .ok_or("duración en ticks inválida")? as u32,
            ),
            _ => return Err(format!("Condición desconocida {condition}")),
        };
        rules.push(Transition { from, when, to });
    }
    let machine = Machine::new(initial, actions, rules).ok_or("Estados inválidos")?;
    Ok(Behavior { states, machine })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perfiles_editables_sin_recopilar_y_sin_maquina_obligatoria() {
        let source = BUILTIN
            .replace("entity.rabbit", "entity.mod_orejas")
            .replace("speed = 4.0", "speed = 3.25")
            .replace("behavior = \"none\"", "")
            .replace(
                "when = \"hungry\", value = 30",
                "when = \"elapsed\", value = 12",
            );
        let profiles = parse(&source).unwrap();
        assert!(profiles["manual"].behavior.is_none());
        let rabbit = &profiles["mod_orejas"];
        assert_eq!(rabbit.species.speed, 832);
        assert_eq!(rabbit.species.jump_height, 192);
        let brain = rabbit.behavior.as_ref().unwrap();
        let mut mind = brain.machine.start();
        for _ in 0..12 {
            assert_eq!(
                brain
                    .machine
                    .decide(&mut mind, &rabbit.species, Default::default(), 0),
                Intent::Idle
            );
        }
        assert_eq!(
            brain
                .machine
                .decide(&mut mind, &rabbit.species, Default::default(), 0),
            Intent::MoveTo
        );
    }

    #[test]
    fn datos_invalidos_se_rechazan_al_cargar() {
        for (old, new) in [
            ("speed = 4.0", "speed = nan"),
            ("health = 10", "health = -1"),
            ("jump_height = 0.75", "jump_height = 57"),
            ("flee_radius = 8", "flee_radius = 12"),
            ("can_swim = true", "can_swim = 1"),
            ("herbivore\"", "desconocido\""),
            ("to = \"comer\"", "to = \"ausente\""),
            ("when = \"safe\"", "when = \"typo\""),
            ("value = 30", "value = 101"),
            ("MoveTo", "mover"),
            ("speed = 4.0", "speed = 4.0\nextra = 0"),
            ("health = 16", "health = 16\nhealth = 15"),
        ] {
            assert!(
                parse(&BUILTIN.replacen(old, new, 1)).is_err(),
                "{old} -> {new}"
            );
        }
    }

    #[test]
    fn radio_y_presupuesto_de_simulacion_usan_defectos_y_limites_validos() {
        let defaults = parse(BUILTIN).expect("perfiles predeterminados válidos");
        for profile in defaults.values() {
            assert_eq!(profile.simulation_radius, 64, "{}", profile.name);
            assert_eq!(profile.simulation_budget, 8, "{}", profile.name);
        }

        let source = BUILTIN
            .replacen(
                "behavior = \"herbivore\"",
                "behavior = \"herbivore\"\nsimulation_radius = 1\nsimulation_budget = 1",
                1,
            )
            .replacen(
                "behavior = \"companion\"",
                "behavior = \"companion\"\nsimulation_radius = 512\nsimulation_budget = 32",
                1,
            )
            .replacen(
                "behavior = \"none\"",
                "behavior = \"none\"\nsimulation_radius = 128",
                1,
            )
            .replacen(
                "behavior = \"pack\"",
                "behavior = \"pack\"\nsimulation_budget = 4",
                1,
            );
        let profiles = parse(&source).expect("valores límite y parciales válidos");
        assert_eq!(profiles["rabbit"].simulation_radius, 1);
        assert_eq!(profiles["rabbit"].simulation_budget, 1);
        assert_eq!(profiles["companion"].simulation_radius, 512);
        assert_eq!(profiles["companion"].simulation_budget, 32);
        assert_eq!(profiles["manual"].simulation_radius, 128);
        assert_eq!(profiles["manual"].simulation_budget, 8);
        assert_eq!(profiles["wolf"].simulation_radius, 64);
        assert_eq!(profiles["wolf"].simulation_budget, 4);
    }

    #[test]
    fn radio_y_presupuesto_de_simulacion_invalidos_se_rechazan() {
        for invalid in [
            "simulation_radius = 0",
            "simulation_radius = -1",
            "simulation_radius = 513",
            "simulation_radius = 64.0",
            "simulation_radius = \"64\"",
            "simulation_radius = true",
            "simulation_budget = 0",
            "simulation_budget = -1",
            "simulation_budget = 33",
            "simulation_budget = 8.0",
            "simulation_budget = \"8\"",
            "simulation_budget = false",
        ] {
            let source = BUILTIN.replacen(
                "keep_simulation_active = false",
                &format!("keep_simulation_active = false\n{invalid}"),
                1,
            );
            assert!(parse(&source).is_err(), "{invalid}");
        }
    }
}
