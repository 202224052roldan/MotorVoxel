//! Mundos guardados en la carpeta `mundos/`.
//!
//! Cada mundo es una carpeta `mundos/<carpeta>/` con:
//!
//! - `mundo.txt`: metadatos de la partida en el mismo formato `clave = valor` de
//!   `ajustes.txt` (nombre visible, semilla, tipo, ríos, versión del formato y fecha de
//!   creación en UTC).
//! - La partida que hoy escribe `--save-dir` dentro de esa misma carpeta, y su
//!   `ajustes.txt` si el jugador los cambia dentro del mundo.
//!
//! El módulo es lógica pura de archivos: no conoce la GPU, ni la ventana, ni el menú. Todo
//! se prueba con el sistema de archivos y con tests sin ventana. No hay rutas absolutas: el
//! llamante decide la raíz (el juego usa `mundos/` en el directorio de trabajo) y aquí todo
//! se compone con [`std::path`].
//!
//! ## Reglas que no se pueden relajar
//!
//! - **La carpeta sale del nombre visible saneado**: solo letras ASCII (las tildes y la ñ se
//!   transliteran), números y guion. Nada de `.`, `..`, separadores ni nombres reservados
//!   de Windows. Si el nombre no deja nada, la carpeta se llama `mundo`.
//! - **Borrar solo borra dentro de `mundos/`**: se canonicaliza la raíz y la carpeta y se
//!   comprueba que la segunda cuelga de la primera. Un enlace o una ruta `..` fuera de la
//!   carpeta se rechazan.
//! - **La lista es estable**: se ordena por nombre visible (sin distinguir mayúsculas) y, a
//!   igualdad, por carpeta. Una carpeta sin `mundo.txt` o con el archivo corrupto se ignora
//!   con un aviso: un mundo roto no puede impedir jugar a los demás.

use std::io;
use std::path::{Path, PathBuf};

use vx_core::gen::hydro::network::terrain_id;
use vx_core::gen::WorldKind;
use vx_core::save::store::{read_world_key, StoreError};
use vx_core::save::SaveError;
use vx_core::world::{WorldKey, WorldSpec};

/// Carpeta de los mundos, relativa al directorio de trabajo.
pub const DIR_NAME: &str = "mundos";
/// Archivo de metadatos dentro de la carpeta de cada mundo.
pub const META_NAME: &str = "mundo.txt";
/// Versión del formato de `mundo.txt` que escribe esta versión del juego.
pub const FORMAT_VERSION: u32 = 1;
/// Longitud máxima del nombre visible, en caracteres.
pub const NAME_MAX: usize = 40;

/// Tipo de mundo: los dos mundos verticales del juego.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldType {
    /// Paisaje vertical con 20 biomas (el de serie, `WorldKind::VerticalScenic`).
    Landscape,
    /// Mundo vertical clásico de 14 biomas (`WorldKind::VerticalBiomes`, `--vertical-classic`).
    Classic,
}

impl WorldType {
    /// Los dos tipos, en el orden del selector.
    pub const ALL: [Self; 2] = [Self::Landscape, Self::Classic];

    /// Clave que se escribe en `mundo.txt`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Landscape => "paisaje",
            Self::Classic => "clasico",
        }
    }

    /// Nombre para la interfaz.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Landscape => "Paisaje",
            Self::Classic => "Clásico",
        }
    }

    /// Una línea que explica el tipo en la pantalla de creación.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Landscape => "Paisaje: 20 biomas, costa y montañas.",
            Self::Classic => "Clásico: 14 biomas verticales.",
        }
    }

    /// Tipo de mundo del motor que genera este tipo.
    pub const fn engine_kind(self) -> WorldKind {
        match self {
            Self::Landscape => WorldKind::VerticalScenic,
            Self::Classic => WorldKind::VerticalBiomes,
        }
    }

    /// Tipo de mundo del menú correspondiente a un [`WorldKind`] del motor.
    pub const fn from_engine_kind(kind: WorldKind) -> Option<Self> {
        match kind {
            WorldKind::VerticalScenic => Some(Self::Landscape),
            WorldKind::VerticalBiomes => Some(Self::Classic),
            _ => None,
        }
    }

    /// Interpreta la clave de `mundo.txt` (tolera la tilde y los nombres del motor).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "paisaje" | "scenic" | "verticalscenic" | "vertical-scenic" => Some(Self::Landscape),
            "clasico" | "clásico" | "classic" | "verticalbiomes" | "vertical-biomes" => {
                Some(Self::Classic)
            }
            _ => None,
        }
    }

    /// Siguiente tipo del selector cíclico.
    pub fn next(self, delta: i32) -> Self {
        let index = Self::ALL.iter().position(|&kind| kind == self).unwrap_or(0);
        let len = Self::ALL.len() as i32;
        Self::ALL[(index as i32 + delta).rem_euclid(len) as usize]
    }
}

