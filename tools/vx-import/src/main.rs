//! Importador offline de modelos glTF 2.0 / GLB rígidos de vóxeles a JSON `vxchar`.
//!
//! Convierte jerarquías rígidas (nodos o `skin` de una sola influencia por vértice),
//! cajas alineadas a los ejes con `baseColorFactor` y pistas de rotación/traslación
//! al formato listo para `vx_character` (+X frente, +Y arriba, +Z derecha, origen en
//! los pies, alto 48 y hasta 64 huesos).
//!
//! Uso:
//! `vx-import <entrada.glb|gltf> <salida.json> [--forward +z|-z|+x|-x] [--origin feet|root] [--scale <f32>] [--rig <rig.json>] [--pretty]`

#![forbid(unsafe_code)]

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::error::Error;
use std::f32::consts::{FRAC_1_SQRT_2, PI};
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use glam::{Mat4, Quat, Vec3};
use serde_json::{json, Map, Value};
use vx_character::{Bone, Clip, Key, Skeleton, Track};

/// Versión del esquema JSON `vxchar` emitido por esta herramienta.
const VXCHAR_VERSION: u32 = 1;
/// Altura estándar en vóxeles del personaje en la cuadrícula de reposo.
const RESOLUTION: u16 = 48;
/// Tamaño máximo permitido para un archivo individual (`.glb`, `.gltf`, `.bin` o `--rig`).
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Límite acumulado de bytes decodificados entre todos los buffers del documento.
const MAX_TOTAL_BUFFER_BYTES: usize = 32 * 1024 * 1024;
/// Tamaño máximo permitido para el JSON de entrada o el chunk JSON de un GLB.
const MAX_JSON_BYTES: u64 = 4 * 1024 * 1024;
/// Número máximo de buffers por documento.
const MAX_BUFFERS: usize = 32;
/// Número máximo de `bufferViews` por documento.
const MAX_BUFFER_VIEWS: usize = 256;
/// Número máximo de `accessors` por documento.
const MAX_ACCESSORS: usize = 512;
/// Número máximo de nodos en la escena.
const MAX_NODES: usize = 512;
/// Número máximo de mallas en el documento.
const MAX_MESHES: usize = 256;
/// Número máximo de primitivas instanciadas procesadas.
const MAX_PRIMITIVES: usize = 1024;
/// Número máximo de materiales en el documento.
const MAX_MATERIALS: usize = 256;
/// Número máximo de entradas en `skins` (solo una puede estar activa en la escena).
const MAX_SKINS: usize = 16;
/// Límite máximo de huesos admitido para rigs personalizados.
const MAX_BONES: usize = 64;
/// Longitud máxima en bytes UTF-8 del nombre de un hueso (contrato de `Skeleton::new`).
const MAX_BONE_NAME_BYTES: usize = 64;
/// Longitud máxima en bytes UTF-8 del nombre de un clip.
const MAX_CLIP_NAME_BYTES: usize = 128;
/// Límite total de vértices leídos tras instanciar primitivas.
const MAX_VERTICES: usize = 65_536;
/// Límite total de índices leídos tras instanciar primitivas.
const MAX_INDICES: usize = 196_608;
/// Límite total de cajas de salida.
const MAX_BOXES: usize = 2_048;
/// Límite total de colores únicos en la paleta.
const MAX_PALETTE: usize = 256;
/// Límite máximo de animaciones por documento.
const MAX_ANIMATIONS: usize = 128;
/// Límite máximo de canales por animación.
const MAX_CHANNELS: usize = 512;
/// Límite máximo de samplers por animación.
const MAX_SAMPLERS: usize = 512;
/// Límite máximo de claves por pista (contrato de `Clip::validate`).
const MAX_KEYS: usize = 4_096;
/// Duración máxima en segundos de un clip (contrato de `Clip::validate`).
const MAX_DURATION: f32 = 600.0;
/// Coordenada absoluta máxima admitida en el espacio del modelo (contrato de `vx_character`).
const MAX_COORD: f32 = 4_096.0;

/// Cabecera mágica GLB (`"glTF"` en ASCII, little-endian `0x46546C67`).
const GLB_MAGIC: u32 = 0x4654_6C67;
/// Versión de contenedor GLB soportada.
const GLB_VERSION: u32 = 2;
/// Tipo de chunk JSON en GLB (`"JSON"`).
const GLB_CHUNK_JSON: u32 = 0x4E4F_534A;
/// Tipo de chunk binario en GLB (`"BIN\0"`).
const GLB_CHUNK_BIN: u32 = 0x004E_4942;

/// Constantes glTF 2.0 para `bufferView.target`.
const TARGET_ARRAY_BUFFER: u64 = 34_962;
const TARGET_ELEMENT_ARRAY_BUFFER: u64 = 34_963;

/// Modo de primitiva glTF `TRIANGLES`.
const MODE_TRIANGLES: u64 = 4;

/// Tolerancia relativa para validar ortogonalidad y escala uniforme.
const RIGID_EPS: f32 = 1e-4;
/// Tolerancia para componentes nulas de normales alineadas a los ejes (~0,06 grados).
const AXIS_EPS: f32 = 1e-3;
/// Tolerancia relativa para comprobar áreas de caras de una caja.
const AREA_EPS: f32 = 1e-3;
/// Tolerancia para ajustar ruido mínimo de coma flotante en pivotes y traslaciones.
const SNAP_EPS: f32 = 1e-5;

/// Error descriptivo producido durante la lectura, validación o conversión.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ImportError(String);

impl ImportError {
    fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for ImportError {}

type Result<T> = std::result::Result<T, ImportError>;

/// Eje frontal del modelo en el glTF de origen; se rota alrededor de +Y hacia +X.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ForwardAxis {
    PosZ,
    NegZ,
    PosX,
    NegX,
}

impl ForwardAxis {
    fn parse(s: &str) -> Result<Self> {
        match s {
            "+z" | "+Z" => Ok(Self::PosZ),
            "-z" | "-Z" => Ok(Self::NegZ),
            "+x" | "+X" => Ok(Self::PosX),
            "-x" | "-X" => Ok(Self::NegX),
            _ => Err(ImportError::new(format!(
                "eje frontal inválido '{s}': usa +z, -z, +x o -x"
            ))),
        }
    }

    /// Cuaternión de rotación propia alrededor de +Y que lleva el frente origen a +X.
    fn quat(self) -> Quat {
        match self {
            Self::PosZ => Quat::from_xyzw(0.0, FRAC_1_SQRT_2, 0.0, FRAC_1_SQRT_2),
            Self::NegZ => Quat::from_xyzw(0.0, -FRAC_1_SQRT_2, 0.0, FRAC_1_SQRT_2),
            Self::PosX => Quat::IDENTITY,
            Self::NegX => Quat::from_rotation_y(PI).normalize(),
        }
    }

    /// Rotación exacta por permutación y signo para evitar deriva numérica en cajas.
    fn rotate_vec3(self, v: Vec3) -> Vec3 {
        match self {
            Self::PosZ => Vec3::new(v.z, v.y, -v.x),
            Self::NegZ => Vec3::new(-v.z, v.y, v.x),
            Self::PosX => v,
            Self::NegX => Vec3::new(-v.x, v.y, -v.z),
        }
    }
}

/// Criterio para colocar el origen horizontal (X, Z); la base Y siempre queda en 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OriginMode {
    /// Centra X y Z respecto a la caja envolvente total (origen en el centro de los pies).
    Feet,
    /// Mantiene X y Z alineados al pivote del nodo raíz del glTF.
    Root,
}

impl OriginMode {
    fn parse(s: &str) -> Result<Self> {
        match s {
            "feet" => Ok(Self::Feet),
            "root" => Ok(Self::Root),
            _ => Err(ImportError::new(format!(
                "modo de origen inválido '{s}': usa feet o root"
            ))),
        }
    }
}

/// Estilo de serialización JSON de salida.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JsonFormat {
    Compact,
    Pretty,
}

/// Configuración resuelta desde los argumentos de línea de comandos.
#[derive(Debug, Clone)]
struct Config {
    input: PathBuf,
    output: PathBuf,
    forward: ForwardAxis,
    origin: OriginMode,
    scale: Option<f64>,
    rig: Option<PathBuf>,
    format: JsonFormat,
}

enum CliAction {
    Help,
    Run(Config),
}

fn usage_text() -> &'static str {
    "Uso: vx-import <entrada.glb|gltf> <salida.json> [opciones]\n\
     \n\
     Opciones:\n\
       --forward <+z|-z|+x|-x>  Eje frontal del glTF origen (por defecto: +z)\n\
       --origin <feet|root>     Origen horizontal X/Z; Y=0 siempre es la base (por defecto: feet)\n\
       --scale <factor>         Escala manual en vóxeles por unidad (por defecto: ajusta alto a 48)\n\
       --rig <rig.json>         Rig externo personalizado (hasta 64 huesos) validado por nombre\n\
       --pretty                 Emite JSON indentado\n\
       -h, --help               Muestra esta ayuda\n"
}

fn parse_args<I>(args: I) -> Result<CliAction>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let _program = iter.next();

    let mut positionals: Vec<String> = Vec::new();
    let mut forward = ForwardAxis::PosZ;
    let mut origin = OriginMode::Feet;
    let mut scale: Option<f64> = None;
    let mut rig: Option<PathBuf> = None;
    let mut format = JsonFormat::Compact;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(CliAction::Help),
            "--pretty" => format = JsonFormat::Pretty,
            "--forward" => {
                let val = iter
                    .next()
                    .ok_or_else(|| ImportError::new("falta el valor de --forward"))?;
                forward = ForwardAxis::parse(&val)?;
            }
            "--origin" => {
                let val = iter
                    .next()
                    .ok_or_else(|| ImportError::new("falta el valor de --origin"))?;
                origin = OriginMode::parse(&val)?;
            }
            "--scale" => {
                let val = iter
                    .next()
                    .ok_or_else(|| ImportError::new("falta el valor de --scale"))?;
                let parsed: f64 = val
                    .parse()
                    .map_err(|_| ImportError::new(format!("escala inválida '{val}'")))?;
                if !parsed.is_finite() || parsed <= 0.0 || parsed > 1_000_000.0 {
                    return Err(ImportError::new(
                        "la escala manual debe ser finita y estar en (0, 1000000]",
                    ));
                }
                scale = Some(parsed);
            }
            "--rig" => {
                let val = iter
                    .next()
                    .ok_or_else(|| ImportError::new("falta la ruta de --rig"))?;
                rig = Some(PathBuf::from(val));
            }
            other if other.starts_with('-') => {
                return Err(ImportError::new(format!("opción desconocida '{other}'")));
            }
            _ => positionals.push(arg),
        }
    }

    if positionals.len() != 2 {
        return Err(ImportError::new(
            "se requieren exactamente <entrada> y <salida> (usa --help)",
        ));
    }

    Ok(CliAction::Run(Config {
        input: PathBuf::from(&positionals[0]),
        output: PathBuf::from(&positionals[1]),
        forward,
        origin,
        scale,
        rig,
        format,
    }))
}

fn main() -> ExitCode {
    let action = match parse_args(env::args()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let config = match action {
        CliAction::Help => {
            print!("{}", usage_text());
            return ExitCode::SUCCESS;
        }
        CliAction::Run(c) => c,
    };

    if let Err(e) = run_cli(&config) {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run_cli(config: &Config) -> Result<()> {
    let input_canon = fs::canonicalize(&config.input)
        .map_err(|e| ImportError::new(format!("no se puede abrir la entrada: {e}")))?;
    if config.output.exists() {
        let meta = fs::symlink_metadata(&config.output)
            .map_err(|e| ImportError::new(format!("no se puede inspeccionar la salida: {e}")))?;
        if meta.file_type().is_symlink() {
            return Err(ImportError::new(
                "la ruta de salida no puede ser un enlace simbólico",
            ));
        }
        if meta.is_dir() {
            return Err(ImportError::new(
                "la ruta de salida apunta a un directorio, no a un archivo",
            ));
        }
        if let Ok(out_canon) = fs::canonicalize(&config.output) {
            if out_canon == input_canon {
                return Err(ImportError::new(
                    "la salida no puede coincidir con el archivo de entrada",
                ));
            }
        }
    }

    let value = import_file(config)?;
    let mut serialized = match config.format {
        JsonFormat::Compact => serde_json::to_string(&value),
        JsonFormat::Pretty => serde_json::to_string_pretty(&value),
    }
    .map_err(|e| ImportError::new(format!("fallo al serializar JSON: {e}")))?;
    serialized.push('\n');

    // La salida debe ser cargable con los mismos límites que usa el juego.
    let model = vx_character::asset::Model::parse(
        serialized.as_bytes(),
        vx_character::asset::Limits::default(),
    )
    .map_err(ImportError::new)?;
    model
        .bake(vx_character::mesh::Outfit {
            layers: u16::MAX,
            grid: RESOLUTION,
            skin: None,
            hand_only: false,
        })
        .map_err(ImportError::new)?;
    fs::write(&config.output, serialized.as_bytes())
        .map_err(|e| ImportError::new(format!("no se pudo escribir la salida: {e}")))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Lectura acotada y control estricto de rutas / URI
// ---------------------------------------------------------------------------

fn read_bounded_file(path: &Path, max_bytes: u64, label: &str) -> Result<Vec<u8>> {
    let file =
        File::open(path).map_err(|e| ImportError::new(format!("error abriendo {label}: {e}")))?;
    let meta = file
        .metadata()
        .map_err(|e| ImportError::new(format!("error leyendo metadatos de {label}: {e}")))?;
    if !meta.is_file() {
        return Err(ImportError::new(format!(
            "{label} debe ser un archivo regular"
        )));
    }
    if meta.len() > max_bytes {
        return Err(ImportError::new(format!(
            "{label} excede el límite de {max_bytes} bytes ({} bytes)",
            meta.len()
        )));
    }
    let initial_cap = usize::try_from(meta.len().min(256 * 1024)).unwrap_or(256 * 1024);
    let mut buf = Vec::with_capacity(initial_cap);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| ImportError::new(format!("error leyendo {label}: {e}")))?;
    if buf.len() as u64 > max_bytes {
        return Err(ImportError::new(format!(
            "{label} excede el límite de {max_bytes} bytes"
        )));
    }
    Ok(buf)
}

fn percent_decode_strict(uri: &str) -> Result<String> {
    let bytes = uri.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(ImportError::new("secuencia '%' incompleta en URI"));
            }
            let hi = hex_nibble(bytes[i + 1])
                .ok_or_else(|| ImportError::new("escape hexadecimal inválido en URI"))?;
            let lo = hex_nibble(bytes[i + 2])
                .ok_or_else(|| ImportError::new("escape hexadecimal inválido en URI"))?;
            let decoded = (hi << 4) | lo;
            if decoded == 0 {
                return Err(ImportError::new("byte nulo no permitido en URI"));
            }
            out.push(decoded);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ImportError::new("URI no es UTF-8 válido tras decodificar"))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn resolve_buffer_path(base_dir: &Path, uri: &str) -> Result<PathBuf> {
    if uri.is_empty() {
        return Err(ImportError::new("URI de buffer vacía"));
    }
    if uri.contains('?') || uri.contains('#') {
        return Err(ImportError::new(
            "no se admiten consultas ni fragmentos en URI de buffer",
        ));
    }
    let decoded = percent_decode_strict(uri)?;
    if decoded.is_empty()
        || decoded.starts_with('/')
        || decoded.ends_with('/')
        || decoded.contains('\\')
        || decoded.contains(':')
        || decoded.chars().any(|c| c == '\0' || c.is_control())
    {
        return Err(ImportError::new(format!(
            "URI de buffer no permitida (debe ser ruta relativa simple): '{uri}'"
        )));
    }
    for segment in decoded.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(ImportError::new(format!(
                "URI de buffer con recorrido de ruta prohibido: '{uri}'"
            )));
        }
    }
    let rel = Path::new(&decoded);
    let mut components = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => components.push(part),
            _ => {
                return Err(ImportError::new(format!(
                    "URI de buffer con componente de ruta inválido: '{uri}'"
                )));
            }
        }
    }
    if components.is_empty() {
        return Err(ImportError::new("URI de buffer vacía"));
    }

    let canon_base = fs::canonicalize(base_dir)
        .map_err(|e| ImportError::new(format!("no se puede resolver el directorio base: {e}")))?;
    let mut cursor = canon_base.clone();
    for part in components {
        cursor.push(part);
        let meta = fs::symlink_metadata(&cursor).map_err(|e| {
            ImportError::new(format!(
                "no se puede acceder al buffer externo '{uri}': {e}"
            ))
        })?;
        if meta.file_type().is_symlink() {
            return Err(ImportError::new(format!(
                "enlace simbólico rechazado en buffer externo '{uri}'"
            )));
        }
    }
    let canon_target = fs::canonicalize(&cursor)
        .map_err(|e| ImportError::new(format!("no se puede resolver el buffer '{uri}': {e}")))?;
    if !canon_target.starts_with(&canon_base) {
        return Err(ImportError::new(format!(
            "el buffer externo '{uri}' escapa del directorio del archivo glTF"
        )));
    }
    Ok(canon_target)
}

fn decode_data_uri(uri: &str, max_bytes: usize) -> Result<Vec<u8>> {
    const PREFIX_OCTET: &str = "data:application/octet-stream;base64,";
    const PREFIX_GLTF: &str = "data:application/gltf-buffer;base64,";
    let payload = uri
        .strip_prefix(PREFIX_OCTET)
        .or_else(|| uri.strip_prefix(PREFIX_GLTF))
        .ok_or_else(|| {
            ImportError::new(
                "URI data: no soportada (solo application/octet-stream o application/gltf-buffer en base64)",
            )
        })?;
    decode_base64(payload.as_bytes(), max_bytes)
}

fn decode_base64(input: &[u8], max_bytes: usize) -> Result<Vec<u8>> {
    if input.is_empty() || !input.len().is_multiple_of(4) {
        return Err(ImportError::new("longitud base64 inválida en URI data:"));
    }
    let padding = match (input[input.len() - 2], input[input.len() - 1]) {
        (b'=', b'=') => 2,
        (_, b'=') => 1,
        _ => 0,
    };
    let expected = (input.len() / 4)
        .checked_mul(3)
        .and_then(|n| n.checked_sub(padding))
        .ok_or_else(|| ImportError::new("desbordamiento al calcular longitud base64"))?;
    if expected > max_bytes {
        return Err(ImportError::new(format!(
            "buffer data: excede el límite de {max_bytes} bytes"
        )));
    }
    let mut out = Vec::with_capacity(expected);
    for (chunk_idx, chunk) in input.chunks_exact(4).enumerate() {
        let is_last = chunk_idx + 1 == input.len() / 4;
        let a = b64_val(chunk[0])
            .ok_or_else(|| ImportError::new("carácter base64 inválido en URI data:"))?;
        let b = b64_val(chunk[1])
            .ok_or_else(|| ImportError::new("carácter base64 inválido en URI data:"))?;
        out.push((a << 2) | (b >> 4));

        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' || (b & 0x0F) != 0 {
                return Err(ImportError::new("relleno base64 inválido en URI data:"));
            }
            break;
        }
        let c = b64_val(chunk[2])
            .ok_or_else(|| ImportError::new("carácter base64 inválido en URI data:"))?;
        out.push((b << 4) | (c >> 2));

        if chunk[3] == b'=' {
            if !is_last || (c & 0x03) != 0 {
                return Err(ImportError::new("relleno base64 inválido en URI data:"));
            }
            break;
        }
        let d = b64_val(chunk[3])
            .ok_or_else(|| ImportError::new("carácter base64 inválido en URI data:"))?;
        out.push((c << 6) | d);
    }
    Ok(out)
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Contenedor GLB y utilidades JSON estrictas
// ---------------------------------------------------------------------------

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| ImportError::new("lectura u32 fuera de rango"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

struct ParsedGlb {
    root: Map<String, Value>,
    bin: Option<Vec<u8>>,
}

fn parse_glb(bytes: &[u8]) -> Result<ParsedGlb> {
    if bytes.len() < 12 {
        return Err(ImportError::new("archivo GLB truncado (menos de 12 bytes)"));
    }
    let magic = read_u32_le(bytes, 0)?;
    if magic != GLB_MAGIC {
        return Err(ImportError::new("cabecera mágica GLB inválida"));
    }
    let version = read_u32_le(bytes, 4)?;
    if version != GLB_VERSION {
        return Err(ImportError::new(format!(
            "versión GLB no soportada: {version} (se requiere 2)"
        )));
    }
    let declared_len = read_u32_le(bytes, 8)? as usize;
    if declared_len != bytes.len() || declared_len < 12 || !declared_len.is_multiple_of(4) {
        return Err(ImportError::new(format!(
            "longitud total GLB inválida: declarada {declared_len}, real {}",
            bytes.len()
        )));
    }

    let mut offset = 12usize;
    let mut json_chunk: Option<&[u8]> = None;
    let mut bin_chunk: Option<Vec<u8>> = None;

    while offset < bytes.len() {
        let header_end = offset
            .checked_add(8)
            .ok_or_else(|| ImportError::new("desbordamiento en cabecera de chunk GLB"))?;
        if header_end > bytes.len() {
            return Err(ImportError::new("cabecera de chunk GLB truncada"));
        }
        let chunk_len = read_u32_le(bytes, offset)? as usize;
        let chunk_type = read_u32_le(bytes, offset + 4)?;
        if !chunk_len.is_multiple_of(4) {
            return Err(ImportError::new(format!(
                "chunk GLB con longitud no alineada a 4 bytes: {chunk_len}"
            )));
        }
        let chunk_end = header_end
            .checked_add(chunk_len)
            .ok_or_else(|| ImportError::new("desbordamiento en longitud de chunk GLB"))?;
        if chunk_end > bytes.len() {
            return Err(ImportError::new("chunk GLB truncado fuera de archivo"));
        }
        let data = &bytes[header_end..chunk_end];
        match chunk_type {
            GLB_CHUNK_JSON => {
                if json_chunk.is_some() || bin_chunk.is_some() {
                    return Err(ImportError::new(
                        "el chunk JSON de GLB debe ser único y el primero",
                    ));
                }
                if data.len() as u64 > MAX_JSON_BYTES {
                    return Err(ImportError::new(format!(
                        "chunk JSON de GLB excede el límite de {MAX_JSON_BYTES} bytes"
                    )));
                }
                if data.contains(&0) {
                    return Err(ImportError::new(
                        "chunk JSON de GLB contiene bytes nulos inválidos",
                    ));
                }
                json_chunk = Some(data);
            }
            GLB_CHUNK_BIN => {
                if json_chunk.is_none() || bin_chunk.is_some() {
                    return Err(ImportError::new(
                        "el chunk BIN de GLB debe ir justo después del JSON y ser único",
                    ));
                }
                bin_chunk = Some(data.to_vec());
            }
            _ => {
                return Err(ImportError::new(format!(
                    "tipo de chunk GLB no soportado: 0x{chunk_type:08X}"
                )));
            }
        }
        offset = chunk_end;
    }

    let raw_json =
        json_chunk.ok_or_else(|| ImportError::new("el archivo GLB no contiene chunk JSON"))?;
    let root = parse_json_root(raw_json)?;
    Ok(ParsedGlb {
        root,
        bin: bin_chunk,
    })
}

fn parse_json_root(bytes: &[u8]) -> Result<Map<String, Value>> {
    let val: Value = serde_json::from_slice(bytes)
        .map_err(|e| ImportError::new(format!("JSON glTF inválido: {e}")))?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err(ImportError::new("la raíz glTF debe ser un objeto JSON")),
    }
}

