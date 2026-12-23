//! Catálogo extensible de perfiles de procesado para máquinas (`F11.8-9`).
//!
//! Lee archivos `.toml` desde un directorio en orden determinista, valida sus materiales contra el
//! inventario real del juego y comprueba los límites numéricos y las invariantes de [`Recipe`]
//! antes de exponer perfiles inmutables al taller.

use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::inventory::Item as InventoryItem;
use toml_edit::{Document, Item as TomlItem, Table};
use vx_core::sim::machines::{factory::Recipe, Kind};
use vx_core::BlockId;

/// Identificador reservado para el molino base integrado en la fábrica.
const RESERVED_ID: &str = "molino";

/// Número máximo de perfiles `.toml` admitidos en un directorio de catálogo.
const MAX_PROFILES: usize = 128;

/// Tamaño máximo permitido por archivo `.toml` de máquina (64 KiB).
const MAX_FILE_BYTES: u64 = 64 * 1024;

/// Longitud máxima en bytes ASCII del identificador de perfil.
const MAX_ID_LEN: usize = 32;

/// Longitud máxima en caracteres del nombre visible en español.
const MAX_NAME_LEN: usize = 48;

/// Capacidad máxima de depósito admitida por [`Recipe::validate`].
const MAX_CAPACITY: u16 = 16_384;

/// Velocidad de animación por defecto (100 %).
const DEFAULT_SPEED: u16 = 100;

/// Velocidad máxima de animación admitida (400 %).
const MAX_SPEED: u16 = 400;

/// Perfil validado de una máquina procesadora aplicable a un molino por identificador.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Profile {
    /// Identificador ASCII estable (`a-z`, `0-9`, `_`) usado en comandos y guardado.
    pub id: String,
    /// Nombre legible seguro en español para HUD y consola.
    pub name: String,
    /// Receta analítica validada del procesador.
    pub recipe: Recipe,
    /// Modelo visual existente del procesador (`molino`, `engranaje` o `taladro`).
    pub model: Kind,
    /// Velocidad de animación en porcentaje (`0..=400`, `100` por defecto).
    pub speed: u16,
}

/// Catálogo inmutable de perfiles de procesado cargados desde archivos `.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Catalog {
    profiles: BTreeMap<String, Profile>,
}

impl Catalog {
    /// Carga y valida todos los archivos `.toml` de `dir` en orden determinista.
    ///
    /// Si `dir` no existe, devuelve un catálogo vacío. Los archivos que no terminan en `.toml` y
    /// los subdirectorios se ignoran.
    ///
    /// # Errors
    ///
    /// Devuelve error en español si el directorio no puede leerse, si supera [`MAX_PROFILES`]
    /// archivos `.toml`, si algún archivo excede [`MAX_FILE_BYTES`] bytes, si el TOML tiene
    /// sintaxis o esquema inválidos, si usa el identificador reservado `molino`, si algún material
    /// o límite incumple las validaciones o si dos archivos repiten el mismo identificador.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => {
                return Err(format!(
                    "no se pudo abrir el directorio de máquinas '{}': {err}",
                    dir.display()
                ));
            }
        };

        let mut files: Vec<(OsString, PathBuf)> = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| {
                format!(
                    "no se pudo recorrer el directorio de máquinas '{}': {err}",
                    dir.display()
                )
            })?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|err| format!("no se pudo inspeccionar '{}': {err}", path.display()))?;
            if file_type.is_dir() || (file_type.is_symlink() && path.is_dir()) {
                continue;
            }
            if path.extension().and_then(OsStr::to_str) != Some("toml") {
                continue;
            }
            if files.len() >= MAX_PROFILES {
                return Err(format!(
                    "demasiados archivos de máquinas en '{}' (máximo {MAX_PROFILES})",
                    dir.display()
                ));
            }
            files.push((entry.file_name(), path));
        }

        files.sort_by(|(name_a, _), (name_b, _)| name_a.cmp(name_b));

        let mut profiles = BTreeMap::new();
        for (file_name, path) in files {
            let label = file_name.to_string_lossy();
            let source = read_bounded_file(&path, &label)?;
            let profile = parse_profile(&source).map_err(|err| format!("{label}: {err}"))?;
            match profiles.entry(profile.id.clone()) {
                Entry::Vacant(slot) => {
                    slot.insert(profile);
                }
                Entry::Occupied(entry) => {
                    return Err(format!(
                        "{label}: identificador duplicado '{}'",
                        entry.key()
                    ));
                }
            }
        }

        Ok(Self { profiles })
    }

    /// Busca un perfil por su identificador.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Profile> {
        self.profiles.get(id)
    }

    /// Recorre los perfiles cargados en orden determinista por identificador.
    pub fn iter(&self) -> impl Iterator<Item = &Profile> {
        self.profiles.values()
    }
}

