//! Entrada de autoría. Solo se conserva el rig, sus clips y las mallas ya horneadas al jugar.
use crate::{Bone, Clip, Skeleton};
use serde::{Deserialize, Serialize};
use std::{
    io::{Cursor, Read},
    path::Path,
};

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub bytes: usize,
    pub bones: usize,
    pub resolution: u16,
    pub boxes: usize,
    pub voxels: usize,
    pub faces: usize,
    pub memory: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            bytes: 1024 * 1024,
            bones: 64,
            resolution: 128,
            boxes: 2048,
            voxels: 500_000,
            faces: 16_384,
            memory: 32 << 20,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum Layer {
    Body,
    Skin,
    Hair,
    Underwear,
    Top,
    Bottom,
    Boots,
    Coat,
    Hat,
    Armor,
    Pack,
    Accessory,
    Tool,
}
impl Layer {
    pub const ALL: [Self; 13] = [
        Self::Body,
        Self::Skin,
        Self::Hair,
        Self::Underwear,
        Self::Top,
        Self::Bottom,
        Self::Boots,
        Self::Coat,
        Self::Hat,
        Self::Armor,
        Self::Pack,
        Self::Accessory,
        Self::Tool,
    ];
    pub fn bit(self) -> u16 {
        1 << self as u8
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub bone: usize,
    pub min: [i16; 3],
    pub size: [u16; 3],
    pub color: usize,
    pub layer: Layer,
    /// Rejilla propia de la prenda. Por omisión hereda la del modelo.
    #[serde(default)]
    pub grid: Option<u16>,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub version: u8,
    pub resolution: u16,
    pub bones: Vec<Bone>,
    pub boxes: Vec<Part>,
    pub palette: Vec<[u8; 3]>,
    #[serde(default)]
    pub clips: Vec<Clip>,
}

pub struct Model {
    pub rig: Skeleton,
    pub clips: Vec<Clip>,
    pub resolution: u16,
    pub(crate) parts: Vec<Part>,
    pub palette: Vec<[u8; 3]>,
    pub(crate) limits: Limits,
}

pub fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut data = Vec::new();
    f.take((limit as u64).saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() > limit {
        return Err("recurso demasiado grande".into());
    }
    Ok(data)
}
impl Model {
    pub fn parse(data: &[u8], limits: Limits) -> Result<Self, String> {
        if data.len() > limits.bytes || data.len() > limits.memory / 8 {
            return Err("archivo demasiado grande".into());
        }
        let src: Source = serde_json_core::from_slice_escaped(data, &mut [0; 1024])
            .map_err(|e| e.to_string())?
            .0;
        if src.version != 1
            || !(2..=limits.resolution.min(256)).contains(&src.resolution)
            || src.boxes.is_empty()
            || src.boxes.len() > limits.boxes
            || src.palette.is_empty()
            || src.palette.len() > 256
        {
            return Err("versión, resolución, geometría o paleta inválida".into());
        }
        let rig = Skeleton::new(src.bones, limits.bones)?;
        if src.clips.len() > 128 || !src.clips.iter().all(|c| c.validate(&rig)) {
            return Err("clip no válido".into());
        }
        let mut parts = src.boxes;
        for p in &parts {
            let grid = p.grid.unwrap_or(src.resolution);
            if !(2..=limits.resolution.min(256)).contains(&grid)
                || p.color >= src.palette.len()
                || p.bone >= rig.bones().len()
                || (0..3).any(|i| {
                    p.size[i] == 0
                        || i32::from(p.min[i]) < -2 * i32::from(grid)
                        || i32::from(p.min[i]) + i32::from(p.size[i]) > 2 * i32::from(grid)
                })
            {
                return Err("pieza fuera del dominio del modelo".into());
            }
        }
        parts.sort_by_key(|p| (p.bone, p.layer));
        let mut clips = src.clips;
        if rig.index("hand_r") == Some(9) {
            for c in crate::motion::default_clips() {
                if c.validate(&rig) && !clips.iter().any(|other| other.name == c.name) {
                    clips.push(c);
                }
            }
        }
        Ok(Self {
            rig,
            clips,
            resolution: src.resolution,
            parts,
            palette: src.palette,
            limits,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Garment {
    layer: Layer,
    grid: u16,
    palette: Vec<[u8; 3]>,
    boxes: Vec<Attachment>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Attachment {
    anchor: String,
    offset: [i16; 3],
    size: [u16; 3],
    color: usize,
}

impl Model {
    /// Sustituye una ranura entera de forma atómica después de comprobar cada anclaje.
    pub fn equip(&mut self, data: &[u8]) -> Result<(), String> {
        if data.len() > self.limits.bytes.min(self.limits.memory / 8) {
            return Err("prenda demasiado grande".into());
        }
        let g: Garment = serde_json_core::from_slice_escaped(data, &mut [0; 1024])
            .map_err(|e| e.to_string())?
            .0;
        if g.layer == Layer::Body
            || !(2..=self.limits.resolution.min(256)).contains(&g.grid)
            || self.palette.len() + g.palette.len() > 256
            || g.boxes.is_empty()
            || self.parts.iter().filter(|p| p.layer != g.layer).count() + g.boxes.len()
                > self.limits.boxes
        {
            return Err("capa o tamaño de prenda incompatible".into());
        }
        let mut replacement = Vec::with_capacity(g.boxes.len());
        for a in g.boxes {
            let bone = self.rig.index(&a.anchor).ok_or("anclaje desconocido")?;
            let mut min = [0; 3];
            if a.color >= g.palette.len() {
                return Err("color fuera de la paleta".into());
            }
            for (i, x) in min.iter_mut().enumerate() {
                let pivot = self.rig.bones()[bone].pivot[i] * f32::from(g.grid)
                    / f32::from(self.resolution);
                let start = pivot.round() as i32 + i32::from(a.offset[i]);
                if a.size[i] == 0
                    || start < -2 * i32::from(g.grid)
                    || start + i32::from(a.size[i]) > 2 * i32::from(g.grid)
                {
                    return Err("prenda fuera del modelo".into());
                }
                *x = start as i16;
            }
            replacement.push(Part {
                bone,
                min,
                size: a.size,
                color: a.color + self.palette.len(),
                layer: g.layer,
                grid: Some(g.grid),
            });
        }
        self.parts.retain(|p| p.layer != g.layer);
        self.parts.extend(replacement);
        self.parts.sort_by_key(|p| (p.bone, p.layer));
        self.palette.extend(g.palette);
        Ok(())
    }
}

pub struct Skin {
    pixels: Vec<u8>,
    tile: usize,
    channels: usize,
    rows: usize,
}
impl Skin {
    /// Atlas 6 × huesos, una cara por columna. Al hornear se usa el texel más próximo.
    pub fn png(data: &[u8], rows: usize, limits: Limits) -> Result<Self, String> {
        if data.len() > limits.bytes || rows == 0 || rows > limits.bones.min(256) {
            return Err("PNG fuera de límite".into());
        }
        let mut decoder = png::Decoder::new_with_limits(
            Cursor::new(data),
            png::Limits {
                bytes: limits.memory / 4,
            },
        );
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let (w, h) = reader.info().size();
        let tile = w as usize / 6;
        if tile == 0
            || tile > usize::from(limits.resolution)
            || w as usize != tile * 6
            || h as usize != tile * rows
            || reader.output_buffer_size() > limits.memory / 4
        {
            return Err("el atlas necesita seis caras cuadradas por hueso".into());
        }
        let mut pixels = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut pixels).map_err(|e| e.to_string())?;
        let channels = match info.color_type {
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            _ => return Err("se necesita color RGB o RGBA".into()),
        };
        Ok(Self {
            pixels,
            tile,
            channels,
            rows,
        })
    }

    pub(crate) fn sample(&self, bone: usize, face: usize, uv: [f32; 2]) -> Option<[u8; 3]> {
        if bone >= self.rows {
            return None;
        }
        let [u, v] = uv.map(|x| ((x * self.tile as f32) as usize).min(self.tile - 1));
        let i = ((bone * self.tile + v) * 6 * self.tile + face * self.tile + u) * self.channels;
        (self.channels == 3 || self.pixels[i + 3] >= 128)
            .then(|| [self.pixels[i], self.pixels[i + 1], self.pixels[i + 2]])
    }
}