fn req_obj<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    ctx: &str,
) -> Result<&'a Map<String, Value>> {
    obj.get(key)
        .and_then(Value::as_object)
        .ok_or_else(|| ImportError::new(format!("{ctx}: falta objeto '{key}'")))
}

fn opt_obj<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    ctx: &str,
) -> Result<Option<&'a Map<String, Value>>> {
    match obj.get(key) {
        None => Ok(None),
        Some(Value::Object(m)) => Ok(Some(m)),
        Some(_) => Err(ImportError::new(format!("{ctx}: '{key}' debe ser objeto"))),
    }
}

fn req_arr<'a>(obj: &'a Map<String, Value>, key: &str, ctx: &str) -> Result<&'a [Value]> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| ImportError::new(format!("{ctx}: falta arreglo '{key}'")))
}

fn opt_arr<'a>(obj: &'a Map<String, Value>, key: &str, ctx: &str) -> Result<Option<&'a [Value]>> {
    match obj.get(key) {
        None => Ok(None),
        Some(Value::Array(a)) => Ok(Some(a.as_slice())),
        Some(_) => Err(ImportError::new(format!("{ctx}: '{key}' debe ser arreglo"))),
    }
}

fn req_str<'a>(obj: &'a Map<String, Value>, key: &str, ctx: &str) -> Result<&'a str> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| ImportError::new(format!("{ctx}: falta cadena '{key}'")))
}

fn opt_str<'a>(obj: &'a Map<String, Value>, key: &str, ctx: &str) -> Result<Option<&'a str>> {
    match obj.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(ImportError::new(format!("{ctx}: '{key}' debe ser cadena"))),
    }
}

fn req_u64(obj: &Map<String, Value>, key: &str, ctx: &str) -> Result<u64> {
    obj.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| ImportError::new(format!("{ctx}: falta entero no negativo '{key}'")))
}

fn opt_u64(obj: &Map<String, Value>, key: &str, ctx: &str) -> Result<Option<u64>> {
    match obj.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| ImportError::new(format!("{ctx}: '{key}' debe ser entero no negativo"))),
    }
}

fn to_usize(v: u64, key: &str, ctx: &str) -> Result<usize> {
    usize::try_from(v).map_err(|_| ImportError::new(format!("{ctx}: '{key}' fuera de rango")))
}

fn req_usize(obj: &Map<String, Value>, key: &str, ctx: &str) -> Result<usize> {
    to_usize(req_u64(obj, key, ctx)?, key, ctx)
}

fn opt_usize(obj: &Map<String, Value>, key: &str, ctx: &str) -> Result<Option<usize>> {
    match opt_u64(obj, key, ctx)? {
        None => Ok(None),
        Some(v) => Ok(Some(to_usize(v, key, ctx)?)),
    }
}

fn opt_bool(obj: &Map<String, Value>, key: &str, ctx: &str) -> Result<Option<bool>> {
    match obj.get(key) {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(ImportError::new(format!(
            "{ctx}: '{key}' debe ser booleano"
        ))),
    }
}

fn read_f32_array<const N: usize>(arr: &[Value], ctx: &str) -> Result<[f32; N]> {
    if arr.len() != N {
        return Err(ImportError::new(format!(
            "{ctx}: se esperaban {N} números y hay {}",
            arr.len()
        )));
    }
    let mut out = [0.0f32; N];
    for (i, item) in arr.iter().enumerate() {
        let v = item
            .as_f64()
            .ok_or_else(|| ImportError::new(format!("{ctx}[{i}]: se esperaba número")))?
            as f32;
        if !v.is_finite() {
            return Err(ImportError::new(format!("{ctx}[{i}]: número no finito")));
        }
        out[i] = v;
    }
    Ok(out)
}