fn read_bounded_file(path: &Path, label: &str) -> Result<String, String> {
    let file =
        File::open(path).map_err(|err| format!("{label}: no se pudo abrir el archivo: {err}"))?;
    let mut source = String::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut source)
        .map_err(|err| format!("{label}: no se pudo leer el archivo: {err}"))?;
    if source.len() as u64 > MAX_FILE_BYTES {
        return Err(format!(
            "{label}: supera el tamaño máximo permitido de {MAX_FILE_BYTES} bytes"
        ));
    }
    Ok(source)
}

fn parse_profile(source: &str) -> Result<Profile, String> {
    let doc = Document::parse(source).map_err(|err| format!("TOML inválido: {err}"))?;
    let root = doc.as_table();
    check_known_keys(
        root,
        "raíz",
        &[
            "machine",
            "energy",
            "inventory",
            "production",
            "animation",
            "simulation",
        ],
    )?;

    let machine = required_table(root, "machine")?;
    check_known_keys(machine, "machine", &["id", "name", "model"])?;
    let id = parse_id(required_str(machine, "machine", "id")?)?;
    let name = parse_name(required_str(machine, "machine", "name")?)?;
    let model = parse_model(required_str(machine, "machine", "model")?)?;

    let energy_table = required_table(root, "energy")?;
    check_known_keys(energy_table, "energy", &["consumption"])?;
    let energy = required_u16_range(energy_table, "energy", "consumption", 1, MAX_CAPACITY)?;

    let inventory_table = required_table(root, "inventory")?;
    check_known_keys(inventory_table, "inventory", &["capacity"])?;
    let capacity = required_u16_range(inventory_table, "inventory", "capacity", 1, MAX_CAPACITY)?;

    let production = required_table(root, "production")?;
    check_known_keys(
        production,
        "production",
        &[
            "input",
            "input_amount",
            "output",
            "output_amount",
            "duration_ticks",
        ],
    )?;
    let input = parse_block_material(
        required_str(production, "production", "input")?,
        "production.input",
    )?;
    let input_amount =
        required_u16_range(production, "production", "input_amount", 1, MAX_CAPACITY)?;
    let output = parse_block_material(
        required_str(production, "production", "output")?,
        "production.output",
    )?;
    let output_amount =
        required_u16_range(production, "production", "output_amount", 1, MAX_CAPACITY)?;
    let duration_ticks =
        required_u16_range(production, "production", "duration_ticks", 1, u16::MAX)?;

    let speed = match optional_table(root, "animation")? {
        Some(animation) => {
            check_known_keys(animation, "animation", &["speed"])?;
            match animation.get("speed") {
                Some(item) => parse_u16_range(item, "animation.speed", 0, MAX_SPEED)?,
                None => DEFAULT_SPEED,
            }
        }
        None => DEFAULT_SPEED,
    };

    if let Some(simulation) = optional_table(root, "simulation")? {
        check_known_keys(simulation, "simulation", &["mode"])?;
        if let Some(item) = simulation.get("mode") {
            let mode = item
                .as_str()
                .ok_or_else(|| "simulation.mode debe ser texto".to_owned())?;
            if mode != "analytical" {
                return Err(format!(
                    "simulation.mode '{mode}' no admitido (solo se permite 'analytical')"
                ));
            }
        }
    }

    if energy > capacity {
        return Err(format!(
            "energy.consumption ({energy}) no puede superar inventory.capacity ({capacity})"
        ));
    }
    if input_amount > capacity {
        return Err(format!(
            "production.input_amount ({input_amount}) no puede superar inventory.capacity ({capacity})"
        ));
    }
    if output_amount > capacity {
        return Err(format!(
            "production.output_amount ({output_amount}) no puede superar inventory.capacity ({capacity})"
        ));
    }

    let recipe = Recipe {
        input,
        output,
        input_amount,
        output_amount,
        energy,
        duration_ticks,
        capacity,
    };
    recipe
        .validate()
        .map_err(|err| format!("receta inválida: {err}"))?;

    Ok(Profile {
        id,
        name,
        recipe,
        model,
        speed,
    })
}