/// Modo de juego del mundo: se guarda en `mundo.txt` y no cambia durante la partida.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorldMode {
    /// Modo clásico: comportamiento previo, bloques finitos. Por defecto en mundos antiguos.
    #[default]
    Classic,
    /// Modo creativo: bloques ilimitados en la barra rápida.
    Creative,
}

impl WorldMode {
    /// Los dos modos, en el orden del selector.
    pub const ALL: [Self; 2] = [Self::Classic, Self::Creative];

    /// Clave que se escribe en `mundo.txt`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Classic => "clasico",
            Self::Creative => "creativo",
        }
    }

    /// Nombre para la interfaz.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Classic => "Clásico",
            Self::Creative => "Creativo",
        }
    }

    /// Una línea que explica el modo en la pantalla de creación y en la ficha del mundo.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Classic => "Modo clásico: bloques finitos.",
            Self::Creative => "Modo creativo: bloques ilimitados.",
        }
    }

    /// ¿El mundo usa el modo creativo?
    pub const fn is_creative(self) -> bool {
        matches!(self, Self::Creative)
    }

    /// Interpreta la clave `modo` de `mundo.txt` (tolera tilde y nombre en inglés).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "clasico" | "clásico" | "classic" => Some(Self::Classic),
            "creativo" | "creative" => Some(Self::Creative),
            _ => None,
        }
    }

    /// Siguiente modo del selector cíclico.
    pub fn next(self, delta: i32) -> Self {
        let index = Self::ALL.iter().position(|&mode| mode == self).unwrap_or(0);
        let len = Self::ALL.len() as i32;
        Self::ALL[(index as i32 + delta).rem_euclid(len) as usize]
    }
}

/// Metadatos de un mundo (`mundos/<carpeta>/mundo.txt`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldMeta {
    /// Nombre visible, el que se escribe y se ve en la lista.
    pub name: String,
    /// Semilla del mundo.
    pub seed: u32,
    /// Tipo de mundo.
    pub kind: WorldType,
    /// Los ríos forman parte de la clave del mundo.
    pub rivers: bool,
    /// Modo de juego guardado con el mundo (clásico por defecto en mundos antiguos).
    pub mode: WorldMode,
    /// Versión del formato con la que se escribió el archivo.
    pub format: u32,
    /// Fecha de creación en UTC (`AAAA-MM-DD HH:MM`), si el archivo la trae.
    pub created: Option<String>,
}

/// Un mundo de la lista: su carpeta y sus metadatos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Nombre de la carpeta dentro de `mundos/` (sin separadores).
    pub folder: String,
    /// Metadatos leídos de `mundo.txt`.
    pub meta: WorldMeta,
    /// ¿Se puede abrir con esta versión del juego? Lo decide [`check_compat`] al leer la
    /// lista, sin abrir la partida.
    pub compat: Compat,
}

impl Entry {
    /// Ruta de la partida: `mundos/<carpeta>`.
    pub fn path(&self, root: &Path) -> PathBuf {
        root.join(&self.folder)
    }

    /// Una línea para la lista: nombre, tipo, ríos y modo creativo cuando aplica.
    pub fn summary(&self) -> String {
        let base = format!(
            "{} · {} · {}",
            self.meta.name,
            self.meta.kind.label(),
            if self.meta.rivers {
                "con ríos"
            } else {
                "sin ríos"
            }
        );
        if self.meta.mode.is_creative() {
            format!("{base} · Creativo")
        } else {
            base
        }
    }
}

impl WorldMeta {
    /// Metadatos nuevos en modo clásico, con la fecha de ahora y el formato actual.
    pub fn new(name: impl Into<String>, seed: u32, kind: WorldType, rivers: bool) -> Self {
        Self {
            name: clean_name(&name.into()),
            seed,
            kind,
            rivers,
            mode: WorldMode::Classic,
            format: FORMAT_VERSION,
            created: Some(timestamp_utc(now_unix_secs())),
        }
    }

    /// Fija el modo de juego del mundo al construir los metadatos.
    pub fn with_mode(mut self, mode: WorldMode) -> Self {
        self.mode = mode;
        self
    }