fn check_len(len: usize, max: usize, label: &str) -> Result<()> {
    if len > max {
        return Err(ImportError::new(format!(
            "{label} excede el límite de {max} ({len})"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Buffers, BufferViews y Accessors
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComponentType {
    Byte,
    UnsignedByte,
    Short,
    UnsignedShort,
    UnsignedInt,
    Float,
}

impl ComponentType {
    fn parse(code: u64, ctx: &str) -> Result<Self> {
        match code {
            5120 => Ok(Self::Byte),
            5121 => Ok(Self::UnsignedByte),
            5122 => Ok(Self::Short),
            5123 => Ok(Self::UnsignedShort),
            5125 => Ok(Self::UnsignedInt),
            5126 => Ok(Self::Float),
            _ => Err(ImportError::new(format!(
                "{ctx}: componentType no soportado ({code})"
            ))),
        }
    }

    fn size(self) -> usize {
        match self {
            Self::Byte | Self::UnsignedByte => 1,
            Self::Short | Self::UnsignedShort => 2,
            Self::UnsignedInt | Self::Float => 4,
        }
    }

    fn allows_normalized(self) -> bool {
        matches!(
            self,
            Self::Byte | Self::UnsignedByte | Self::Short | Self::UnsignedShort
        )
    }

    fn read_normalized(self, slice: &[u8]) -> f32 {
        match self {
            Self::Byte => (f32::from(slice[0] as i8) / 127.0).max(-1.0),
            Self::UnsignedByte => f32::from(slice[0]) / 255.0,
            Self::Short => {
                (f32::from(i16::from_le_bytes([slice[0], slice[1]])) / 32_767.0).max(-1.0)
            }
            Self::UnsignedShort => f32::from(u16::from_le_bytes([slice[0], slice[1]])) / 65_535.0,
            Self::Float | Self::UnsignedInt => {
                unreachable!("read_normalized solo se invoca tras validar allows_normalized")
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccessorType {
    Scalar,
    Vec2,
    Vec3,
    Vec4,
    Mat2,
    Mat3,
    Mat4,
}

impl AccessorType {
    fn parse(s: &str, ctx: &str) -> Result<Self> {
        match s {
            "SCALAR" => Ok(Self::Scalar),
            "VEC2" => Ok(Self::Vec2),
            "VEC3" => Ok(Self::Vec3),
            "VEC4" => Ok(Self::Vec4),
            "MAT2" => Ok(Self::Mat2),
            "MAT3" => Ok(Self::Mat3),
            "MAT4" => Ok(Self::Mat4),
            _ => Err(ImportError::new(format!(
                "{ctx}: tipo de accessor no soportado '{s}'"
            ))),
        }
    }

    fn components(self) -> usize {
        match self {
            Self::Scalar => 1,
            Self::Vec2 => 2,
            Self::Vec3 => 3,
            Self::Vec4 | Self::Mat2 => 4,
            Self::Mat3 => 9,
            Self::Mat4 => 16,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct BufferView {
    buffer: usize,
    byte_offset: usize,
    byte_length: usize,
    byte_stride: Option<usize>,
    target: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
struct Accessor {
    buffer_view: Option<usize>,
    byte_offset: usize,
    component_type: ComponentType,
    normalized: bool,
    count: usize,
    kind: AccessorType,
    is_sparse: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StridePolicy {
    Allow,
    TightOnly,
}

struct BinaryStore {
    buffers: Vec<Vec<u8>>,
    views: Vec<BufferView>,
    accessors: Vec<Accessor>,
}

struct ResolvedAccessor<'a> {
    buf: &'a [u8],
    base: usize,
    stride: usize,
    count: usize,
    component_type: ComponentType,
    normalized: bool,
}

impl BinaryStore {
    fn accessor(&self, idx: usize, ctx: &str) -> Result<&Accessor> {
        self.accessors.get(idx).ok_or_else(|| {
            ImportError::new(format!("{ctx}: índice de accessor {idx} fuera de rango"))
        })
    }

    /// Valida límites, alineación y stride y devuelve la vista lista para lectura.
    fn resolve_slice(
        &self,
        idx: usize,
        expected_kind: AccessorType,
        expected_target: Option<u64>,
        stride_policy: StridePolicy,
        ctx: &str,
    ) -> Result<ResolvedAccessor<'_>> {
        let acc = self.accessor(idx, ctx)?;
        if acc.is_sparse {
            return Err(ImportError::new(format!(
                "{ctx}: accessor {idx} usa codificación sparse no soportada"
            )));
        }
        let view_idx = acc.buffer_view.ok_or_else(|| {
            ImportError::new(format!(
                "{ctx}: accessor {idx} sin bufferView (relleno cero implícito no soportado)"
            ))
        })?;
        if acc.kind != expected_kind {
            return Err(ImportError::new(format!(
                "{ctx}: accessor {idx} tiene tipo {:?}, se esperaba {:?}",
                acc.kind, expected_kind
            )));
        }
        let view = self.views.get(view_idx).ok_or_else(|| {
            ImportError::new(format!("{ctx}: bufferView {view_idx} fuera de rango"))
        })?;
        if let (Some(want), Some(got)) = (expected_target, view.target) {
            if want != got {
                return Err(ImportError::new(format!(
                    "{ctx}: bufferView {view_idx} tiene target {got}, se esperaba {want}"
                )));
            }
        }
        if stride_policy == StridePolicy::TightOnly && view.byte_stride.is_some() {
            return Err(ImportError::new(format!(
                "{ctx}: bufferView {view_idx} no puede definir byteStride en este contexto"
            )));
        }
        let comp_size = acc.component_type.size();
        if acc.byte_offset % comp_size != 0 {
            return Err(ImportError::new(format!(
                "{ctx}: accessor {idx} con byteOffset {} no alineado a {comp_size}",
                acc.byte_offset
            )));
        }
        let elem_size = comp_size
            .checked_mul(acc.kind.components())
            .ok_or_else(|| {
                ImportError::new(format!("{ctx}: desbordamiento de tamaño de elemento"))
            })?;
        let stride = view.byte_stride.unwrap_or(elem_size);
        if stride < elem_size || stride % comp_size != 0 {
            return Err(ImportError::new(format!(
                "{ctx}: byteStride {stride} incompatible con elemento de {elem_size} bytes"
            )));
        }
        let span = acc
            .count
            .checked_sub(1)
            .and_then(|n| n.checked_mul(stride))
            .and_then(|n| n.checked_add(elem_size))
            .ok_or_else(|| {
                ImportError::new(format!("{ctx}: desbordamiento de tamaño de accessor"))
            })?;
        let local_end = acc.byte_offset.checked_add(span).ok_or_else(|| {
            ImportError::new(format!("{ctx}: desbordamiento de offset en accessor"))
        })?;
        if local_end > view.byte_length {
            return Err(ImportError::new(format!(
                "{ctx}: accessor {idx} excede bufferView {view_idx} ({local_end} > {})",
                view.byte_length
            )));
        }
        let abs_offset = view
            .byte_offset
            .checked_add(acc.byte_offset)
            .ok_or_else(|| ImportError::new(format!("{ctx}: desbordamiento de offset absoluto")))?;
        if abs_offset % comp_size != 0 {
            return Err(ImportError::new(format!(
                "{ctx}: offset efectivo {abs_offset} no alineado a {comp_size}"
            )));
        }
        let buf = self.buffers.get(view.buffer).ok_or_else(|| {
            ImportError::new(format!("{ctx}: buffer {} fuera de rango", view.buffer))
        })?;
        let abs_end = abs_offset
            .checked_add(span)
            .ok_or_else(|| ImportError::new(format!("{ctx}: desbordamiento de fin en buffer")))?;
        if abs_end > buf.len() {
            return Err(ImportError::new(format!(
                "{ctx}: accessor {idx} excede buffer {} ({abs_end} > {})",
                view.buffer,
                buf.len()
            )));
        }
        Ok(ResolvedAccessor {
            buf,
            base: abs_offset,
            stride,
            count: acc.count,
            component_type: acc.component_type,
            normalized: acc.normalized,
        })
    }

    fn read_scalars_f32(&self, idx: usize, max_count: usize, ctx: &str) -> Result<Vec<f32>> {
        let ra = self.resolve_slice(
            idx,
            AccessorType::Scalar,
            None,
            StridePolicy::TightOnly,
            ctx,
        )?;
        if ra.component_type != ComponentType::Float || ra.normalized {
            return Err(ImportError::new(format!(
                "{ctx}: se esperaba SCALAR FLOAT sin normalizar"
            )));
        }
        check_len(ra.count, max_count, ctx)?;
        let mut out = Vec::with_capacity(ra.count);
        for i in 0..ra.count {
            let p = ra.base + i * ra.stride;
            let v = f32::from_le_bytes([ra.buf[p], ra.buf[p + 1], ra.buf[p + 2], ra.buf[p + 3]]);
            if !v.is_finite() {
                return Err(ImportError::new(format!("{ctx}[{i}]: valor no finito")));
            }
            out.push(v);
        }
        Ok(out)
    }

    fn read_indices(&self, idx: usize, max_count: usize, ctx: &str) -> Result<Vec<u32>> {
        let ra = self.resolve_slice(
            idx,
            AccessorType::Scalar,
            Some(TARGET_ELEMENT_ARRAY_BUFFER),
            StridePolicy::TightOnly,
            ctx,
        )?;
        if ra.normalized {
            return Err(ImportError::new(format!(
                "{ctx}: los índices no pueden estar normalizados"
            )));
        }
        check_len(ra.count, max_count, ctx)?;
        let mut out = Vec::with_capacity(ra.count);
        for i in 0..ra.count {
            let p = ra.base + i * ra.stride;
            let v = match ra.component_type {
                ComponentType::UnsignedByte => u32::from(ra.buf[p]),
                ComponentType::UnsignedShort => {
                    u32::from(u16::from_le_bytes([ra.buf[p], ra.buf[p + 1]]))
                }
                ComponentType::UnsignedInt => {
                    u32::from_le_bytes([ra.buf[p], ra.buf[p + 1], ra.buf[p + 2], ra.buf[p + 3]])
                }
                _ => {
                    return Err(ImportError::new(format!(
                        "{ctx}: tipo de índice no soportado ({:?})",
                        ra.component_type
                    )));
                }
            };
            out.push(v);
        }
        Ok(out)
    }

    fn read_vec3_f32(
        &self,
        idx: usize,
        target: Option<u64>,
        stride_policy: StridePolicy,
        max_count: usize,
        ctx: &str,
    ) -> Result<Vec<Vec3>> {
        let ra = self.resolve_slice(idx, AccessorType::Vec3, target, stride_policy, ctx)?;
        if ra.component_type != ComponentType::Float || ra.normalized {
            return Err(ImportError::new(format!(
                "{ctx}: se esperaba VEC3 FLOAT sin normalizar"
            )));
        }
        check_len(ra.count, max_count, ctx)?;
        let mut out = Vec::with_capacity(ra.count);
        for i in 0..ra.count {
            let p = ra.base + i * ra.stride;
            let x = f32::from_le_bytes([ra.buf[p], ra.buf[p + 1], ra.buf[p + 2], ra.buf[p + 3]]);
            let y =
                f32::from_le_bytes([ra.buf[p + 4], ra.buf[p + 5], ra.buf[p + 6], ra.buf[p + 7]]);
            let z =
                f32::from_le_bytes([ra.buf[p + 8], ra.buf[p + 9], ra.buf[p + 10], ra.buf[p + 11]]);
            if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                return Err(ImportError::new(format!("{ctx}[{i}]: vector no finito")));
            }
            out.push(Vec3::new(x, y, z));
        }
        Ok(out)
    }

    fn read_quats(&self, idx: usize, max_count: usize, ctx: &str) -> Result<Vec<Quat>> {
        let ra = self.resolve_slice(idx, AccessorType::Vec4, None, StridePolicy::TightOnly, ctx)?;
        let is_float = ra.component_type == ComponentType::Float && !ra.normalized;
        let is_norm_int = ra.component_type.allows_normalized() && ra.normalized;
        if !is_float && !is_norm_int {
            return Err(ImportError::new(format!(
                "{ctx}: rotación debe ser VEC4 FLOAT o entero normalizado"
            )));
        }
        check_len(ra.count, max_count, ctx)?;
        let cs = ra.component_type.size();
        let mut out = Vec::with_capacity(ra.count);
        for i in 0..ra.count {
            let p = ra.base + i * ra.stride;
            let vals = if is_float {
                [
                    f32::from_le_bytes([ra.buf[p], ra.buf[p + 1], ra.buf[p + 2], ra.buf[p + 3]]),
                    f32::from_le_bytes([
                        ra.buf[p + 4],
                        ra.buf[p + 5],
                        ra.buf[p + 6],
                        ra.buf[p + 7],
                    ]),
                    f32::from_le_bytes([
                        ra.buf[p + 8],
                        ra.buf[p + 9],
                        ra.buf[p + 10],
                        ra.buf[p + 11],
                    ]),
                    f32::from_le_bytes([
                        ra.buf[p + 12],
                        ra.buf[p + 13],
                        ra.buf[p + 14],
                        ra.buf[p + 15],
                    ]),
                ]
            } else {
                [
                    ra.component_type.read_normalized(&ra.buf[p..p + cs]),
                    ra.component_type
                        .read_normalized(&ra.buf[p + cs..p + 2 * cs]),
                    ra.component_type
                        .read_normalized(&ra.buf[p + 2 * cs..p + 3 * cs]),
                    ra.component_type
                        .read_normalized(&ra.buf[p + 3 * cs..p + 4 * cs]),
                ]
            };
            out.push(validate_unit_quat(vals, &format!("{ctx}[{i}]"))?);
        }
        Ok(out)
    }

    fn read_joints(&self, idx: usize, max_count: usize, ctx: &str) -> Result<Vec<[u16; 4]>> {
        let ra = self.resolve_slice(
            idx,
            AccessorType::Vec4,
            Some(TARGET_ARRAY_BUFFER),
            StridePolicy::Allow,
            ctx,
        )?;
        if ra.normalized {
            return Err(ImportError::new(format!(
                "{ctx}: JOINTS_0 no puede estar normalizado"
            )));
        }
        check_len(ra.count, max_count, ctx)?;
        let mut out = Vec::with_capacity(ra.count);
        for i in 0..ra.count {
            let p = ra.base + i * ra.stride;
            let row = match ra.component_type {
                ComponentType::UnsignedByte => [
                    u16::from(ra.buf[p]),
                    u16::from(ra.buf[p + 1]),
                    u16::from(ra.buf[p + 2]),
                    u16::from(ra.buf[p + 3]),
                ],
                ComponentType::UnsignedShort => [
                    u16::from_le_bytes([ra.buf[p], ra.buf[p + 1]]),
                    u16::from_le_bytes([ra.buf[p + 2], ra.buf[p + 3]]),
                    u16::from_le_bytes([ra.buf[p + 4], ra.buf[p + 5]]),
                    u16::from_le_bytes([ra.buf[p + 6], ra.buf[p + 7]]),
                ],
                _ => {
                    return Err(ImportError::new(format!(
                        "{ctx}: JOINTS_0 debe ser UNSIGNED_BYTE o UNSIGNED_SHORT"
                    )));
                }
            };
            out.push(row);
        }
        Ok(out)
    }

    fn read_weights(&self, idx: usize, max_count: usize, ctx: &str) -> Result<Vec<[f32; 4]>> {
        let ra = self.resolve_slice(
            idx,
            AccessorType::Vec4,
            Some(TARGET_ARRAY_BUFFER),
            StridePolicy::Allow,
            ctx,
        )?;
        let is_float = ra.component_type == ComponentType::Float && !ra.normalized;
        let is_norm_u = matches!(
            ra.component_type,
            ComponentType::UnsignedByte | ComponentType::UnsignedShort
        ) && ra.normalized;
        if !is_float && !is_norm_u {
            return Err(ImportError::new(format!(
                "{ctx}: WEIGHTS_0 debe ser FLOAT o UNSIGNED_BYTE/UNSIGNED_SHORT normalizado"
            )));
        }
        check_len(ra.count, max_count, ctx)?;
        let cs = ra.component_type.size();
        let mut out = Vec::with_capacity(ra.count);
        for i in 0..ra.count {
            let p = ra.base + i * ra.stride;
            let row = if is_float {
                [
                    f32::from_le_bytes([ra.buf[p], ra.buf[p + 1], ra.buf[p + 2], ra.buf[p + 3]]),
                    f32::from_le_bytes([
                        ra.buf[p + 4],
                        ra.buf[p + 5],
                        ra.buf[p + 6],
                        ra.buf[p + 7],
                    ]),
                    f32::from_le_bytes([
                        ra.buf[p + 8],
                        ra.buf[p + 9],
                        ra.buf[p + 10],
                        ra.buf[p + 11],
                    ]),
                    f32::from_le_bytes([
                        ra.buf[p + 12],
                        ra.buf[p + 13],
                        ra.buf[p + 14],
                        ra.buf[p + 15],
                    ]),
                ]
            } else {
                [
                    ra.component_type.read_normalized(&ra.buf[p..p + cs]),
                    ra.component_type
                        .read_normalized(&ra.buf[p + cs..p + 2 * cs]),
                    ra.component_type
                        .read_normalized(&ra.buf[p + 2 * cs..p + 3 * cs]),
                    ra.component_type
                        .read_normalized(&ra.buf[p + 3 * cs..p + 4 * cs]),
                ]
            };
            if !row.iter().all(|w| w.is_finite() && *w >= 0.0) {
                return Err(ImportError::new(format!(
                    "{ctx}[{i}]: peso negativo o no finito"
                )));
            }
            out.push(row);
        }
        Ok(out)
    }

    fn read_mat4_f32(&self, idx: usize, max_count: usize, ctx: &str) -> Result<Vec<Mat4>> {
        let ra = self.resolve_slice(idx, AccessorType::Mat4, None, StridePolicy::TightOnly, ctx)?;
        if ra.component_type != ComponentType::Float || ra.normalized {
            return Err(ImportError::new(format!(
                "{ctx}: se esperaba MAT4 FLOAT sin normalizar"
            )));
        }
        check_len(ra.count, max_count, ctx)?;
        let mut out = Vec::with_capacity(ra.count);
        for i in 0..ra.count {
            let p = ra.base + i * ra.stride;
            let mut cols = [0.0f32; 16];
            for (k, slot) in cols.iter_mut().enumerate() {
                let q = p + k * 4;
                let v =
                    f32::from_le_bytes([ra.buf[q], ra.buf[q + 1], ra.buf[q + 2], ra.buf[q + 3]]);
                if !v.is_finite() {
                    return Err(ImportError::new(format!(
                        "{ctx}[{i}]: matriz con valor no finito"
                    )));
                }
                *slot = v;
            }
            out.push(Mat4::from_cols_array(&cols));
        }
        Ok(out)
    }
}

fn load_binary_store(
    root: &Map<String, Value>,
    base_dir: &Path,
    bin_chunk: Option<Vec<u8>>,
    is_glb: bool,
) -> Result<BinaryStore> {
    let raw_buffers = opt_arr(root, "buffers", "raíz")?.unwrap_or(&[]);
    check_len(raw_buffers.len(), MAX_BUFFERS, "buffers")?;
    let mut buffers = Vec::with_capacity(raw_buffers.len());
    let mut total_bytes = 0usize;
    let mut bin_slot = bin_chunk;

    for (i, item) in raw_buffers.iter().enumerate() {
        let ctx = format!("buffers[{i}]");
        let obj = item
            .as_object()
            .ok_or_else(|| ImportError::new(format!("{ctx}: debe ser objeto")))?;
        let byte_length_u64 = req_u64(obj, "byteLength", &ctx)?;
        if byte_length_u64 == 0 || byte_length_u64 > MAX_FILE_BYTES {
            return Err(ImportError::new(format!(
                "{ctx}: byteLength fuera de rango ({byte_length_u64})"
            )));
        }
        let byte_length = to_usize(byte_length_u64, "byteLength", &ctx)?;
        total_bytes = total_bytes
            .checked_add(byte_length)
            .ok_or_else(|| ImportError::new("desbordamiento en tamaño total de buffers"))?;
        if total_bytes > MAX_TOTAL_BUFFER_BYTES {
            return Err(ImportError::new(format!(
                "el tamaño acumulado de buffers excede {MAX_TOTAL_BUFFER_BYTES} bytes"
            )));
        }

        let uri = opt_str(obj, "uri", &ctx)?;
        let data = match (is_glb, i, uri) {
            (true, 0, None) => {
                let mut bin = bin_slot.take().ok_or_else(|| {
                    ImportError::new("buffers[0] requiere un chunk BIN en el GLB")
                })?;
                if bin.len() < byte_length || bin.len() - byte_length > 3 {
                    return Err(ImportError::new(format!(
                        "{ctx}: byteLength ({byte_length}) no coincide con el chunk BIN ({} bytes)",
                        bin.len()
                    )));
                }
                bin.truncate(byte_length);
                bin
            }
            (true, _, None) => {
                return Err(ImportError::new(format!(
                    "{ctx}: solo buffers[0] puede omitir uri en GLB"
                )));
            }
            (true, _, Some(_)) => {
                return Err(ImportError::new(format!(
                    "{ctx}: no se permiten URIs externas o adicionales en GLB"
                )));
            }
            (false, _, None) => {
                return Err(ImportError::new(format!(
                    "{ctx}: falta 'uri' en documento glTF"
                )));
            }
            (false, _, Some(u)) if u.starts_with("data:") => {
                let cap = usize::try_from(MAX_FILE_BYTES).unwrap_or(usize::MAX);
                let mut decoded = decode_data_uri(u, cap)?;
                if decoded.len() < byte_length {
                    return Err(ImportError::new(format!(
                        "{ctx}: buffer data: truncado ({} < {byte_length})",
                        decoded.len()
                    )));
                }
                decoded.truncate(byte_length);
                decoded
            }
            (false, _, Some(u)) => {
                let resolved = resolve_buffer_path(base_dir, u)?;
                let mut file_bytes = read_bounded_file(&resolved, MAX_FILE_BYTES, &ctx)?;
                if file_bytes.len() < byte_length {
                    return Err(ImportError::new(format!(
                        "{ctx}: buffer externo truncado ({} < {byte_length})",
                        file_bytes.len()
                    )));
                }
                file_bytes.truncate(byte_length);
                file_bytes
            }
        };
        buffers.push(data);
    }

    if bin_slot.is_some() {
        return Err(ImportError::new(
            "el GLB contiene un chunk BIN sin buffer[0] asociado",
        ));
    }

    let raw_views = opt_arr(root, "bufferViews", "raíz")?.unwrap_or(&[]);
    check_len(raw_views.len(), MAX_BUFFER_VIEWS, "bufferViews")?;
    let mut views = Vec::with_capacity(raw_views.len());
    for (i, item) in raw_views.iter().enumerate() {
        let ctx = format!("bufferViews[{i}]");
        let obj = item
            .as_object()
            .ok_or_else(|| ImportError::new(format!("{ctx}: debe ser objeto")))?;
        let buffer = req_usize(obj, "buffer", &ctx)?;
        let buf_len = buffers
            .get(buffer)
            .ok_or_else(|| ImportError::new(format!("{ctx}: buffer {buffer} fuera de rango")))?
            .len();
        let byte_offset = opt_usize(obj, "byteOffset", &ctx)?.unwrap_or(0);
        let byte_length = req_usize(obj, "byteLength", &ctx)?;
        if byte_length == 0 {
            return Err(ImportError::new(format!(
                "{ctx}: byteLength debe ser mayor que 0"
            )));
        }
        let end = byte_offset
            .checked_add(byte_length)
            .ok_or_else(|| ImportError::new(format!("{ctx}: desbordamiento de offset")))?;
        if end > buf_len {
            return Err(ImportError::new(format!(
                "{ctx}: rango fuera de buffer ({end} > {buf_len})"
            )));
        }
        let byte_stride = opt_usize(obj, "byteStride", &ctx)?;
        if let Some(stride) = byte_stride {
            if !(4..=252).contains(&stride) || stride % 4 != 0 {
                return Err(ImportError::new(format!(
                    "{ctx}: byteStride inválido ({stride}; debe ser múltiplo de 4 en 4..=252)"
                )));
            }
        }
        let target = opt_u64(obj, "target", &ctx)?;
        if let Some(t) = target {
            if t != TARGET_ARRAY_BUFFER && t != TARGET_ELEMENT_ARRAY_BUFFER {
                return Err(ImportError::new(format!(
                    "{ctx}: target no soportado ({t})"
                )));
            }
        }
        views.push(BufferView {
            buffer,
            byte_offset,
            byte_length,
            byte_stride,
            target,
        });
    }

    let raw_accessors = opt_arr(root, "accessors", "raíz")?.unwrap_or(&[]);
    check_len(raw_accessors.len(), MAX_ACCESSORS, "accessors")?;
    let mut accessors = Vec::with_capacity(raw_accessors.len());
    for (i, item) in raw_accessors.iter().enumerate() {
        let ctx = format!("accessors[{i}]");
        let obj = item
            .as_object()
            .ok_or_else(|| ImportError::new(format!("{ctx}: debe ser objeto")))?;
        let buffer_view = opt_usize(obj, "bufferView", &ctx)?;
        let byte_offset = opt_usize(obj, "byteOffset", &ctx)?.unwrap_or(0);
        let component_type = ComponentType::parse(req_u64(obj, "componentType", &ctx)?, &ctx)?;
        let normalized = opt_bool(obj, "normalized", &ctx)?.unwrap_or(false);
        if normalized && !component_type.allows_normalized() {
            return Err(ImportError::new(format!(
                "{ctx}: normalized no es válido para {component_type:?}"
            )));
        }
        let count = req_usize(obj, "count", &ctx)?;
        if count == 0 {
            return Err(ImportError::new(format!(
                "{ctx}: count debe ser mayor que 0"
            )));
        }
        let kind = AccessorType::parse(req_str(obj, "type", &ctx)?, &ctx)?;
        let is_sparse = obj.contains_key("sparse");
        accessors.push(Accessor {
            buffer_view,
            byte_offset,
            component_type,
            normalized,
            count,
            kind,
            is_sparse,
        });
    }

    Ok(BinaryStore {
        buffers,
        views,
        accessors,
    })
}

// ---------------------------------------------------------------------------
// Transformaciones rígidas con escala positiva uniforme y grafo de nodos
// ---------------------------------------------------------------------------

/// Transformación de semejanza propia: `T(t) * R(r) * S(s)` con `s > 0` y sin cizalla.
#[derive(Clone, Copy, Debug)]
struct SimTransform {
    translation: Vec3,
    rotation: Quat,
    scale: f32,
}

impl SimTransform {
    const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: 1.0,
    };

    fn compose(self, child: Self) -> Self {
        Self {
            translation: self.translation + self.rotation * (child.translation * self.scale),
            rotation: (self.rotation * child.rotation).normalize(),
            scale: self.scale * child.scale,
        }
    }

    fn transform_point(self, p: Vec3) -> Vec3 {
        self.translation + self.rotation * (p * self.scale)
    }
}

fn validate_unit_quat(raw: [f32; 4], ctx: &str) -> Result<Quat> {
    if !raw.iter().all(|v| v.is_finite()) {
        return Err(ImportError::new(format!("{ctx}: cuaternión no finito")));
    }
    let q = Quat::from_array(raw);
    let len_sq = q.length_squared();
    if !(0.81..=1.21).contains(&len_sq) {
        return Err(ImportError::new(format!(
            "{ctx}: cuaternión no unitario (norma² = {len_sq})"
        )));
    }
    Ok(q.normalize())
}

fn validate_uniform_scale(raw: [f32; 3], ctx: &str) -> Result<f32> {
    if !raw.iter().all(|v| v.is_finite()) {
        return Err(ImportError::new(format!("{ctx}: escala no finita")));
    }
    if raw.iter().any(|&v| v <= 1e-6) {
        return Err(ImportError::new(format!(
            "{ctx}: escala negativa o nula no permitida ({raw:?})"
        )));
    }
    let max_s = raw[0].max(raw[1]).max(raw[2]);
    let min_s = raw[0].min(raw[1]).min(raw[2]);
    if max_s - min_s > RIGID_EPS * max_s.max(1.0) {
        return Err(ImportError::new(format!(
            "{ctx}: escala no uniforme no permitida ({raw:?}); aplica escala antes de exportar"
        )));
    }
    Ok((raw[0] + raw[1] + raw[2]) / 3.0)
}

fn decompose_rigid_matrix(m: Mat4, ctx: &str) -> Result<SimTransform> {
    let cols = m.to_cols_array_2d();
    if !cols.iter().flatten().all(|v| v.is_finite()) {
        return Err(ImportError::new(format!("{ctx}: matriz no finita")));
    }
    if cols[0][3].abs() > RIGID_EPS
        || cols[1][3].abs() > RIGID_EPS
        || cols[2][3].abs() > RIGID_EPS
        || (cols[3][3] - 1.0).abs() > RIGID_EPS
    {
        return Err(ImportError::new(format!(
            "{ctx}: la última fila de la matriz no es [0, 0, 0, 1]"
        )));
    }
    let c0 = Vec3::new(cols[0][0], cols[0][1], cols[0][2]);
    let c1 = Vec3::new(cols[1][0], cols[1][1], cols[1][2]);
    let c2 = Vec3::new(cols[2][0], cols[2][1], cols[2][2]);
    let sx = c0.length();
    let sy = c1.length();
    let sz = c2.length();
    let scale = validate_uniform_scale([sx, sy, sz], ctx)?;

    let u0 = c0 / sx;
    let u1 = c1 / sy;
    let u2 = c2 / sz;
    if u0.dot(u1).abs() > RIGID_EPS || u0.dot(u2).abs() > RIGID_EPS || u1.dot(u2).abs() > RIGID_EPS
    {
        return Err(ImportError::new(format!(
            "{ctx}: matriz con cizalla o deformación no permitida"
        )));
    }
    if u0.cross(u1).dot(u2) <= 0.0 {
        return Err(ImportError::new(format!(
            "{ctx}: matriz con reflexión (determinante negativo) no permitida"
        )));
    }
    let rot_mat = Mat4::from_cols(
        u0.extend(0.0),
        u1.extend(0.0),
        u2.extend(0.0),
        Vec3::ZERO.extend(1.0),
    );
    let rotation = Quat::from_mat4(&rot_mat).normalize();
    let translation = Vec3::new(cols[3][0], cols[3][1], cols[3][2]);
    Ok(SimTransform {
        translation,
        rotation,
        scale,
    })
}

struct ParsedNode {
    name: Option<String>,
    children: Vec<usize>,
    parent: Option<usize>,
    local: SimTransform,
    world: SimTransform,
    mesh: Option<usize>,
    skin: Option<usize>,
    is_non_bone_leaf_hint: bool,
    in_scene: bool,
}

fn parse_nodes_and_scene(root: &Map<String, Value>) -> Result<(Vec<ParsedNode>, Vec<usize>)> {
    let raw_nodes = req_arr(root, "nodes", "raíz")?;
    if raw_nodes.is_empty() {
        return Err(ImportError::new("el documento no contiene nodos"));
    }
    check_len(raw_nodes.len(), MAX_NODES, "nodes")?;

    let mut nodes = Vec::with_capacity(raw_nodes.len());
    for (i, item) in raw_nodes.iter().enumerate() {
        let ctx = format!("nodes[{i}]");
        let obj = item
            .as_object()
            .ok_or_else(|| ImportError::new(format!("{ctx}: debe ser objeto")))?;
        if obj.contains_key("weights") {
            return Err(ImportError::new(format!(
                "{ctx}: pesos de morph target no soportados"
            )));
        }
        let has_matrix = obj.contains_key("matrix");
        let has_trs = obj.contains_key("translation")
            || obj.contains_key("rotation")
            || obj.contains_key("scale");
        if has_matrix && has_trs {
            return Err(ImportError::new(format!(
                "{ctx}: no puede definir matrix y TRS al mismo tiempo"
            )));
        }
        let local = if let Some(mat_arr) = opt_arr(obj, "matrix", &ctx)? {
            let vals = read_f32_array::<16>(mat_arr, &format!("{ctx}.matrix"))?;
            decompose_rigid_matrix(Mat4::from_cols_array(&vals), &ctx)?
        } else {
            let translation = match opt_arr(obj, "translation", &ctx)? {
                Some(a) => Vec3::from_array(read_f32_array::<3>(a, &format!("{ctx}.translation"))?),
                None => Vec3::ZERO,
            };
            let rotation = match opt_arr(obj, "rotation", &ctx)? {
                Some(a) => validate_unit_quat(
                    read_f32_array::<4>(a, &format!("{ctx}.rotation"))?,
                    &format!("{ctx}.rotation"),
                )?,
                None => Quat::IDENTITY,
            };
            let scale = match opt_arr(obj, "scale", &ctx)? {
                Some(a) => validate_uniform_scale(
                    read_f32_array::<3>(a, &format!("{ctx}.scale"))?,
                    &format!("{ctx}.scale"),
                )?,
                None => 1.0,
            };
            SimTransform {
                translation,
                rotation,
                scale,
            }
        };

        let mut children = Vec::new();
        if let Some(ch_arr) = opt_arr(obj, "children", &ctx)? {
            for (ci, cv) in ch_arr.iter().enumerate() {
                let raw = cv.as_u64().ok_or_else(|| {
                    ImportError::new(format!("{ctx}.children[{ci}]: índice inválido"))
                })?;
                let child = to_usize(raw, "children", &ctx)?;
                if child >= raw_nodes.len() {
                    return Err(ImportError::new(format!(
                        "{ctx}.children[{ci}]: nodo {child} fuera de rango"
                    )));
                }
                children.push(child);
            }
        }

        let name = opt_str(obj, "name", &ctx)?
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mesh = opt_usize(obj, "mesh", &ctx)?;
        let skin = opt_usize(obj, "skin", &ctx)?;
        let has_camera = obj.contains_key("camera");
        let has_light_ext = opt_obj(obj, "extensions", &ctx)?
            .map(|e| e.contains_key("KHR_lights_punctual"))
            .unwrap_or(false);

        nodes.push(ParsedNode {
            name,
            children,
            parent: None,
            local,
            world: SimTransform::IDENTITY,
            mesh,
            skin,
            is_non_bone_leaf_hint: has_camera || has_light_ext,
            in_scene: false,
        });
    }

    for p in 0..nodes.len() {
        let children = nodes[p].children.clone();
        for c in children {
            if c == p || nodes[c].parent.is_some() {
                return Err(ImportError::new(format!(
                    "nodo {c} tiene múltiples padres o referencia cíclica"
                )));
            }
            nodes[c].parent = Some(p);
        }
    }

    // Detecta ciclos desconectados mediante recorrido de tres colores.
    let mut state = vec![0u8; nodes.len()];
    for start in 0..nodes.len() {
        if state[start] != 0 {
            continue;
        }
        let mut stack = vec![(start, false)];
        while let Some((n, leaving)) = stack.pop() {
            if leaving {
                state[n] = 2;
                continue;
            }
            if state[n] == 1 {
                return Err(ImportError::new(format!(
                    "ciclo detectado en la jerarquía de nodos (nodo {n})"
                )));
            }
            if state[n] == 2 {
                continue;
            }
            state[n] = 1;
            stack.push((n, true));
            for &c in &nodes[n].children {
                if state[c] == 1 {
                    return Err(ImportError::new(format!(
                        "ciclo detectado en la jerarquía de nodos (nodo {c})"
                    )));
                }
                if state[c] == 0 {
                    stack.push((c, false));
                }
            }
        }
    }

    let scene_roots = if let Some(scenes) = opt_arr(root, "scenes", "raíz")? {
        if scenes.is_empty() {
            return Err(ImportError::new("el arreglo 'scenes' está vacío"));
        }
        let scene_idx = opt_usize(root, "scene", "raíz")?.unwrap_or(0);
        let scene_obj = scenes
            .get(scene_idx)
            .and_then(Value::as_object)
            .ok_or_else(|| {
                ImportError::new(format!(
                    "escena activa {scene_idx} fuera de rango o inválida"
                ))
            })?;
        let roots_arr =
            opt_arr(scene_obj, "nodes", &format!("scenes[{scene_idx}]"))?.unwrap_or(&[]);
        let mut roots = Vec::with_capacity(roots_arr.len());
        let mut seen = BTreeSet::new();
        for (i, rv) in roots_arr.iter().enumerate() {
            let raw = rv.as_u64().ok_or_else(|| {
                ImportError::new(format!("scenes[{scene_idx}].nodes[{i}]: índice inválido"))
            })?;
            let idx = to_usize(raw, "nodes", "scene")?;
            if idx >= nodes.len() {
                return Err(ImportError::new(format!(
                    "scenes[{scene_idx}].nodes[{i}]: nodo {idx} fuera de rango"
                )));
            }
            if nodes[idx].parent.is_some() {
                return Err(ImportError::new(format!(
                    "el nodo raíz de escena {idx} también es hijo de otro nodo"
                )));
            }
            if !seen.insert(idx) {
                return Err(ImportError::new(format!(
                    "nodo raíz duplicado {idx} en la escena activa"
                )));
            }
            roots.push(idx);
        }
        roots
    } else {
        if root.contains_key("scene") {
            return Err(ImportError::new(
                "se especificó 'scene' sin arreglo 'scenes'",
            ));
        }
        (0..nodes.len())
            .filter(|&i| nodes[i].parent.is_none())
            .collect()
    };

    if scene_roots.is_empty() {
        return Err(ImportError::new("la escena activa no tiene nodos raíz"));
    }

    // Marca nodos alcanzables y calcula transformaciones globales en preorden.
    let mut stack: Vec<(usize, SimTransform)> = scene_roots
        .iter()
        .rev()
        .map(|&r| (r, SimTransform::IDENTITY))
        .collect();
    while let Some((n, parent_world)) = stack.pop() {
        let world = parent_world.compose(nodes[n].local);
        nodes[n].world = world;
        nodes[n].in_scene = true;
        for &c in nodes[n].children.iter().rev() {
            stack.push((c, world));
        }
    }

    Ok((nodes, scene_roots))
}

// ---------------------------------------------------------------------------
// Skins y resolución de esqueleto (hasta 64 huesos)
// ---------------------------------------------------------------------------

struct ActiveSkin {
    joints: Vec<usize>,
    inverse_bind: Vec<SimTransform>,
    skeleton_root: Option<usize>,
}

/// Información auxiliar por hueso necesario para normalizar pivotes y animaciones.
struct BoneMeta {
    name: String,
    parent: Option<usize>,
    /// Nodo glTF origen; `None` si es una raíz sintética o un hueso exclusivo de `--rig`.
    gltf_node: Option<usize>,
    /// Pivote de reposo en espacio glTF (antes de rotar ejes/escalar/desplazar).
    gltf_pivot: Vec3,
    /// Transformación global del padre inmediato en glTF (sin la escala/rotación local del hueso).
    gltf_parent_world: SimTransform,
    /// Transformación local de reposo del nodo en glTF.
    gltf_local_rest: SimTransform,
}

struct ResolvedRig {
    bones: Vec<BoneMeta>,
    node_to_bone: BTreeMap<usize, usize>,
    /// Si se cargó `--rig`, conserva exactamente sus huesos (nombres, padres y pivotes).
    external_bones: Option<Vec<Bone>>,
    /// Índice del nodo raíz de referencia para `OriginMode::Root`, si no es sintético.
    root_gltf_pivot: Vec3,
    skin: Option<ActiveSkin>,
    /// Mapeo de índice en `skin.joints` a índice final de hueso.
    joint_to_bone: Vec<usize>,
}

fn load_external_rig(path: &Path) -> Result<(Vec<Bone>, Skeleton)> {
    let bytes = read_bounded_file(path, MAX_JSON_BYTES, "archivo --rig")?;
    let bones: Vec<Bone> = serde_json::from_slice(&bytes)
        .map_err(|e| ImportError::new(format!("JSON de --rig inválido: {e}")))?;
    let skeleton = Skeleton::new(bones.clone(), MAX_BONES)
        .map_err(|e| ImportError::new(format!("rig externo inválido: {e}")))?;
    Ok((bones, skeleton))
}

fn find_active_skin(
    root: &Map<String, Value>,
    nodes: &[ParsedNode],
    store: &BinaryStore,
) -> Result<Option<ActiveSkin>> {
    let raw_skins = opt_arr(root, "skins", "raíz")?.unwrap_or(&[]);
    check_len(raw_skins.len(), MAX_SKINS, "skins")?;

    let mut active_idx: Option<usize> = None;
    for (n, node) in nodes.iter().enumerate() {
        if !node.in_scene {
            continue;
        }
        if let Some(s) = node.skin {
            if node.mesh.is_none() {
                return Err(ImportError::new(format!(
                    "nodes[{n}] referencia un skin sin malla"
                )));
            }
            if s >= raw_skins.len() {
                return Err(ImportError::new(format!(
                    "nodes[{n}]: skin {s} fuera de rango"
                )));
            }
            match active_idx {
                None => active_idx = Some(s),
                Some(prev) if prev == s => {}
                Some(_) => {
                    return Err(ImportError::new(
                        "solo se admite un skin activo por personaje",
                    ));
                }
            }
        }
    }

    let Some(skin_idx) = active_idx else {
        return Ok(None);
    };
    let ctx = format!("skins[{skin_idx}]");
    let obj = raw_skins[skin_idx]
        .as_object()
        .ok_or_else(|| ImportError::new(format!("{ctx}: debe ser objeto")))?;
    let joints_arr = req_arr(obj, "joints", &ctx)?;
    if joints_arr.is_empty() {
        return Err(ImportError::new(format!("{ctx}: joints está vacío")));
    }
    check_len(joints_arr.len(), MAX_BONES, &format!("{ctx}.joints"))?;

    let mut joints = Vec::with_capacity(joints_arr.len());
    let mut seen = BTreeSet::new();
    for (i, jv) in joints_arr.iter().enumerate() {
        let raw = jv
            .as_u64()
            .ok_or_else(|| ImportError::new(format!("{ctx}.joints[{i}]: índice inválido")))?;
        let node_idx = to_usize(raw, "joints", &ctx)?;
        if node_idx >= nodes.len() {
            return Err(ImportError::new(format!(
                "{ctx}.joints[{i}]: nodo {node_idx} fuera de rango"
            )));
        }
        if !nodes[node_idx].in_scene {
            return Err(ImportError::new(format!(
                "{ctx}.joints[{i}]: el nodo {node_idx} no pertenece a la escena activa"
            )));
        }
        if !seen.insert(node_idx) {
            return Err(ImportError::new(format!(
                "{ctx}.joints[{i}]: nodo {node_idx} duplicado"
            )));
        }
        joints.push(node_idx);
    }

    let inverse_bind = if let Some(ibm_acc) = opt_usize(obj, "inverseBindMatrices", &ctx)? {
        let mats =
            store.read_mat4_f32(ibm_acc, joints.len(), &format!("{ctx}.inverseBindMatrices"))?;
        if mats.len() != joints.len() {
            return Err(ImportError::new(format!(
                "{ctx}: inverseBindMatrices tiene {} elementos, se esperaban {}",
                mats.len(),
                joints.len()
            )));
        }
        let mut parsed = Vec::with_capacity(mats.len());
        for (i, m) in mats.into_iter().enumerate() {
            parsed.push(decompose_rigid_matrix(
                m,
                &format!("{ctx}.inverseBindMatrices[{i}]"),
            )?);
        }
        parsed
    } else {
        vec![SimTransform::IDENTITY; joints.len()]
    };

    let skeleton_root = opt_usize(obj, "skeleton", &ctx)?;
    if let Some(sr) = skeleton_root {
        if sr >= nodes.len() {
            return Err(ImportError::new(format!(
                "{ctx}.skeleton: nodo {sr} fuera de rango"
            )));
        }
    }

    Ok(Some(ActiveSkin {
        joints,
        inverse_bind,
        skeleton_root,
    }))
}

fn nearest_in_set(nodes: &[ParsedNode], start: usize, set: &BTreeSet<usize>) -> Option<usize> {
    let mut cur = nodes[start].parent;
    while let Some(p) = cur {
        if set.contains(&p) {
            return Some(p);
        }
        cur = nodes[p].parent;
    }
    None
}

fn bone_name_for_node(nodes: &[ParsedNode], node_idx: usize) -> Result<String> {
    let name = match &nodes[node_idx].name {
        Some(n) => n.clone(),
        None => format!("bone_{node_idx}"),
    };
    if name.len() > MAX_BONE_NAME_BYTES {
        return Err(ImportError::new(format!(
            "el nombre de hueso '{name}' supera el límite de {MAX_BONE_NAME_BYTES} bytes"
        )));
    }
    Ok(name)
}

fn unique_root_name(existing: &BTreeSet<String>) -> String {
    if !existing.contains("root") {
        return "root".to_owned();
    }
    let mut n = 1usize;
    loop {
        let candidate = format!("root_{n}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn resolve_rig(
    nodes: &[ParsedNode],
    scene_roots: &[usize],
    skin: Option<ActiveSkin>,
    external: Option<(Vec<Bone>, Skeleton)>,
) -> Result<ResolvedRig> {
    let mut selected_set = BTreeSet::new();
    let ordered_nodes: Vec<usize>;

    if let Some(ref sk) = skin {
        for &j in &sk.joints {
            selected_set.insert(j);
        }
        // Si hay varias raíces entre los joints y `skin.skeleton` es su ancestro común, incluirlo.
        let root_joints: Vec<usize> = sk
            .joints
            .iter()
            .copied()
            .filter(|&j| nearest_in_set(nodes, j, &selected_set).is_none())
            .collect();
        if root_joints.len() > 1 && external.is_none() {
            if let Some(sr) = sk.skeleton_root {
                if nodes[sr].in_scene && !selected_set.contains(&sr) {
                    let is_common = root_joints.iter().all(|&rj| {
                        let mut cur = nodes[rj].parent;
                        while let Some(p) = cur {
                            if p == sr {
                                return true;
                            }
                            cur = nodes[p].parent;
                        }
                        false
                    });
                    if is_common {
                        selected_set.insert(sr);
                    }
                }
            }
        }
        ordered_nodes = topo_order_subset(nodes, &selected_set, &sk.joints);
    } else {
        // Excluye hojas puras de cámara o luz; conserva el resto de la jerarquía.
        let mut keep = vec![false; nodes.len()];
        let mut post = Vec::new();
        let mut stack: Vec<(usize, bool)> = scene_roots.iter().rev().map(|&r| (r, false)).collect();
        while let Some((n, visited)) = stack.pop() {
            if visited {
                post.push(n);
                continue;
            }
            stack.push((n, true));
            for &c in nodes[n].children.iter().rev() {
                stack.push((c, false));
            }
        }
        for n in post {
            let has_kept_child = nodes[n].children.iter().any(|&c| keep[c]);
            if nodes[n].mesh.is_some() || has_kept_child || !nodes[n].is_non_bone_leaf_hint {
                keep[n] = true;
            }
        }
        let mut pre = Vec::new();
        let mut stack: Vec<usize> = scene_roots.iter().rev().copied().collect();
        while let Some(n) = stack.pop() {
            if !keep[n] {
                continue;
            }
            selected_set.insert(n);
            pre.push(n);
            for &c in nodes[n].children.iter().rev() {
                stack.push(c);
            }
        }
        ordered_nodes = pre;
    }

    if ordered_nodes.is_empty() {
        return Err(ImportError::new(
            "no se encontraron huesos válidos en la escena",
        ));
    }

    if let Some((ext_bones, ext_skel)) = external {
        let mut node_to_bone = BTreeMap::new();
        let mut seen_names = BTreeSet::new();
        for &n in &ordered_nodes {
            let name = bone_name_for_node(nodes, n)?;
            if !seen_names.insert(name.clone()) {
                return Err(ImportError::new(format!(
                    "nombre de hueso duplicado en glTF: '{name}'"
                )));
            }
            let bone_idx = ext_skel.index(&name).ok_or_else(|| {
                ImportError::new(format!(
                    "el hueso '{name}' del glTF no existe en el rig proporcionado"
                ))
            })?;
            node_to_bone.insert(n, bone_idx);
        }

        // Comprueba que el ancestro mapeado más cercano coincida entre glTF y el rig externo.
        let mapped_rig_indices: BTreeSet<usize> = node_to_bone.values().copied().collect();
        for (&n, &bone_idx) in &node_to_bone {
            let gltf_parent_bone =
                nearest_in_set(nodes, n, &selected_set).and_then(|p| node_to_bone.get(&p).copied());
            let mut rig_anc = ext_bones[bone_idx].parent;
            while let Some(a) = rig_anc {
                if mapped_rig_indices.contains(&a) {
                    break;
                }
                rig_anc = ext_bones[a].parent;
            }
            if gltf_parent_bone != rig_anc {
                return Err(ImportError::new(format!(
                    "la jerarquía del hueso '{}' no coincide con el rig externo",
                    ext_bones[bone_idx].name
                )));
            }
        }

        let mut bones: Vec<BoneMeta> = ext_bones
            .iter()
            .map(|b| BoneMeta {
                name: b.name.clone(),
                parent: b.parent,
                gltf_node: None,
                gltf_pivot: Vec3::ZERO,
                gltf_parent_world: SimTransform::IDENTITY,
                gltf_local_rest: SimTransform::IDENTITY,
            })
            .collect();
        for (&n, &bone_idx) in &node_to_bone {
            let parent_world = nodes[n]
                .parent
                .map_or(SimTransform::IDENTITY, |p| nodes[p].world);
            bones[bone_idx].gltf_node = Some(n);
            bones[bone_idx].gltf_pivot = nodes[n].world.translation;
            bones[bone_idx].gltf_parent_world = parent_world;
            bones[bone_idx].gltf_local_rest = nodes[n].local;
        }
        let root_gltf_pivot = bones[0]
            .gltf_node
            .map_or(Vec3::ZERO, |n| nodes[n].world.translation);
        let joint_to_bone = map_skin_joints(skin.as_ref(), &node_to_bone)?;
        return Ok(ResolvedRig {
            bones,
            node_to_bone,
            external_bones: Some(ext_bones),
            root_gltf_pivot,
            skin,
            joint_to_bone,
        });
    }

    let mut names = Vec::with_capacity(ordered_nodes.len());
    let mut name_set = BTreeSet::new();
    for &n in &ordered_nodes {
        let name = bone_name_for_node(nodes, n)?;
        if !name_set.insert(name.clone()) {
            return Err(ImportError::new(format!(
                "nombre de hueso duplicado: '{name}'"
            )));
        }
        names.push(name);
    }

    let root_count = ordered_nodes
        .iter()
        .filter(|&&n| nearest_in_set(nodes, n, &selected_set).is_none())
        .count();
    let needs_synthetic_root = root_count > 1;
    let total_bones = ordered_nodes.len() + usize::from(needs_synthetic_root);
    if total_bones > MAX_BONES {
        return Err(ImportError::new(format!(
            "el rig requiere {total_bones} huesos y el máximo admitido es {MAX_BONES}"
        )));
    }

    let mut bones = Vec::with_capacity(total_bones);
    let mut node_to_bone = BTreeMap::new();
    if needs_synthetic_root {
        bones.push(BoneMeta {
            name: unique_root_name(&name_set),
            parent: None,
            gltf_node: None,
            gltf_pivot: Vec3::ZERO,
            gltf_parent_world: SimTransform::IDENTITY,
            gltf_local_rest: SimTransform::IDENTITY,
        });
    }

    for (n, name) in ordered_nodes.into_iter().zip(names) {
        let parent_node = nearest_in_set(nodes, n, &selected_set);
        let parent_bone = match parent_node {
            Some(p) => Some(*node_to_bone.get(&p).ok_or_else(|| {
                ImportError::new("error interno: orden topológico de huesos inválido")
            })?),
            None if needs_synthetic_root => Some(0),
            None => None,
        };
        let parent_world = nodes[n]
            .parent
            .map_or(SimTransform::IDENTITY, |p| nodes[p].world);
        let bone_idx = bones.len();
        node_to_bone.insert(n, bone_idx);
        bones.push(BoneMeta {
            name,
            parent: parent_bone,
            gltf_node: Some(n),
            gltf_pivot: nodes[n].world.translation,
            gltf_parent_world: parent_world,
            gltf_local_rest: nodes[n].local,
        });
    }

    let root_gltf_pivot = if needs_synthetic_root {
        Vec3::ZERO
    } else {
        bones[0].gltf_pivot
    };
    let joint_to_bone = map_skin_joints(skin.as_ref(), &node_to_bone)?;

    Ok(ResolvedRig {
        bones,
        node_to_bone,
        external_bones: None,
        root_gltf_pivot,
        skin,
        joint_to_bone,
    })
}

fn map_skin_joints(
    skin: Option<&ActiveSkin>,
    node_to_bone: &BTreeMap<usize, usize>,
) -> Result<Vec<usize>> {
    let Some(sk) = skin else {
        return Ok(Vec::new());
    };
    sk.joints
        .iter()
        .map(|j| {
            node_to_bone.get(j).copied().ok_or_else(|| {
                ImportError::new(format!("joint {j} no fue asignado a ningún hueso"))
            })
        })
        .collect()
}

/// Ordena topológicamente un subconjunto de nodos preservando el orden de `preferred` en empates.
fn topo_order_subset(
    nodes: &[ParsedNode],
    subset: &BTreeSet<usize>,
    preferred: &[usize],
) -> Vec<usize> {
    let mut rank: BTreeMap<usize, usize> = BTreeMap::new();
    for (i, &n) in preferred.iter().enumerate() {
        rank.insert(n, i);
    }
    let mut next_rank = preferred.len();
    for &n in subset {
        if let Entry::Vacant(e) = rank.entry(n) {
            e.insert(next_rank);
            next_rank += 1;
        }
    }

    let mut children_map: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut ready: BTreeSet<(usize, usize)> = BTreeSet::new();
    for &n in subset {
        match nearest_in_set(nodes, n, subset) {
            Some(p) => children_map.entry(p).or_default().push(n),
            None => {
                ready.insert((rank[&n], n));
            }
        }
    }

    let mut out = Vec::with_capacity(subset.len());
    while let Some((_, n)) = ready.pop_first() {
        out.push(n);
        if let Some(ch) = children_map.get(&n) {
            for &c in ch {
                ready.insert((rank[&c], c));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Materiales y paleta sRGB determinista
// ---------------------------------------------------------------------------

struct Palette {
    colors: Vec<[u8; 3]>,
    index: BTreeMap<[u8; 3], usize>,
}

impl Palette {
    fn new() -> Self {
        Self {
            colors: Vec::new(),
            index: BTreeMap::new(),
        }
    }

    fn insert(&mut self, rgb: [u8; 3]) -> Result<usize> {
        if let Some(&idx) = self.index.get(&rgb) {
            return Ok(idx);
        }
        if self.colors.len() >= MAX_PALETTE {
            return Err(ImportError::new(format!(
                "la paleta excede el límite de {MAX_PALETTE} colores"
            )));
        }
        let idx = self.colors.len();
        self.colors.push(rgb);
        self.index.insert(rgb, idx);
        Ok(idx)
    }
}

fn linear_to_srgb_u8(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let srgb = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (srgb.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn resolve_material_rgb(materials: &[Value], mat_idx: Option<usize>) -> Result<[u8; 3]> {
    let Some(idx) = mat_idx else {
        return Ok([255, 255, 255]);
    };
    let ctx = format!("materials[{idx}]");
    let obj = materials
        .get(idx)
        .and_then(Value::as_object)
        .ok_or_else(|| ImportError::new(format!("{ctx}: índice fuera de rango o inválido")))?;

    if let Some(mode) = opt_str(obj, "alphaMode", &ctx)? {
        if mode != "OPAQUE" {
            return Err(ImportError::new(format!(
                "{ctx}: alphaMode '{mode}' no soportado (solo OPAQUE)"
            )));
        }
    }
    for tex_key in ["normalTexture", "occlusionTexture", "emissiveTexture"] {
        if obj.contains_key(tex_key) {
            return Err(ImportError::new(format!(
                "{ctx}: textura '{tex_key}' no soportada (usa solo baseColorFactor)"
            )));
        }
    }
    let Some(pbr) = opt_obj(obj, "pbrMetallicRoughness", &ctx)? else {
        return Ok([255, 255, 255]);
    };
    for tex_key in ["baseColorTexture", "metallicRoughnessTexture"] {
        if pbr.contains_key(tex_key) {
            return Err(ImportError::new(format!(
                "{ctx}: textura '{tex_key}' no soportada (usa solo baseColorFactor)"
            )));
        }
    }
    let Some(factor_arr) = opt_arr(pbr, "baseColorFactor", &ctx)? else {
        return Ok([255, 255, 255]);
    };
    let rgba = read_f32_array::<4>(factor_arr, &format!("{ctx}.baseColorFactor"))?;
    if !rgba.iter().all(|c| (0.0..=1.0).contains(c)) {
        return Err(ImportError::new(format!(
            "{ctx}: baseColorFactor fuera de [0, 1]"
        )));
    }
    if rgba[3] < 1.0 - RIGID_EPS {
        return Err(ImportError::new(format!(
            "{ctx}: transparencia alpha={} no soportada en baseColorFactor",
            rgba[3]
        )));
    }
    Ok([
        linear_to_srgb_u8(rgba[0]),
        linear_to_srgb_u8(rgba[1]),
        linear_to_srgb_u8(rgba[2]),
    ])
}

// ---------------------------------------------------------------------------
// Extracción y validación de piezas cúbicas rígidas
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct RawBox {
    bone: usize,
    color: usize,
    min: Vec3,
    max: Vec3,
}

#[derive(Clone, Copy, Debug)]
struct OrientedTri {
    pts: [Vec3; 3],
    /// Índice de cara 0..6: 0=-X, 1=+X, 2=-Y, 3=+Y, 4=-Z, 5=+Z.
    face_dir: usize,
    area: f32,
}

#[derive(Default)]
struct GeometryBudget {
    primitives: usize,
    vertices: usize,
    indices: usize,
    boxes: usize,
}

impl GeometryBudget {
    fn add_primitive(&mut self) -> Result<()> {
        self.primitives = self.primitives.saturating_add(1);
        check_len(self.primitives, MAX_PRIMITIVES, "primitivas instanciadas")
    }

    fn add_vertices(&mut self, n: usize) -> Result<()> {
        self.vertices = self.vertices.saturating_add(n);
        check_len(self.vertices, MAX_VERTICES, "vértices totales")
    }

    fn add_indices(&mut self, n: usize) -> Result<()> {
        self.indices = self.indices.saturating_add(n);
        check_len(self.indices, MAX_INDICES, "índices totales")
    }

    fn add_box(&mut self) -> Result<()> {
        self.boxes = self.boxes.saturating_add(1);
        check_len(self.boxes, MAX_BOXES, "cajas totales")
    }
}

fn rigid_vertex_joint(
    joints: [u16; 4],
    weights: [f32; 4],
    joint_count: usize,
    ctx: &str,
) -> Result<usize> {
    let sum: f32 = weights.iter().copied().sum();
    if (sum - 1.0).abs() > 1e-3 {
        return Err(ImportError::new(format!(
            "{ctx}: la suma de pesos no es 1 ({sum})"
        )));
    }
    let mut accum: BTreeMap<usize, f32> = BTreeMap::new();
    for (&j, &w) in joints.iter().zip(weights.iter()) {
        if w <= RIGID_EPS {
            continue;
        }
        let ju = usize::from(j);
        if ju >= joint_count {
            return Err(ImportError::new(format!(
                "{ctx}: índice de joint {ju} fuera de rango (total {joint_count})"
            )));
        }
        *accum.entry(ju).or_insert(0.0) += w;
    }
    if accum.len() != 1 {
        return Err(ImportError::new(format!(
            "{ctx}: skinning suave no soportado (el vértice depende de {} joints)",
            accum.len()
        )));
    }
    let (&joint_idx, &total_w) = accum
        .iter()
        .next()
        .ok_or_else(|| ImportError::new(format!("{ctx}: vértice sin peso de hueso")))?;
    if (total_w - 1.0).abs() > 1e-3 {
        return Err(ImportError::new(format!(
            "{ctx}: peso único distinto de 1 ({total_w})"
        )));
    }
    Ok(joint_idx)
}

fn classify_axis_triangle(pts: [Vec3; 3], ctx: &str) -> Result<OrientedTri> {
    let e1 = pts[1] - pts[0];
    let e2 = pts[2] - pts[0];
    let cross = e1.cross(e2);
    let len = cross.length();
    if !len.is_finite() || len <= 1e-10 {
        return Err(ImportError::new(format!(
            "{ctx}: triángulo degenerado (área nula)"
        )));
    }
    let n = cross / len;
    let ax = n.x.abs();
    let ay = n.y.abs();
    let az = n.z.abs();
    let face_dir = if ax >= ay && ax >= az && ay <= AXIS_EPS && az <= AXIS_EPS {
        usize::from(n.x > 0.0)
    } else if ay >= ax && ay >= az && ax <= AXIS_EPS && az <= AXIS_EPS {
        2 + usize::from(n.y > 0.0)
    } else if az >= ax && az >= ay && ax <= AXIS_EPS && ay <= AXIS_EPS {
        4 + usize::from(n.z > 0.0)
    } else {
        return Err(ImportError::new(format!(
            "{ctx}: geometría no alineada a los ejes en reposo (normal {n})"
        )));
    };
    Ok(OrientedTri {
        pts,
        face_dir,
        area: 0.5 * len,
    })
}

struct DisjointSet {
    parent: Vec<usize>,
}

impl DisjointSet {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            let p = self.parent[x];
            self.parent[x] = self.parent[p];
            x = p;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            if ra < rb {
                self.parent[rb] = ra;
            } else {
                self.parent[ra] = rb;
            }
        }
    }
}

type QuantPoint = [i64; 3];

fn quantize(p: Vec3, inv_step: f64) -> Result<QuantPoint> {
    let qx = (f64::from(p.x) * inv_step).round();
    let qy = (f64::from(p.y) * inv_step).round();
    let qz = (f64::from(p.z) * inv_step).round();
    let limit = (i64::MAX / 4) as f64;
    if !qx.is_finite()
        || !qy.is_finite()
        || !qz.is_finite()
        || qx.abs() > limit
        || qy.abs() > limit
        || qz.abs() > limit
    {
        return Err(ImportError::new(
            "coordenada de vértice demasiado grande para cuantizar",
        ));
    }
    Ok([qx as i64, qy as i64, qz as i64])
}

#[derive(Clone, Copy, Debug)]
struct EdgeIncident {
    tri: usize,
    forward: bool,
}

fn decompose_bone_triangles(
    tris: &[OrientedTri],
    bone: usize,
    color: usize,
    budget: &mut GeometryBudget,
    ctx: &str,
) -> Result<Vec<RawBox>> {
    if tris.is_empty() {
        return Ok(Vec::new());
    }
    let mut g_min = Vec3::splat(f32::INFINITY);
    let mut g_max = Vec3::splat(f32::NEG_INFINITY);
    for t in tris {
        for p in t.pts {
            g_min = g_min.min(p);
            g_max = g_max.max(p);
        }
    }
    let extent = f64::from((g_max - g_min).max_element()).max(1e-3);
    let max_abs = f64::from(g_min.abs().max_element().max(g_max.abs().max_element()));
    let step = (extent * 1e-4).max(max_abs * 1e-6);
    let inv_step = 1.0 / step;
    let plane_tol = (step * 2.0) as f32;

    let mut q_tris = Vec::with_capacity(tris.len());
    let mut edges: BTreeMap<(QuantPoint, QuantPoint), Vec<EdgeIncident>> = BTreeMap::new();
    for (ti, t) in tris.iter().enumerate() {
        let q0 = quantize(t.pts[0], inv_step)?;
        let q1 = quantize(t.pts[1], inv_step)?;
        let q2 = quantize(t.pts[2], inv_step)?;
        if q0 == q1 || q1 == q2 || q2 == q0 {
            return Err(ImportError::new(format!(
                "{ctx}: triángulo colapsado tras cuantizar vértices"
            )));
        }
        q_tris.push([q0, q1, q2]);
        for (a, b) in [(q0, q1), (q1, q2), (q2, q0)] {
            let (key, forward) = if a < b {
                ((a, b), true)
            } else {
                ((b, a), false)
            };
            edges
                .entry(key)
                .or_default()
                .push(EdgeIncident { tri: ti, forward });
        }
    }

    // Une solo a través de aristas estrictamente múltiples de 2 con orientación opuesta;
    // así dos cajas que se tocan únicamente por una arista permanecen separadas.
    let mut dsu = DisjointSet::new(tris.len());
    for inc in edges.values() {
        if inc.len() == 2 && inc[0].forward != inc[1].forward {
            dsu.union(inc[0].tri, inc[1].tri);
        }
    }

    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for ti in 0..tris.len() {
        groups.entry(dsu.find(ti)).or_default().push(ti);
    }

    let mut boxes = Vec::with_capacity(groups.len());
    for comp in groups.values() {
        let (bmin, bmax) = validate_box_component(tris, &q_tris, comp, plane_tol, ctx)?;
        budget.add_box()?;
        boxes.push(RawBox {
            bone,
            color,
            min: bmin,
            max: bmax,
        });
    }
    Ok(boxes)
}

fn validate_box_component(
    tris: &[OrientedTri],
    q_tris: &[[QuantPoint; 3]],
    comp: &[usize],
    plane_tol: f32,
    ctx: &str,
) -> Result<(Vec3, Vec3)> {
    let mut bmin = Vec3::splat(f32::INFINITY);
    let mut bmax = Vec3::splat(f32::NEG_INFINITY);
    let mut dir_edges: BTreeMap<(QuantPoint, QuantPoint), usize> = BTreeMap::new();

    for &ti in comp {
        for p in tris[ti].pts {
            bmin = bmin.min(p);
            bmax = bmax.max(p);
        }
        let q = q_tris[ti];
        for (a, b) in [(q[0], q[1]), (q[1], q[2]), (q[2], q[0])] {
            let entry = dir_edges.entry((a, b)).or_insert(0);
            *entry += 1;
            if *entry > 1 {
                return Err(ImportError::new(format!(
                    "{ctx}: pieza con aristas solapadas o no cúbica (separa cajas fusionadas)"
                )));
            }
        }
    }

    for &(a, b) in dir_edges.keys() {
        if dir_edges.get(&(b, a)) != Some(&1) {
            return Err(ImportError::new(format!(
                "{ctx}: pieza abierta, con caras faltantes o no cúbica"
            )));
        }
    }

    let size = bmax - bmin;
    if size.x <= plane_tol || size.y <= plane_tol || size.z <= plane_tol {
        return Err(ImportError::new(format!(
            "{ctx}: pieza plana o con grosor nulo (no es una caja)"
        )));
    }

    let mut face_areas = [0.0f64; 6];
    let min_arr = bmin.to_array();
    let max_arr = bmax.to_array();
    for &ti in comp {
        let t = tris[ti];
        let axis = t.face_dir / 2;
        let is_pos = t.face_dir % 2 == 1;
        let expected_coord = if is_pos { max_arr[axis] } else { min_arr[axis] };
        let opposite_coord = if is_pos { min_arr[axis] } else { max_arr[axis] };
        let avg_coord = (t.pts[0][axis] + t.pts[1][axis] + t.pts[2][axis]) / 3.0;
        if (avg_coord - opposite_coord).abs() <= plane_tol {
            return Err(ImportError::new(format!(
                "{ctx}: caja con normales invertidas (se exige devanado CCW exterior)"
            )));
        }
        if !t
            .pts
            .iter()
            .all(|p| (p[axis] - expected_coord).abs() <= plane_tol)
        {
            return Err(ImportError::new(format!(
                "{ctx}: geometría no cúbica (caras interiores o forma en L)"
            )));
        }
        face_areas[t.face_dir] += f64::from(t.area);
    }

    let expected_areas = [
        f64::from(size.y) * f64::from(size.z),
        f64::from(size.y) * f64::from(size.z),
        f64::from(size.x) * f64::from(size.z),
        f64::from(size.x) * f64::from(size.z),
        f64::from(size.x) * f64::from(size.y),
        f64::from(size.x) * f64::from(size.y),
    ];
    for f in 0..6 {
        let diff = (face_areas[f] - expected_areas[f]).abs();
        if diff > f64::from(AREA_EPS) * expected_areas[f] {
            return Err(ImportError::new(format!(
                "{ctx}: pieza no cúbica (cara {f} incompleta o solapada)"
            )));
        }
    }

    Ok((bmin, bmax))
}

fn extract_boxes(
    root: &Map<String, Value>,
    nodes: &[ParsedNode],
    scene_roots: &[usize],
    rig: &ResolvedRig,
    store: &BinaryStore,
    forward: ForwardAxis,
    palette: &mut Palette,
) -> Result<Vec<RawBox>> {
    let raw_meshes = opt_arr(root, "meshes", "raíz")?.unwrap_or(&[]);
    check_len(raw_meshes.len(), MAX_MESHES, "meshes")?;
    let raw_materials = opt_arr(root, "materials", "raíz")?.unwrap_or(&[]);
    check_len(raw_materials.len(), MAX_MATERIALS, "materials")?;

    let bone_node_set: BTreeSet<usize> = rig.node_to_bone.keys().copied().collect();
    let mut budget = GeometryBudget::default();
    let mut boxes = Vec::new();

    // Recorrido en preorden determinista sobre la escena activa.
    let mut stack: Vec<usize> = scene_roots.iter().rev().copied().collect();
    while let Some(node_idx) = stack.pop() {
        for &c in nodes[node_idx].children.iter().rev() {
            stack.push(c);
        }
        let Some(mesh_idx) = nodes[node_idx].mesh else {
            continue;
        };
        let mesh_ctx = format!("nodes[{node_idx}]/meshes[{mesh_idx}]");
        let mesh_obj = raw_meshes
            .get(mesh_idx)
            .and_then(Value::as_object)
            .ok_or_else(|| {
                ImportError::new(format!("{mesh_ctx}: índice de malla fuera de rango"))
            })?;
        if let Some(w) = opt_arr(mesh_obj, "weights", &mesh_ctx)? {
            if !w.is_empty() {
                return Err(ImportError::new(format!(
                    "{mesh_ctx}: morph targets (weights) no soportados"
                )));
            }
        }
        let primitives = req_arr(mesh_obj, "primitives", &mesh_ctx)?;
        if primitives.is_empty() {
            return Err(ImportError::new(format!(
                "{mesh_ctx}: malla sin primitivas"
            )));
        }

        let is_skinned = nodes[node_idx].skin.is_some();
        let rigid_bone = if is_skinned {
            None
        } else if let Some(&b) = rig.node_to_bone.get(&node_idx) {
            Some(b)
        } else if rig.skin.is_some() {
            // Permite un accesorio rígido sin skin emparentado a un joint del esqueleto.
            let anc = nearest_in_set(nodes, node_idx, &bone_node_set).ok_or_else(|| {
                ImportError::new(format!(
                    "nodes[{node_idx}]: malla sin skin fuera de la jerarquía del esqueleto"
                ))
            })?;
            Some(rig.node_to_bone[&anc])
        } else {
            return Err(ImportError::new(format!(
                "nodes[{node_idx}]: malla no asociada a ningún hueso"
            )));
        };

        for (pi, pval) in primitives.iter().enumerate() {
            budget.add_primitive()?;
            let pctx = format!("{mesh_ctx}.primitives[{pi}]");
            let pobj = pval
                .as_object()
                .ok_or_else(|| ImportError::new(format!("{pctx}: debe ser objeto")))?;
            if let Some(exts) = opt_obj(pobj, "extensions", &pctx)? {
                for bad in ["KHR_draco_mesh_compression", "KHR_mesh_quantization"] {
                    if exts.contains_key(bad) {
                        return Err(ImportError::new(format!(
                            "{pctx}: extensión '{bad}' no soportada"
                        )));
                    }
                }
            }
            if let Some(targets) = opt_arr(pobj, "targets", &pctx)? {
                if !targets.is_empty() {
                    return Err(ImportError::new(format!(
                        "{pctx}: morph targets no soportados"
                    )));
                }
            }
            let mode = opt_u64(pobj, "mode", &pctx)?.unwrap_or(MODE_TRIANGLES);
            if mode != MODE_TRIANGLES {
                return Err(ImportError::new(format!(
                    "{pctx}: modo de primitiva {mode} no soportado (solo TRIANGLES=4)"
                )));
            }

            let attrs = req_obj(pobj, "attributes", &pctx)?;
            for key in attrs.keys() {
                if key.starts_with("COLOR_") {
                    return Err(ImportError::new(format!(
                        "{pctx}: atributo '{key}' (color por vértice) no soportado"
                    )));
                }
                if (key.starts_with("JOINTS_") && key != "JOINTS_0")
                    || (key.starts_with("WEIGHTS_") && key != "WEIGHTS_0")
                {
                    return Err(ImportError::new(format!(
                        "{pctx}: atributo '{key}' no soportado (solo 1 hueso por vértice)"
                    )));
                }
            }
            let pos_acc = req_usize(attrs, "POSITION", &pctx)?;
            let positions = store.read_vec3_f32(
                pos_acc,
                Some(TARGET_ARRAY_BUFFER),
                StridePolicy::Allow,
                MAX_VERTICES,
                &format!("{pctx}.POSITION"),
            )?;
            budget.add_vertices(positions.len())?;

            let joints_acc = opt_usize(attrs, "JOINTS_0", &pctx)?;
            let weights_acc = opt_usize(attrs, "WEIGHTS_0", &pctx)?;
            let vert_bones: Vec<(usize, Vec3)> = if is_skinned {
                let (Some(ja), Some(wa)) = (joints_acc, weights_acc) else {
                    return Err(ImportError::new(format!(
                        "{pctx}: primitiva con skin requiere JOINTS_0 y WEIGHTS_0"
                    )));
                };
                let skin = rig.skin.as_ref().ok_or_else(|| {
                    ImportError::new("error interno: nodo con skin sin skin activo")
                })?;
                let joints = store.read_joints(ja, positions.len(), &format!("{pctx}.JOINTS_0"))?;
                let weights =
                    store.read_weights(wa, positions.len(), &format!("{pctx}.WEIGHTS_0"))?;
                if joints.len() != positions.len() || weights.len() != positions.len() {
                    return Err(ImportError::new(format!(
                        "{pctx}: POSITION, JOINTS_0 y WEIGHTS_0 deben tener el mismo count"
                    )));
                }
                let mut out = Vec::with_capacity(positions.len());
                for i in 0..positions.len() {
                    let j_idx = rigid_vertex_joint(
                        joints[i],
                        weights[i],
                        skin.joints.len(),
                        &format!("{pctx}[{i}]"),
                    )?;
                    let bone_idx = rig.joint_to_bone[j_idx];
                    let joint_node = skin.joints[j_idx];
                    // Según glTF 2.0 §3.7.3.1, la malla con skin ignora la transformación propia del nodo.
                    let rest_gltf = nodes[joint_node]
                        .world
                        .compose(skin.inverse_bind[j_idx])
                        .transform_point(positions[i]);
                    out.push((bone_idx, forward.rotate_vec3(rest_gltf)));
                }
                out
            } else {
                if joints_acc.is_some() != weights_acc.is_some() {
                    return Err(ImportError::new(format!(
                        "{pctx}: JOINTS_0 y WEIGHTS_0 deben declararse juntos"
                    )));
                }
                let bone_idx = rigid_bone.ok_or_else(|| {
                    ImportError::new("error interno: falta hueso rígido para primitiva")
                })?;
                let world = nodes[node_idx].world;
                positions
                    .iter()
                    .map(|&p| (bone_idx, forward.rotate_vec3(world.transform_point(p))))
                    .collect()
            };

            let indices: Vec<u32> = if let Some(idx_acc) = opt_usize(pobj, "indices", &pctx)? {
                let list = store.read_indices(idx_acc, MAX_INDICES, &format!("{pctx}.indices"))?;
                budget.add_indices(list.len())?;
                list
            } else {
                budget.add_indices(positions.len())?;
                (0..positions.len() as u32).collect()
            };
            if indices.is_empty() || !indices.len().is_multiple_of(3) {
                return Err(ImportError::new(format!(
                    "{pctx}: la cantidad de índices ({}) debe ser múltiplo positivo de 3",
                    indices.len()
                )));
            }

            let rgb = resolve_material_rgb(raw_materials, opt_usize(pobj, "material", &pctx)?)?;
            let color_idx = palette.insert(rgb)?;

            let mut tris_by_bone: BTreeMap<usize, Vec<OrientedTri>> = BTreeMap::new();
            for (tri_i, chunk) in indices.chunks_exact(3).enumerate() {
                let i0 = chunk[0] as usize;
                let i1 = chunk[1] as usize;
                let i2 = chunk[2] as usize;
                if i0 >= vert_bones.len() || i1 >= vert_bones.len() || i2 >= vert_bones.len() {
                    return Err(ImportError::new(format!(
                        "{pctx}: índice de vértice fuera de rango en triángulo {tri_i}"
                    )));
                }
                let (b0, p0) = vert_bones[i0];
                let (b1, p1) = vert_bones[i1];
                let (b2, p2) = vert_bones[i2];
                if b0 != b1 || b1 != b2 {
                    return Err(ImportError::new(format!(
                        "{pctx}: el triángulo {tri_i} cruza varios huesos (deformación no soportada)"
                    )));
                }
                let tri = classify_axis_triangle([p0, p1, p2], &format!("{pctx}:tri[{tri_i}]"))?;
                tris_by_bone.entry(b0).or_default().push(tri);
            }

            for (bone_idx, tris) in tris_by_bone {
                let mut extracted =
                    decompose_bone_triangles(&tris, bone_idx, color_idx, &mut budget, &pctx)?;
                boxes.append(&mut extracted);
            }
        }
    }

    if boxes.is_empty() {
        return Err(ImportError::new(
            "la escena no contiene ninguna caja de geometría válida",
        ));
    }
    Ok(boxes)
}

// ---------------------------------------------------------------------------
// Normalización a cuadrícula entera de resolución 48
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct OutputBox {
    bone: usize,
    color: usize,
    min: [i16; 3],
    size: [u16; 3],
}

fn clean_coord(v: f32) -> f32 {
    let snapped = if (v - v.round()).abs() <= SNAP_EPS {
        v.round()
    } else {
        v
    };
    if snapped == 0.0 {
        0.0
    } else {
        snapped
    }
}

fn clean_zero(v: f32) -> f32 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

fn normalize_model(
    raw_boxes: &[RawBox],
    rig: &ResolvedRig,
    config: &Config,
) -> Result<(f64, Vec<Bone>, Skeleton, Vec<OutputBox>)> {
    let mut g_min = [f64::INFINITY; 3];
    let mut g_max = [f64::NEG_INFINITY; 3];
    for b in raw_boxes {
        let mn = b.min.to_array();
        let mx = b.max.to_array();
        for a in 0..3 {
            g_min[a] = g_min[a].min(f64::from(mn[a]));
            g_max[a] = g_max[a].max(f64::from(mx[a]));
        }
    }

    let height = g_max[1] - g_min[1];
    if !height.is_finite() || height <= 1e-6 {
        return Err(ImportError::new(
            "la altura total del modelo es nula o inválida",
        ));
    }
    let scale = match config.scale {
        Some(s) => s,
        None => f64::from(RESOLUTION) / height,
    };
    if !scale.is_finite() || scale <= 0.0 {
        return Err(ImportError::new("factor de escala resultante inválido"));
    }

    let root_rot = config.forward.rotate_vec3(rig.root_gltf_pivot);
    let shift = match config.origin {
        OriginMode::Feet => {
            // Ancla la mitad del ancho a un entero para no introducir desfases de medio vóxel.
            let anchor_x = ((g_max[0] - g_min[0]) * scale).round() * 0.5;
            let anchor_z = ((g_max[2] - g_min[2]) * scale).round() * 0.5;
            [
                g_min[0] * scale + anchor_x.floor(),
                g_min[1] * scale,
                g_min[2] * scale + anchor_z.floor(),
            ]
        }
        OriginMode::Root => [
            f64::from(root_rot.x) * scale,
            g_min[1] * scale,
            f64::from(root_rot.z) * scale,
        ],
    };

    let coord_limit = i64::from(MAX_COORD as i16);
    let mut out_boxes = Vec::with_capacity(raw_boxes.len());
    for (i, b) in raw_boxes.iter().enumerate() {
        let mn_arr = b.min.to_array();
        let mx_arr = b.max.to_array();
        let mut out_min = [0i16; 3];
        let mut out_size = [0u16; 3];
        for a in 0..3 {
            let v_min = (f64::from(mn_arr[a]) * scale - shift[a]).round();
            let v_max = (f64::from(mx_arr[a]) * scale - shift[a]).round();
            if !v_min.is_finite() || !v_max.is_finite() {
                return Err(ImportError::new(format!(
                    "boxes[{i}]: coordenada no finita tras escalar"
                )));
            }
            let imin = v_min as i64;
            let imax = v_max as i64;
            if imin < -coord_limit || imax > coord_limit {
                return Err(ImportError::new(format!(
                    "boxes[{i}]: coordenadas [{imin}, {imax}] fuera del rango ±{coord_limit}"
                )));
            }
            let dim = imax - imin;
            if dim <= 0 {
                return Err(ImportError::new(format!(
                    "boxes[{i}]: la pieza colapsa a tamaño 0 en el eje {a} tras escalar a resolución {RESOLUTION}"
                )));
            }
            out_min[a] = i16::try_from(imin)
                .map_err(|_| ImportError::new(format!("boxes[{i}]: min fuera de i16")))?;
            out_size[a] = u16::try_from(dim)
                .map_err(|_| ImportError::new(format!("boxes[{i}]: size fuera de u16")))?;
        }
        out_boxes.push(OutputBox {
            bone: b.bone,
            color: b.color,
            min: out_min,
            size: out_size,
        });
    }
    out_boxes.sort();

    let bones = if let Some(ref ext) = rig.external_bones {
        ext.clone()
    } else {
        let mut list = Vec::with_capacity(rig.bones.len());
        for meta in &rig.bones {
            let pivot = if meta.gltf_node.is_none() {
                // Raíz sintética ubicada exactamente en el origen de los pies.
                [0.0, 0.0, 0.0]
            } else {
                let p = config.forward.rotate_vec3(meta.gltf_pivot);
                let arr = p.to_array();
                let mut pv = [0.0f32; 3];
                for a in 0..3 {
                    let c = (f64::from(arr[a]) * scale - shift[a]) as f32;
                    if !c.is_finite() || c.abs() > MAX_COORD {
                        return Err(ImportError::new(format!(
                            "hueso '{}': pivote {c} fuera del rango ±{MAX_COORD}",
                            meta.name
                        )));
                    }
                    pv[a] = clean_coord(c);
                }
                pv
            };
            list.push(Bone {
                name: meta.name.clone(),
                parent: meta.parent,
                pivot,
            });
        }
        list
    };

    let skeleton = Skeleton::new(bones.clone(), MAX_BONES)
        .map_err(|e| ImportError::new(format!("esqueleto resultante inválido: {e}")))?;

    Ok((scale, bones, skeleton, out_boxes))
}

// ---------------------------------------------------------------------------
// Extracción de animaciones y conversión a `vx_character::Clip`
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Interp {
    Linear,
    Step,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChannelPath {
    Rotation,
    Translation,
}

struct RotChannel {
    interp: Interp,
    times: Vec<f32>,
    values: Vec<Quat>,
}

struct TransChannel {
    interp: Interp,
    times: Vec<f32>,
    values: Vec<Vec3>,
}

#[derive(Default)]
struct PendingTrack {
    rot: Option<RotChannel>,
    trans: Option<TransChannel>,
}

fn sample_rot(ch: &RotChannel, t: f32) -> Quat {
    let i = ch.times.partition_point(|&kt| kt <= t);
    if i == 0 {
        return ch.values[0];
    }
    if i >= ch.times.len() || ch.interp == Interp::Step {
        return ch.values[i - 1];
    }
    let t0 = ch.times[i - 1];
    let t1 = ch.times[i];
    let alpha = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
    ch.values[i - 1].slerp(ch.values[i], alpha).normalize()
}

fn sample_trans(ch: &TransChannel, t: f32) -> Vec3 {
    let i = ch.times.partition_point(|&kt| kt <= t);
    if i == 0 {
        return ch.values[0];
    }
    if i >= ch.times.len() || ch.interp == Interp::Step {
        return ch.values[i - 1];
    }
    let t0 = ch.times[i - 1];
    let t1 = ch.times[i];
    let alpha = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
    ch.values[i - 1].lerp(ch.values[i], alpha)
}

fn extract_clips(
    root: &Map<String, Value>,
    rig: &ResolvedRig,
    skeleton: &Skeleton,
    store: &BinaryStore,
    forward: ForwardAxis,
    scale: f64,
    node_count: usize,
) -> Result<Vec<Clip>> {
    let raw_anims = opt_arr(root, "animations", "raíz")?.unwrap_or(&[]);
    check_len(raw_anims.len(), MAX_ANIMATIONS, "animations")?;

    let basis_q = forward.quat();
    let mut clips = Vec::with_capacity(raw_anims.len());
    let mut seen_names = BTreeSet::new();

    for (ai, aval) in raw_anims.iter().enumerate() {
        let actx = format!("animations[{ai}]");
        let aobj = aval
            .as_object()
            .ok_or_else(|| ImportError::new(format!("{actx}: debe ser objeto")))?;
        let name = opt_str(aobj, "name", &actx)?
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("clip_{ai}"), str::to_owned);
        if name.len() > MAX_CLIP_NAME_BYTES {
            return Err(ImportError::new(format!(
                "{actx}: nombre de clip supera {MAX_CLIP_NAME_BYTES} bytes"
            )));
        }
        if !seen_names.insert(name.clone()) {
            return Err(ImportError::new(format!(
                "{actx}: nombre de clip duplicado '{name}'"
            )));
        }

        let samplers = req_arr(aobj, "samplers", &actx)?;
        check_len(samplers.len(), MAX_SAMPLERS, &format!("{actx}.samplers"))?;
        let channels = req_arr(aobj, "channels", &actx)?;
        check_len(channels.len(), MAX_CHANNELS, &format!("{actx}.channels"))?;

        let mut pending: BTreeMap<usize, PendingTrack> = BTreeMap::new();
        for (ci, cval) in channels.iter().enumerate() {
            let cctx = format!("{actx}.channels[{ci}]");
            let cobj = cval
                .as_object()
                .ok_or_else(|| ImportError::new(format!("{cctx}: debe ser objeto")))?;
            let sampler_idx = req_usize(cobj, "sampler", &cctx)?;
            let sobj = samplers
                .get(sampler_idx)
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    ImportError::new(format!("{cctx}: sampler {sampler_idx} fuera de rango"))
                })?;
            let target = req_obj(cobj, "target", &cctx)?;
            let path_str = req_str(target, "path", &cctx)?;
            let path = match path_str {
                "rotation" => ChannelPath::Rotation,
                "translation" => ChannelPath::Translation,
                "scale" => {
                    return Err(ImportError::new(format!(
                        "{cctx}: pista de escala no soportada (sin deformaciones)"
                    )));
                }
                "weights" => {
                    return Err(ImportError::new(format!(
                        "{cctx}: pista de morph targets (weights) no soportada"
                    )));
                }
                other => {
                    return Err(ImportError::new(format!(
                        "{cctx}: propiedad animada no soportada '{other}'"
                    )));
                }
            };
            let target_node = req_usize(target, "node", &cctx)?;
            if target_node >= node_count {
                return Err(ImportError::new(format!(
                    "{cctx}: nodo objetivo {target_node} fuera de rango"
                )));
            }
            let bone_idx = rig.node_to_bone.get(&target_node).copied().ok_or_else(|| {
                ImportError::new(format!(
                    "{cctx}: el nodo objetivo {target_node} no corresponde a ningún hueso"
                ))
            })?;

            let interp_str = opt_str(sobj, "interpolation", &cctx)?.unwrap_or("LINEAR");
            let interp = match interp_str {
                "LINEAR" => Interp::Linear,
                "STEP" => Interp::Step,
                other => {
                    return Err(ImportError::new(format!(
                        "{cctx}: interpolación '{other}' no soportada (solo LINEAR o STEP)"
                    )));
                }
            };
            let input_acc = req_usize(sobj, "input", &cctx)?;
            let output_acc = req_usize(sobj, "output", &cctx)?;
            let mut times =
                store.read_scalars_f32(input_acc, MAX_KEYS, &format!("{cctx}.input"))?;
            for t in &mut times {
                *t = clean_zero(*t);
                if !(0.0..=MAX_DURATION).contains(t) {
                    return Err(ImportError::new(format!(
                        "{cctx}: tiempo {t} fuera del rango [0, {MAX_DURATION}]"
                    )));
                }
            }
            if !times.windows(2).all(|w| w[0] < w[1]) {
                return Err(ImportError::new(format!(
                    "{cctx}: los tiempos de keyframe deben ser estrictamente crecientes"
                )));
            }

            let entry = pending.entry(bone_idx).or_default();
            match path {
                ChannelPath::Rotation => {
                    if entry.rot.is_some() {
                        return Err(ImportError::new(format!(
                            "{cctx}: canal de rotación duplicado para el hueso {bone_idx}"
                        )));
                    }
                    let values =
                        store.read_quats(output_acc, times.len(), &format!("{cctx}.output"))?;
                    if values.len() != times.len() {
                        return Err(ImportError::new(format!(
                            "{cctx}: output ({}) no coincide con input ({})",
                            values.len(),
                            times.len()
                        )));
                    }
                    entry.rot = Some(RotChannel {
                        interp,
                        times,
                        values,
                    });
                }
                ChannelPath::Translation => {
                    if entry.trans.is_some() {
                        return Err(ImportError::new(format!(
                            "{cctx}: canal de traslación duplicado para el hueso {bone_idx}"
                        )));
                    }
                    let values = store.read_vec3_f32(
                        output_acc,
                        None,
                        StridePolicy::TightOnly,
                        times.len(),
                        &format!("{cctx}.output"),
                    )?;
                    if values.len() != times.len() {
                        return Err(ImportError::new(format!(
                            "{cctx}: output ({}) no coincide con input ({})",
                            values.len(),
                            times.len()
                        )));
                    }
                    entry.trans = Some(TransChannel {
                        interp,
                        times,
                        values,
                    });
                }
            }
        }

        if pending.is_empty() {
            return Err(ImportError::new(format!("{actx}: animación sin canales")));
        }

        let mut duration = 0.0f32;
        let mut tracks = Vec::with_capacity(pending.len());
        for (bone_idx, pt) in pending {
            let interp = match (&pt.rot, &pt.trans) {
                (Some(r), Some(t)) if r.interp != t.interp => {
                    return Err(ImportError::new(format!(
                        "{actx}: el hueso {bone_idx} mezcla interpolación LINEAR y STEP entre rotación y traslación"
                    )));
                }
                (Some(r), _) => r.interp,
                (None, Some(t)) => t.interp,
                (None, None) => continue,
            };

            let mut merged_times: Vec<f32> = Vec::new();
            if let Some(ref r) = pt.rot {
                merged_times.extend_from_slice(&r.times);
            }
            if let Some(ref t) = pt.trans {
                merged_times.extend_from_slice(&t.times);
            }
            merged_times.sort_by(f32::total_cmp);
            merged_times.dedup_by(|a, b| a.to_bits() == b.to_bits());
            if merged_times.len() > MAX_KEYS {
                return Err(ImportError::new(format!(
                    "{actx}: la pista combinada del hueso {bone_idx} supera {MAX_KEYS} claves"
                )));
            }

            // En `Skeleton::forward`, cada hueso parte de rotación identidad y traslación `offsets[i]`.
            // Conjugamos el delta local respecto al reposo mediante la orientación global del padre
            // inmediato en glTF (`w_parent`) y escalamos el delta de traslación por `scale * k_parent`.
            let meta = &rig.bones[bone_idx];
            let w_parent = (basis_q * meta.gltf_parent_world.rotation).normalize();
            let w_parent_inv = w_parent.conjugate();
            let rest_rot_inv = meta.gltf_local_rest.rotation.conjugate();
            let rest_trans = meta.gltf_local_rest.translation;
            let trans_scale = scale * f64::from(meta.gltf_parent_world.scale);

            let mut keys = Vec::with_capacity(merged_times.len());
            for t in merged_times {
                duration = duration.max(t);
                let rotation = if let Some(ref rch) = pt.rot {
                    let r_cur = sample_rot(rch, t);
                    let delta_local = r_cur * rest_rot_inv;
                    let delta_vx = (w_parent * delta_local * w_parent_inv).normalize();
                    let a = delta_vx.to_array();
                    [
                        clean_zero(a[0]),
                        clean_zero(a[1]),
                        clean_zero(a[2]),
                        clean_zero(a[3]),
                    ]
                } else {
                    [0.0, 0.0, 0.0, 1.0]
                };
                let translation = if let Some(ref tch) = pt.trans {
                    let t_cur = sample_trans(tch, t);
                    let delta_vx = w_parent * (t_cur - rest_trans);
                    let mut out_t = [0.0f32; 3];
                    for (axis, slot) in out_t.iter_mut().enumerate() {
                        let v = (f64::from(delta_vx[axis]) * trans_scale) as f32;
                        if !v.is_finite() || v.abs() > MAX_COORD {
                            return Err(ImportError::new(format!(
                                "{actx}: traslación {v} del hueso {bone_idx} fuera de ±{MAX_COORD}"
                            )));
                        }
                        *slot = clean_coord(v);
                    }
                    out_t
                } else {
                    [0.0, 0.0, 0.0]
                };
                keys.push(Key {
                    time: clean_zero(t),
                    rotation,
                    translation,
                });
            }

            tracks.push(Track {
                bone: bone_idx,
                step: interp == Interp::Step,
                keys,
            });
        }

        if !duration.is_finite() || duration <= 0.0 || duration > MAX_DURATION {
            return Err(ImportError::new(format!(
                "{actx}: duración inválida ({duration} s); debe estar en (0, {MAX_DURATION}]"
            )));
        }

        let clip = Clip {
            name,
            duration,
            tracks,
            events: Vec::new(),
        };
        if !clip.validate(skeleton) {
            return Err(ImportError::new(format!(
                "{actx}: el clip generado no cumple Clip::validate"
            )));
        }
        clips.push(clip);
    }

    Ok(clips)
}

// ---------------------------------------------------------------------------
// Orquestación y emisión del JSON `vxchar`
// ---------------------------------------------------------------------------

fn validate_asset_header(root: &Map<String, Value>) -> Result<()> {
    let asset = req_obj(root, "asset", "raíz")?;
    let version = req_str(asset, "version", "asset")?;
    if version != "2.0" {
        return Err(ImportError::new(format!(
            "versión glTF no soportada: '{version}' (se requiere '2.0')"
        )));
    }
    if let Some(min_ver) = opt_str(asset, "minVersion", "asset")? {
        if min_ver != "2.0" {
            return Err(ImportError::new(format!(
                "minVersion glTF no soportada: '{min_ver}' (se requiere '2.0')"
            )));
        }
    }
    if let Some(reqs) = opt_arr(root, "extensionsRequired", "raíz")? {
        if !reqs.is_empty() {
            let names: Vec<String> = reqs
                .iter()
                .map(|v| v.as_str().unwrap_or("<inválida>").to_owned())
                .collect();
            return Err(ImportError::new(format!(
                "extensiones glTF requeridas no soportadas: {}",
                names.join(", ")
            )));
        }
    }
    Ok(())
}

fn import_file(config: &Config) -> Result<Value> {
    let ext_is_glb = config
        .input
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("glb"))
        .unwrap_or(false);
    let raw = read_bounded_file(&config.input, MAX_FILE_BYTES, "archivo de entrada")?;
    let has_glb_magic = raw.len() >= 4 && &raw[..4] == b"glTF";
    let is_glb = has_glb_magic || ext_is_glb;

    let (root, bin_chunk) = if is_glb {
        let glb = parse_glb(&raw)?;
        (glb.root, glb.bin)
    } else {
        if raw.len() as u64 > MAX_JSON_BYTES {
            return Err(ImportError::new(format!(
                "archivo glTF JSON excede el límite de {MAX_JSON_BYTES} bytes"
            )));
        }
        if raw.contains(&0) {
            return Err(ImportError::new(
                "el archivo glTF contiene bytes nulos inválidos",
            ));
        }
        (parse_json_root(&raw)?, None)
    };

    validate_asset_header(&root)?;

    let base_dir = match config.input.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let external_rig = match &config.rig {
        Some(path) => Some(load_external_rig(path)?),
        None => None,
    };

    let store = load_binary_store(&root, base_dir, bin_chunk, is_glb)?;
    let (nodes, scene_roots) = parse_nodes_and_scene(&root)?;
    let skin = find_active_skin(&root, &nodes, &store)?;
    let rig = resolve_rig(&nodes, &scene_roots, skin, external_rig)?;

    let mut palette = Palette::new();
    let raw_boxes = extract_boxes(
        &root,
        &nodes,
        &scene_roots,
        &rig,
        &store,
        config.forward,
        &mut palette,
    )?;

    let (scale, bones, skeleton, boxes) = normalize_model(&raw_boxes, &rig, config)?;
    let clips = extract_clips(
        &root,
        &rig,
        &skeleton,
        &store,
        config.forward,
        scale,
        nodes.len(),
    )?;

    let bones_json = serde_json::to_value(&bones)
        .map_err(|e| ImportError::new(format!("error serializando huesos: {e}")))?;
    let clips_json = serde_json::to_value(&clips)
        .map_err(|e| ImportError::new(format!("error serializando clips: {e}")))?;
    let boxes_json: Vec<Value> = boxes
        .into_iter()
        .map(|b| {
            json!({
                "bone": b.bone,
                "min": b.min,
                "size": b.size,
                "color": b.color,
                "layer": "body",
            })
        })
        .collect();

    Ok(json!({
        "version": VXCHAR_VERSION,
        "resolution": RESOLUTION,
        "bones": bones_json,
        "clips": clips_json,
        "palette": palette.colors,
        "boxes": boxes_json,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;
    use std::sync::atomic::{AtomicU64, Ordering};
    use vx_character::Joint;

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let name = format!("vx_import_gltf_test_{}_{}_{}", std::process::id(), tag, id);
            let primary = env::var_os("CARGO_TARGET_TMPDIR")
                .map_or_else(env::temp_dir, PathBuf::from)
                .join(&name);
            let dir = match fs::create_dir_all(&primary) {
                Ok(()) => primary,
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    let fallback = env::current_exe()
                        .expect("ruta del binario de prueba")
                        .parent()
                        .expect("directorio del binario de prueba")
                        .join(&name);
                    fs::create_dir_all(&fallback).expect("crear directorio temporal");
                    fallback
                }
                Err(e) => panic!("crear directorio temporal: {e}"),
            };
            Self { path: dir }
        }

        fn write(&self, rel: &str, data: &[u8]) -> PathBuf {
            let p = self.path.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).expect("crear subdirectorio temporal");
            }
            fs::write(&p, data).expect("escribir archivo temporal");
            p
        }

        fn path(&self, rel: &str) -> PathBuf {
            self.path.join(rel)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn base_config(input: PathBuf, output: PathBuf) -> Config {
        Config {
            input,
            output,
            forward: ForwardAxis::PosZ,
            origin: OriginMode::Feet,
            scale: None,
            rig: None,
            format: JsonFormat::Compact,
        }
    }

    fn push_aligned(buf: &mut Vec<u8>, align: usize) -> usize {
        while !buf.len().is_multiple_of(align) {
            buf.push(0);
        }
        buf.len()
    }

    fn push_f32s(buf: &mut Vec<u8>, vals: &[f32]) -> (usize, usize) {
        let off = push_aligned(buf, 4);
        for &v in vals {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        (off, vals.len() * 4)
    }

    fn push_u16s(buf: &mut Vec<u8>, vals: &[u16]) -> (usize, usize) {
        let off = push_aligned(buf, 2);
        for &v in vals {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        (off, vals.len() * 2)
    }

    fn push_u8s(buf: &mut Vec<u8>, vals: &[u8]) -> (usize, usize) {
        let off = buf.len();
        buf.extend_from_slice(vals);
        (off, vals.len())
    }

    fn push_i16s(buf: &mut Vec<u8>, vals: &[i16]) -> (usize, usize) {
        let off = push_aligned(buf, 2);
        for &v in vals {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        (off, vals.len() * 2)
    }

    /// Devuelve `(posiciones_flat_f32, indices_u16)` de una caja CCW cerrada de `[mn, mx]`.
    fn cube_geom(mn: [f32; 3], mx: [f32; 3]) -> (Vec<f32>, Vec<u16>) {
        let [x0, y0, z0] = mn;
        let [x1, y1, z1] = mx;
        let verts = vec![
            x0, y0, z0, // 0
            x1, y0, z0, // 1
            x1, y1, z0, // 2
            x0, y1, z0, // 3
            x0, y0, z1, // 4
            x1, y0, z1, // 5
            x1, y1, z1, // 6
            x0, y1, z1, // 7
        ];
        let idx = vec![
            0, 2, 1, 0, 3, 2, // -Z
            4, 5, 6, 4, 6, 7, // +Z
            0, 7, 3, 0, 4, 7, // -X
            1, 2, 6, 1, 6, 5, // +X
            0, 1, 5, 0, 5, 4, // -Y
            3, 7, 6, 3, 6, 2, // +Y
        ];
        (verts, idx)
    }

    fn pack_glb(doc: &Value, bin: Option<&[u8]>) -> Vec<u8> {
        let mut json_bytes = serde_json::to_vec(doc).expect("serializar JSON de prueba");
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let mut bin_padded = bin.map(<[u8]>::to_vec);
        if let Some(ref mut b) = bin_padded {
            while !b.len().is_multiple_of(4) {
                b.push(0);
            }
        }
        let total = 12 + 8 + json_bytes.len() + bin_padded.as_ref().map_or(0, |b| 8 + b.len());
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&json_bytes);
        if let Some(b) = bin_padded {
            out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            out.extend_from_slice(b"BIN\0");
            out.extend_from_slice(&b);
        }
        out
    }

    fn encode_base64(data: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b0 = chunk[0];
            let b1 = *chunk.get(1).unwrap_or(&0);
            let b2 = *chunk.get(2).unwrap_or(&0);
            out.push(TABLE[(b0 >> 2) as usize] as char);
            out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(b2 & 0x3F) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    /// Construye un documento glTF mínimo con una caja `[mn, mx]` y un buffer binario.
    fn single_cube_doc(mn: [f32; 3], mx: [f32; 3], uri: Option<&str>) -> (Value, Vec<u8>) {
        let (verts, idx) = cube_geom(mn, mx);
        let mut bin = Vec::new();
        let (po, pl) = push_f32s(&mut bin, &verts);
        let (io, il) = push_u16s(&mut bin, &idx);
        let mut buf_obj = json!({ "byteLength": bin.len() });
        if let Some(u) = uri {
            buf_obj["uri"] = json!(u);
        }
        let doc = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "name": "root", "mesh": 0 }],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0 },
                    "indices": 1
                }]
            }],
            "buffers": [buf_obj],
            "bufferViews": [
                { "buffer": 0, "byteOffset": po, "byteLength": pl, "target": 34962 },
                { "buffer": 0, "byteOffset": io, "byteLength": il, "target": 34963 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5123, "count": 36, "type": "SCALAR" }
            ]
        });
        (doc, bin)
    }

    fn run_doc_glb(tag: &str, doc: &Value, bin: &[u8]) -> Result<Value> {
        let dir = TempDir::new(tag);
        let input = dir.write("in.glb", &pack_glb(doc, Some(bin)));
        let cfg = base_config(input, dir.path("out.json"));
        import_file(&cfg)
    }

    #[test]
    fn valid_glb_hierarchy_axes_scale_and_schema() {
        let (body_v, body_i) = cube_geom([-0.25, 0.5, -0.5], [0.25, 2.0, 0.5]);
        let (head_v, head_i) = cube_geom([-0.25, 0.0, -0.25], [0.25, 0.5, 0.25]);
        let mut bin = Vec::new();
        let (bv_o, bv_l) = push_f32s(&mut bin, &body_v);
        let (bi_o, bi_l) = push_u16s(&mut bin, &body_i);
        let (hv_o, hv_l) = push_f32s(&mut bin, &head_v);
        let (hi_o, hi_l) = push_u16s(&mut bin, &head_i);

        let doc = json!({
            "asset": { "version": "2.0" },
            "scenes": [{ "nodes": [0, 3] }],
            "nodes": [
                { "name": "root", "translation": [0.0, 0.5, 0.0], "children": [1] },
                { "name": "body", "mesh": 0, "translation": [0.0, -0.5, 0.0], "children": [2] },
                { "name": "head", "mesh": 1, "translation": [0.0, 2.0, 0.0] },
                { "name": "cam", "camera": 0 }
            ],
            "materials": [
                { "pbrMetallicRoughness": { "baseColorFactor": [1.0, 0.0, 0.0, 1.0], "roughnessFactor": 0.8 } },
                { "pbrMetallicRoughness": { "baseColorFactor": [0.2158605, 0.2158605, 0.2158605, 1.0] } }
            ],
            "meshes": [
                { "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1, "material": 0 }] },
                { "primitives": [{ "attributes": { "POSITION": 2 }, "indices": 3, "material": 1 }] }
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": bv_o, "byteLength": bv_l, "target": 34962 },
                { "buffer": 0, "byteOffset": bi_o, "byteLength": bi_l, "target": 34963 },
                { "buffer": 0, "byteOffset": hv_o, "byteLength": hv_l, "target": 34962 },
                { "buffer": 0, "byteOffset": hi_o, "byteLength": hi_l, "target": 34963 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5123, "count": 36, "type": "SCALAR" },
                { "bufferView": 2, "componentType": 5126, "count": 8, "type": "VEC3" },
                { "bufferView": 3, "componentType": 5123, "count": 36, "type": "SCALAR" }
            ]
        });

        let dir = TempDir::new("hier");
        let input = dir.write("char.glb", &pack_glb(&doc, Some(&bin)));
        let output = dir.path("char.vxchar.json");
        run_cli(&base_config(input, output.clone())).expect("importación válida");
        let parsed: Value =
            serde_json::from_slice(&fs::read(&output).expect("leer salida")).expect("JSON válido");

        let keys: BTreeSet<&str> = parsed
            .as_object()
            .expect("objeto raíz")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from([
                "bones",
                "boxes",
                "clips",
                "palette",
                "resolution",
                "version"
            ])
        );
        assert_eq!(parsed["version"], 1);
        assert_eq!(parsed["resolution"], 48);

        let bones: Vec<Bone> = serde_json::from_value(parsed["bones"].clone()).expect("huesos");
        assert_eq!(bones.len(), 3, "la cámara debe omitirse");
        let _skel = Skeleton::new(bones.clone(), 64).expect("esqueleto válido");
        assert_eq!(bones[0].name, "root");
        assert_eq!(bones[0].parent, None);
        assert_eq!(bones[0].pivot, [0.0, 0.0, 0.0]);
        assert_eq!(bones[2].name, "head");
        assert_eq!(bones[2].parent, Some(1));
        assert_eq!(bones[2].pivot, [0.0, 36.0, 0.0]);

        assert_eq!(parsed["palette"], json!([[255, 0, 0], [128, 128, 128]]));
        let boxes = parsed["boxes"].as_array().expect("boxes");
        assert_eq!(boxes.len(), 2);
        // En glTF el cuerpo mide X=0.5 (izq/der), Y=1.5, Z=1.0 (frente); escala = 48/2.0 = 24.
        // Tras rotar +Z -> +X: X=24, Y=36, Z=12.
        assert_eq!(
            boxes[0],
            json!({"bone": 1, "min": [-12, 0, -6], "size": [24, 36, 12], "color": 0, "layer": "body"})
        );
        assert_eq!(
            boxes[1],
            json!({"bone": 2, "min": [-6, 36, -6], "size": [12, 12, 12], "color": 1, "layer": "body"})
        );
        assert_eq!(parsed["clips"], json!([]));
    }

    #[test]
    fn valid_gltf_external_subdir_stride_unindexed_and_data_uri() {
        let (verts, idx) = cube_geom([-1.0, 0.0, -2.0], [1.0, 4.0, 2.0]);
        // Intercala 36 vértices sin índice con stride=16 (4 bytes de relleno por vértice).
        let mut bin = vec![0xAAu8; 4]; // offset inicial distinto de cero y alineado a 4
        let start = bin.len();
        for &i in &idx {
            let b = usize::from(i) * 3;
            for k in 0..3 {
                bin.extend_from_slice(&verts[b + k].to_le_bytes());
            }
            bin.extend_from_slice(&[0u8; 4]);
        }
        let view_len = bin.len() - start;

        let dir = TempDir::new("ext_gltf");
        dir.write("sub/mesh%20data.bin", &[]);
        dir.write("sub/mesh data.bin", &bin);
        let doc = json!({
            "asset": { "version": "2.0" },
            "nodes": [{ "name": "box", "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "buffers": [{ "byteLength": bin.len(), "uri": "sub/mesh%20data.bin" }],
            "bufferViews": [{
                "buffer": 0,
                "byteOffset": start,
                "byteLength": view_len,
                "byteStride": 16,
                "target": 34962
            }],
            "accessors": [{
                "bufferView": 0,
                "componentType": 5126,
                "count": 36,
                "type": "VEC3"
            }]
        });
        let gltf_path = dir.write("model.gltf", &serde_json::to_vec(&doc).unwrap());
        let mut cfg = base_config(gltf_path, dir.path("out.json"));
        cfg.forward = ForwardAxis::PosX;
        let out_ext = import_file(&cfg).expect("gltf externo válido");
        assert_eq!(out_ext["boxes"][0]["size"], json!([24, 48, 48]));
        assert_eq!(out_ext["boxes"][0]["min"], json!([-12, 0, -24]));

        // Variante con URI data: base64 y escala manual.
        let mut doc_data = doc;
        let data_uri = format!(
            "data:application/octet-stream;base64,{}",
            encode_base64(&bin)
        );
        doc_data["buffers"][0]["uri"] = json!(data_uri);
        let data_path = dir.write("embedded.gltf", &serde_json::to_vec(&doc_data).unwrap());
        let mut cfg2 = base_config(data_path, dir.path("out2.json"));
        cfg2.forward = ForwardAxis::PosX;
        cfg2.scale = Some(2.0);
        let out_data = import_file(&cfg2).expect("gltf embebido válido");
        assert_eq!(out_data["boxes"][0]["size"], json!([4, 8, 8]));
    }

    #[test]
    fn valid_skin_non_topological_and_attached_prop() {
        let (v0, i0) = cube_geom([-4.0, 0.0, -4.0], [4.0, 24.0, 4.0]);
        let (v1, i1) = cube_geom([-4.0, 24.0, -4.0], [4.0, 48.0, 4.0]);
        let (vp, ip) = cube_geom([-2.0, -2.0, -2.0], [2.0, 2.0, 2.0]);

        let mut all_v = v0;
        all_v.extend_from_slice(&v1);
        let mut all_i = i0;
        all_i.extend(i1.iter().map(|&x| x + 8));

        // joints en orden invertido [head(1), root(0)] para verificar reordenamiento topológico.
        let mut joints_u8 = Vec::new();
        let mut weights_u8 = Vec::new();
        for _ in 0..8 {
            joints_u8.extend_from_slice(&[1, 0, 0, 0]);
            weights_u8.extend_from_slice(&[255, 0, 0, 0]);
        }
        for _ in 0..8 {
            joints_u8.extend_from_slice(&[0, 0, 0, 0]);
            weights_u8.extend_from_slice(&[255, 0, 0, 0]);
        }

        let ibm_head = Mat4::from_translation(Vec3::new(0.0, -24.0, 0.0));
        let ibm_root = Mat4::IDENTITY;
        let mut ibms = Vec::new();
        ibms.extend_from_slice(&ibm_head.to_cols_array());
        ibms.extend_from_slice(&ibm_root.to_cols_array());

        let mut bin = Vec::new();
        let (po, pl) = push_f32s(&mut bin, &all_v);
        let (io, il) = push_u16s(&mut bin, &all_i);
        let (jo, jl) = push_u8s(&mut bin, &joints_u8);
        let (wo, wl) = push_u8s(&mut bin, &weights_u8);
        let (mo, ml) = push_f32s(&mut bin, &ibms);
        let (ppo, ppl) = push_f32s(&mut bin, &vp);
        let (pio, pil) = push_u16s(&mut bin, &ip);

        let doc = json!({
            "asset": { "version": "2.0" },
            "scenes": [{ "nodes": [0, 2] }],
            "nodes": [
                { "name": "root", "children": [1] },
                { "name": "head", "translation": [0.0, 24.0, 0.0], "children": [3] },
                { "name": "mesh_node", "mesh": 0, "skin": 0, "translation": [99.0, 99.0, 99.0] },
                { "name": "hat_prop", "mesh": 1, "translation": [0.0, 20.0, 0.0] }
            ],
            "skins": [{
                "joints": [1, 0],
                "inverseBindMatrices": 4
            }],
            "meshes": [
                {
                    "primitives": [{
                        "attributes": { "POSITION": 0, "JOINTS_0": 2, "WEIGHTS_0": 3 },
                        "indices": 1
                    }]
                },
                {
                    "primitives": [{
                        "attributes": { "POSITION": 5 },
                        "indices": 6
                    }]
                }
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": po, "byteLength": pl },
                { "buffer": 0, "byteOffset": io, "byteLength": il },
                { "buffer": 0, "byteOffset": jo, "byteLength": jl },
                { "buffer": 0, "byteOffset": wo, "byteLength": wl },
                { "buffer": 0, "byteOffset": mo, "byteLength": ml },
                { "buffer": 0, "byteOffset": ppo, "byteLength": ppl },
                { "buffer": 0, "byteOffset": pio, "byteLength": pil }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 16, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5123, "count": 72, "type": "SCALAR" },
                { "bufferView": 2, "componentType": 5121, "count": 16, "type": "VEC4" },
                { "bufferView": 3, "componentType": 5121, "normalized": true, "count": 16, "type": "VEC4" },
                { "bufferView": 4, "componentType": 5126, "count": 2, "type": "MAT4" },
                { "bufferView": 5, "componentType": 5126, "count": 8, "type": "VEC3" },
                { "bufferView": 6, "componentType": 5123, "count": 36, "type": "SCALAR" }
            ]
        });

        let out = run_doc_glb("skin", &doc, &bin).expect("skin válido");
        let bones: Vec<Bone> = serde_json::from_value(out["bones"].clone()).unwrap();
        assert_eq!(bones.len(), 2);
        assert_eq!(bones[0].name, "root");
        assert_eq!(bones[0].parent, None);
        assert_eq!(bones[1].name, "head");
        assert_eq!(bones[1].parent, Some(0));
        let boxes = out["boxes"].as_array().unwrap();
        assert_eq!(boxes.len(), 3);
        assert_eq!(boxes[0]["bone"], 0);
        assert_eq!(boxes[1]["bone"], 1);
        assert_eq!(boxes[2]["bone"], 1);
        assert_eq!(boxes[2]["min"], json!([-2, 42, -2]));
    }

    #[test]
    fn valid_animation_matches_skeleton_forward_with_rotated_rest_and_scale() {
        // Nodo raíz con escala uniforme 0.5; hijo `arm` con rotación de reposo +90° en Y.
        let (v, i) = cube_geom([-4.0, 0.0, -4.0], [4.0, 48.0, 4.0]);
        let rest_arm_q = Quat::from_rotation_y(FRAC_PI_2);
        let anim_arm_q = (Quat::from_rotation_z(-FRAC_PI_2) * rest_arm_q).normalize();

        let rot_times = [0.0f32, 1.0];
        let mut rot_i16 = Vec::new();
        for q in [rest_arm_q, anim_arm_q] {
            for c in q.to_array() {
                rot_i16.push((c * 32_767.0).round() as i16);
            }
        }
        let trans_times = [0.0f32, 0.5, 1.0];
        let trans_vals = [0.0f32, 20.0, 0.0, 2.0, 20.0, 0.0, 4.0, 24.0, 0.0];

        let mut bin = Vec::new();
        let (po, pl) = push_f32s(&mut bin, &v);
        let (io, il) = push_u16s(&mut bin, &i);
        let (rto, rtl) = push_f32s(&mut bin, &rot_times);
        let (rvo, rvl) = push_i16s(&mut bin, &rot_i16);
        let (tto, ttl) = push_f32s(&mut bin, &trans_times);
        let (tvo, tvl) = push_f32s(&mut bin, &trans_vals);

        let doc = json!({
            "asset": { "version": "2.0" },
            "nodes": [
                { "name": "root", "mesh": 0, "scale": [0.5, 0.5, 0.5], "children": [1] },
                {
                    "name": "arm",
                    "translation": [0.0, 20.0, 0.0],
                    "rotation": rest_arm_q.to_array()
                }
            ],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1 }] }],
            "animations": [{
                "name": "wave",
                "samplers": [
                    { "input": 2, "interpolation": "LINEAR", "output": 3 },
                    { "input": 4, "interpolation": "LINEAR", "output": 5 }
                ],
                "channels": [
                    { "sampler": 0, "target": { "node": 1, "path": "rotation" } },
                    { "sampler": 1, "target": { "node": 1, "path": "translation" } }
                ]
            }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": po, "byteLength": pl },
                { "buffer": 0, "byteOffset": io, "byteLength": il },
                { "buffer": 0, "byteOffset": rto, "byteLength": rtl },
                { "buffer": 0, "byteOffset": rvo, "byteLength": rvl },
                { "buffer": 0, "byteOffset": tto, "byteLength": ttl },
                { "buffer": 0, "byteOffset": tvo, "byteLength": tvl }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5123, "count": 36, "type": "SCALAR" },
                { "bufferView": 2, "componentType": 5126, "count": 2, "type": "SCALAR" },
                { "bufferView": 3, "componentType": 5122, "normalized": true, "count": 2, "type": "VEC4" },
                { "bufferView": 4, "componentType": 5126, "count": 3, "type": "SCALAR" },
                { "bufferView": 5, "componentType": 5126, "count": 3, "type": "VEC3" }
            ]
        });

        let out = run_doc_glb("anim", &doc, &bin).expect("animación válida");
        let bones: Vec<Bone> = serde_json::from_value(out["bones"].clone()).unwrap();
        let clips: Vec<Clip> = serde_json::from_value(out["clips"].clone()).unwrap();
        let skel = Skeleton::new(bones.clone(), 64).unwrap();
        assert_eq!(clips.len(), 1);
        assert!(clips[0].validate(&skel));
        assert_eq!(
            clips[0].tracks[0].keys.len(),
            3,
            "tiempos combinados 0, 0.5, 1"
        );

        // Verifica que en t=1 un punto unido a `arm` coincida con glTF -> vx-character.
        let mut pose = [Joint::default(); 2];
        clips[0].sample(1.0, 1.0, &mut pose);
        let mut mats = [Mat4::IDENTITY; 2];
        skel.forward(Mat4::IDENTITY, &pose, &mut mats);

        let p_local_arm = Vec3::new(0.0, 6.0, 2.0);
        let g_root = Mat4::from_scale(Vec3::splat(0.5));
        let g_arm_rest =
            g_root * Mat4::from_rotation_translation(rest_arm_q, Vec3::new(0.0, 20.0, 0.0));
        let g_arm_t1 =
            g_root * Mat4::from_rotation_translation(anim_arm_q, Vec3::new(4.0, 24.0, 0.0));
        // Alto en glTF = 24 -> scale = 48 / 24 = 2.0; shift = 0.
        let basis = ForwardAxis::PosZ;
        let p_rest_vx = basis.rotate_vec3(g_arm_rest.transform_point3(p_local_arm)) * 2.0;
        let expected_t1 = basis.rotate_vec3(g_arm_t1.transform_point3(p_local_arm)) * 2.0;
        let got_t1 = mats[1].transform_point3(p_rest_vx - Vec3::from(bones[1].pivot));
        assert!(
            got_t1.abs_diff_eq(expected_t1, 1e-2),
            "got {got_t1}, expected {expected_t1}"
        );
    }

    #[test]
    fn valid_custom_64_bones_and_rejects_65() {
        let make_chain = |count: usize| {
            let (v, i) = cube_geom([-4.0, 0.0, -4.0], [4.0, 48.0, 4.0]);
            let mut bin = Vec::new();
            let (po, pl) = push_f32s(&mut bin, &v);
            let (io, il) = push_u16s(&mut bin, &i);
            let mut nodes = Vec::with_capacity(count);
            for k in 0..count {
                let mut n = json!({ "name": format!("b{k}") });
                if k == 0 {
                    n["mesh"] = json!(0);
                }
                if k + 1 < count {
                    n["children"] = json!([k + 1]);
                }
                nodes.push(n);
            }
            let doc = json!({
                "asset": { "version": "2.0" },
                "nodes": nodes,
                "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1 }] }],
                "buffers": [{ "byteLength": bin.len() }],
                "bufferViews": [
                    { "buffer": 0, "byteOffset": po, "byteLength": pl },
                    { "buffer": 0, "byteOffset": io, "byteLength": il }
                ],
                "accessors": [
                    { "bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3" },
                    { "bufferView": 1, "componentType": 5123, "count": 36, "type": "SCALAR" }
                ]
            });
            (doc, bin)
        };

        let (doc64, bin64) = make_chain(64);
        let out64 = run_doc_glb("b64", &doc64, &bin64).expect("64 huesos admitidos");
        assert_eq!(out64["bones"].as_array().unwrap().len(), 64);

        let (doc65, bin65) = make_chain(65);
        assert!(run_doc_glb("b65", &doc65, &bin65).is_err());
    }

    #[test]
    fn valid_external_rig_and_multiple_roots_and_determinism() {
        let dir = TempDir::new("rig_ext");
        let rig_path = dir.write("rig.json", vx_character::HUMANOID.as_bytes());

        let (v, i) = cube_geom([-4.0, 0.0, -4.0], [4.0, 48.0, 4.0]);
        let mut bin = Vec::new();
        let (po, pl) = push_f32s(&mut bin, &v);
        let (io, il) = push_u16s(&mut bin, &i);
        let doc = json!({
            "asset": { "version": "2.0" },
            "scenes": [{ "nodes": [0] }],
            "nodes": [
                { "name": "hips", "children": [1] },
                { "name": "head", "mesh": 0 }
            ],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1 }] }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": po, "byteLength": pl },
                { "buffer": 0, "byteOffset": io, "byteLength": il }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5123, "count": 36, "type": "SCALAR" }
            ]
        });
        let glb = dir.write("sub.glb", &pack_glb(&doc, Some(&bin)));
        let mut cfg = base_config(glb.clone(), dir.path("a.json"));
        cfg.rig = Some(rig_path.clone());
        let out_a = import_file(&cfg).expect("subconjunto compatible con HUMANOID");
        assert_eq!(out_a["bones"].as_array().unwrap().len(), 16);
        assert_eq!(
            out_a["boxes"][0]["bone"], 3,
            "head es el índice 3 en rig.json"
        );

        // Misma entrada -> salida byte a byte idéntica.
        let s1 = serde_json::to_string(&out_a).unwrap();
        let s2 = serde_json::to_string(&import_file(&cfg).unwrap()).unwrap();
        assert_eq!(s1, s2);

        // Jerarquía invertida respecto a --rig -> rechazada.
        let mut bad = doc.clone();
        bad["nodes"][0]["name"] = json!("head");
        bad["nodes"][1]["name"] = json!("hips");
        let bad_glb = dir.write("bad_rig.glb", &pack_glb(&bad, Some(&bin)));
        cfg.input = bad_glb;
        assert!(import_file(&cfg).is_err());

        // Dos raíces sin --rig -> sintetiza `root` en índice 0.
        let mut multi = doc;
        multi["scenes"] = json!([{ "nodes": [0, 1] }]);
        multi["nodes"] = json!([
            { "name": "left", "mesh": 0 },
            { "name": "right", "translation": [20.0, 0.0, 0.0], "mesh": 0 }
        ]);
        let multi_out = run_doc_glb("multi", &multi, &bin).expect("raíz sintética");
        let bones: Vec<Bone> = serde_json::from_value(multi_out["bones"].clone()).unwrap();
        assert_eq!(bones[0].name, "root");
        assert_eq!(bones[0].parent, None);
        assert_eq!(bones[1].parent, Some(0));
        assert_eq!(bones[2].parent, Some(0));
    }

    #[test]
    fn valid_origin_root_and_step_animation() {
        let (v, i) = cube_geom([0.0, 2.0, 0.0], [4.0, 50.0, 4.0]);
        let times = [0.0f32, 0.5];
        let trans = [10.0f32, 0.0, 0.0, 12.0, 0.0, 0.0];
        let mut bin = Vec::new();
        let (po, pl) = push_f32s(&mut bin, &v);
        let (io, il) = push_u16s(&mut bin, &i);
        let (to, tl) = push_f32s(&mut bin, &times);
        let (vo, vl) = push_f32s(&mut bin, &trans);
        let doc = json!({
            "asset": { "version": "2.0" },
            "nodes": [{ "name": "root", "translation": [10.0, 0.0, 0.0], "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1 }] }],
            "animations": [{
                "name": "hop",
                "samplers": [{ "input": 2, "interpolation": "STEP", "output": 3 }],
                "channels": [{ "sampler": 0, "target": { "node": 0, "path": "translation" } }]
            }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": po, "byteLength": pl },
                { "buffer": 0, "byteOffset": io, "byteLength": il },
                { "buffer": 0, "byteOffset": to, "byteLength": tl },
                { "buffer": 0, "byteOffset": vo, "byteLength": vl }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5123, "count": 36, "type": "SCALAR" },
                { "bufferView": 2, "componentType": 5126, "count": 2, "type": "SCALAR" },
                { "bufferView": 3, "componentType": 5126, "count": 2, "type": "VEC3" }
            ]
        });
        let dir = TempDir::new("origin_root");
        let glb = dir.write("m.glb", &pack_glb(&doc, Some(&bin)));
        let mut cfg = base_config(glb, dir.path("o.json"));
        cfg.forward = ForwardAxis::PosX;
        cfg.origin = OriginMode::Root;
        let out = import_file(&cfg).unwrap();
        assert_eq!(out["boxes"][0]["min"], json!([0, 0, 0]));
        assert_eq!(out["clips"][0]["tracks"][0]["step"], true);
        assert_eq!(
            out["clips"][0]["tracks"][0]["keys"][1]["translation"],
            json!([2.0, 0.0, 0.0])
        );
    }

    #[test]
    fn rejects_invalid_glb_containers() {
        let dir = TempDir::new("bad_glb");
        let (doc, bin) = single_cube_doc([0.0; 3], [1.0; 3], None);
        let good = pack_glb(&doc, Some(&bin));

        let mut bad_magic = good.clone();
        bad_magic[0] = b'X';
        assert!(parse_glb(&bad_magic).is_err());

        let mut bad_ver = good.clone();
        bad_ver[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert!(parse_glb(&bad_ver).is_err());

        let mut bad_len = good.clone();
        bad_len[8..12].copy_from_slice(&((good.len() + 4) as u32).to_le_bytes());
        assert!(parse_glb(&bad_len).is_err());

        assert!(parse_glb(&good[..good.len() - 4]).is_err());
        assert!(parse_glb(b"glTF").is_err());

        // Chunk desconocido.
        let mut extra = good.clone();
        extra.extend_from_slice(&4u32.to_le_bytes());
        extra.extend_from_slice(b"XXXX");
        extra.extend_from_slice(&[0u8; 4]);
        let new_len = extra.len() as u32;
        extra[8..12].copy_from_slice(&new_len.to_le_bytes());
        assert!(parse_glb(&extra).is_err());

        // URI externa dentro de un GLB.
        let (doc_uri, bin_uri) = single_cube_doc([0.0; 3], [1.0; 3], Some("ext.bin"));
        let p = dir.write("u.glb", &pack_glb(&doc_uri, Some(&bin_uri)));
        assert!(import_file(&base_config(p, dir.path("o.json"))).is_err());
    }

    #[test]
    fn rejects_path_traversal_and_unsafe_uris() {
        let dir = TempDir::new("uri");
        let (_, bin) = single_cube_doc([0.0; 3], [1.0; 3], Some("ok.bin"));
        dir.write("ok.bin", &bin);

        // Construir muestras ficticias sin referir archivos del sistema anfitrión.
        let drive = format!("{}:/fixture.bin", 'X');
        let absolute = format!("/{}", "fixture.bin");
        let network = format!("//{}/fixture.bin", "invalid");
        let file = format!("file://{absolute}");
        let bad_uris = [
            "",
            "../secret.bin",
            "sub/../ok.bin",
            "./ok.bin",
            "%2e%2e%2fsecret.bin",
            "%2e%2e/secret.bin",
            "ok%00.bin",
            "sub\\ok.bin",
            "ok%5cbin",
            &absolute,
            &network,
            &drive,
            "C:ok.bin",
            "ok.bin:stream",
            "http://example.com/ok.bin",
            "https://example.com/ok.bin",
            &file,
            "ok.bin?x=1",
            "ok.bin#frag",
            "data:text/plain;base64,AAAA",
            "data:application/octet-stream;base64,!!!=",
        ];
        for (idx, u) in bad_uris.iter().enumerate() {
            let (doc, _) = single_cube_doc([0.0; 3], [1.0; 3], Some(u));
            let p = dir.write(&format!("b{idx}.gltf"), &serde_json::to_vec(&doc).unwrap());
            let res = import_file(&base_config(p, dir.path("o.json")));
            assert!(res.is_err(), "debía rechazar URI '{u}'");
        }

        // Enlace simbólico hacia fuera del directorio (si el SO permite crearlo).
        let outside = TempDir::new("outside");
        let secret = outside.write("secret.bin", &bin);
        let link = dir.path("link.bin");
        #[cfg(unix)]
        let link_res = std::os::unix::fs::symlink(&secret, &link);
        #[cfg(windows)]
        let link_res = std::os::windows::fs::symlink_file(&secret, &link);
        if link_res.is_ok() {
            let (doc, _) = single_cube_doc([0.0; 3], [1.0; 3], Some("link.bin"));
            let p = dir.write("sym.gltf", &serde_json::to_vec(&doc).unwrap());
            assert!(import_file(&base_config(p, dir.path("o.json"))).is_err());
        }
    }

    #[test]
    fn rejects_bad_offsets_alignment_strides_and_sparse() {
        let (doc, bin) = single_cube_doc([0.0; 3], [1.0; 3], None);

        let mut oob = doc.clone();
        oob["bufferViews"][0]["byteOffset"] = json!(bin.len());
        assert!(run_doc_glb("oob", &oob, &bin).is_err());

        let mut overflow = doc.clone();
        overflow["accessors"][0]["byteOffset"] = json!(u64::MAX - 3);
        assert!(run_doc_glb("ovf", &overflow, &bin).is_err());

        let mut unaligned = doc.clone();
        unaligned["accessors"][0]["byteOffset"] = json!(2);
        assert!(run_doc_glb("unal", &unaligned, &bin).is_err());

        let mut bad_stride = doc.clone();
        bad_stride["bufferViews"][0]["byteStride"] = json!(10);
        assert!(run_doc_glb("str", &bad_stride, &bin).is_err());

        let mut small_stride = doc.clone();
        small_stride["bufferViews"][0]["byteStride"] = json!(8);
        assert!(run_doc_glb("sstr", &small_stride, &bin).is_err());

        let mut idx_stride = doc.clone();
        idx_stride["bufferViews"][1]["byteStride"] = json!(4);
        assert!(run_doc_glb("istr", &idx_stride, &bin).is_err());

        let mut sparse = doc.clone();
        sparse["accessors"][0]["sparse"] = json!({ "count": 1 });
        assert!(run_doc_glb("sp", &sparse, &bin).is_err());

        let mut no_bv = doc.clone();
        no_bv["accessors"][0]
            .as_object_mut()
            .unwrap()
            .remove("bufferView");
        assert!(run_doc_glb("nbv", &no_bv, &bin).is_err());

        let mut bad_target = doc.clone();
        bad_target["bufferViews"][0]["target"] = json!(34963);
        assert!(run_doc_glb("btgt", &bad_target, &bin).is_err());

        let mut bad_ver = doc.clone();
        bad_ver["asset"]["version"] = json!("1.0");
        assert!(run_doc_glb("bver", &bad_ver, &bin).is_err());

        let mut req_ext = doc;
        req_ext["extensionsRequired"] = json!(["KHR_draco_mesh_compression"]);
        assert!(run_doc_glb("ext", &req_ext, &bin).is_err());
    }

    #[test]
    fn rejects_deformations_non_cubic_and_unsupported_materials() {
        let (doc, bin) = single_cube_doc([0.0; 3], [1.0; 3], None);

        // Escala no uniforme y negativa.
        let mut non_unif = doc.clone();
        non_unif["nodes"][0]["scale"] = json!([2.0, 1.0, 1.0]);
        assert!(run_doc_glb("nu", &non_unif, &bin).is_err());

        let mut neg = doc.clone();
        neg["nodes"][0]["scale"] = json!([-1.0, 1.0, 1.0]);
        assert!(run_doc_glb("neg", &neg, &bin).is_err());

        // Matriz con cizalla y mezcla matrix + translation.
        let mut shear = doc.clone();
        shear["nodes"][0]["matrix"] =
            json!([1.0, 0.5, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
        assert!(run_doc_glb("sh", &shear, &bin).is_err());

        shear["nodes"][0]["translation"] = json!([0.0, 0.0, 0.0]);
        assert!(run_doc_glb("both", &shear, &bin).is_err());

        // Cubo rotado 45°.
        let mut rot45 = doc.clone();
        rot45["nodes"][0]["rotation"] =
            json!(Quat::from_rotation_y(std::f32::consts::FRAC_PI_4).to_array());
        assert!(run_doc_glb("r45", &rot45, &bin).is_err());

        // Morph target, modo distinto de TRIANGLES, COLOR_0 y texturas/alpha.
        let mut morph = doc.clone();
        morph["meshes"][0]["primitives"][0]["targets"] = json!([{ "POSITION": 0 }]);
        assert!(run_doc_glb("morph", &morph, &bin).is_err());

        let mut lines = doc.clone();
        lines["meshes"][0]["primitives"][0]["mode"] = json!(1);
        assert!(run_doc_glb("lines", &lines, &bin).is_err());

        let mut color0 = doc.clone();
        color0["meshes"][0]["primitives"][0]["attributes"]["COLOR_0"] = json!(0);
        assert!(run_doc_glb("c0", &color0, &bin).is_err());

        let mut tex = doc.clone();
        tex["materials"] =
            json!([{ "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } }]);
        tex["meshes"][0]["primitives"][0]["material"] = json!(0);
        assert!(run_doc_glb("tex", &tex, &bin).is_err());

        let mut blend = doc.clone();
        blend["materials"] = json!([{ "alphaMode": "BLEND" }]);
        blend["meshes"][0]["primitives"][0]["material"] = json!(0);
        assert!(run_doc_glb("blend", &blend, &bin).is_err());

        let mut alpha = doc.clone();
        alpha["materials"] =
            json!([{ "pbrMetallicRoughness": { "baseColorFactor": [1.0, 1.0, 1.0, 0.5] } }]);
        alpha["meshes"][0]["primitives"][0]["material"] = json!(0);
        assert!(run_doc_glb("alpha", &alpha, &bin).is_err());

        // Ciclo en nodos y nombre duplicado.
        let mut cycle = doc.clone();
        cycle["nodes"] = json!([
            { "name": "a", "children": [1], "mesh": 0 },
            { "name": "b", "children": [0] }
        ]);
        assert!(run_doc_glb("cyc", &cycle, &bin).is_err());

        let mut dup = doc.clone();
        dup["nodes"] = json!([
            { "name": "same", "children": [1], "mesh": 0 },
            { "name": "same" }
        ]);
        assert!(run_doc_glb("dup", &dup, &bin).is_err());

        // Caja abierta (solo 30 índices = 5 caras).
        let mut open = doc.clone();
        open["accessors"][1]["count"] = json!(30);
        assert!(run_doc_glb("open", &open, &bin).is_err());

        // Caja con normales invertidas (intercambia dos vértices de cada triángulo).
        let (v, mut i_inv) = cube_geom([0.0; 3], [1.0; 3]);
        for tri in i_inv.chunks_exact_mut(3) {
            tri.swap(1, 2);
        }
        let mut bin_inv = Vec::new();
        push_f32s(&mut bin_inv, &v);
        push_u16s(&mut bin_inv, &i_inv);
        assert!(run_doc_glb("inv", &doc, &bin_inv).is_err());

        // Caja tan fina que colapsa a 0 tras escalar a 48.
        let (thin_doc, thin_bin) = single_cube_doc([0.0, 0.0, 0.0], [0.001, 10.0, 1.0], None);
        assert!(run_doc_glb("thin", &thin_doc, &thin_bin).is_err());

        // Skinning suave (dos pesos distintos de cero).
        let mut soft_bin = bin.clone();
        let joints_data = [0u8, 1, 0, 0].repeat(8);
        let weights_data = [0.5f32, 0.5, 0.0, 0.0].repeat(8);
        let (jo, jl) = push_u8s(&mut soft_bin, &joints_data);
        let (wo, wl) = push_f32s(&mut soft_bin, &weights_data);
        let mut soft = doc;
        soft["buffers"][0]["byteLength"] = json!(soft_bin.len());
        soft["bufferViews"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "buffer": 0, "byteOffset": jo, "byteLength": jl }));
        soft["bufferViews"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "buffer": 0, "byteOffset": wo, "byteLength": wl }));
        soft["accessors"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "bufferView": 2, "componentType": 5121, "count": 8, "type": "VEC4" }));
        soft["accessors"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "bufferView": 3, "componentType": 5126, "count": 8, "type": "VEC4" }));
        soft["nodes"] = json!([
            { "name": "root", "children": [1] },
            { "name": "child" },
            { "name": "mesh", "mesh": 0, "skin": 0 }
        ]);
        soft["scenes"] = json!([{ "nodes": [0, 2] }]);
        soft["skins"] = json!([{ "joints": [0, 1] }]);
        soft["meshes"][0]["primitives"][0]["attributes"]["JOINTS_0"] = json!(2);
        soft["meshes"][0]["primitives"][0]["attributes"]["WEIGHTS_0"] = json!(3);
        assert!(run_doc_glb("soft", &soft, &soft_bin).is_err());
    }

    #[test]
    fn rejects_invalid_animations_and_cli() {
        let (v, i) = cube_geom([0.0; 3], [1.0; 3]);
        let make_anim = |interp: &str, path: &str, times: &[f32], vals: &[f32], vtype: &str| {
            let mut bin = Vec::new();
            let (po, pl) = push_f32s(&mut bin, &v);
            let (io, il) = push_u16s(&mut bin, &i);
            let (to, tl) = push_f32s(&mut bin, times);
            let (vo, vl) = push_f32s(&mut bin, vals);
            let comps = if vtype == "VEC4" { 4 } else { 3 };
            let doc = json!({
                "asset": { "version": "2.0" },
                "nodes": [{ "name": "root", "mesh": 0 }],
                "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1 }] }],
                "animations": [{
                    "name": "a",
                    "samplers": [{ "input": 2, "interpolation": interp, "output": 3 }],
                    "channels": [{ "sampler": 0, "target": { "node": 0, "path": path } }]
                }],
                "buffers": [{ "byteLength": bin.len() }],
                "bufferViews": [
                    { "buffer": 0, "byteOffset": po, "byteLength": pl },
                    { "buffer": 0, "byteOffset": io, "byteLength": il },
                    { "buffer": 0, "byteOffset": to, "byteLength": tl },
                    { "buffer": 0, "byteOffset": vo, "byteLength": vl }
                ],
                "accessors": [
                    { "bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3" },
                    { "bufferView": 1, "componentType": 5123, "count": 36, "type": "SCALAR" },
                    { "bufferView": 2, "componentType": 5126, "count": times.len(), "type": "SCALAR" },
                    { "bufferView": 3, "componentType": 5126, "count": vals.len() / comps, "type": vtype }
                ]
            });
            run_doc_glb("bad_anim", &doc, &bin)
        };

        let q_id = [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let t_ok = [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0];
        assert!(make_anim("LINEAR", "scale", &[0.0, 1.0], &t_ok, "VEC3").is_err());
        assert!(make_anim("LINEAR", "weights", &[0.0, 1.0], &t_ok, "VEC3").is_err());
        assert!(make_anim("CUBICSPLINE", "rotation", &[0.0, 1.0], &q_id, "VEC4").is_err());
        assert!(make_anim("LINEAR", "translation", &[0.0, 0.0], &t_ok, "VEC3").is_err());
        assert!(make_anim("LINEAR", "translation", &[1.0, 0.5], &t_ok, "VEC3").is_err());
        assert!(make_anim("LINEAR", "translation", &[-0.1, 1.0], &t_ok, "VEC3").is_err());
        assert!(make_anim("LINEAR", "translation", &[0.0], &[0.0, 0.0, 0.0], "VEC3").is_err());
        assert!(make_anim("LINEAR", "translation", &[0.0, 601.0], &t_ok, "VEC3").is_err());
        assert!(make_anim("LINEAR", "rotation", &[0.0, 1.0], &[0.0; 8], "VEC4").is_err());

        // Mezcla LINEAR + STEP en el mismo hueso.
        let mut bin = Vec::new();
        let (po, pl) = push_f32s(&mut bin, &v);
        let (io, il) = push_u16s(&mut bin, &i);
        let (to, tl) = push_f32s(&mut bin, &[0.0, 1.0]);
        let (ro, rl) = push_f32s(&mut bin, &q_id);
        let (tro, trl) = push_f32s(&mut bin, &t_ok);
        let mixed = json!({
            "asset": { "version": "2.0" },
            "nodes": [{ "name": "root", "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1 }] }],
            "animations": [{
                "name": "mix",
                "samplers": [
                    { "input": 2, "interpolation": "LINEAR", "output": 3 },
                    { "input": 2, "interpolation": "STEP", "output": 4 }
                ],
                "channels": [
                    { "sampler": 0, "target": { "node": 0, "path": "rotation" } },
                    { "sampler": 1, "target": { "node": 0, "path": "translation" } }
                ]
            }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": po, "byteLength": pl },
                { "buffer": 0, "byteOffset": io, "byteLength": il },
                { "buffer": 0, "byteOffset": to, "byteLength": tl },
                { "buffer": 0, "byteOffset": ro, "byteLength": rl },
                { "buffer": 0, "byteOffset": tro, "byteLength": trl }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5123, "count": 36, "type": "SCALAR" },
                { "bufferView": 2, "componentType": 5126, "count": 2, "type": "SCALAR" },
                { "bufferView": 3, "componentType": 5126, "count": 2, "type": "VEC4" },
                { "bufferView": 4, "componentType": 5126, "count": 2, "type": "VEC3" }
            ]
        });
        assert!(run_doc_glb("mix", &mixed, &bin).is_err());

        // CLI: falta de argumentos, escala cero y salida igual a entrada.
        assert!(parse_args(["import_gltf".into()]).is_err());
        assert!(parse_args([
            "import_gltf".into(),
            "a.glb".into(),
            "b.json".into(),
            "--scale".into(),
            "0".into()
        ])
        .is_err());
        let dir = TempDir::new("same");
        let (doc, bin_s) = single_cube_doc([0.0; 3], [1.0; 3], None);
        let p = dir.write("same.glb", &pack_glb(&doc, Some(&bin_s)));
        assert!(run_cli(&base_config(p.clone(), p)).is_err());

        // Límite de lectura de archivo y byteLength excedido en JSON.
        let tiny = dir.write("tiny.bin", &[0u8; 10]);
        assert!(read_bounded_file(&tiny, 4, "tiny").is_err());
        let mut huge = doc;
        huge["buffers"][0]["byteLength"] = json!(MAX_FILE_BYTES + 1);
        let hp = dir.write("huge.gltf", &serde_json::to_vec(&huge).unwrap());
        assert!(import_file(&base_config(hp, dir.path("o.json"))).is_err());
    }

    #[test]
    fn valid_edge_touching_cubes_and_extra_rejections() {
        // Dos cajas que comparten solo una arista en el mismo hueso y color.
        let (v0, i0) = cube_geom([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
        let (v1, i1) = cube_geom([1.0, 1.0, 0.0], [2.0, 2.0, 1.0]);
        let mut av = v0;
        av.extend_from_slice(&v1);
        let mut ai = i0;
        ai.extend(i1.iter().map(|&x| x + 8));
        let mut bin = Vec::new();
        let (po, pl) = push_f32s(&mut bin, &av);
        let (io, il) = push_u16s(&mut bin, &ai);
        let doc = json!({
            "asset": { "version": "2.0" },
            "nodes": [{ "name": "root", "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1 }] }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": po, "byteLength": pl },
                { "buffer": 0, "byteOffset": io, "byteLength": il }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 16, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5123, "count": 72, "type": "SCALAR" }
            ]
        });
        let out = run_doc_glb("edge_touch", &doc, &bin).expect("cajas tocando por arista");
        assert_eq!(out["boxes"].as_array().unwrap().len(), 2);

        // Ejes frontales -z y -x.
        assert_eq!(
            ForwardAxis::NegZ.rotate_vec3(Vec3::new(0.0, 0.0, -1.0)),
            Vec3::X
        );
        assert_eq!(
            ForwardAxis::NegX.rotate_vec3(Vec3::new(-1.0, 0.0, 0.0)),
            Vec3::X
        );

        // JOINTS_1, dos skins, falta uri en glTF, triángulo entre huesos y nodo no hueso animado.
        let (base_doc, base_bin) = single_cube_doc([0.0; 3], [1.0; 3], None);
        let mut j1 = base_doc.clone();
        j1["meshes"][0]["primitives"][0]["attributes"]["JOINTS_1"] = json!(0);
        assert!(run_doc_glb("j1", &j1, &base_bin).is_err());

        let dir = TempDir::new("missing_uri");
        let gp = dir.write("no_uri.gltf", &serde_json::to_vec(&base_doc).unwrap());
        assert!(import_file(&base_config(gp, dir.path("o.json"))).is_err());

        // Triángulo que cruza dos huesos (vértice 0 en joint 1, resto en joint 0).
        let mut cb = base_bin;
        let mut joints_u16 = vec![0u16; 32];
        joints_u16[0] = 1;
        let mut weights_u16 = vec![0u16; 32];
        for v in 0..8 {
            weights_u16[v * 4] = u16::MAX;
        }
        let (jo, jl) = push_u16s(&mut cb, &joints_u16);
        let (wo, wl) = push_u16s(&mut cb, &weights_u16);
        let (to, tl) = push_f32s(&mut cb, &[0.0, 1.0]);
        let (tvo, tvl) = push_f32s(&mut cb, &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        let mut cross = base_doc;
        cross["buffers"][0]["byteLength"] = json!(cb.len());
        let bvs = cross["bufferViews"].as_array_mut().unwrap();
        bvs.push(json!({ "buffer": 0, "byteOffset": jo, "byteLength": jl }));
        bvs.push(json!({ "buffer": 0, "byteOffset": wo, "byteLength": wl }));
        bvs.push(json!({ "buffer": 0, "byteOffset": to, "byteLength": tl }));
        bvs.push(json!({ "buffer": 0, "byteOffset": tvo, "byteLength": tvl }));
        let accs = cross["accessors"].as_array_mut().unwrap();
        accs.push(json!({ "bufferView": 2, "componentType": 5123, "count": 8, "type": "VEC4" }));
        accs.push(json!({ "bufferView": 3, "componentType": 5123, "normalized": true, "count": 8, "type": "VEC4" }));
        accs.push(json!({ "bufferView": 4, "componentType": 5126, "count": 2, "type": "SCALAR" }));
        accs.push(json!({ "bufferView": 5, "componentType": 5126, "count": 2, "type": "VEC3" }));
        cross["nodes"] = json!([
            { "name": "root", "children": [1] },
            { "name": "child" },
            { "name": "mesh", "mesh": 0, "skin": 0 }
        ]);
        cross["scenes"] = json!([{ "nodes": [0, 2] }]);
        cross["skins"] = json!([{ "joints": [0, 1] }]);
        cross["meshes"][0]["primitives"][0]["attributes"]["JOINTS_0"] = json!(2);
        cross["meshes"][0]["primitives"][0]["attributes"]["WEIGHTS_0"] = json!(3);
        assert!(run_doc_glb("cross", &cross, &cb).is_err());

        // Mismo skin pero todos en joint 0 y animación apuntando al nodo de malla (no hueso).
        cb[jo] = 0;
        cb[jo + 1] = 0;
        cross["animations"] = json!([{
            "name": "bad_target",
            "samplers": [{ "input": 4, "output": 5 }],
            "channels": [{ "sampler": 0, "target": { "node": 2, "path": "translation" } }]
        }]);
        assert!(run_doc_glb("non_bone_anim", &cross, &cb).is_err());

        // Dos skins activos en la escena.
        cross.as_object_mut().unwrap().remove("animations");
        cross["skins"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "joints": [0] }));
        cross["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "name": "mesh2", "mesh": 0, "skin": 1 }));
        cross["scenes"][0]["nodes"] = json!([0, 2, 3]);
        assert!(run_doc_glb("two_skins", &cross, &cb).is_err());
    }
}
