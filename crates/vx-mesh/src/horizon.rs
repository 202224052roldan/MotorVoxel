//! Mallas CPU de altura, con costuras 2:1 y muestras reutilizables.

mod layout;

pub use layout::{
    layout, EdgeMask, HorizonConfig, LayoutError, Leaf, Pass, Resolution, TileKey,
    VisibilityWarning, CAMERA_GUARD, MACRO_OVERLAP, MAX_VIEW_RADIUS,
};

use std::sync::{Arc, OnceLock};

use vx_core::gen::biome::{world_biome_at, WorldBiome};
use vx_core::gen::hydro::{HydroColumn, HydroLayer};
use vx_core::gen::vertical::{MAX_TERRAIN, MIN_TERRAIN};
use vx_core::gen::{surface_height, WorldKind};

const RIVER_WATER_FLAG: u16 = 1 << 8;
const RIVER_DEPTH_MASK: u16 = 0x00FF;

#[inline]
fn river_depth(reserved: u16) -> Option<i8> {
    ((reserved & RIVER_WATER_FLAG) != 0)
        .then_some((reserved & RIVER_DEPTH_MASK).clamp(1, 127) as i8)
}

/// Formato CPU de 12 B. El origen X/Z del tile se obtiene de su clave.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HorizonVertex {
    /// X/Z locales en bloques, sin signo.
    pub xz: [u16; 2],
    /// Altura absoluta en medios bloques. Conserva exacto el punto medio de una costura.
    pub height_twice: i16,
    /// Normal de superficie XYZ; cada componente se decodifica dividiendo por 127.
    pub normal: [i8; 3],
    /// Id estable del catálogo de biomas, usado como índice de color.
    pub biome: u8,
    /// Cero sin hidrografía; con río por encima del mar, el bit 8 marca agua elevada y los
    /// bits `0..=7` transportan la profundidad del cauce (`1..=127`).
    pub reserved: u16,
}

const _: () = assert!(size_of::<HorizonVertex>() == 12);

/// Vértices base que conservan las muestras originales. Los clones comparten el buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawTile(Arc<RawData>);

#[derive(Debug, PartialEq, Eq)]
struct RawData {
    key: TileKey,
    resolution: Resolution,
    vertices: Box<[HorizonVertex]>,
}

// Los vértices base guardan las muestras crudas: altura exacta, bioma y marca de río.
// La corrección hidrográfica depende solo de `(x, z)` para conservar los bordes compartidos.
fn sample_column(
    kind: WorldKind,
    seed: u32,
    x: i32,
    z: i32,
    hydro: Option<&dyn HydroLayer>,
) -> (i16, u8, u16) {
    let mut height = surface_height(kind, x, z, seed);
    let mut reserved = 0u16;
    if kind.is_biomes() {
        if let Some(hydro) = hydro {
            let sea = kind.sea_level();
            match hydro.column_at(x, z) {
                HydroColumn::None => {}
                HydroColumn::Channel(sample) => {
                    let bed = sample.bed.clamp(MIN_TERRAIN, MAX_TERRAIN - 1).min(height);
                    let water = sample.water.clamp(bed + 1, MAX_TERRAIN);
                    if water > sea {
                        // Lámina elevada: `top = height_twice + 2 = water * 2`, para que
                        // `world.y = water + 7/8` coincida con ×1 y ×2/×4.
                        height = water - 1;
                        let depth = (water - bed).clamp(1, 127) as u16;
                        reserved = RIVER_WATER_FLAG | depth;
                    } else {
                        // En o bajo el nivel del mar: rebajar al lecho para que el mar o la
                        // desembocadura hereden su profundidad sin activar `reserved`.
                        height = bed;
                    }
                }
                HydroColumn::Bank { cap, levee } => {
                    if let Some(bank_cap) = cap {
                        height = height.min(bank_cap.clamp(MIN_TERRAIN, MAX_TERRAIN));
                    }
                    if let Some(levee_min) = levee {
                        let submerged = height < sea && sea >= levee_min;
                        if !submerged {
                            height = height.max(levee_min.clamp(MIN_TERRAIN, MAX_TERRAIN));
                        }
                    }
                }
            }
        }
    }
    let biome = match world_biome_at(kind, seed, x, height, z) {
        WorldBiome::Classic(biome) => biome as u8,
        WorldBiome::Scenic(biome) => biome as u8,
    };
    (height.clamp(-16384, 16383) as i16 * 2, biome, reserved)
}

impl RawTile {
    /// Genera las muestras originales para la clave. Devuelve vacío al cancelar entre filas.
    pub fn sample(
        key: TileKey,
        resolution: Resolution,
        kind: WorldKind,
        seed: u32,
        cancelled: impl FnMut() -> bool,
    ) -> Option<Self> {
        Self::sample_with(key, resolution, kind, seed, None, cancelled)
    }