    /// Texto de `mundo.txt`: cabecera de ayuda y una clave por línea en orden fijo.
    pub fn to_text(&self) -> String {
        let mut text = String::from(
            "# Mundo de Voxelcraft. Formato: clave = valor; las líneas con # se ignoran.\n\
             # tipo: paisaje | clasico. rios: si | no. modo: clasico | creativo.\n",
        );
        text.push_str(&format!("formato = {}\n", self.format));
        text.push_str(&format!("nombre = {}\n", self.name));
        text.push_str(&format!("semilla = {}\n", self.seed));
        text.push_str(&format!("tipo = {}\n", self.kind.key()));
        text.push_str(&format!(
            "rios = {}\n",
            if self.rivers { "si" } else { "no" }
        ));
        text.push_str(&format!("modo = {}\n", self.mode.key()));
        if let Some(created) = &self.created {
            text.push_str(&format!("creado = {created}\n"));
        }
        text
    }

    /// Interpreta `mundo.txt`. Tolera comentarios, líneas sin `=` y claves desconocidas
    /// (se ignoran). Faltan `nombre`, `semilla` o `tipo`, o `tipo` no se entiende, el
    /// archivo no vale como mundo. Si falta `modo`, se asume clásico.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut name: Option<String> = None;
        let mut seed: Option<u32> = None;
        let mut kind: Option<WorldType> = None;
        let mut rivers = false;
        let mut mode = WorldMode::Classic;
        let mut format = FORMAT_VERSION;
        let mut created = None;
        for raw in text.lines() {
            let line = raw.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                // Una línea sin '=' no es metadato: se ignora como una clave rara.
                continue;
            };
            let key = key.trim().to_lowercase();
            let value = value.trim();
            match key.as_str() {
                "formato" => {
                    format = value
                        .parse::<u32>()
                        .map_err(|_| format!("formato inválido: {value}"))?;
                }
                "nombre" => {
                    let cleaned = clean_name(value);
                    if !cleaned.is_empty() {
                        name = Some(cleaned);
                    }
                }
                "semilla" => {
                    if let Ok(parsed) = value.parse::<u32>() {
                        seed = Some(parsed);
                    }
                }
                "tipo" => {
                    if let Some(parsed) = WorldType::parse(value) {
                        kind = Some(parsed);
                    }
                }
                "rios" => {
                    rivers = crate::settings::parse_switch(value)
                        .ok_or_else(|| format!("rios debe ser si o no: {value}"))?;
                }
                "modo" => {
                    mode = WorldMode::parse(value)
                        .ok_or_else(|| format!("modo debe ser clasico o creativo: {value}"))?;
                }
                "creado" => created = Some(value.to_owned()),
                // Clave desconocida: se ignora (el archivo puede venir de una versión futura).
                _ => {}
            }
        }
        let name = name.ok_or_else(|| String::from("falta 'nombre'"))?;
        let seed = seed.ok_or_else(|| String::from("falta 'semilla' o no es un entero"))?;
        let kind = kind.ok_or_else(|| String::from("falta 'tipo' o no se entiende"))?;
        Ok(Self {
            name,
            seed,
            kind,
            rivers,
            mode,
            format,
            created,
        })
    }
}

/// Nombre visible saneado para guardar: recorta, quita `#` (empieza comentario en el
/// archivo), convierte los caracteres de control en espacios y limita a [`NAME_MAX`].
pub fn clean_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        let mapped = if ch == '#' || ch.is_control() {
            ' '
        } else {
            ch
        };
        out.push(mapped);
    }
    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(NAME_MAX).collect::<String>()
}

/// Nombre de carpeta derivado del nombre visible: minúsculas ASCII, números y guion.
///
/// Las tildes, la ñ y la diéresis se transliteran; los espacios, guiones bajos y puntos se
/// convierten en guion; el resto se descarta. Los guiones repetidos se funden y no se
/// empieza ni se acaba con guion. Un nombre que no deja nada utilizable da `mundo`, y los
/// nombres reservados de Windows (`con`, `nul`, …) llevan el sufijo `-mundo`.
pub fn folder_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        let mapped = match ch {
            'a'..='z' | '0'..='9' => Some(ch),
            'A'..='Z' => Some(ch.to_ascii_lowercase()),
            'á' | 'à' | 'ä' | 'â' | 'ã' | 'Á' | 'À' | 'Ä' | 'Â' | 'Ã' => Some('a'),
            'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => Some('e'),
            'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => Some('i'),
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' | 'Ó' | 'Ò' | 'Ö' | 'Ô' | 'Õ' => Some('o'),
            'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => Some('u'),
            'ñ' | 'Ñ' => Some('n'),
            'ç' | 'Ç' => Some('c'),
            ' ' | '-' | '_' | '.' | '·' => Some('-'),
            _ => None,
        };
        if let Some(ch) = mapped {
            if ch == '-' && (out.is_empty() || out.ends_with('-')) {
                continue;
            }
            out.push(ch);
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        return String::from("mundo");
    }
    if is_reserved(&out) {
        out.push_str("-mundo");
    }
    out
}