fn check_known_keys(table: &Table, section: &str, allowed: &[&str]) -> Result<(), String> {
    if let Some((key, _)) = table.iter().find(|(key, _)| !allowed.contains(key)) {
        return Err(format!("clave desconocida '{key}' en {section}"));
    }
    Ok(())
}

fn required_table<'a>(root: &'a Table, name: &str) -> Result<&'a Table, String> {
    match root.get(name) {
        Some(item) => item
            .as_table()
            .ok_or_else(|| format!("la sección [{name}] debe ser una tabla")),
        None => Err(format!("falta la sección [{name}]")),
    }
}

fn optional_table<'a>(root: &'a Table, name: &str) -> Result<Option<&'a Table>, String> {
    match root.get(name) {
        Some(item) => item
            .as_table()
            .map(Some)
            .ok_or_else(|| format!("la sección [{name}] debe ser una tabla")),
        None => Ok(None),
    }
}

fn required_str<'a>(table: &'a Table, section: &str, key: &str) -> Result<&'a str, String> {
    match table.get(key) {
        Some(item) => item
            .as_str()
            .ok_or_else(|| format!("{section}.{key} debe ser texto")),
        None => Err(format!("falta la clave {section}.{key}")),
    }
}

fn required_u16_range(
    table: &Table,
    section: &str,
    key: &str,
    min: u16,
    max: u16,
) -> Result<u16, String> {
    let field = format!("{section}.{key}");
    let item = table
        .get(key)
        .ok_or_else(|| format!("falta la clave {field}"))?;
    parse_u16_range(item, &field, min, max)
}

fn parse_u16_range(item: &TomlItem, field: &str, min: u16, max: u16) -> Result<u16, String> {
    let raw = item
        .as_integer()
        .ok_or_else(|| format!("{field} debe ser un entero entre {min} y {max}"))?;
    u16::try_from(raw)
        .ok()
        .filter(|value| (min..=max).contains(value))
        .ok_or_else(|| format!("{field} debe ser un entero entre {min} y {max}"))
}

fn parse_id(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.len() > MAX_ID_LEN {
        return Err(format!(
            "machine.id debe tener entre 1 y {MAX_ID_LEN} caracteres ASCII"
        ));
    }
    if !raw
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err(format!(
            "machine.id '{raw}' solo admite minúsculas ASCII, dígitos y '_'"
        ));
    }
    if raw == RESERVED_ID {
        return Err(format!(
            "machine.id no puede usar el identificador reservado '{RESERVED_ID}'"
        ));
    }
    Ok(raw.to_owned())
}

fn parse_name(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.trim() != raw {
        return Err("machine.name no puede estar vacío ni tener espacios al borde".to_owned());
    }
    let char_count = raw.chars().count();
    if char_count > MAX_NAME_LEN {
        return Err(format!(
            "machine.name supera el máximo de {MAX_NAME_LEN} caracteres"
        ));
    }
    if !raw.chars().all(is_safe_spanish_name_char) {
        return Err(format!(
            "machine.name '{raw}' contiene caracteres no permitidos"
        ));
    }
    Ok(raw.to_owned())
}