    /// Genera las muestras originales aplicando una capa hidrográfica opcional en `(x, z)`.
    pub fn sample_with(
        key: TileKey,
        resolution: Resolution,
        kind: WorldKind,
        seed: u32,
        hydro: Option<&dyn HydroLayer>,
        mut cancelled: impl FnMut() -> bool,
    ) -> Option<Self> {
        let cells = resolution.cells();
        let stride = cells + 1;
        let step = key.size() / cells as i32;
        let origin = key.origin();
        let mut vertices = Vec::with_capacity(stride * stride);
        for z in 0..stride {
            if cancelled() {
                return None;
            }
            for x in 0..stride {
                let xz = [(x as i32 * step) as u16, (z as i32 * step) as u16];
                let (height_twice, biome, reserved) = sample_column(
                    kind,
                    seed,
                    origin[0] + i32::from(xz[0]),
                    origin[1] + i32::from(xz[1]),
                    hydro,
                );
                vertices.push(HorizonVertex {
                    xz,
                    height_twice,
                    normal: [0; 3],
                    biome,
                    reserved,
                });
            }
        }
        for z in 0..stride {
            if cancelled() {
                return None;
            }
            for x in 0..stride {
                vertices[z * stride + x].normal = normal(x, z, cells, step, |x, z| {
                    vertices[z * stride + x].height_twice
                });
            }
        }
        Some(Self(Arc::new(RawData {
            key,
            resolution,
            vertices: vertices.into_boxed_slice(),
        })))
    }

    /// Identidad de las muestras en coordenadas del árbol.
    pub fn key(&self) -> TileKey {
        self.0.key
    }

    /// Resolución con la que se tomaron las muestras.
    pub fn resolution(&self) -> Resolution {
        self.0.resolution
    }

    /// Aplica las costuras a partir de las muestras originales en O(perímetro).
    /// Las costuras guardan solo los bordes modificados y comparten el interior.
    pub fn stitch(&self, edges: EdgeMask) -> TileMesh {
        let cells = self.resolution().cells();
        let step = self.key().size() / cells as i32;
        let height = |x, z| self.stitched_height(x, z, cells, edges.bits());
        let borders = [
            EdgeMask::NEG_X,
            EdgeMask::POS_X,
            EdgeMask::NEG_Z,
            EdgeMask::POS_Z,
        ]
        .map(|bit| {
            if edges.bits() & bit == 0 {
                return Box::default();
            }
            (0..=cells)
                .map(|i| {
                    let (x, z) = match bit {
                        EdgeMask::NEG_X => (0, i),
                        EdgeMask::POS_X => (cells, i),
                        EdgeMask::NEG_Z => (i, 0),
                        _ => (i, cells),
                    };
                    let mut vertex = self.vertex(x, z, cells);
                    vertex.height_twice = height(x, z);
                    vertex.normal = normal(x, z, cells, step, height);
                    vertex
                })
                .collect()
        });
        TileMesh {
            raw: self.clone(),
            edges,
            borders,
        }
    }

    fn vertex(&self, x: usize, z: usize, cells: usize) -> HorizonVertex {
        self.0.vertices[z * (cells + 1) + x]
    }

    fn stitched_height(&self, x: usize, z: usize, cells: usize, bits: u8) -> i16 {
        Self::edge_height(x, z, cells, bits, |x, z| {
            self.vertex(x, z, cells).height_twice
        })
    }

    fn edge_height(
        x: usize,
        z: usize,
        cells: usize,
        bits: u8,
        at: impl Fn(usize, usize) -> i16,
    ) -> i16 {
        let mean = |a, b| ((i32::from(a) + i32::from(b)) / 2) as i16;
        if z % 2 == 1
            && ((x == 0 && bits & EdgeMask::NEG_X != 0)
                || (x == cells && bits & EdgeMask::POS_X != 0))
        {
            mean(at(x, z - 1), at(x, z + 1))
        } else if x % 2 == 1
            && ((z == 0 && bits & EdgeMask::NEG_Z != 0)
                || (z == cells && bits & EdgeMask::POS_Z != 0))
        {
            mean(at(x - 1, z), at(x + 1, z))
        } else {
            at(x, z)
        }
    }
}

fn normal(
    x: usize,
    z: usize,
    cells: usize,
    step: i32,
    height: impl Fn(usize, usize) -> i16,
) -> [i8; 3] {
    let (left, right) = (x.saturating_sub(1), (x + 1).min(cells));
    let (near, far) = (z.saturating_sub(1), (z + 1).min(cells));
    let dx =
        (i32::from(height(left, z)) - i32::from(height(right, z))) as f32 / (right - left) as f32;
    let dz = (i32::from(height(x, near)) - i32::from(height(x, far))) as f32 / (far - near) as f32;
    let up = (2 * step) as f32;
    let scale = 127.0 / (dx * dx + up * up + dz * dz).sqrt();
    [dx, up, dz].map(|value| (value * scale).round() as i8)
}

/// Malla compacta de una hoja, con vértices base compartidos entre snapshots.
#[derive(Debug, PartialEq, Eq)]
pub struct TileMesh {
    raw: RawTile,
    edges: EdgeMask,
    borders: [Box<[HorizonVertex]>; 4],
}