/// ¿El nombre es un dispositivo reservado de Windows? Un mundo llamado `con` no se podría
/// crear en Windows, así que se le añade un sufijo.
fn is_reserved(name: &str) -> bool {
    const RESERVED: [&str; 22] = [
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
        "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
    ];
    RESERVED.contains(&name)
}

/// Primera carpeta libre a partir de `base`: `base`, `base-2`, `base-3`…
///
/// `taken` dice si un nombre ya existe; así el sufijo se prueba sin tocar el disco (y los
/// tests lo comprueban con un conjunto en memoria).
pub fn unique_folder(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_owned();
    }
    for suffix in 2..=9_999u32 {
        let candidate = format!("{base}-{suffix}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    format!("{base}-9999")
}

/// Lee los metadatos de una carpeta de mundo ya existente.
pub fn read_meta(dir: &Path) -> Result<WorldMeta, String> {
    let path = dir.join(META_NAME);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("no se pudo leer {}: {error}", path.display()))?;
    WorldMeta::parse(&text)
}

/// Comprueba los metadatos presentes en una ruta directa de --save-dir.
///
/// Una carpeta antigua o manual puede no tener mundo.txt. Si existe, se valida antes
/// de abrir el guardado incluso con un flag de ríos explícito.
pub fn validate_save_dir_meta(dir: &Path) -> Result<(), Compat> {
    let path = dir.join(META_NAME);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(Compat::Damaged(format!("{}: {error}", path.display()))),
    };
    let meta = WorldMeta::parse(&text)
        .map_err(|error| Compat::Damaged(format!("{}: {error}", path.display())))?;
    if meta.format > FORMAT_VERSION {
        return Err(Compat::NewerFormat(meta.format));
    }
    Ok(())
}

/// ¿La carpeta contiene ya una partida guardada (manifiesto `world.vxed` o `jugador.txt`)?
pub(crate) fn has_existing_save(dir: &Path) -> bool {
    if dir.join(crate::player_save::FILE_NAME).exists() {
        return true;
    }
    matches!(read_world_key(dir), Ok(Some(_)) | Err(_))
}

/// Impide abrir con `--creativo` una partida clásica existente (con `mundo.txt` clásico o con
/// archivos de guardado previos sin `mundo.txt`). El modo pertenece al mundo y no cambia.
pub fn validate_save_dir_creative(dir: &Path, requested_creative: bool) -> Result<(), Compat> {
    if !requested_creative {
        return Ok(());
    }
    let path = dir.join(META_NAME);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let meta = WorldMeta::parse(&text)
                .map_err(|error| Compat::Damaged(format!("{}: {error}", path.display())))?;
            if meta.format > FORMAT_VERSION {
                return Err(Compat::NewerFormat(meta.format));
            }
            if !meta.mode.is_creative() {
                return Err(Compat::ModeMismatch);
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if has_existing_save(dir) {
                Err(Compat::ModeMismatch)
            } else {
                Ok(())
            }
        }
        Err(error) => Err(Compat::Damaged(format!("{}: {error}", path.display()))),
    }
}

/// ¿Se puede abrir un mundo con esta versión del juego?
///
/// Se decide leyendo solo el manifiesto de la partida (`world.vxed`) y `mundo.txt`, sin abrir
/// la partida ni generar nada: ver [`check_compat`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Compat {
    /// Se puede abrir (también un mundo recién creado, que aún no tiene partida).
    Ok,
    /// El guardado es de una versión **anterior** del generador: el terreno ya no sería el
    /// mismo y el juego se niega a abrirlo (ADR-011).
    OldVersion { saved: u16, current: u16 },
    /// El guardado es de una versión **posterior** del generador (juego más antiguo que el
    /// mundo).
    NewerVersion { saved: u16, current: u16 },
    /// El guardado no coincide con `mundo.txt` en semilla, tipo, rango o ríos.
    OtherWorld,
    /// Se pidió `--creativo` sobre una partida clásica existente.
    ModeMismatch,
    /// `mundo.txt` se escribió con un formato más nuevo que el que entiende esta versión.
    NewerFormat(u32),
    /// Los metadatos o el manifiesto de la partida son ilegibles.
    Damaged(String),
}