const fn is_safe_spanish_name_char(ch: char) -> bool {
    matches!(
        ch,
        'a'..='z'
            | 'A'..='Z'
            | '0'..='9'
            | 'á'
            | 'é'
            | 'í'
            | 'ó'
            | 'ú'
            | 'ü'
            | 'ñ'
            | 'Á'
            | 'É'
            | 'Í'
            | 'Ó'
            | 'Ú'
            | 'Ü'
            | 'Ñ'
            | ' '
            | '-'
            | '.'
            | '('
            | ')'
    )
}

fn parse_model(raw: &str) -> Result<Kind, String> {
    match raw {
        "molino" => Ok(Kind::Mill),
        "engranaje" => Ok(Kind::Gear),
        "taladro" => Ok(Kind::Drill),
        _ => Err(format!(
            "machine.model '{raw}' no es un procesador válido (usa 'molino', 'engranaje' o 'taladro')"
        )),
    }
}

fn parse_block_material(raw: &str, field: &str) -> Result<BlockId, String> {
    let item = InventoryItem::parse(raw)
        .map_err(|err| format!("{field} '{raw}' no es un material válido: {err}"))?;
    item.as_block()
        .ok_or_else(|| format!("{field} '{raw}' debe ser un bloque colocable, no una herramienta"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    const VALID_TOML: &str = r#"
[machine]
id = "trituradora"
name = "Trituradora"
model = "molino"

[energy]
consumption = 2

[inventory]
capacity = 4096

[production]
input = "piedra"
input_amount = 1
output = "grava"
output_amount = 2
duration_ticks = 100

[animation]
speed = 100

[simulation]
mode = "analytical"
"#;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let seq = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "vx_game_catalog_{tag}_{}_{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("crear directorio temporal");
            Self { path }
        }

        fn write(&self, file_name: &str, content: &str) {
            fs::write(self.path.join(file_name), content).expect("escribir archivo temporal");
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn default_and_missing_or_empty_dir_produce_empty_catalog() {
        let empty = Catalog::default();
        assert_eq!(empty.get("trituradora"), None);
        assert_eq!(empty.iter().count(), 0);

        let missing = std::env::temp_dir().join(format!(
            "vx_game_catalog_inexistente_{}",
            std::process::id()
        ));
        let loaded = Catalog::load(&missing).expect("directorio ausente devuelve catálogo vacío");
        assert_eq!(loaded, Catalog::default());

        let dir = TempDir::new("vacio");
        dir.write("notas.txt", "no es un perfil toml");
        fs::create_dir(dir.path.join("subcarpeta.toml")).expect("crear subdirectorio");
        let loaded = Catalog::load(&dir.path).expect("ignora ficheros no toml y carpetas");
        assert_eq!(loaded.iter().count(), 0);
    }

    #[test]
    fn loads_repo_trituradora_example() {
        let assets_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("assets")
            .join("maquinas");
        let catalog = Catalog::load(&assets_dir).expect("el ejemplo oficial debe cargar");
        let profile = catalog
            .get("trituradora")
            .expect("trituradora presente en el catálogo");
        assert_eq!(profile.id, "trituradora");
        assert_eq!(profile.name, "Trituradora");
        assert_eq!(profile.model, Kind::Mill);
        assert_eq!(profile.speed, 100);
        assert_eq!(
            profile.recipe,
            Recipe {
                input: vx_core::STONE,
                output: vx_core::GRAVEL,
                input_amount: 1,
                output_amount: 2,
                energy: 2,
                duration_ticks: 100,
                capacity: 4096,
            }
        );
    }

    #[test]
    fn loads_multiple_valid_profiles_with_defaults_models_and_deterministic_order() {
        let dir = TempDir::new("validos");
        dir.write(
            "z_prensa.toml",
            r#"
[machine]
id = "prensa_1"
name = "Prensa hidráulica (ñ)"
model = "engranaje"

[energy]
consumption = 1

[inventory]
capacity = 16384

[production]
input = "arena"
input_amount = 4
output = "arenisca"
output_amount = 1
duration_ticks = 65535
"#,
        );
        dir.write(
            "a_perforadora.toml",
            r#"
[machine]
id = "alfa_taladro"
name = "Perforadora rápida - v2."
model = "taladro"

[energy]
consumption = 4

[inventory]
capacity = 64

[production]
input = "tronco"
input_amount = 1
output = "tablones"
output_amount = 4
duration_ticks = 20

[animation]
speed = 400
"#,
        );
        dir.write(
            "m_estatica.toml",
            r#"
[machine]
id = "molino_lento"
name = "Molino lento"
model = "molino"

[energy]
consumption = 1

[inventory]
capacity = 1

[production]
input = "roca"
input_amount = 1
output = "mineral_oro"
output_amount = 1
duration_ticks = 1

[animation]
speed = 0

[simulation]
mode = "analytical"
"#,
        );

        let catalog = Catalog::load(&dir.path).expect("perfiles válidos");
        let ids: Vec<&str> = catalog.iter().map(|profile| profile.id.as_str()).collect();
        assert_eq!(ids, vec!["alfa_taladro", "molino_lento", "prensa_1"]);

        let prensa = catalog.get("prensa_1").expect("prensa_1 cargada");
        assert_eq!(prensa.model, Kind::Gear);
        assert_eq!(prensa.speed, DEFAULT_SPEED);
        assert_eq!(prensa.recipe.input, vx_core::SAND);
        assert_eq!(prensa.recipe.output, vx_core::SANDSTONE);

        let taladro = catalog.get("alfa_taladro").expect("alfa_taladro cargado");
        assert_eq!(taladro.model, Kind::Drill);
        assert_eq!(taladro.speed, 400);
        assert_eq!(taladro.recipe.output, crate::inventory::PLANKS);

        let lento = catalog.get("molino_lento").expect("molino_lento cargado");
        assert_eq!(lento.model, Kind::Mill);
        assert_eq!(lento.speed, 0);
        assert_eq!(lento.recipe.output, vx_core::GOLD_ORE);
    }

    #[test]
    fn rejects_reserved_invalid_ids_names_and_models() {
        let long_id = "a".repeat(MAX_ID_LEN + 1);
        let long_name = "Á".repeat(MAX_NAME_LEN + 1);

        let cases = [
            ("id = \"trituradora\"", "id = \"molino\""),
            ("id = \"trituradora\"", "id = \"\""),
            ("id = \"trituradora\"", "id = \"Trituradora\""),
            ("id = \"trituradora\"", "id = \"mi-maquina\""),
            ("id = \"trituradora\"", "id = \"cañon\""),
            ("id = \"trituradora\"", "id = \"con espacio\""),
            ("id = \"trituradora\"", "id = 123"),
            ("name = \"Trituradora\"", "name = \"\""),
            ("name = \"Trituradora\"", "name = \"   \""),
            ("name = \"Trituradora\"", "name = \" Trituradora\""),
            ("name = \"Trituradora\"", "name = \"Mala|barra\""),
            ("name = \"Trituradora\"", "name = \"Mala;punto\""),
            ("name = \"Trituradora\"", "name = \"Mala\\nlinea\""),
            ("name = \"Trituradora\"", "name = \"<script>\""),
            ("model = \"molino\"", "model = \"motor\""),
            ("model = \"molino\"", "model = \"cinta\""),
            ("model = \"molino\"", "model = \"cofre\""),
            ("model = \"molino\"", "model = \"desconocido\""),
            ("model = \"molino\"", "model = 1"),
        ];

        for (old, new) in cases {
            let source = VALID_TOML.replacen(old, new, 1);
            assert!(parse_profile(&source).is_err(), "{old} -> {new}");
        }

        let too_long_id =
            VALID_TOML.replacen("id = \"trituradora\"", &format!("id = \"{long_id}\""), 1);
        assert!(parse_profile(&too_long_id).is_err());

        let too_long_name = VALID_TOML.replacen(
            "name = \"Trituradora\"",
            &format!("name = \"{long_name}\""),
            1,
        );
        assert!(parse_profile(&too_long_name).is_err());
    }

    #[test]
    fn rejects_invalid_materials_numbers_modes_and_unknown_keys() {
        let cases = [
            ("input = \"piedra\"", "input = \"aire\""),
            ("input = \"piedra\"", "input = \"agua\""),
            ("input = \"piedra\"", "input = \"hierba_alta\""),
            ("input = \"piedra\"", "input = \"cincel\""),
            ("input = \"piedra\"", "input = \"material_inexistente\""),
            ("output = \"grava\"", "output = \"cincel\""),
            ("output = \"grava\"", "output = \"agua\""),
            ("consumption = 2", "consumption = 0"),
            ("consumption = 2", "consumption = -1"),
            ("consumption = 2", "consumption = 4097"),
            ("consumption = 2", "consumption = 2.0"),
            ("capacity = 4096", "capacity = 0"),
            ("capacity = 4096", "capacity = -10"),
            ("capacity = 4096", "capacity = 16385"),
            ("input_amount = 1", "input_amount = 0"),
            ("input_amount = 1", "input_amount = 4097"),
            ("output_amount = 2", "output_amount = 0"),
            ("output_amount = 2", "output_amount = 4097"),
            ("duration_ticks = 100", "duration_ticks = 0"),
            ("duration_ticks = 100", "duration_ticks = -5"),
            ("duration_ticks = 100", "duration_ticks = 65536"),
            ("speed = 100", "speed = -1"),
            ("speed = 100", "speed = 401"),
            ("speed = 100", "speed = 100.5"),
            ("speed = 100", "speed = \"100\""),
            ("mode = \"analytical\"", "mode = \"realtime\""),
            ("mode = \"analytical\"", "mode = \"\""),
            ("mode = \"analytical\"", "mode = 1"),
            ("model = \"molino\"", "model = \"molino\"\nextra = 1"),
            ("consumption = 2", "consumption = 2\nextra = 1"),
            ("capacity = 4096", "capacity = 4096\nextra = 1"),
            ("duration_ticks = 100", "duration_ticks = 100\nextra = 1"),
            ("speed = 100", "speed = 100\nextra = 1"),
            ("mode = \"analytical\"", "mode = \"analytical\"\nextra = 1"),
            ("[simulation]", "[desconocida]\nclave = 1\n\n[simulation]"),
            ("[machine]\n", ""),
            ("[energy]\nconsumption = 2\n", ""),
            ("[inventory]\ncapacity = 4096\n", ""),
            ("[production]\n", ""),
            ("consumption = 2", "consumption = 2\nconsumption = 3"),
        ];

        for (old, new) in cases {
            let source = VALID_TOML.replacen(old, new, 1);
            assert!(parse_profile(&source).is_err(), "{old} -> {new}");
        }

        assert!(parse_profile("[machine\nid = \"roto\"").is_err());
    }

    #[test]
    fn rejects_duplicate_ids_oversized_files_and_too_many_profiles() {
        let dup_dir = TempDir::new("duplicados");
        dup_dir.write("a.toml", VALID_TOML);
        dup_dir.write(
            "b.toml",
            &VALID_TOML.replace("Trituradora", "Trituradora 2"),
        );
        let err = Catalog::load(&dup_dir.path).expect_err("ids duplicados deben fallar");
        assert!(err.contains("duplicado"), "error inesperado: {err}");
        assert!(
            err.contains("b.toml"),
            "debe reportar b.toml en orden determinista: {err}"
        );

        let big_dir = TempDir::new("grande");
        let oversized = format!("{VALID_TOML}\n# {}\n", "x".repeat(MAX_FILE_BYTES as usize));
        big_dir.write("enorme.toml", &oversized);
        assert!(Catalog::load(&big_dir.path).is_err());

        let many_dir = TempDir::new("demasiados");
        for idx in 0..=MAX_PROFILES {
            let content = VALID_TOML
                .replace("trituradora", &format!("maq_{idx}"))
                .replace("Trituradora", &format!("Maquina {idx}"));
            many_dir.write(&format!("m_{idx:03}.toml"), &content);
        }
        assert!(Catalog::load(&many_dir.path).is_err());
    }
}