impl TileMesh {
    /// Muestras originales reutilizables para otra máscara.
    pub fn raw(&self) -> &RawTile {
        &self.raw
    }

    /// Costuras aplicadas a esta malla.
    pub fn edges(&self) -> EdgeMask {
        self.edges
    }

    /// Vértices en filas Z y columnas X, incluyendo el perímetro compartido.
    pub fn vertices(&self) -> impl ExactSizeIterator<Item = HorizonVertex> + '_ {
        let cells = self.raw.resolution().cells();
        let stride = cells + 1;
        (0..stride * stride).map(move |i| {
            let (x, z) = (i % stride, i / stride);
            let [left, right, near, far] = &self.borders;
            let border = match (x, z) {
                (0, _) if !left.is_empty() => Some(left[z]),
                (x, _) if x == cells && !right.is_empty() => Some(right[z]),
                (_, 0) if !near.is_empty() => Some(near[x]),
                (_, z) if z == cells && !far.is_empty() => Some(far[x]),
                _ => None,
            };
            border.unwrap_or(self.raw.0.vertices[i])
        })
    }

    /// Superficie visible del terreno y el mar. Aplica el nivel del mar antes
    /// de interpolar los bordes, para conservar la costura en las playas.
    pub fn surface_vertices(&self, sea_level: i32) -> impl Iterator<Item = HorizonVertex> + '_ {
        self.surface_vertices_with_water_weight(sea_level)
            .map(|(v, _)| v)
    }

    /// Peso del ajuste de 7/8 de bloque: 0 en tierra, 2 en agua (mar o río elevado), 1 en el
    /// punto medio de un borde cosido que une una muestra seca y otra de agua.
    pub fn surface_vertices_with_water_weight(
        &self,
        sea_level: i32,
    ) -> impl Iterator<Item = (HorizonVertex, u8)> + '_ {
        let cells = self.raw.resolution().cells();
        let stride = cells + 1;
        let sea = sea_level
            .saturating_mul(2)
            .clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let top = move |x, z| self.raw.vertex(x, z, cells).height_twice.saturating_add(2);
        let raw_river_depth = move |x, z| river_depth(self.raw.vertex(x, z, cells).reserved);
        let is_water = move |x, z| top(x, z) <= sea || raw_river_depth(x, z).is_some();
        self.vertices().enumerate().map(move |(i, mut vertex)| {
            let (x, z) = (i % stride, i / stride);
            vertex.height_twice =
                RawTile::edge_height(x, z, cells, self.edges.bits(), |x, z| top(x, z).max(sea));
            let weight = RawTile::edge_height(x, z, cells, self.edges.bits(), |x, z| {
                if is_water(x, z) {
                    2
                } else {
                    0
                }
            }) as u8;
            let top_h = top(x, z);
            if vertex.height_twice == sea && top_h <= sea {
                // En el mar (bioma 20) la normal es fija (0, 1, 0); `normal[0]` lleva la
                // profundidad en bloques (`0..=127`) para el sombreado de agua lejana.
                let depth = ((i32::from(sea) - i32::from(top_h)) / 2).clamp(0, 127) as i8;
                vertex.normal = [depth, 127, 0];
                vertex.biome = 20;
            } else if weight == 2 && vertex.height_twice > sea {
                // Río elevado (bioma 20): conserva su cota sobre el mar y la profundidad
                // interpolada en bordes cosidos entre dos tramos o contra el mar.
                let depth = RawTile::edge_height(x, z, cells, self.edges.bits(), |x, z| {
                    i16::from(raw_river_depth(x, z).unwrap_or(0))
                })
                .clamp(1, 127) as i8;
                vertex.normal = [depth, 127, 0];
                vertex.biome = 20;
            }
            (vertex, weight)
        })
    }

    /// Índices u32 con orientación hacia +Y. La topología se comparte por resolución.
    pub fn indices(&self) -> &'static [u32] {
        static DESKTOP: OnceLock<Box<[u32]>> = OnceLock::new();
        static LAPTOP: OnceLock<Box<[u32]>> = OnceLock::new();
        let resolution = self.raw.resolution();
        let indices = match resolution {
            Resolution::Desktop => &DESKTOP,
            Resolution::Laptop => &LAPTOP,
        };
        indices.get_or_init(|| {
            let cells = resolution.cells() as u32;
            let stride = cells + 1;
            (0..cells)
                .flat_map(|z| {
                    (0..cells).flat_map(move |x| {
                        let a = z * stride + x;
                        let b = a + 1;
                        let c = a + stride;
                        let d = c + 1;
                        [a, c, b, b, c, d]
                    })
                })
                .collect()
        })
    }

    /// Bytes de vértices e índices si se materializa esta malla para subirla.
    pub fn mesh_bytes(&self) -> usize {
        self.vertices().len() * size_of::<HorizonVertex>() + size_of_val(self.indices())
    }
}