impl Compat {
    /// ¿Se puede entrar en el mundo?
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok)
    }

    /// Etiqueta corta para el detalle de la fila de la lista, si el mundo no se puede abrir.
    pub fn list_tag(&self) -> Option<&'static str> {
        match self {
            Self::Ok => None,
            Self::OldVersion { .. } => Some("versión antigua"),
            Self::NewerVersion { .. } | Self::NewerFormat(_) => Some("versión nueva"),
            Self::OtherWorld => Some("no coincide"),
            Self::ModeMismatch => Some("otro modo"),
            Self::Damaged(_) => Some("dañado"),
        }
    }

    /// Mensaje de error legible con la causa concreta, o `None` si el mundo se puede abrir.
    pub fn message(&self, name: &str) -> Option<String> {
        let cause = match self {
            Self::Ok => return None,
            Self::OldVersion { saved, current } => format!(
                "es de una versión antigua del generador (guardado v{saved}, actual v{current}). Se puede borrar, pero no abrir."
            ),
            Self::NewerVersion { saved, current } => format!(
                "es de una versión más nueva del generador (guardado v{saved}, este juego v{current})."
            ),
            Self::OtherWorld => String::from(
                "su guardado no coincide con la semilla, el tipo o los ríos de mundo.txt.",
            ),
            Self::ModeMismatch => String::from(
                "el mundo guardado es de modo clásico y se pidió --creativo; el modo pertenece al mundo y no se cambia.",
            ),
            Self::NewerFormat(format) => format!(
                "su mundo.txt tiene un formato más nuevo (v{format}) que el que entiende este juego."
            ),
            Self::Damaged(reason) => format!("el guardado está dañado o no se puede leer ({reason})."),
        };
        Some(format!("No se puede abrir «{name}»: {cause}"))
    }
}

/// Clave de mundo que genera esta versión del juego para unos metadatos: tipo, semilla y,
/// con ríos, la capa de la red (su identidad es constante, así que no hace falta hornearla).
pub fn expected_key(meta: &WorldMeta) -> WorldKey {
    WorldSpec::with_hydro_id(
        meta.kind.engine_kind(),
        meta.seed,
        meta.rivers.then_some(terrain_id(meta.kind.engine_kind())),
    )
    .key()
}

/// Compara el guardado de `dir` con el mundo que describe `meta`, sin abrirlo.
///
/// Solo lee `mundo.txt` (ya leído en `meta`) y la cabecera de `world.vxed`: nunca crea ni
/// borra nada. Sin manifiesto (mundo nuevo) se puede abrir. Un dato ilegible no hace fallar
/// a nadie: da [`Compat::Damaged`].
pub fn check_compat(dir: &Path, meta: &WorldMeta) -> Compat {
    if meta.format > FORMAT_VERSION {
        return Compat::NewerFormat(meta.format);
    }
    let saved = match read_world_key(dir) {
        Ok(Some(saved)) => saved,
        Ok(None) => return Compat::Ok,
        Err(error) => return Compat::Damaged(error.to_string()),
    };
    classify(&saved, &expected_key(meta))
}

/// Traduce el desacuerdo entre la clave guardada y la esperada a una causa concreta.
fn classify(saved: &WorldKey, expected: &WorldKey) -> Compat {
    if saved == expected {
        return Compat::Ok;
    }
    // Las versiones con capa de ríos viven por encima de `GEN_VERSION_HYDRO_MIN` (también las de
    // terrenos antiguos, como `0x0400` o `0x0600`): si solo
    // una de las dos la lleva, el desacuerdo son los ríos, no la versión del generador.
    let (saved_v, current) = (saved.gen_version(), expected.gen_version());
    let hydro = |v: u16| v >= vx_core::world::GEN_VERSION_HYDRO_MIN;
    if saved.seed() != expected.seed()
        || saved.kind() != expected.kind()
        || hydro(saved_v) != hydro(current)
    {
        return Compat::OtherWorld;
    }
    match saved_v.cmp(&current) {
        std::cmp::Ordering::Less => Compat::OldVersion {
            saved: saved_v,
            current,
        },
        std::cmp::Ordering::Greater => Compat::NewerVersion {
            saved: saved_v,
            current,
        },
        // Misma versión y distinto rango vertical: no es el mismo mundo.
        std::cmp::Ordering::Equal => Compat::OtherWorld,
    }
}

/// Causa de un fallo real al abrir la partida (`IoWorker::open`), con la misma clasificación
/// que la lista: un guardado de otro mundo o versión se explica, el resto es «dañado».
pub fn compat_from_open_error(error: &StoreError) -> Compat {
    match error {
        StoreError::Codec(SaveError::ForeignWorld { saved, expected }) => classify(saved, expected),
        other => Compat::Damaged(other.to_string()),
    }
}

/// Mundos de `root`, ordenados por nombre visible y, a igualdad, por carpeta.
///
/// Las carpetas sin `mundo.txt` o con metadatos corruptos se ignoran con un aviso; los
/// archivos sueltos también. Una raíz que no existe da una lista vacía (el primer mundo la
/// crea).
pub fn scan(root: &Path) -> Vec<Entry> {
    let mut entries = Vec::new();
    let Ok(dir) = std::fs::read_dir(root) else {
        return entries;
    };
    for item in dir.flatten() {
        let path = item.path();
        if !path.is_dir() {
            continue;
        }
        let Some(folder) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        match read_meta(&path) {
            Ok(meta) => {
                let compat = check_compat(&path, &meta);
                if !compat.is_ok() {
                    eprintln!("[mundos] {folder} no se puede abrir: {compat:?}");
                }
                entries.push(Entry {
                    folder: folder.to_owned(),
                    meta,
                    compat,
                });
            }
            Err(message) => eprintln!("[mundos] se ignora {folder}: {message}"),
        }
    }
    entries.sort_by(|a, b| {
        a.meta
            .name
            .to_lowercase()
            .cmp(&b.meta.name.to_lowercase())
            .then_with(|| a.folder.cmp(&b.folder))
    });
    entries
}

/// Crea `root/<carpeta>` con su `mundo.txt`. Si el nombre ya existe, añade `-2`, `-3`…
///
/// Devuelve la carpeta creada. Si el archivo de metadatos no se puede escribir, se retira la
/// carpeta recién creada para no dejar un mundo a medias en la lista.
pub fn create(root: &Path, meta: &WorldMeta) -> io::Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    let base = folder_name(&meta.name);
    let folder = unique_folder(&base, |candidate| root.join(candidate).exists());
    let dir = root.join(folder);
    std::fs::create_dir(&dir)?;
    let text = meta.to_text();
    if let Err(error) = crate::atomic_write::write(&dir.join(META_NAME), text.as_bytes()) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(error);
    }
    Ok(dir)
}

/// Borra `root/<folder>` y todo lo que tenga dentro.
///
/// Solo borra dentro de `root`: se canonicalizan la raíz y la carpeta y se exige que la
/// segunda cuelgue de la primera y no sea la propia raíz. `folder` tiene que ser un único
/// componente (nada de `..` ni separadores): un enlace simbólico que saque de `mundos/`
/// también se rechaza porque la ruta canónica se resuelve antes de comparar.
pub fn delete(root: &Path, folder: &str) -> io::Result<()> {
    if folder.is_empty()
        || folder == "."
        || folder == ".."
        || Path::new(folder).components().count() != 1
        || folder.contains(['/', '\\'])
    {
        return Err(invalid(format!(
            "«{folder}» no es una carpeta de mundos válida"
        )));
    }
    let root = root.canonicalize()?;
    let target = root.join(folder).canonicalize()?;
    if target == root || !target.starts_with(&root) {
        return Err(invalid(format!(
            "«{folder}» queda fuera de {}",
            root.display()
        )));
    }
    std::fs::remove_dir_all(&target)
}

/// Error de operación rechazada (permisos), para no confundirlo con un fallo del disco.
fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

/// Argumentos para abrir un mundo desde el menú.
///
/// Lo justo para que la sesión nueva sea ese mundo: `--save-dir` con su carpeta, la semilla,
/// `--water` (el mar y los lagos forman parte de cualquier mundo del juego),
/// `--vertical-classic` si el tipo es clásico, el modo de ríos guardado, `--creativo` si el
/// mundo es creativo y `--from-menu` para que la pausa sepa que «Guardar y salir» vuelve a
/// la pantalla de inicio. La calidad y la distancia no se pasan: salen de `ajustes.txt`,
/// como siempre.
pub fn enter_argv(root: &Path, entry: &Entry) -> Vec<String> {
    let mut argv = vec![
        String::from("--save-dir"),
        entry.path(root).to_string_lossy().into_owned(),
        String::from("--seed"),
        entry.meta.seed.to_string(),
        String::from("--water"),
    ];
    if entry.meta.kind == WorldType::Classic {
        argv.push(String::from("--vertical-classic"));
    }
    argv.push(String::from(if entry.meta.rivers {
        "--rivers"
    } else {
        "--no-rivers"
    }));
    if entry.meta.mode.is_creative() {
        argv.push(String::from("--creativo"));
    }
    argv.push(String::from("--from-menu"));
    argv
}

/// Semilla a partir del texto del campo «Semilla».
///
/// - Si es un entero de 32 bits (con espacios alrededor), vale ese número.
/// - Si no, se deriva del texto con FNV-1a de 32 bits sobre sus bytes UTF-8 y una mezcla
///   final (fmix32 de MurmurHash3). Es **determinista y estable entre versiones**: la misma
///   palabra da siempre la misma semilla, y dos palabras parecidas dan semillas muy
///   distintas.
pub fn seed_from_text(text: &str) -> u32 {
    let trimmed = text.trim();
    if let Ok(seed) = trimmed.parse::<u32>() {
        return seed;
    }
    fnv1a(trimmed.as_bytes())
}

/// Semilla «al azar» para el campo vacío: nanosegundos del reloj de pared mezclados con
/// FNV-1a. No entra en la simulación (la semilla queda escrita en `mundo.txt`), así que un
/// valor distinto por mundo es lo que se busca.
pub fn seed_from_clock() -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    fnv1a(&nanos.to_le_bytes())
}

/// FNV-1a de 32 bits con la mezcla final de fmix32 (estable y sin dependencias).
fn fnv1a(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in bytes {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash ^= hash >> 16;
    hash = hash.wrapping_mul(0x85eb_ca6b);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(0xc2b2_ae35);
    hash ^ (hash >> 16)
}

/// Segundos desde la época Unix, o 0 si el reloj del sistema es anterior.
fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// Fecha y hora UTC en `AAAA-MM-DD HH:MM` para un instante Unix.
pub fn timestamp_utc(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let rest = unix_secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        rest / 3_600,
        (rest % 3_600) / 60
    )
}

/// Año, mes y día del calendario gregoriano a partir de días desde 1970-01-01 (algoritmo de
/// Howard Hinnant, `civil_from_days`), sin dependencias ni tablas.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (mp + if mp < 10 { 3 } else { -9 }) as u32;
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

/// Escribe en `dir` un guardado vacío (solo el manifiesto `world.vxed`) de ese mundo con la
/// `gen_version` indicada, como lo dejaría una versión anterior o posterior del generador.
/// Solo para tests: ni el juego ni el menú crean guardados así.
#[cfg(test)]
pub(crate) fn write_test_save(dir: &Path, meta: &WorldMeta, gen_version: u16) {
    let expected = expected_key(meta);
    let key = WorldKey::from_parts(
        expected.seed(),
        expected.kind(),
        gen_version,
        expected.vertical_min(),
        expected.vertical_max(),
        expected.sections_high(),
    );
    vx_core::save::store::RegionStore::open(dir, key).expect("guardado de prueba");
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod creative_tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vx-game-worlds-creative-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("carpeta temporal");
        dir
    }

    #[test]
    fn world_mode_parse_ciclo_y_etiquetas() {
        assert_eq!(WorldMode::default(), WorldMode::Classic);
        assert_eq!(WorldMode::parse("clasico"), Some(WorldMode::Classic));
        assert_eq!(WorldMode::parse("clásico"), Some(WorldMode::Classic));
        assert_eq!(WorldMode::parse("classic"), Some(WorldMode::Classic));
        assert_eq!(WorldMode::parse("creativo"), Some(WorldMode::Creative));
        assert_eq!(WorldMode::parse("CREATIVE"), Some(WorldMode::Creative));
        assert_eq!(WorldMode::parse("supervivencia"), None);
        assert_eq!(WorldMode::Classic.next(1), WorldMode::Creative);
        assert_eq!(WorldMode::Creative.next(1), WorldMode::Classic);
        assert_eq!(WorldMode::Classic.next(-1), WorldMode::Creative);
        assert!(!WorldMode::Classic.is_creative());
        assert!(WorldMode::Creative.is_creative());
        assert_eq!(WorldMode::Classic.label(), "Clásico");
        assert_eq!(WorldMode::Creative.label(), "Creativo");
        assert_eq!(
            WorldType::from_engine_kind(WorldKind::VerticalScenic),
            Some(WorldType::Landscape)
        );
        assert_eq!(
            WorldType::from_engine_kind(WorldKind::VerticalBiomes),
            Some(WorldType::Classic)
        );
        assert_eq!(WorldType::from_engine_kind(WorldKind::Plain), None);
    }

    #[test]
    fn mundo_txt_ida_y_vuelta_y_compatibilidad_de_modo() {
        let creative = WorldMeta::new("Taller creativo", 42, WorldType::Landscape, true)
            .with_mode(WorldMode::Creative);
        let text = creative.to_text();
        assert!(text.contains("formato = 1"), "{text}");
        assert!(text.contains("modo = creativo"), "{text}");
        assert_eq!(WorldMeta::parse(&text).expect("releer creativo"), creative);

        let classic = WorldMeta::new("Aldea", 7, WorldType::Classic, false);
        assert_eq!(classic.mode, WorldMode::Classic);
        assert!(classic.to_text().contains("modo = clasico"));

        // Un mundo antiguo sin `modo` sigue siendo clásico por defecto.
        let legacy =
            WorldMeta::parse("nombre = Viejo\nsemilla = 9\ntipo = clasico").expect("mundo antiguo");
        assert_eq!(legacy.mode, WorldMode::Classic);

        let bad = WorldMeta::parse("nombre = X\nsemilla = 1\ntipo = paisaje\nmodo = raro")
            .expect_err("modo inválido");
        assert!(bad.contains("modo debe ser clasico o creativo"), "{bad}");
    }

    #[test]
    fn resumen_lista_y_enter_argv_distinguen_modo_creativo() {
        let root = temp_root("lista-argv");
        let creative = WorldMeta::new("Taller", 11, WorldType::Landscape, false)
            .with_mode(WorldMode::Creative);
        let classic = WorldMeta::new("Aldea", 12, WorldType::Classic, true);
        let broken = "nombre = Roto\nsemilla = 13\ntipo = paisaje\nmodo = invalido\n";
        create(&root, &creative).expect("mundo creativo");
        create(&root, &classic).expect("mundo clásico");
        std::fs::create_dir_all(root.join("roto")).expect("carpeta rota");
        std::fs::write(root.join("roto").join(META_NAME), broken).expect("mundo roto");

        let entries = scan(&root);
        assert_eq!(entries.len(), 2, "el mundo con modo inválido se ignora");
        assert_eq!(entries[0].summary(), "Aldea · Clásico · con ríos");
        assert_eq!(
            entries[1].summary(),
            "Taller · Paisaje · sin ríos · Creativo"
        );

        let classic_argv = enter_argv(&root, &entries[0]);
        assert!(!classic_argv.iter().any(|arg| arg == "--creativo"));
        let creative_argv = enter_argv(&root, &entries[1]);
        assert!(
            creative_argv.iter().any(|arg| arg == "--creativo"),
            "{creative_argv:?}"
        );
        assert_eq!(
            creative_argv.last().map(String::as_str),
            Some("--from-menu")
        );
    }

    #[test]
    fn validate_save_dir_creative_protege_mundos_clasicos_existentes() {
        let root = temp_root("protect");

        let empty = root.join("nuevo");
        assert_eq!(validate_save_dir_creative(&empty, true), Ok(()));
        assert_eq!(validate_save_dir_creative(&empty, false), Ok(()));

        let creative_meta = WorldMeta::new("Creativo", 1, WorldType::Landscape, false)
            .with_mode(WorldMode::Creative);
        let creative_dir = create(&root, &creative_meta).expect("mundo creativo");
        assert_eq!(validate_save_dir_creative(&creative_dir, true), Ok(()));
        assert_eq!(validate_save_dir_creative(&creative_dir, false), Ok(()));

        let classic_meta = WorldMeta::new("Clasico", 2, WorldType::Classic, false);
        let classic_dir = create(&root, &classic_meta).expect("mundo clásico");
        assert_eq!(
            validate_save_dir_creative(&classic_dir, true),
            Err(Compat::ModeMismatch)
        );
        assert_eq!(validate_save_dir_creative(&classic_dir, false), Ok(()));

        let old_meta_dir = root.join("antiguo-meta");
        std::fs::create_dir_all(&old_meta_dir).expect("carpeta");
        std::fs::write(
            old_meta_dir.join(META_NAME),
            "nombre = Antiguo\nsemilla = 3\ntipo = paisaje\n",
        )
        .expect("meta sin modo");
        assert_eq!(
            validate_save_dir_creative(&old_meta_dir, true),
            Err(Compat::ModeMismatch)
        );

        let player_only = root.join("solo-jugador");
        std::fs::create_dir_all(&player_only).expect("carpeta");
        std::fs::write(
            player_only.join(crate::player_save::FILE_NAME),
            "posicion = 0 0 0\n",
        )
        .expect("jugador");
        assert_eq!(
            validate_save_dir_creative(&player_only, true),
            Err(Compat::ModeMismatch)
        );

        let manifest_only = root.join("solo-manifiesto");
        write_test_save(
            &manifest_only,
            &classic_meta,
            expected_key(&classic_meta).gen_version(),
        );
        assert_eq!(
            validate_save_dir_creative(&manifest_only, true),
            Err(Compat::ModeMismatch)
        );

        assert_eq!(Compat::ModeMismatch.list_tag(), Some("otro modo"));
        let message = Compat::ModeMismatch.message("Clasico").expect("mensaje");
        assert!(message.contains("clásico") && message.contains("--creativo"));
        assert!(!message.contains("  "), "{message}");
    }
}
