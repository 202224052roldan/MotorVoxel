//! Red de ríos a resolución de bloque trazada sobre [`HydroGrid`] (F9-ríos, entrega 2).
//!
//! Convierte las celdas de acumulación de [`HydroGrid`] en polilíneas suavizadas con Catmull-Rom
//! en punto fijo (`1/16` de bloque), calcula la cota de agua monótona `H(s)` acotada por el relieve
//! real (incluidos pantanos y lagos de cuenca), corta los tramos que superarían [`MAX_INCISION`] y
//! construye un índice espacial por cubetas para consultas rápidas en [`HydroLayer`].

use std::mem::size_of;

mod classic;
mod features;
pub use classic::terrain_id;
pub(crate) use features::RiverFeatures;
pub use features::{RiverFork, RiverIsland, RiverLake};

use super::cache::{BakeCancelled, BakeObserver, BakeStage, NoopObserver};
use super::grid::{default_bake_threads, GridParams, HydroGrid, OUTLET};
use super::{d8_of, HydroColumn, HydroId, HydroLayer, RiverSample, D8_NEIGHBORS};
use crate::gen::biome::{surface_biome_at, BiomeId, WorldBiome};
use crate::gen::scenic::biomes::{lake_in_cell, pre_relax_and_surface, scenic_drainage, LakeBasin};
use crate::gen::scenic::{BASIN_CELL, BASIN_REACH};
use crate::gen::{hash2, surface_height, WorldKind};

/// Identidad estable de [`RiverNetwork`] dentro de `gen_version`.
///
/// Historial: `2` = red inicial de F9; `3` = el caballón deja de subir las columnas ya
/// sumergidas a la cota del río o más (desembocaduras), lo que cambia el terreno generado;
/// `4` = ríos menos cortados: `MAX_INCISION` 24 -> 60 con talud bi-tramo (`BANK_WIDTH` sigue en
/// 24) y entrada a lagos con tolerancia (`LAKE_ENTRY_TOLERANCE`), que cambia la red y el terreno.
/// `5` = red marina con cabeceras altas, lagos fluviales y brazos secundarios (G4).
/// `6` = cuencas anchas más frecuentes y cauces someros.
pub const NETWORK_ID: HydroId = HydroId::new(6);

/// Acumulación mínima (en celdas) a partir de la cual nace un río por defecto.
pub const RIVER_THRESHOLD: u32 = 64;

/// Resguardo mínimo por debajo del suelo de la sección transversal (`FREEBOARD`).
pub const FREEBOARD: i32 = 1;

/// Incisión máxima permitida (`superficie(eje) - H`) antes de cortar y reiniciar un tramo.
///
/// Desde `NETWORK_ID = 4` ya no está acoplada a [`BANK_WIDTH`]: el talud bi-tramo
/// ([`bank_ramp`]) sube [`BANK_WALL_SLOPE`] bloques por columna en la pared del cañón, de modo
/// que `BANK_NEAR + BANK_WALL_SLOPE * (BANK_WIDTH - BANK_NEAR) = 60` cubre la incisión sin
/// ensanchar el índice de orillas.
pub const MAX_INCISION: i32 = 60;

/// Bloques por debajo de la lámina de un lago que puede traer un río al entrar en él sin que se
/// corte. Dentro del lago el agua del cauce se confunde con la del lago (`max`), así que solo
/// queda un escalón de agua en la orilla; antes cualquier diferencia cortaba el tramo y, con él,
/// todo lo que había aguas arriba.
///
/// Decisión de diseño: `8` (con `16` se recuperaba más longitud, `93,2 %` / `91,0 %`, pero dejaba
/// paredes de agua quieta de hasta 16 bloques en la orilla). Con `8` el escalón máximo es 8
/// (9 en Biomes, que suma el resguardo de 1 bloque) y la longitud viva `90,2 %` / `88,2 %`.
pub const LAKE_ENTRY_TOLERANCE: i32 = 8;

/// Anchura del talud de orilla (en columnas fuera del borde del cauce).
pub const BANK_WIDTH: i32 = 24;

/// Distancia (columnas desde el borde del cauce) hasta la que la ribera sube `1:1`.
pub const BANK_NEAR: i32 = 12;

/// Pendiente (bloques de altura por columna) de la pared del cañón más allá de [`BANK_NEAR`].
pub const BANK_WALL_SLOPE: i32 = 4;

/// Altura permitida sobre `H + 1` del talud a `d` columnas del borde del cauce (talud bi-tramo):
/// `1:1` en la ribera (`d <= BANK_NEAR`) y [`BANK_WALL_SLOPE`]`:1` en la pared del cañón.
#[inline(always)]
pub const fn bank_ramp(d: i32) -> i32 {
    if d <= BANK_NEAR {
        d
    } else {
        BANK_NEAR + BANK_WALL_SLOPE * (d - BANK_NEAR)
    }
}

/// Mayor `d` con `bank_ramp(d) <= r` (`r >= 0`); inversa de [`bank_ramp`].
#[inline(always)]
const fn bank_ramp_inv(r: i32) -> i32 {
    if r <= BANK_NEAR {
        r
    } else {
        BANK_NEAR + (r - BANK_NEAR) / BANK_WALL_SLOPE
    }
}

/// Semiancho mínimo del cauce en columnas (calibrado para `VerticalBiomes`).
pub const MIN_HALF_WIDTH: i32 = 2;

/// Semiancho máximo del cauce en columnas.
pub const MAX_HALF_WIDTH: i32 = 17;

/// Cota mínima de nacimiento, relativa al nivel del mar.
pub const MIN_SOURCE_ELEV: i32 = 10;

/// Escala de punto fijo sub-bloque (`1/16` de bloque).
pub const FP_SCALE: i32 = 16;

/// Distancia objetivo de arco entre muestras finas consecutivas (bloques).
const MIN_ARC_STEP: i32 = 2;

/// Paso de arco en bloques. Cauce ancho admite discos más separados sin abrir huecos.
fn arc_step(hw: i32) -> i32 {
    hw.clamp(MIN_ARC_STEP, 9)
}

/// Subdivisiones por segmento Catmull-Rom (potencia de 2 para punto fijo exacto).
const CURVE_SUBSTEPS: i64 = 256;

/// Subdivisión por eje dentro de cada celda gruesa para el índice espacial.
pub(crate) const SPATIAL_SUB_DIV: usize = 4;

/// Desplazamiento y tamaño de macrobloques `4×4` celdas gruesas en [`CellTable`].
const MACRO_SHIFT: usize = 2;
pub(crate) const MACRO_DIM: usize = 1 << MACRO_SHIFT;
const MACRO_MASK: usize = MACRO_DIM - 1;
pub(crate) const MACRO_CELLS: usize = MACRO_DIM * MACRO_DIM;

/// Empaquetado de rangos contiguos de puntos (`start: 25 bits`, `len - 1: 7 bits`, hasta 128).
pub(crate) const RUN_SHIFT: u32 = 25;
pub(crate) const RUN_START_MASK: u32 = (1 << RUN_SHIFT) - 1;
const RUN_MAX_LEN: u8 = 1 << (32 - RUN_SHIFT);

/// Parámetros de trazado y cálculo hidráulico de [`RiverNetwork`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkParams {
    /// Parámetros de la rejilla hidrológica subyacente.
    pub grid: GridParams,
    /// Umbral mínimo de acumulación (en celdas) para originar un cauce.
    pub threshold: u32,
    /// Resguardo libre mínimo bajo el mínimo terreno local (`>= 0`).
    pub freeboard: i32,
    /// Incisión máxima permitida entre el eje natural y `H(s)`.
    pub max_incision: i32,
    /// Alcance lateral del talud de orilla fuera del borde del cauce.
    pub bank_width: i32,
}

impl Default for NetworkParams {
    fn default() -> Self {
        Self {
            grid: GridParams::default(),
            threshold: RIVER_THRESHOLD,
            freeboard: FREEBOARD,
            max_incision: MAX_INCISION,
            bank_width: BANK_WIDTH,
        }
    }
}

/// Muestra fina a lo largo del eje de un río vivo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiverPoint {
    /// Coordenada X en `1/16` de bloque.
    pub x_fp: i32,
    /// Coordenada Z en `1/16` de bloque.
    pub z_fp: i32,
    /// Coordenada X entera redondeada al bloque más cercano.
    pub x: i32,
    /// Coordenada Z entera redondeada al bloque más cercano.
    pub z: i32,
    /// Semiancho del cauce (`MIN_HALF_WIDTH..=MAX_HALF_WIDTH`, ancho total `2*hw + 1`).
    pub half_width: i32,
    /// Cota absoluta de la lámina de agua `H(s)`.
    pub water: i32,
    /// Profundidad máxima en el eje (`2 + hw / 2`).
    pub depth: i32,
    /// Dirección D8 de flujo (`0..=7`, tangente aguas abajo).
    pub flow: u8,
    /// Identidad estable del tramo de río (`>= 1`).
    pub river: u32,
    /// Indica si este punto descansa en el centro de una celda `OUTLET`.
    pub is_outlet: bool,
    /// Índice del punto inmediatamente aguas abajo en `live_points()`, si no es `OUTLET`.
    pub downstream: Option<u32>,
}

/// Resumen métrico de una [`RiverNetwork`] horneada.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkStats {
    /// Número total de ramas trazadas antes del corte por incisión.
    pub total_rivers: usize,
    /// Número de ramas que conservan al menos un tramo vivo conectado a un `OUTLET`.
    pub live_rivers: usize,
    /// Cuántos de esos ríos vivos desembocan en un `OUTLET` (debe coincidir con `live_rivers`;
    /// puede superar a `outlets_reached` cuando varios afluentes confluyen al mismo `OUTLET`).
    pub rivers_to_outlet: usize,
    /// Número de celdas `OUTLET` distintas alcanzadas por ríos vivos.
    pub outlets_reached: usize,
    /// Puntos finos totales muestreados antes de podar incisiones.
    pub traced_points: usize,
    /// Puntos finos vivos finales.
    pub live_points: usize,
    /// Longitud aproximada trazada antes del corte (en bloques).
    pub traced_length: u64,
    /// Longitud aproximada viva final (en bloques).
    pub live_length: u64,
    /// Número de cortes/reinicios por superar `max_incision` o por cuenca de lago.
    pub incision_cuts: usize,
    /// Semiancho máximo presente entre los puntos vivos.
    pub max_half_width: i32,
    /// Memoria aproximada ocupada en bytes (rejilla, puntos e índices espaciales).
    pub byte_size: usize,
}

/// Desglose detallado de la memoria ocupada por [`RiverNetwork`] en bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryBreakdown {
    /// Tamaño base de la estructura `RiverNetwork`.
    pub struct_bytes: usize,
    /// Memoria de la rejilla gruesa [`HydroGrid`].
    pub grid_bytes: usize,
    /// Memoria del vector de puntos finos (`points`).
    pub points_bytes: usize,
    /// Memoria de la proyección compacta de consulta (`query_pts`).
    pub query_pts_bytes: usize,
    /// Memoria de `cell_slot` en `river_index`.
    pub river_cell_slot_bytes: usize,
    /// Memoria de `sub_offsets` en `river_index`.
    pub river_sub_offsets_bytes: usize,
    /// Memoria de `sub_points` en `river_index`.
    pub river_sub_points_bytes: usize,
    /// Memoria de `cell_slot` en `bank_index`.
    pub bank_cell_slot_bytes: usize,
    /// Memoria de `sub_offsets` en `bank_index`.
    pub bank_sub_offsets_bytes: usize,
    /// Memoria de `sub_points` en `bank_index`.
    pub bank_sub_points_bytes: usize,
}

impl MemoryBreakdown {
    /// Bytes totales del índice espacial de cauce.
    pub fn river_index_bytes(&self) -> usize {
        self.river_cell_slot_bytes + self.river_sub_offsets_bytes + self.river_sub_points_bytes
    }

    /// Bytes totales del índice espacial de talud.
    pub fn bank_index_bytes(&self) -> usize {
        self.bank_cell_slot_bytes + self.bank_sub_offsets_bytes + self.bank_sub_points_bytes
    }

    /// Suma total en bytes de todos los componentes medidos.
    pub fn total_bytes(&self) -> usize {
        self.struct_bytes
            + self.grid_bytes
            + self.points_bytes
            + self.query_pts_bytes
            + self.river_index_bytes()
            + self.bank_index_bytes()
    }
}

/// Tabla dispersa de dos niveles para mapear celdas gruesas `(cx, cz)` a su ranura compacta.
pub(crate) enum CellTable {
    Empty,
    SparseU16 {
        macro_w: usize,
        macro_dir: Vec<u16>,
        macro_cells: Vec<u16>,
    },
    FlatU32(Vec<u32>),
}

impl CellTable {
    #[inline]
    fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    #[inline]
    fn get(&self, cx: usize, cz: usize, size: usize) -> u32 {
        match self {
            Self::Empty => 0,
            Self::SparseU16 {
                macro_w,
                macro_dir,
                macro_cells,
            } => {
                let m_slot =
                    macro_dir[(cz >> MACRO_SHIFT) * *macro_w + (cx >> MACRO_SHIFT)] as usize;
                if m_slot == 0 {
                    return 0;
                }
                let local = ((cz & MACRO_MASK) << MACRO_SHIFT) | (cx & MACRO_MASK);
                u32::from(macro_cells[(m_slot - 1) * MACRO_CELLS + local])
            }
            Self::FlatU32(slots) => slots[cz * size + cx],
        }
    }

    fn byte_size(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::SparseU16 {
                macro_dir,
                macro_cells,
                ..
            } => {
                macro_dir.capacity() * size_of::<u16>() + macro_cells.capacity() * size_of::<u16>()
            }
            Self::FlatU32(slots) => slots.capacity() * size_of::<u32>(),
        }
    }
}

/// Índice espacial compacto de dos niveles por celda gruesa y subceldas CSR sin `HashMap`.
pub(crate) struct SpatialIndex {
    pub(crate) sub_div: usize,
    pub(crate) packed_runs: bool,
    pub(crate) cell_table: CellTable,
    pub(crate) sub_offsets: Vec<u32>,
    pub(crate) sub_points: Vec<u32>,
}

impl Default for SpatialIndex {
    fn default() -> Self {
        Self::empty()
    }
}

impl SpatialIndex {
    pub(crate) fn empty() -> Self {
        Self {
            sub_div: 1,
            packed_runs: false,
            cell_table: CellTable::Empty,
            sub_offsets: Vec::new(),
            sub_points: Vec::new(),
        }
    }

    fn byte_size(&self) -> usize {
        self.cell_table.byte_size()
            + self.sub_offsets.capacity() * size_of::<u32>()
            + self.sub_points.capacity() * size_of::<u32>()
    }
}

/// Red de ríos a resolución de bloque horneada e inmutable.
pub struct RiverNetwork {
    grid: HydroGrid,
    params: NetworkParams,
    kind: WorldKind,
    seed: u32,
    points: Vec<RiverPoint>,
    features: RiverFeatures,
    stats: NetworkStats,
    hash: u64,
    world_min_x: i32,
    world_min_z: i32,
    world_max_x: i32,
    world_max_z: i32,
    /// Índice fino (`reach = hw + 2`) para `river_at` y filtro rápido de `levee_at`.
    river_index: SpatialIndex,
    /// Índice ampliado (`reach = hw + bank_width + 2`) para `bank_at`.
    bank_index: SpatialIndex,
}

/// Rejilla compacta de candidatos [`LakeBasin`] indexada por celdas `BASIN_CELL`.
pub(super) struct BasinGrid {
    bx0: i32,
    bz0: i32,
    bw: usize,
    bh: usize,
    cells: Vec<Option<LakeBasin>>,
}

impl BasinGrid {
    fn empty() -> Self {
        Self {
            bx0: 0,
            bz0: 0,
            bw: 0,
            bh: 0,
            cells: Vec::new(),
        }
    }

    pub(super) fn for_grid(
        kind: WorldKind,
        params: GridParams,
        origin: i32,
        seed: u32,
        threads: usize,
    ) -> Self {
        if !kind.is_biomes() {
            return Self::empty();
        }
        let end = origin + params.size as i32 * params.cell - 1;
        Self::bake(origin, origin, end, end, seed, threads)
    }

    pub(super) fn drainage_height(&self, kind: WorldKind, seed: u32, x: i32, z: i32) -> i32 {
        let mut lakes = [LakeBasin {
            x: 0.0,
            z: 0.0,
            r: 0.0,
            level: 0,
        }; 9];
        let n = self.gather_near(x, z, BASIN_REACH, &mut lakes);
        let level = lakes[..n]
            .iter()
            .filter(|lake| {
                (x as f32 - lake.x).powi(2) + (z as f32 - lake.z).powi(2) < lake.r * lake.r
            })
            .map(|lake| lake.level)
            .max();
        level.unwrap_or_else(|| surface_height(kind, x, z, seed))
    }

    fn bake(min_x: i32, min_z: i32, max_x: i32, max_z: i32, seed: u32, threads: usize) -> Self {
        let margin = BASIN_REACH + 16;
        let bx0 = (min_x - margin).div_euclid(BASIN_CELL);
        let bz0 = (min_z - margin).div_euclid(BASIN_CELL);
        let bx1 = (max_x + margin).div_euclid(BASIN_CELL);
        let bz1 = (max_z + margin).div_euclid(BASIN_CELL);
        let bw = (bx1 - bx0 + 1).max(0) as usize;
        let bh = (bz1 - bz0 + 1).max(0) as usize;
        let total = bw * bh;
        if total == 0 {
            return Self::empty();
        }
        let workers = if total < 256 {
            1
        } else {
            threads.max(1).min(bh.max(1))
        };
        let mut cells = vec![None; total];
        if workers <= 1 {
            for r in 0..bh {
                let cz = bz0 + r as i32;
                for c in 0..bw {
                    let cx = bx0 + c as i32;
                    cells[r * bw + c] = lake_in_cell(cx, cz, seed);
                }
            }
        } else {
            let rows_per = bh.div_ceil(workers).max(1);
            let stride = rows_per * bw;
            std::thread::scope(|s| {
                for (chunk_idx, slice) in cells.chunks_mut(stride).enumerate() {
                    let r_start = chunk_idx * rows_per;
                    s.spawn(move || {
                        for (local_r, row) in slice.chunks_mut(bw).enumerate() {
                            let cz = bz0 + (r_start + local_r) as i32;
                            for (c, slot) in row.iter_mut().enumerate() {
                                let cx = bx0 + c as i32;
                                *slot = lake_in_cell(cx, cz, seed);
                            }
                        }
                    });
                }
            });
        }
        Self {
            bx0,
            bz0,
            bw,
            bh,
            cells,
        }
    }

    #[inline]
    fn gather_near(&self, x: i32, z: i32, reach: i32, out: &mut [LakeBasin; 9]) -> usize {
        if self.bw == 0 || self.bh == 0 {
            return 0;
        }
        let cx0 = (x - reach).div_euclid(BASIN_CELL);
        let cx1 = (x + reach).div_euclid(BASIN_CELL);
        let cz0 = (z - reach).div_euclid(BASIN_CELL);
        let cz1 = (z + reach).div_euclid(BASIN_CELL);
        let mut count = 0usize;
        for cz in cz0..=cz1 {
            let rz = cz - self.bz0;
            if rz < 0 || rz >= self.bh as i32 {
                continue;
            }
            for cx in cx0..=cx1 {
                let rx = cx - self.bx0;
                if rx < 0 || rx >= self.bw as i32 {
                    continue;
                }
                if let Some(basin) = self.cells[rz as usize * self.bw + rx as usize] {
                    if count < out.len() {
                        out[count] = basin;
                        count += 1;
                    }
                }
            }
        }
        count
    }
}

/// Celda temporal de un nodo de la red mientras se construyen las polilíneas.
#[derive(Clone, Copy)]
struct TempPoint {
    x_fp: i32,
    z_fp: i32,
    x: i32,
    z: i32,
    half_width: i32,
    depth: i32,
    flow: u8,
    river: u32,
    is_outlet: bool,
    outlet_is_sea: bool,
    next_pt: Option<usize>,
    seg_len_fp: u32,
    local_min: i32,
    profile_min: i32,
    axis_surface: i32,
    touches_lake: bool,
    lake_floor: i32,
}

enum DemSource<'a, F> {
    VerticalBiomes { kind: WorldKind, seed: u32 },
    Custom(&'a F),
}

impl RiverNetwork {
    /// Hornea una red completa de ríos sobre el mundo `kind` con `seed` y `params`.
    pub fn bake(kind: WorldKind, seed: u32, params: NetworkParams) -> Self {
        Self::bake_with_threads(kind, seed, params, default_bake_threads())
    }

    /// Igual que [`RiverNetwork::bake`], fijando explícitamente el número de hilos.
    ///
    /// El resultado y su [`RiverNetwork::hash`] son estrictamente idénticos con 1 o con N hilos.
    pub fn bake_with_threads(
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
        threads: usize,
    ) -> Self {
        let mut noop = NoopObserver;
        match Self::bake_with_threads_observed(kind, seed, params, threads, &mut noop) {
            Ok(net) => net,
            // Imposible por construcción: `NoopObserver` nunca cancela.
            Err(BakeCancelled) => unreachable!("NoopObserver nunca cancela"),
        }
    }

    pub(crate) fn bake_with_threads_observed(
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
        threads: usize,
        observer: &mut dyn BakeObserver,
    ) -> Result<Self, BakeCancelled> {
        let threads = threads.max(1);
        if observer.is_cancelled() {
            return Err(BakeCancelled);
        }
        let (_, origin) = super::grid::validate_params(params.grid);
        observer.report(BakeStage::BasinGrid, 0, 1);
        let basins = BasinGrid::for_grid(kind, params.grid, origin, seed, threads);
        observer.report(BakeStage::BasinGrid, 1, 1);
        let grid = HydroGrid::bake_with_threads_observed(
            kind,
            seed,
            params.grid,
            threads,
            observer,
            &basins,
        )?;
        if !kind.is_biomes() {
            return Ok(Self::empty_from_grid(grid, kind, seed, params));
        }
        let no_custom = |_x: i32, _z: i32| -> i32 { 0 };
        let src = DemSource::VerticalBiomes { kind, seed };
        Self::build_from_grid_observed(
            grid, kind, seed, params, basins, &src, &no_custom, threads, observer,
        )
    }

    /// Hornea una red sobre una [`HydroGrid`] ya construida y una función de altura sintética.
    ///
    /// Pensado para pruebas unitarias y de integración sobre relieves controlados sin depender del
    /// generador de mundo completo.
    pub fn bake_with_height_fn<F>(
        grid: HydroGrid,
        seed: u32,
        params: NetworkParams,
        kind: WorldKind,
        threads: usize,
        height_fn: &F,
    ) -> Self
    where
        F: Fn(i32, i32) -> i32 + Sync,
    {
        let src = DemSource::Custom(height_fn);
        Self::build_from_grid(
            grid,
            kind,
            seed,
            params,
            BasinGrid::empty(),
            &src,
            height_fn,
            threads.max(1),
        )
    }

    fn empty_from_grid(grid: HydroGrid, kind: WorldKind, seed: u32, params: NetworkParams) -> Self {
        let orig = grid.origin();
        let gp = grid.params();
        let span = (gp.size as i32).saturating_mul(gp.cell);
        let stats = NetworkStats {
            byte_size: size_of::<Self>() + grid.byte_size(),
            ..NetworkStats::default()
        };
        let features = RiverFeatures::default();
        let river_index = SpatialIndex::empty();
        let bank_index = SpatialIndex::empty();
        let hash = compute_network_hash(
            grid.hash(),
            params,
            &[],
            &features,
            &river_index,
            &bank_index,
        );
        Self {
            grid,
            params,
            kind,
            seed,
            points: Vec::new(),
            features,
            stats,
            hash,
            world_min_x: orig[0],
            world_min_z: orig[1],
            world_max_x: orig[0].saturating_add(span.saturating_sub(1)),
            world_max_z: orig[1].saturating_add(span.saturating_sub(1)),
            river_index,
            bank_index,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_from_grid<F>(
        grid: HydroGrid,
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
        basins: BasinGrid,
        dem: &DemSource<'_, F>,
        custom_marker: &F,
        threads: usize,
    ) -> Self
    where
        F: Fn(i32, i32) -> i32 + Sync,
    {
        let mut noop = NoopObserver;
        match Self::build_from_grid_observed(
            grid,
            kind,
            seed,
            params,
            basins,
            dem,
            custom_marker,
            threads,
            &mut noop,
        ) {
            Ok(net) => net,
            // Imposible por construcción: `NoopObserver` nunca cancela.
            Err(BakeCancelled) => unreachable!("NoopObserver nunca cancela"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_from_grid_observed<F>(
        grid: HydroGrid,
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
        basins: BasinGrid,
        dem: &DemSource<'_, F>,
        _custom_marker: &F,
        threads: usize,
        observer: &mut dyn BakeObserver,
    ) -> Result<Self, BakeCancelled>
    where
        F: Fn(i32, i32) -> i32 + Sync,
    {
        if observer.is_cancelled() {
            return Err(BakeCancelled);
        }
        observer.report(BakeStage::TraceCurves, 0, 1);

        let gp = grid.params();
        let size = gp.size;
        let total = size * size;
        let orig = grid.origin();
        let span = (size as i32).saturating_mul(gp.cell);
        let world_min_x = orig[0];
        let world_min_z = orig[1];
        let world_max_x = orig[0].saturating_add(span - 1);
        let world_max_z = orig[1].saturating_add(span - 1);

        if total == 0 || params.threshold == 0 {
            return Ok(Self::empty_from_grid(grid, kind, seed, params));
        }

        // 1) Identificar celdas de río (`acc >= threshold` y no `OUTLET`), su destino aguas abajo
        // y el padre de continuación de mayor acumulación en cada nodo.
        let mut is_river_cell = vec![false; total];
        let mut best_in: Vec<Option<usize>> = vec![None; total];
        let mut best_in_acc = vec![0u32; total];
        let mut in_river_deg = vec![0u32; total];
        let mut reached_outlet = vec![false; total];

        // Un candidato nace donde coinciden altura y acumulación. Una celda baja
        // pertenece a la red si recibe ese caudal, aunque esté ya en la plataforma marina.
        let cutoff = grid
            .sea_level()
            .saturating_add(MIN_SOURCE_ELEV + params.freeboard);
        for cz in 0..size {
            for cx in 0..size {
                if grid.height(cx, cz) < cutoff || grid.accumulation(cx, cz) < params.threshold {
                    continue;
                }
                let mut current = [cx, cz];
                while let Some(next) = grid.downstream(current[0], current[1]) {
                    let idx = current[1] * size + current[0];
                    if is_river_cell[idx] {
                        break;
                    }
                    is_river_cell[idx] = true;
                    current = next;
                }
            }
        }
        for cz in 0..size {
            for cx in 0..size {
                let idx = cz * size + cx;
                if !is_river_cell[idx] {
                    continue;
                }
                let acc = grid.accumulation(cx, cz);
                if let Some([dx, dz]) = grid.downstream(cx, cz) {
                    let n_idx = dz * size + dx;
                    in_river_deg[n_idx] += 1;
                    if grid.direction(dx, dz) == OUTLET {
                        reached_outlet[n_idx] = true;
                    }
                    let replace = match best_in[n_idx] {
                        None => true,
                        Some(prev) => {
                            acc > best_in_acc[n_idx] || (acc == best_in_acc[n_idx] && idx < prev)
                        }
                    };
                    if replace {
                        best_in[n_idx] = Some(idx);
                        best_in_acc[n_idx] = acc;
                    }
                }
            }
        }

        // Si ninguna celda alcanza el umbral, la red queda vacía.
        let mut headwaters = Vec::new();
        for idx in 0..total {
            if is_river_cell[idx] && in_river_deg[idx] == 0 {
                headwaters.push(idx);
            }
        }
        if headwaters.is_empty() {
            return Ok(Self::empty_from_grid(grid, kind, seed, params));
        }

        // 2) Desplazamiento determinista único de cada nodo participante (`±cell/4` en 1/16 de
        // bloque); las celdas `OUTLET` conservan el centro exacto de la celda.
        let mut node_pos_fp: Vec<(i32, i32)> = vec![(0, 0); total];
        for cz in 0..size {
            for cx in 0..size {
                let idx = cz * size + cx;
                if !is_river_cell[idx] && !reached_outlet[idx] {
                    continue;
                }
                let [bx, bz] = grid.center_of(cx, cz);
                let (jx, jz) = if grid.direction(cx, cz) == OUTLET {
                    (0i32, 0i32)
                } else {
                    node_jitter_fp(seed, cx, cz, gp.cell)
                };
                let base = (bx * FP_SCALE + jx, bz * FP_SCALE + jz);
                node_pos_fp[idx] = if grid.direction(cx, cz) != OUTLET
                    && matches!(
                        dem,
                        DemSource::VerticalBiomes {
                            kind: WorldKind::VerticalScenic,
                            ..
                        }
                    ) {
                    valley_position(base, gp.cell, &|x, z| {
                        basins.drainage_height(kind, seed, x, z)
                    })
                } else {
                    base
                };
            }
        }

        // 3) Construir las cadenas gruesas de nodos [n_0, ..., n_k] desde cada cabecera y
        // ordenarlas por importancia (mayor acumulación aguas abajo) para asignar IDs e índices.
        let mut paths: Vec<(u32, usize, Vec<usize>)> = Vec::with_capacity(headwaters.len());
        for &head in &headwaters {
            let mut chain = Vec::new();
            let mut cur = head;
            loop {
                chain.push(cur);
                let cx = cur % size;
                let cz = cur / size;
                let Some([nx, nz]) = grid.downstream(cx, cz) else {
                    break;
                };
                let next = nz * size + nx;
                let is_cont = is_river_cell[next] && best_in[next] == Some(cur);
                if is_cont {
                    cur = next;
                } else {
                    chain.push(next);
                    break;
                }
            }
            if chain.len() >= 2 {
                let tail_prev = chain[chain.len() - 2];
                let score_acc = grid.accumulation(tail_prev % size, tail_prev / size);
                paths.push((score_acc, head, chain));
            }
        }
        // Mayor acumulación primero; en empate, menor índice de cabecera (100% determinista).
        paths.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        // La clase se comparte con todos los afluentes de la misma desembocadura.
        let mut basin = vec![None; total];
        for (.., chain) in &paths {
            let mut tail = chain[chain.len() - 1];
            let mut unresolved = Vec::new();
            while basin[tail].is_none() {
                let Some([x, z]) = grid.downstream(tail % size, tail / size) else {
                    basin[tail] = Some(tail);
                    break;
                };
                unresolved.push(tail);
                tail = z * size + x;
            }
            let root = basin[tail];
            for cell in unresolved.into_iter().chain(chain.iter().copied()) {
                basin[cell] = root;
            }
        }

        let is_marine_root = |cell_idx: usize| {
            let (cx, cz) = (cell_idx % size, cell_idx / size);
            if !grid.is_sea(cx, cz) {
                return false;
            }
            matches!(dem, DemSource::Custom(_))
                || surface_biome_at(kind, seed, grid.center_of(cx, cz))
                    == Some(WorldBiome::Classic(BiomeId::Ocean))
        };
        // Las cuencas con salida seca por el borde no tienen trazado fluvial
        // dentro del mapa. La pasada de cotas vuelve a validar las bocas marinas.
        paths.retain(|(.., chain)| basin[chain[0]].is_some_and(is_marine_root));
        if paths.is_empty() {
            return Ok(Self::empty_from_grid(grid, kind, seed, params));
        }

        // 4) Trazar curvas Catmull-Rom en punto fijo y crear el grafo acíclico de `TempPoint`.
        // Para garantizar que cada nodo interior `n` exista exactamente una vez y sus afluentes
        // conecten con cero huecos, primero reservamos un `TempPoint` para cada celda participante.
        let mut node_pt_idx: Vec<Option<usize>> = vec![None; total];
        let mut temp_points: Vec<TempPoint> = Vec::with_capacity(paths.len() * 24);

        // Asignamos un único punto de entrada por nodo (`is_river_cell` o `reached_outlet`).
        for (.., chain) in &paths {
            for &cell_idx in chain {
                if node_pt_idx[cell_idx].is_some() {
                    continue;
                }
                let cx = cell_idx % size;
                let cz = cell_idx / size;
                let (x_fp, z_fp) = node_pos_fp[cell_idx];
                let is_out = grid.direction(cx, cz) == OUTLET;
                let acc = if is_out {
                    best_in_acc[cell_idx].max(params.threshold)
                } else {
                    grid.accumulation(cx, cz)
                };
                let root = basin[cell_idx].unwrap_or(cell_idx);
                let hw = half_width_from_acc(
                    acc,
                    params.threshold,
                    mix_node_hash(
                        seed ^ 0xA118_7CC4,
                        (root % size) as u64,
                        (root / size) as u64,
                    ),
                    kind,
                );
                let id = temp_points.len();
                node_pt_idx[cell_idx] = Some(id);
                temp_points.push(TempPoint {
                    x_fp,
                    z_fp,
                    x: round_fp(x_fp),
                    z: round_fp(z_fp),
                    half_width: hw,
                    depth: depth_from_half_width(hw),
                    flow: 0,
                    river: 0,
                    is_outlet: is_out,
                    outlet_is_sea: is_out && is_marine_root(cell_idx),
                    next_pt: None,
                    seg_len_fp: 0,
                    local_min: 0,
                    profile_min: 0,
                    axis_surface: 0,
                    touches_lake: false,
                    lake_floor: 0,
                });
            }
        }

        // Ahora muestreamos cada rama `[n_0, ..., n_k]` conectando `pt(n_i) -> ... -> pt(n_{i+1})`.
        let total_rivers = paths.len();
        let mut branch_starts: Vec<(u32, usize)> = Vec::with_capacity(paths.len());
        let mut traced_length_fp: u64 = 0;

        for (branch_idx, (_, _, chain)) in paths.iter().enumerate() {
            let river_id = (branch_idx + 1) as u32;
            let k = chain.len();
            // La rama entera recorre el río `river_id`; en una confluencia final, `pt(n_{k-1})`
            // ya pertenece a la rama receptora y conserva el identificador de esta última.
            let mut running_hw = MIN_HALF_WIDTH;
            let start_pt = node_pt_idx[chain[0]].unwrap_or(0);
            branch_starts.push((river_id, start_pt));

            for seg in 0..(k - 1) {
                let u_cell = chain[seg];
                let v_cell = chain[seg + 1];
                let u_pt = match node_pt_idx[u_cell] {
                    Some(id) => id,
                    None => continue,
                };
                let v_pt = match node_pt_idx[v_cell] {
                    Some(id) => id,
                    None => continue,
                };

                running_hw = running_hw.max(temp_points[u_pt].half_width);
                temp_points[u_pt].half_width = temp_points[u_pt].half_width.max(running_hw);
                temp_points[u_pt].depth = depth_from_half_width(temp_points[u_pt].half_width);
                if temp_points[u_pt].river == 0 {
                    temp_points[u_pt].river = river_id;
                }

                let p1 = (
                    i64::from(node_pos_fp[u_cell].0),
                    i64::from(node_pos_fp[u_cell].1),
                );
                let p2 = (
                    i64::from(node_pos_fp[v_cell].0),
                    i64::from(node_pos_fp[v_cell].1),
                );
                let p0 = if seg > 0 {
                    let c = chain[seg - 1];
                    (i64::from(node_pos_fp[c].0), i64::from(node_pos_fp[c].1))
                } else {
                    (2 * p1.0 - p2.0, 2 * p1.1 - p2.1)
                };
                let p3 = if seg + 2 < k {
                    let c = chain[seg + 2];
                    (i64::from(node_pos_fp[c].0), i64::from(node_pos_fp[c].1))
                } else {
                    // Si la celda destino continúa aguas abajo, usamos su tangente natural para
                    // que la curva empalme sin quiebros en la confluencia.
                    let vx = v_cell % size;
                    let vz = v_cell / size;
                    if let Some([nx, nz]) = grid.downstream(vx, vz) {
                        let w_cell = nz * size + nx;
                        if is_river_cell[w_cell] || reached_outlet[w_cell] {
                            (
                                i64::from(node_pos_fp[w_cell].0),
                                i64::from(node_pos_fp[w_cell].1),
                            )
                        } else {
                            (2 * p2.0 - p1.0, 2 * p2.1 - p1.1)
                        }
                    } else {
                        (2 * p2.0 - p1.0, 2 * p2.1 - p1.1)
                    }
                };

                let mut prev_pt = u_pt;
                let mut last_emitted = p1;

                for t in 1..CURVE_SUBSTEPS {
                    let q = catmull_rom_fp(p0, p1, p2, p3, t, CURVE_SUBSTEPS);
                    let dx_last = i64::from(q.0) - last_emitted.0;
                    let dz_last = i64::from(q.1) - last_emitted.1;
                    let d2_last = dx_last * dx_last + dz_last * dz_last;
                    if d2_last < i64::from(arc_step(running_hw) * FP_SCALE).pow(2) {
                        continue;
                    }
                    // Evitamos pegar una muestra intermedia justo encima del nodo `p2`.
                    let dx_end = p2.0 - i64::from(q.0);
                    let dz_end = p2.1 - i64::from(q.1);
                    if dx_end * dx_end + dz_end * dz_end < (FP_SCALE as i64 / 2).pow(2) {
                        continue;
                    }

                    let dist_fp = isqrt_i64(d2_last) as u32;
                    traced_length_fp += u64::from(dist_fp);
                    temp_points[prev_pt].flow = d8_of(
                        q.0 - temp_points[prev_pt].x_fp,
                        q.1 - temp_points[prev_pt].z_fp,
                    );
                    temp_points[prev_pt].seg_len_fp = dist_fp;

                    let new_id = temp_points.len();
                    temp_points[prev_pt].next_pt = Some(new_id);
                    temp_points.push(TempPoint {
                        x_fp: q.0,
                        z_fp: q.1,
                        x: round_fp(q.0),
                        z: round_fp(q.1),
                        half_width: running_hw,
                        depth: depth_from_half_width(running_hw),
                        flow: d8_of((p2.0 as i32) - q.0, (p2.1 as i32) - q.1),
                        river: river_id,
                        is_outlet: false,
                        outlet_is_sea: false,
                        next_pt: None,
                        seg_len_fp: 0,
                        local_min: 0,
                        profile_min: 0,
                        axis_surface: 0,
                        touches_lake: false,
                        lake_floor: 0,
                    });
                    prev_pt = new_id;
                    last_emitted = (i64::from(q.0), i64::from(q.1));
                }

                // Cerramos exactamente en `v_pt`.
                let dx_end =
                    i64::from(temp_points[v_pt].x_fp) - i64::from(temp_points[prev_pt].x_fp);
                let dz_end =
                    i64::from(temp_points[v_pt].z_fp) - i64::from(temp_points[prev_pt].z_fp);
                let dist_end_fp = isqrt_i64(dx_end * dx_end + dz_end * dz_end) as u32;
                traced_length_fp += u64::from(dist_end_fp);
                temp_points[prev_pt].next_pt = Some(v_pt);
                temp_points[prev_pt].seg_len_fp = dist_end_fp;
                if dx_end != 0 || dz_end != 0 {
                    let flow_dir = d8_of(dx_end as i32, dz_end as i32);
                    temp_points[prev_pt].flow = flow_dir;
                    if temp_points[v_pt].is_outlet && temp_points[v_pt].river == 0 {
                        temp_points[v_pt].flow = flow_dir;
                    }
                }
                if temp_points[v_pt].is_outlet && temp_points[v_pt].river == 0 {
                    temp_points[v_pt].river = river_id;
                    temp_points[v_pt].half_width = temp_points[v_pt].half_width.max(running_hw);
                    temp_points[v_pt].depth = depth_from_half_width(temp_points[v_pt].half_width);
                }
            }
        }

        // Aseguramos monotonía de semiancho también aguas abajo al cruzar confluencias e `OUTLET`.
        let n_temp = temp_points.len();
        let mut in_deg = vec![0usize; n_temp];
        for pt in &temp_points {
            if let Some(nxt) = pt.next_pt {
                in_deg[nxt] += 1;
            }
        }
        let mut topo = Vec::with_capacity(n_temp);
        let mut cur_in_deg = in_deg.clone();
        for (idx, &deg) in cur_in_deg.iter().enumerate() {
            if deg == 0 {
                topo.push(idx);
            }
        }
        let mut head_q = 0usize;
        while head_q < topo.len() {
            let u = topo[head_q];
            head_q += 1;
            if let Some(v) = temp_points[u].next_pt {
                cur_in_deg[v] -= 1;
                if cur_in_deg[v] == 0 {
                    topo.push(v);
                }
            }
        }
        for &u in &topo {
            if let Some(v) = temp_points[u].next_pt {
                if temp_points[v].half_width < temp_points[u].half_width {
                    let hw = temp_points[u].half_width;
                    temp_points[v].half_width = hw;
                    temp_points[v].depth = depth_from_half_width(hw);
                }
            }
        }

        observer.report(BakeStage::TraceCurves, 1, 1);
        if observer.is_cancelled() {
            return Err(BakeCancelled);
        }

        // 5) Evaluar en paralelo (determinista) `local_min(p)`, `axis_surface(p)` e interacción
        // con lagos de cuenca para todas las muestras finas.
        evaluate_local_bounds_observed(&mut temp_points, &params, &basins, dem, threads, observer)?;

        if observer.is_cancelled() {
            return Err(BakeCancelled);
        }
        observer.report(BakeStage::SolveWaterLevels, 0, 1);

        // 6) Pasada 1 aguas abajo: calcular `H(p)` monótona y marcar cortes por incisión o lago.
        let sea = grid.sea_level();
        // Lista de predecesores en formato compacto para propagación aguas abajo y arriba.
        let mut pred_offsets = vec![0usize; n_temp + 1];
        for pt in &temp_points {
            if let Some(v) = pt.next_pt {
                pred_offsets[v + 1] += 1;
            }
        }
        for i in 0..n_temp {
            pred_offsets[i + 1] += pred_offsets[i];
        }
        let mut pred_fill = pred_offsets.clone();
        let mut preds = vec![0usize; pred_offsets[n_temp]];
        for (u, pt) in temp_points.iter().enumerate() {
            if let Some(v) = pt.next_pt {
                let slot = pred_fill[v];
                preds[slot] = u;
                pred_fill[v] += 1;
            }
        }

        let mut h_val = vec![0i32; n_temp];
        let mut carries_source = vec![false; n_temp];
        let mut cliff_dead = vec![false; n_temp];
        let mut edge_cut = vec![false; n_temp];
        let mut incision_cuts = 0usize;

        for &p in &topo {
            let pt = &temp_points[p];
            if pt.is_outlet && pt.outlet_is_sea {
                // La desembocadura al mar queda siempre a nivel del mar; cualquier rama entrante
                // que exceda `max_incision` o traiga cota inconsistente se corta arriba sin impedir
                // que las demás desemboquen.
                h_val[p] = sea;
                if pt.axis_surface - sea > params.max_incision {
                    cliff_dead[p] = true;
                }
                continue;
            }

            let min_viable = (pt.axis_surface - params.max_incision).max(sea);
            // El ajuste de ribera no crea un corte si la sección transversal
            // permite encajar el cauce dentro del tope de incisión.
            let local_min = if pt.profile_min >= min_viable {
                pt.local_min.max(min_viable)
            } else {
                pt.local_min
            };
            let mut best_in_h = local_min.max(sea);
            let scenic_lake = kind == WorldKind::VerticalScenic && pt.touches_lake;
            if scenic_lake {
                best_in_h = pt.lake_floor.max(sea);
            } else if pt.touches_lake {
                best_in_h = best_in_h.min(pt.lake_floor.max(sea));
            }

            // Si ni siquiera `local_min` cumple el tope de incisión respecto al eje, el punto
            // cae sobre una pared imposible: se corta cualquier entrada aquí.
            if best_in_h < min_viable || (pt.touches_lake && pt.lake_floor < sea) {
                cliff_dead[p] = true;
                h_val[p] = best_in_h;
                for &u in &preds[pred_offsets[p]..pred_offsets[p + 1]] {
                    edge_cut[u] = true;
                    incision_cuts += 1;
                }
                continue;
            }

            let mut from_source = false;
            // Filtramos cada rama entrante: las que llegan demasiado encajadas respecto a este
            // punto se cortan de forma independiente para no contaminar a la rama viable en una
            // confluencia.
            for &u in &preds[pred_offsets[p]..pred_offsets[p + 1]] {
                if cliff_dead[u] {
                    edge_cut[u] = true;
                    continue;
                }
                if !carries_source[u] {
                    continue;
                }
                let hu = h_val[u];
                let over_incised = hu < min_viable;
                // Si el punto pisa un lago colgante (`touches_lake`), no puede entrar un río
                // demasiado más bajo que la lámina (ver `breaches_lake`).
                let breaches_lake = breaches_lake(
                    pt.touches_lake,
                    scenic_lake,
                    hu,
                    pt.lake_floor,
                    params.freeboard,
                );
                if over_incised || breaches_lake {
                    edge_cut[u] = true;
                    incision_cuts += 1;
                } else {
                    best_in_h = best_in_h.min(hu);
                    from_source = true;
                }
            }
            h_val[p] = best_in_h.max(sea);
            carries_source[p] = from_source || h_val[p] >= sea + MIN_SOURCE_ELEV;
        }

        // 7) Pasada 2 aguas arriba desde los `OUTLET`s: un punto vive si alcanza una desembocadura
        // sin cruzar ningún corte ni subida de `H`. Además, un punto que entra en `OUTLET` se
        // comprueba frente a su propio enlace entrante (`edge_cut`).
        let mut alive = vec![false; n_temp];
        for &p in topo.iter().rev() {
            let pt = &temp_points[p];
            if pt.is_outlet {
                alive[p] = pt.outlet_is_sea && !cliff_dead[p] && pt.axis_surface <= sea - 2;
                continue;
            }
            if let Some(v) = pt.next_pt {
                if alive[v] && !edge_cut[p] && !cliff_dead[p] && h_val[p] >= h_val[v] {
                    // Si este punto está justo entrando a un `OUTLET` marino, exigimos que tampoco
                    // exceda el nivel permitido al acoplarse con el `OUTLET` (en mar `H` termina en
                    // `sea_level`; verificamos tope de incisión si hubiera acantilado en la costa).
                    if temp_points[v].is_outlet
                        && temp_points[v].outlet_is_sea
                        && pt.axis_surface - h_val[p] > params.max_incision
                    {
                        edge_cut[p] = true;
                        incision_cuts += 1;
                    } else {
                        alive[p] = true;
                    }
                }
            }
        }

        // Poda desde las cabeceras hacia el mar. Un punto bajo conserva el cauce
        // únicamente si recibe caudal de un tramo con nacimiento lo bastante alto.
        let mut has_source = vec![false; n_temp];
        for &p in &topo {
            if !alive[p] || (!has_source[p] && h_val[p] < sea + MIN_SOURCE_ELEV) {
                alive[p] = false;
                continue;
            }
            if let Some(v) = temp_points[p].next_pt {
                has_source[v] = true;
            }
        }

        // Un `OUTLET` sin ningún tramo vivo que desemboque en él tampoco necesita emitirse como
        // punto aislado sin río.
        for (p, pt) in temp_points.iter().enumerate() {
            if pt.is_outlet && alive[p] {
                let has_live_pred = preds[pred_offsets[p]..pred_offsets[p + 1]]
                    .iter()
                    .any(|&u| alive[u]);
                if !has_live_pred {
                    alive[p] = false;
                }
            }
        }

        // 8) Empaquetar únicamente los puntos vivos ordenados por rama (mayor acumulación primero)
        // para que el índice espacial sea compacto y los empates de distancia favorezcan al cauce
        // principal.
        let mut old_to_new: Vec<Option<u32>> = vec![None; n_temp];
        let mut ordered_old: Vec<usize> = Vec::with_capacity(n_temp);
        for &(_, start_pt) in &branch_starts {
            let mut cur_opt = Some(start_pt);
            while let Some(cur) = cur_opt {
                if old_to_new[cur].is_some() {
                    break;
                }
                if alive[cur] {
                    let new_idx = ordered_old.len() as u32;
                    old_to_new[cur] = Some(new_idx);
                    ordered_old.push(cur);
                }
                cur_opt = temp_points[cur].next_pt;
            }
        }
        // Salvaguarda para cualquier punto vivo no visitado (p. ej. si una rama compartía inicio).
        for (idx, &is_a) in alive.iter().enumerate() {
            if is_a && old_to_new[idx].is_none() {
                let new_idx = ordered_old.len() as u32;
                old_to_new[idx] = Some(new_idx);
                ordered_old.push(idx);
            }
        }

        let mut points: Vec<RiverPoint> = Vec::with_capacity(ordered_old.len());
        let mut live_length_fp: u64 = 0;
        let mut outlets_reached = 0usize;
        let mut seen_live_rivers = vec![false; total_rivers + 1];

        for &old_idx in &ordered_old {
            let pt = &temp_points[old_idx];
            let down = pt.next_pt.and_then(|nxt| old_to_new[nxt]);
            if down.is_some() {
                live_length_fp += u64::from(pt.seg_len_fp);
            }
            if pt.is_outlet {
                outlets_reached += 1;
            }
            if (pt.river as usize) < seen_live_rivers.len() {
                seen_live_rivers[pt.river as usize] = true;
            }
            points.push(RiverPoint {
                x_fp: pt.x_fp,
                z_fp: pt.z_fp,
                x: pt.x,
                z: pt.z,
                half_width: pt.half_width,
                water: h_val[old_idx],
                depth: pt.depth,
                flow: pt.flow,
                river: pt.river,
                is_outlet: pt.is_outlet,
                downstream: down,
            });
        }
        let live_rivers = seen_live_rivers.iter().filter(|&&b| b).count();

        // Verificamos en O(N) sobre los puntos finales que cada río vivo alcanza un `OUTLET`.
        let mut pt_state = vec![0u8; points.len()]; // 0 = pendiente, 1 = en ruta, 2 = outlet, 3 = sin salida
        for start in 0..points.len() {
            if pt_state[start] >= 2 {
                continue;
            }
            let mut cur = start;
            let mut stack: Vec<usize> = Vec::new();
            let outcome = loop {
                if pt_state[cur] >= 2 {
                    break pt_state[cur];
                }
                if pt_state[cur] == 1 {
                    break 3;
                }
                pt_state[cur] = 1;
                stack.push(cur);
                match points[cur].downstream {
                    Some(d) => cur = d as usize,
                    None => break if points[cur].is_outlet { 2 } else { 3 },
                }
            };
            for idx in stack {
                pt_state[idx] = outcome;
            }
        }
        let mut river_ok = seen_live_rivers.clone();
        for (idx, pt) in points.iter().enumerate() {
            if pt_state[idx] != 2 && (pt.river as usize) < river_ok.len() {
                river_ok[pt.river as usize] = false;
            }
        }
        let rivers_to_outlet = river_ok.iter().filter(|&&b| b).count();
        let features = if matches!(dem, DemSource::Custom(_)) {
            RiverFeatures::default()
        } else {
            RiverFeatures::build(
                &mut points,
                &grid,
                seed,
                |x, z| basins.drainage_height(kind, seed, x, z),
                |x, z| {
                    surface_biome_at(kind, seed, [x, z])
                        == Some(WorldBiome::Classic(BiomeId::Ocean))
                },
            )
        };
        let extra_outlets = features
            .forks
            .iter()
            .filter(|fork| fork.rejoin.is_none())
            .count();
        let max_hw_seen = points.iter().map(|p| p.half_width).max().unwrap_or(0);
        observer.report(BakeStage::SolveWaterLevels, 1, 1);
        if observer.is_cancelled() {
            return Err(BakeCancelled);
        }
        observer.report(BakeStage::SpatialIndex, 0, 1);

        // 9) Construir índices espaciales compactos de dos niveles sin `HashMap`:
        // - `river_index` con alcance fino (`hw + 2`) para `river_at` y filtro rápido de `levee_at`;
        // - `bank_index` con alcance `hw + bank_width + 2` y el mismo grano fino para `column_at`.
        let mut query_points = points.clone();
        if !matches!(dem, DemSource::Custom(_)) {
            for (i, point) in query_points.iter_mut().enumerate() {
                if point.water != sea {
                    continue;
                }
                let ground = if let Some(&idx) = ordered_old
                    .get(i)
                    .filter(|&&idx| temp_points[idx].x == point.x && temp_points[idx].z == point.z)
                {
                    temp_points[idx].axis_surface
                } else {
                    surface_height(kind, point.x, point.z, seed)
                };
                if ground < sea && surface_height(kind, point.x, point.z, seed) < sea {
                    point.half_width = 0;
                }
            }
        }
        let (river_index, bank_index) =
            build_spatial_indices(&query_points, &grid, params, threads);
        observer.report(BakeStage::SpatialIndex, 1, 1);

        let byte_size = size_of::<Self>()
            + grid.byte_size()
            + points.capacity() * size_of::<RiverPoint>()
            + river_index.byte_size()
            + bank_index.byte_size()
            + features.byte_size();

        let stats = NetworkStats {
            total_rivers,
            live_rivers,
            rivers_to_outlet,
            outlets_reached: outlets_reached + extra_outlets,
            traced_points: n_temp,
            live_points: points.len(),
            traced_length: traced_length_fp / FP_SCALE as u64,
            live_length: live_length_fp / FP_SCALE as u64,
            incision_cuts,
            max_half_width: max_hw_seen,
            byte_size,
        };
        let hash = compute_network_hash(
            grid.hash(),
            params,
            &points,
            &features,
            &river_index,
            &bank_index,
        );

        Ok(Self {
            grid,
            params,
            kind,
            seed,
            points,
            features,
            stats,
            hash,
            world_min_x,
            world_min_z,
            world_max_x,
            world_max_z,
            river_index,
            bank_index,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_decoded_parts(
        grid: HydroGrid,
        kind: WorldKind,
        seed: u32,
        params: NetworkParams,
        points: Vec<RiverPoint>,
        features: RiverFeatures,
        mut stats: NetworkStats,
        hash: u64,
        river_index: SpatialIndex,
        bank_index: SpatialIndex,
    ) -> Self {
        let gp = grid.params();
        let orig = grid.origin();
        let span = (gp.size as i32).saturating_mul(gp.cell);
        let world_min_x = orig[0];
        let world_min_z = orig[1];
        let world_max_x = orig[0].saturating_add(span.saturating_sub(1));
        let world_max_z = orig[1].saturating_add(span.saturating_sub(1));
        stats.byte_size = size_of::<Self>()
            + grid.byte_size()
            + points.capacity() * size_of::<RiverPoint>()
            + river_index.byte_size()
            + bank_index.byte_size()
            + features.byte_size();
        Self {
            grid,
            params,
            kind,
            seed,
            points,
            features,
            stats,
            hash,
            world_min_x,
            world_min_z,
            world_max_x,
            world_max_z,
            river_index,
            bank_index,
        }
    }

    pub(crate) fn river_index_raw(&self) -> &SpatialIndex {
        &self.river_index
    }

    pub(crate) fn bank_index_raw(&self) -> &SpatialIndex {
        &self.bank_index
    }

    /// Rejilla hidrológica gruesa subyacente.
    pub fn grid(&self) -> &HydroGrid {
        &self.grid
    }

    /// Parámetros con los que se horneó esta red.
    pub fn params(&self) -> NetworkParams {
        self.params
    }

    /// Estadísticas del horneado y de la supervivencia tras el tope de incisión.
    pub fn stats(&self) -> NetworkStats {
        self.stats
    }

    /// Desglose detallado de memoria en bytes de cada componente interno.
    pub fn memory_breakdown(&self) -> MemoryBreakdown {
        MemoryBreakdown {
            struct_bytes: size_of::<Self>(),
            grid_bytes: self.grid.byte_size(),
            points_bytes: self.points.capacity() * size_of::<RiverPoint>(),
            query_pts_bytes: self.features.byte_size(),
            river_cell_slot_bytes: self.river_index.cell_table.byte_size(),
            river_sub_offsets_bytes: self.river_index.sub_offsets.capacity() * size_of::<u32>(),
            river_sub_points_bytes: self.river_index.sub_points.capacity() * size_of::<u32>(),
            bank_cell_slot_bytes: self.bank_index.cell_table.byte_size(),
            bank_sub_offsets_bytes: self.bank_index.sub_offsets.capacity() * size_of::<u32>(),
            bank_sub_points_bytes: self.bank_index.sub_points.capacity() * size_of::<u32>(),
        }
    }

    /// Telemetría heredada de caché local durante el horneado (eliminada tras medir ~0,3% de acierto).
    pub fn eval_cache_stats(&self) -> (u64, u64) {
        (0, 0)
    }

    /// Huella estable de 64 bits de toda la red horneada (independiente del número de hilos).
    pub fn hash(&self) -> u64 {
        self.hash
    }

    /// Todos los puntos finos vivos ordenados de forma determinista.
    pub fn live_points(&self) -> &[RiverPoint] {
        &self.points
    }

    /// Punto aguas abajo del índice `point_idx` en [`RiverNetwork::live_points`], si existe.
    pub fn downstream_point(&self, point_idx: usize) -> Option<usize> {
        self.points
            .get(point_idx)
            .and_then(|pt| pt.downstream.map(|d| d as usize))
    }

    /// Tipo de mundo para el que se horneó la red.
    pub fn world_kind(&self) -> WorldKind {
        self.kind
    }

    /// Semilla usada en el horneado.
    pub fn seed(&self) -> u32 {
        self.seed
    }

    /// Lagos conectados al tronco de un río.
    pub fn lakes(&self) -> &[RiverLake] {
        &self.features.lakes
    }

    /// Islotes secos interiores y entre brazos de un mismo río.
    pub fn islands(&self) -> &[RiverIsland] {
        &self.features.islands
    }

    /// Aristas secundarias del grafo, con o sin reincorporación al tronco.
    pub fn forks(&self) -> &[RiverFork] {
        &self.features.forks
    }

    pub(crate) fn features_raw(&self) -> &RiverFeatures {
        &self.features
    }

    fn feature_at(&self, x: i32, z: i32) -> (Option<HydroColumn>, Option<i32>) {
        let index = &self.features.index;
        let lakes = &self.features.lakes;
        let islands = &self.features.islands;
        let mut levee = None;
        for &packed in self.bucket_from(index, x, z) {
            let start = if index.packed_runs {
                packed & RUN_START_MASK
            } else {
                packed
            };
            let len = if index.packed_runs {
                (packed >> RUN_SHIFT) + 1
            } else {
                1
            };
            for idx in start as usize..(start + len) as usize {
                if idx < lakes.len() {
                    let lake = &lakes[idx];
                    if let Some(depth) = lake.depth_at(x, z) {
                        return (
                            Some(HydroColumn::Channel(RiverSample {
                                bed: lake.water_y - depth,
                                water: lake.water_y,
                                river: lake.river,
                                flow: lake.flow,
                            })),
                            None,
                        );
                    }
                    if [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .any(|&(dx, dz)| lake.contains(x + dx, z + dz))
                    {
                        levee = levee.max(Some(lake.water_y));
                    }
                } else if let Some(island) = islands.get(idx - lakes.len()) {
                    if island.contains(x, z) {
                        return (
                            Some(HydroColumn::Bank {
                                cap: Some(island.crest_y),
                                levee: Some(island.crest_y),
                            }),
                            None,
                        );
                    }
                }
            }
        }
        (None, levee)
    }

    #[inline]
    fn native_seabed(&self, sample: RiverSample, x: i32, z: i32) -> bool {
        self.features.preserve_seabed
            && sample.water == self.grid.sea_level()
            && surface_height(self.kind, x, z, self.seed) < sample.water
    }

    fn adjacent_channel_water(&self, x: i32, z: i32) -> Option<i32> {
        [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .into_iter()
            .filter_map(|(dx, dz)| self.river_at(x + dx, z + dz).map(|sample| sample.water))
            .max()
    }

    fn visible_levee(&self, estimate: Option<i32>, x: i32, z: i32) -> Option<i32> {
        if (self.features.preserve_seabed && estimate == Some(self.grid.sea_level()))
            || !self.bucket_from(&self.features.index, x, z).is_empty()
        {
            self.adjacent_channel_water(x, z)
        } else {
            estimate
        }
    }

    /// Devuelve el segmento del índice espacial indicado correspondiente a `(x, z)`, si existe.
    #[inline]
    fn bucket_from<'a>(&self, index: &'a SpatialIndex, x: i32, z: i32) -> &'a [u32] {
        if index.cell_table.is_empty()
            || x < self.world_min_x
            || x > self.world_max_x
            || z < self.world_min_z
            || z > self.world_max_z
        {
            return &[];
        }
        let gp = self.grid.params();
        let cell = gp.cell as usize;
        let rx = (x - self.world_min_x) as usize;
        let rz = (z - self.world_min_z) as usize;
        let cx = rx / cell;
        let cz = rz / cell;
        let slot = index.cell_table.get(cx, cz, gp.size);
        if slot == 0 {
            return &[];
        }
        let lx = rx - cx * cell;
        let lz = rz - cz * cell;
        let sx = (lx * index.sub_div) / cell;
        let sz = (lz * index.sub_div) / cell;
        let sub_idx =
            (slot as usize - 1) * (index.sub_div * index.sub_div) + sz * index.sub_div + sx;
        let start = index.sub_offsets[sub_idx] as usize;
        let end = index.sub_offsets[sub_idx + 1] as usize;
        &index.sub_points[start..end]
    }

    #[inline]
    fn channel_sample(&self, best_idx: usize, best_d2: i64, best_hw_fp2: i64) -> RiverSample {
        let pt = &self.points[best_idx];
        // Perfil parabólico entero desde `depth` en el eje hasta `1` en el borde (`d2 == hw^2`).
        let col_depth = if pt.depth <= 1 || best_d2 >= best_hw_fp2 {
            1
        } else {
            let num = i64::from(pt.depth - 1) * (best_hw_fp2 - best_d2) + best_hw_fp2 / 2;
            (1 + (num / best_hw_fp2) as i32).clamp(1, pt.depth)
        };
        RiverSample {
            bed: pt.water - col_depth,
            water: pt.water,
            river: pt.river,
            flow: pt.flow,
        }
    }

    #[inline]
    fn river_at_in(&self, candidates: &[u32], packed: bool, x: i32, z: i32) -> Option<RiverSample> {
        let x_fp = i64::from(x) * i64::from(FP_SCALE);
        let z_fp = i64::from(z) * i64::from(FP_SCALE);

        let mut best_d2 = i64::MAX;
        let mut best_idx = usize::MAX;
        let mut best_hw_fp2 = 1i64;

        for_each_candidate(&self.points, candidates, packed, |idx, pt| {
            let dx = x_fp - i64::from(pt.x_fp);
            let dz = z_fp - i64::from(pt.z_fp);
            let hw_fp = i64::from(pt.half_width) * i64::from(FP_SCALE);
            let hw_fp2 = hw_fp * hw_fp;
            let d2 = dx * dx + dz * dz;
            if d2 <= hw_fp2 && (d2 < best_d2 || (d2 == best_d2 && idx < best_idx)) {
                best_d2 = d2;
                best_idx = idx;
                best_hw_fp2 = hw_fp2;
            }
            true
        });

        if best_idx == usize::MAX {
            None
        } else {
            Some(self.channel_sample(best_idx, best_d2, best_hw_fp2))
        }
    }

    #[inline]
    fn probe_river_and_levee(&self, candidates: &[u32], x: i32, z: i32) -> RiverProbe {
        let x_fp = i64::from(x) * i64::from(FP_SCALE);
        let z_fp = i64::from(z) * i64::from(FP_SCALE);
        let step = i64::from(FP_SCALE);
        let two_step = 2 * step;
        let step_sq = step * step;

        let n_ok = [
            x < self.world_max_x,
            x > self.world_min_x,
            z < self.world_max_z,
            z > self.world_min_z,
        ];

        let mut best_self_d2 = i64::MAX;
        let mut best_self_idx = usize::MAX;
        let mut best_self_hw_fp2 = 1i64;

        let mut best_n_d2 = [i64::MAX; 4];
        let mut best_n_idx = [usize::MAX; 4];
        let mut best_n_water = [0i32; 4];

        for_each_candidate(
            &self.points,
            candidates,
            self.river_index.packed_runs,
            |idx, pt| {
                let dx = x_fp - i64::from(pt.x_fp);
                let dz = z_fp - i64::from(pt.z_fp);
                let d2 = dx * dx + dz * dz;
                let hw_fp = i64::from(pt.half_width) * step;
                let hw_fp2 = hw_fp * hw_fp;

                if d2 <= hw_fp2 {
                    if d2 < best_self_d2 || (d2 == best_self_d2 && idx < best_self_idx) {
                        best_self_d2 = d2;
                        best_self_idx = idx;
                        best_self_hw_fp2 = hw_fp2;
                    }
                    return true;
                }
                if best_self_idx != usize::MAX {
                    return true;
                }

                let neigh_bound = hw_fp + step;
                if d2 <= neigh_bound * neigh_bound {
                    let dx_term = two_step * dx;
                    let dz_term = two_step * dz;
                    let nd2s = [
                        d2 + dx_term + step_sq,
                        d2 - dx_term + step_sq,
                        d2 + dz_term + step_sq,
                        d2 - dz_term + step_sq,
                    ];
                    for k in 0..4 {
                        let nd2 = nd2s[k];
                        if n_ok[k]
                            && nd2 <= hw_fp2
                            && (nd2 < best_n_d2[k] || (nd2 == best_n_d2[k] && idx < best_n_idx[k]))
                        {
                            best_n_d2[k] = nd2;
                            best_n_idx[k] = idx;
                            best_n_water[k] = pt.water;
                        }
                    }
                }
                true
            },
        );

        if best_self_idx != usize::MAX {
            return RiverProbe::Channel(self.channel_sample(
                best_self_idx,
                best_self_d2,
                best_self_hw_fp2,
            ));
        }

        let mut levee: Option<i32> = None;
        for k in 0..4 {
            if best_n_idx[k] != usize::MAX {
                let w = best_n_water[k];
                levee = Some(match levee {
                    Some(prev) => prev.max(w),
                    None => w,
                });
            }
        }
        RiverProbe::Levee(levee)
    }
}

enum RiverProbe {
    Channel(RiverSample),
    Levee(Option<i32>),
}

/// Recorre los candidatos de una subcelda (como rangos empaquetados o índices planos).
#[inline(always)]
fn for_each_candidate(
    points: &[RiverPoint],
    candidates: &[u32],
    packed: bool,
    mut f: impl FnMut(usize, &RiverPoint) -> bool,
) {
    if packed {
        for &entry in candidates {
            let start = (entry & RUN_START_MASK) as usize;
            let len = ((entry >> RUN_SHIFT) + 1) as usize;
            for (offset, pt) in points[start..start + len].iter().enumerate() {
                if !f(start + offset, pt) {
                    return;
                }
            }
        }
    } else {
        for &raw_idx in candidates {
            let idx = raw_idx as usize;
            if !f(idx, &points[idx]) {
                return;
            }
        }
    }
}

/// Menor `d` entero en `lo..=hi` tal que `d2 < (hw_fp + d * FP_SCALE + 1)^2` (búsqueda binaria sin divisiones).
#[inline(always)]
fn bank_edge_dist(d2: i64, hw_fp: i64, mut lo: i32, mut hi: i32) -> i32 {
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let bound = hw_fp + i64::from(mid) * i64::from(FP_SCALE) + 1;
        if d2 < bound * bound {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

/// Actualiza `min_cap` y `adj_floor` de orilla para un punto exterior (`d2 > hw_fp^2`) usando solo multiplicaciones.
#[inline(always)]
fn accumulate_bank_point(
    d2: i64,
    hw_fp: i64,
    water: i32,
    bank_w: i32,
    max_d_fp: i64,
    min_cap: &mut Option<i32>,
    adj_floor: &mut Option<i32>,
) {
    let outer_limit = hw_fp + max_d_fp;
    if d2 > outer_limit * outer_limit {
        return;
    }
    let adj_bound = hw_fp + i64::from(FP_SCALE) + 1;
    if d2 < adj_bound * adj_bound {
        let cap = water + 2;
        *min_cap = Some(match *min_cap {
            Some(prev) => prev.min(cap),
            None => cap,
        });
        // Garantiza el invariante `bank_at >= H + 1` en orillas inmediatas aunque un punto
        // aguas abajo más hundido intente rebajarlas.
        let floor = water + 1;
        *adj_floor = Some(match *adj_floor {
            Some(prev) => prev.max(floor),
            None => floor,
        });
        return;
    }
    let hi = match *min_cap {
        Some(mc) => {
            // Solo aporta un `d` cuyo talud bi-tramo quede por debajo del tope actual.
            let max_useful_d = bank_ramp_inv(mc - water - 2);
            if max_useful_d < 2 {
                return;
            }
            max_useful_d.min(bank_w)
        }
        None => bank_w,
    };
    let ub = hw_fp + i64::from(hi) * i64::from(FP_SCALE) + 1;
    if d2 >= ub * ub {
        return;
    }
    let d = bank_edge_dist(d2, hw_fp, 2, hi);
    let cap = water + 1 + bank_ramp(d);
    *min_cap = Some(match *min_cap {
        Some(prev) => prev.min(cap),
        None => cap,
    });
}

#[inline(always)]
fn finalize_bank_cap(min_cap: Option<i32>, adj_floor: Option<i32>) -> Option<i32> {
    min_cap.map(|cap| match adj_floor {
        Some(floor) => cap.max(floor),
        None => cap,
    })
}

impl HydroLayer for RiverNetwork {
    fn id(&self) -> HydroId {
        NETWORK_ID
    }

    fn river_at(&self, x: i32, z: i32) -> Option<RiverSample> {
        if let Some(column) = self.feature_at(x, z).0 {
            return match column {
                HydroColumn::Channel(sample) => Some(sample),
                _ => None,
            };
        }
        let candidates = self.bucket_from(&self.river_index, x, z);
        if candidates.is_empty() {
            return None;
        }
        self.river_at_in(candidates, self.river_index.packed_runs, x, z)
            .filter(|&sample| !self.native_seabed(sample, x, z))
    }

    fn bank_at(&self, x: i32, z: i32) -> Option<i32> {
        match self.column_at(x, z) {
            HydroColumn::Bank { cap, .. } => cap,
            _ => None,
        }
    }

    fn levee_at(&self, x: i32, z: i32) -> Option<i32> {
        match self.column_at(x, z) {
            HydroColumn::Bank { levee, .. } => levee,
            _ => None,
        }
    }

    fn column_at(&self, x: i32, z: i32) -> HydroColumn {
        let (feature, lake_levee) = self.feature_at(x, z);
        let lake_cap = lake_levee.map(|y| y + 1);
        let channel = |sample| {
            if self.native_seabed(sample, x, z) {
                // El mar conserva su fondo. Un vecino de cauce aún necesita
                // protección ante cuevas en la junta entre ambas aguas.
                let levee = self.adjacent_channel_water(x, z).max(lake_levee);
                levee.map_or(HydroColumn::None, |y| HydroColumn::Bank {
                    cap: None,
                    levee: Some(y),
                })
            } else {
                HydroColumn::Channel(sample)
            }
        };
        if let Some(column) = feature {
            return column;
        }
        if self.params.bank_width <= 0 {
            let candidates = self.bucket_from(&self.river_index, x, z);
            if candidates.is_empty() {
                return lake_levee.map_or(HydroColumn::None, |y| HydroColumn::Bank {
                    cap: None,
                    levee: Some(y),
                });
            }
            return match self.probe_river_and_levee(candidates, x, z) {
                RiverProbe::Channel(sample) => channel(sample),
                RiverProbe::Levee(levee) => {
                    levee
                        .max(lake_levee)
                        .map_or(HydroColumn::None, |y| HydroColumn::Bank {
                            cap: None,
                            levee: Some(y),
                        })
                }
            };
        }

        let bank_candidates = self.bucket_from(&self.bank_index, x, z);
        if bank_candidates.is_empty() {
            return lake_levee.map_or(HydroColumn::None, |y| HydroColumn::Bank {
                cap: lake_cap,
                levee: Some(y),
            });
        }

        let river_candidates = self.bucket_from(&self.river_index, x, z);
        let levee = if river_candidates.is_empty() {
            None
        } else {
            match self.probe_river_and_levee(river_candidates, x, z) {
                RiverProbe::Channel(sample) => return channel(sample),
                RiverProbe::Levee(levee) => levee,
            }
        };

        let levee = self.visible_levee(levee, x, z).max(lake_levee);
        let x_fp = i64::from(x) * i64::from(FP_SCALE);
        let z_fp = i64::from(z) * i64::from(FP_SCALE);
        let bank_w = self.params.bank_width;
        let max_d_fp = i64::from(bank_w) * i64::from(FP_SCALE);
        let mut min_cap: Option<i32> = None;
        let mut adj_floor: Option<i32> = None;

        for_each_candidate(
            &self.points,
            bank_candidates,
            self.bank_index.packed_runs,
            |_idx, pt| {
                let dx = x_fp - i64::from(pt.x_fp);
                let dz = z_fp - i64::from(pt.z_fp);
                let d2 = dx * dx + dz * dz;
                let hw_fp = i64::from(pt.half_width) * i64::from(FP_SCALE);
                accumulate_bank_point(
                    d2,
                    hw_fp,
                    pt.water,
                    bank_w,
                    max_d_fp,
                    &mut min_cap,
                    &mut adj_floor,
                );
                true
            },
        );

        let cap = finalize_bank_cap(min_cap, adj_floor).max(lake_cap);
        if cap.is_none() && levee.is_none() {
            HydroColumn::None
        } else {
            HydroColumn::Bank { cap, levee }
        }
    }
}

/// Evalúa las cotas locales en bloques observando progreso y cancelación cooperativa.
fn evaluate_local_bounds_observed<F>(
    points: &mut [TempPoint],
    params: &NetworkParams,
    basins: &BasinGrid,
    dem: &DemSource<'_, F>,
    threads: usize,
    observer: &mut dyn BakeObserver,
) -> Result<(), BakeCancelled>
where
    F: Fn(i32, i32) -> i32 + Sync,
{
    let total = points.len() as u32;
    if observer.is_cancelled() {
        return Err(BakeCancelled);
    }
    observer.report(BakeStage::EvaluateProfiles, 0, total.max(1));
    if observer.wants_batches() && points.len() >= 2048 {
        let batch_len = points.len().div_ceil(16).max(1024);
        let mut done = 0usize;
        for batch in points.chunks_mut(batch_len) {
            if observer.is_cancelled() {
                return Err(BakeCancelled);
            }
            evaluate_local_bounds_slice(batch, params, basins, dem, threads);
            done += batch.len();
            observer.report(BakeStage::EvaluateProfiles, done as u32, total.max(1));
        }
    } else {
        evaluate_local_bounds_slice(points, params, basins, dem, threads);
        observer.report(BakeStage::EvaluateProfiles, total.max(1), total.max(1));
    }
    Ok(())
}

/// Evalúa en paralelo (`std::thread::scope`) el mínimo local y la altura del eje muestreando
/// la sección transversal perpendicular en paso 2 dentro de `[-(hw + 1), +(hw + 1)]` para incluir
/// los bordes inmediatos del cauce (y `levee_at` garantiza la contención ante relajación o cuevas).
fn evaluate_local_bounds_slice<F>(
    points: &mut [TempPoint],
    params: &NetworkParams,
    basins: &BasinGrid,
    dem: &DemSource<'_, F>,
    threads: usize,
) where
    F: Fn(i32, i32) -> i32 + Sync,
{
    let workers = if points.len() < 512 {
        1
    } else {
        threads.max(1).min(points.len())
    };

    let scenic = matches!(
        dem,
        DemSource::VerticalBiomes {
            kind: WorldKind::VerticalScenic,
            ..
        }
    );
    let eval_chunk = |slice: &mut [TempPoint]| {
        let mut lake_buf = [LakeBasin {
            x: 0.0,
            z: 0.0,
            r: 0.0,
            level: 0,
        }; 9];
        let sea = match dem {
            DemSource::VerticalBiomes { .. } => crate::gen::scenic::vertical::SEA_LEVEL,
            DemSource::Custom(_) => i32::MIN,
        };

        // Los perfiles transversales consecutivos vuelven a visitar columnas en
        // curvas y confluencias. La tabla es local al horneado y se descarta al acabar.
        const SAMPLE_SLOTS: usize = 512;
        #[derive(Clone, Copy)]
        struct CachedColumn {
            at: [i32; 2],
            ground: i32,
            water: i32,
        }
        let mut samples = scenic.then(|| vec![None::<CachedColumn>; SAMPLE_SLOTS]);

        let mut sample_col = |cx: i32, cz: i32| -> (i32, i32, i32) {
            match dem {
                DemSource::VerticalBiomes { seed, .. } => {
                    if let Some(samples) = &mut samples {
                        let slot = hash2(cx, cz, 0) as usize % SAMPLE_SLOTS;
                        if let Some(hit) = samples[slot].filter(|hit| hit.at == [cx, cz]) {
                            return (hit.ground, hit.water, hit.ground);
                        }
                        let n_lakes = basins.gather_near(cx, cz, BASIN_REACH, &mut lake_buf);
                        let (ground, water) = scenic_drainage(cx, cz, *seed, &lake_buf[..n_lakes]);
                        samples[slot] = Some(CachedColumn {
                            at: [cx, cz],
                            ground,
                            water,
                        });
                        (ground, water, ground)
                    } else {
                        let n_lakes = basins.gather_near(cx, cz, BASIN_REACH, &mut lake_buf);
                        pre_relax_and_surface(cx, cz, *seed, &lake_buf[..n_lakes])
                    }
                }
                DemSource::Custom(f) => {
                    let s = f(cx, cz);
                    (s, i32::MIN, s)
                }
            }
        };

        for pt in slice.iter_mut() {
            let (axis_g, axis_w, axis_s) = sample_col(pt.x, pt.z);
            pt.axis_surface = axis_g.max(axis_s);

            let r = pt.half_width + 1;
            let mut min_surface = i32::MAX;
            let mut min_lake = i32::MAX;
            let mut any_lake = false;

            let mut accumulate = |g: i32, wl: i32| {
                let (eff_surface, is_wet_lake) = match dem {
                    DemSource::VerticalBiomes { kind, .. } => {
                        if wl > sea && (*kind != WorldKind::VerticalScenic || g < wl) {
                            (g.max(wl), true)
                        } else {
                            (g, false)
                        }
                    }
                    _ => (g, false),
                };
                min_surface = min_surface.min(eff_surface);
                if is_wet_lake {
                    any_lake = true;
                    min_lake = min_lake.min(wl);
                }
            };

            accumulate(axis_g, axis_w);

            let (fx, fz) = D8_NEIGHBORS[(pt.flow as usize) & 7];
            if fx == 0 || fz == 0 {
                let (nx, nz) = (-fz, fx);
                let mut s = -r;
                while s <= r {
                    if s != 0 {
                        let (g, wl, _) = sample_col(pt.x + nx * s, pt.z + nz * s);
                        accumulate(g, wl);
                    }
                    s += 2;
                }
            } else {
                let ux = -fz * 724;
                let uz = fx * 724;
                let round_div = |v: i32| -> i32 {
                    if v >= 0 {
                        (v + 512) / 1024
                    } else {
                        (v - 512) / 1024
                    }
                };
                let mut s = -r;
                while s <= r {
                    if s != 0 {
                        let ox = round_div(s * ux);
                        let oz = round_div(s * uz);
                        let (g, wl, _) = sample_col(pt.x + ox, pt.z + oz);
                        accumulate(g, wl);
                    }
                    s += 2;
                }
            }

            pt.profile_min = min_surface - params.freeboard;
            pt.local_min = pt.profile_min;
            if !matches!(dem, DemSource::Custom(_)) && pt.local_min > sea {
                // Baja la lámina cerca de una depresión lateral sin arrastrar
                // todo el tramo posterior hasta el fondo de un barranco.
                let mut bank_min = pt.local_min;
                let spread = if scenic {
                    (pt.half_width - 1).min(3)
                } else {
                    0
                };
                for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let x = pt.x + 32 * dx;
                    let z = pt.z + 32 * dz;
                    bank_min = bank_min.min(sample_col(x, z).0);
                    if spread > 0 {
                        bank_min = bank_min.min(sample_col(x - dz * spread, z + dx * spread).0);
                        bank_min = bank_min.min(sample_col(x + dz * spread, z - dx * spread).0);
                    }
                }
                // En Paisaje, la sección más rugosa admite ajustar por
                // completo desniveles moderados. Un barranco lateral más
                // profundo solo influye cuatro bloques en la cota local.
                let drop = pt.local_min - bank_min;
                let max_lowering = if scenic && pt.local_min >= sea + MIN_SOURCE_ELEV && drop <= 8 {
                    drop
                } else {
                    4
                };
                pt.local_min = pt
                    .local_min
                    .min(bank_min.max(pt.local_min - max_lowering).max(sea));
            }
            pt.touches_lake = any_lake;
            pt.lake_floor = if any_lake { min_lake } else { 0 };
        }
    };

    if workers <= 1 {
        eval_chunk(points);
    } else {
        let chunk_len = points.len().div_ceil(workers).max(1);
        std::thread::scope(|s| {
            for slice in points.chunks_mut(chunk_len) {
                s.spawn(move || eval_chunk(slice));
            }
        });
    }
}

/// Construye el par `(river_index, bank_index)` compartido entre el horneado y la caché.
fn build_spatial_indices(
    points: &[RiverPoint],
    grid: &HydroGrid,
    params: NetworkParams,
    threads: usize,
) -> (SpatialIndex, SpatialIndex) {
    let gp = grid.params();
    let river_sub_div = if gp.cell >= SPATIAL_SUB_DIV as i32 {
        SPATIAL_SUB_DIV
    } else {
        1
    };
    let bank_sub_div = if gp.cell >= 2 { 2 } else { 1 };
    if threads > 1 && params.bank_width > 0 && points.len() >= 512 {
        std::thread::scope(|s| {
            let h_bank = s.spawn(|| {
                build_spatial_index(points, grid, params.bank_width.max(0) + 2, bank_sub_div)
            });
            let ri = build_spatial_index(points, grid, 2, river_sub_div);
            let bi = h_bank.join().unwrap_or_else(|_| {
                build_spatial_index(points, grid, params.bank_width.max(0) + 2, bank_sub_div)
            });
            (ri, bi)
        })
    } else {
        let ri = build_spatial_index(points, grid, 2, river_sub_div);
        let bi = if params.bank_width > 0 {
            build_spatial_index(points, grid, params.bank_width.max(0) + 2, bank_sub_div)
        } else {
            SpatialIndex::empty()
        };
        (ri, bi)
    }
}

/// Construye un índice espacial de dos niveles por celda gruesa y `sub_div x sub_div` subceldas.
fn build_spatial_index(
    points: &[RiverPoint],
    grid: &HydroGrid,
    margin: i32,
    sub_div: usize,
) -> SpatialIndex {
    let gp = grid.params();
    let size = gp.size;
    let total_cells = size * size;
    let cell = gp.cell;
    let orig = grid.origin();
    let sub_per_cell = sub_div * sub_div;

    if points.is_empty() || size == 0 || cell <= 0 {
        return SpatialIndex::empty();
    }

    let sub_coord_max = (size * sub_div - 1) as i32;
    let span = (size as i32) * cell;
    let to_sub = |world_v: i32, origin_v: i32| -> i32 {
        let rel = (world_v - origin_v).clamp(0, span - 1);
        let c = rel / cell;
        let l = rel - c * cell;
        ((c * sub_div as i32) + (l * sub_div as i32) / cell).clamp(0, sub_coord_max)
    };

    let macro_w = size.div_ceil(MACRO_DIM);
    let macro_h = size.div_ceil(MACRO_DIM);
    let mut occupied = vec![0u64; total_cells.div_ceil(64)];
    let mut macro_has = vec![false; macro_w * macro_h];
    let mut nonempty_count = 0usize;
    let mut nonempty_macros = 0usize;
    let max_margin = margin.max(0);

    // Pasada 1: marcar celdas gruesas dentro del alcance circular (`reach + 1`) en un bitset.
    for pt in points.iter().filter(|pt| pt.half_width > 0) {
        let reach = pt.half_width + max_margin;
        let r_safe = i64::from(reach + 1);
        let r_sq = r_safe * r_safe;
        let x0 = to_sub(pt.x - reach, orig[0]) as usize;
        let x1 = to_sub(pt.x + reach, orig[0]) as usize;
        let z0 = to_sub(pt.z - reach, orig[1]) as usize;
        let z1 = to_sub(pt.z + reach, orig[1]) as usize;
        let cx0 = x0 / sub_div;
        let cx1 = x1 / sub_div;
        let cz0 = z0 / sub_div;
        let cz1 = z1 / sub_div;
        for cz in cz0..=cz1 {
            let cz_min = orig[1] + (cz as i32) * cell;
            let cz_max = cz_min + cell - 1;
            let dz = if pt.z < cz_min {
                cz_min - pt.z
            } else if pt.z > cz_max {
                pt.z - cz_max
            } else {
                0
            };
            let dz_sq = i64::from(dz) * i64::from(dz);
            if dz_sq > r_sq {
                continue;
            }
            for cx in cx0..=cx1 {
                let cx_min = orig[0] + (cx as i32) * cell;
                let cx_max = cx_min + cell - 1;
                let dx = if pt.x < cx_min {
                    cx_min - pt.x
                } else if pt.x > cx_max {
                    pt.x - cx_max
                } else {
                    0
                };
                if i64::from(dx) * i64::from(dx) + dz_sq > r_sq {
                    continue;
                }
                let c_idx = cz * size + cx;
                let word = c_idx >> 6;
                let bit = 1u64 << (c_idx & 63);
                if (occupied[word] & bit) == 0 {
                    occupied[word] |= bit;
                    nonempty_count += 1;
                    let m_idx = (cz >> MACRO_SHIFT) * macro_w + (cx >> MACRO_SHIFT);
                    if !macro_has[m_idx] {
                        macro_has[m_idx] = true;
                        nonempty_macros += 1;
                    }
                }
            }
        }
    }

    if nonempty_count == 0 {
        return SpatialIndex::empty();
    }

    let cell_table = if nonempty_count <= u16::MAX as usize && nonempty_macros <= u16::MAX as usize
    {
        let mut macro_dir = vec![0u16; macro_w * macro_h];
        let mut macro_cells = vec![0u16; nonempty_macros * MACRO_CELLS];
        let mut next_m_slot = 0u16;
        let mut next_c_slot = 0u16;
        for mz in 0..macro_h {
            for mx in 0..macro_w {
                let m_idx = mz * macro_w + mx;
                if !macro_has[m_idx] {
                    continue;
                }
                next_m_slot += 1;
                macro_dir[m_idx] = next_m_slot;
                let m_base = (next_m_slot as usize - 1) * MACRO_CELLS;
                for lz in 0..MACRO_DIM {
                    let cz = mz * MACRO_DIM + lz;
                    if cz >= size {
                        continue;
                    }
                    for lx in 0..MACRO_DIM {
                        let cx = mx * MACRO_DIM + lx;
                        if cx >= size {
                            continue;
                        }
                        let c_idx = cz * size + cx;
                        if (occupied[c_idx >> 6] & (1u64 << (c_idx & 63))) != 0 {
                            next_c_slot += 1;
                            macro_cells[m_base + lz * MACRO_DIM + lx] = next_c_slot;
                        }
                    }
                }
            }
        }
        CellTable::SparseU16 {
            macro_w,
            macro_dir,
            macro_cells,
        }
    } else {
        let mut slots = vec![0u32; total_cells];
        let mut next_c_slot = 0u32;
        for c_idx in 0..total_cells {
            if (occupied[c_idx >> 6] & (1u64 << (c_idx & 63))) != 0 {
                next_c_slot += 1;
                slots[c_idx] = next_c_slot;
            }
        }
        CellTable::FlatU32(slots)
    };
    drop(occupied);
    drop(macro_has);

    let mut sub_ranges = [(0i32, 0i32); SPATIAL_SUB_DIV];
    for (s, range) in sub_ranges.iter_mut().take(sub_div).enumerate() {
        let min_l = (s * cell as usize).div_ceil(sub_div) as i32;
        let max_l = (((s + 1) * cell as usize).div_ceil(sub_div) - 1) as i32;
        *range = (min_l, max_l);
    }

    /// Parámetros compartidos para recorrer las subceldas que toca un punto.
    struct SubcellWalkCtx<'a> {
        sub_div: usize,
        cell: i32,
        orig: [i32; 2],
        size: usize,
        sub_ranges: &'a [(i32, i32); SPATIAL_SUB_DIV],
        cell_table: &'a CellTable,
    }

    impl SubcellWalkCtx<'_> {
        #[inline(always)]
        fn walk(
            &self,
            pt: &RiverPoint,
            reach: i32,
            bounds: (usize, usize, usize, usize),
            mut f: impl FnMut(usize),
        ) {
            let (x0, x1, z0, z1) = bounds;
            let sub_div = self.sub_div;
            let cell = self.cell;
            let orig = self.orig;
            let sub_per_cell = sub_div * sub_div;
            let r_safe = i64::from(reach + 1);
            let r_sq = r_safe * r_safe;
            let mut cz = z0 / sub_div;
            let mut sz = z0 - cz * sub_div;
            for _gcz in z0..=z1 {
                let (l_z_min, l_z_max) = self.sub_ranges[sz];
                let sub_z_min = orig[1] + (cz as i32) * cell + l_z_min;
                let sub_z_max = orig[1] + (cz as i32) * cell + l_z_max;
                let dz = if pt.z < sub_z_min {
                    sub_z_min - pt.z
                } else if pt.z > sub_z_max {
                    pt.z - sub_z_max
                } else {
                    0
                };
                let dz_sq = i64::from(dz) * i64::from(dz);
                if dz_sq <= r_sq {
                    let sz_off = sz * sub_div;
                    let mut cx = x0 / sub_div;
                    let mut sx = x0 - cx * sub_div;
                    for _gcx in x0..=x1 {
                        let (l_x_min, l_x_max) = self.sub_ranges[sx];
                        let sub_x_min = orig[0] + (cx as i32) * cell + l_x_min;
                        let sub_x_max = orig[0] + (cx as i32) * cell + l_x_max;
                        let dx = if pt.x < sub_x_min {
                            sub_x_min - pt.x
                        } else if pt.x > sub_x_max {
                            pt.x - sub_x_max
                        } else {
                            0
                        };
                        if i64::from(dx) * i64::from(dx) + dz_sq <= r_sq {
                            let slot = self.cell_table.get(cx, cz, self.size) as usize;
                            debug_assert_ne!(
                                slot, 0,
                                "celda gruesa sin ranura asignada en ({cx},{cz})"
                            );
                            f((slot - 1) * sub_per_cell + sz_off + sx);
                        }
                        sx += 1;
                        if sx == sub_div {
                            sx = 0;
                            cx += 1;
                        }
                    }
                }
                sz += 1;
                if sz == sub_div {
                    sz = 0;
                    cz += 1;
                }
            }
        }
    }

    let walk_ctx = SubcellWalkCtx {
        sub_div,
        cell,
        orig,
        size,
        sub_ranges: &sub_ranges,
        cell_table: &cell_table,
    };

    let pt_sub_bounds = |pt: &RiverPoint| -> (i32, (usize, usize, usize, usize)) {
        let reach = pt.half_width + max_margin;
        (
            reach,
            (
                to_sub(pt.x - reach, orig[0]) as usize,
                to_sub(pt.x + reach, orig[0]) as usize,
                to_sub(pt.z - reach, orig[1]) as usize,
                to_sub(pt.z + reach, orig[1]) as usize,
            ),
        )
    };

    let total_subs = nonempty_count * sub_per_cell;
    let packed_runs = points.len() <= (1usize << RUN_SHIFT);

    if packed_runs {
        // Pasada 2: contar rangos contiguos (hasta 128 puntos por rango) en cada subcelda.
        let mut run_counts = vec![0u32; total_subs];
        let mut last_pt = vec![0u32; total_subs];
        let mut cur_len = vec![0u8; total_subs];
        for (pt_idx, pt) in points
            .iter()
            .enumerate()
            .filter(|(_, pt)| pt.half_width > 0)
        {
            let pt_u32 = pt_idx as u32;
            let (reach, bounds) = pt_sub_bounds(pt);
            walk_ctx.walk(pt, reach, bounds, |sub_idx| {
                if cur_len[sub_idx] > 0
                    && cur_len[sub_idx] < RUN_MAX_LEN
                    && last_pt[sub_idx] + 1 == pt_u32
                {
                    cur_len[sub_idx] += 1;
                } else {
                    run_counts[sub_idx] += 1;
                    cur_len[sub_idx] = 1;
                }
                last_pt[sub_idx] = pt_u32;
            });
        }

        // Pasada 3: prefijos CSR y empaquetado de cada rango en un `u32`.
        let mut sub_offsets = Vec::with_capacity(total_subs + 1);
        let mut acc = 0u32;
        sub_offsets.push(0);
        for &c in &run_counts {
            acc += c;
            sub_offsets.push(acc);
        }
        drop(run_counts);

        let mut fill = sub_offsets[..total_subs].to_vec();
        let mut sub_points = vec![0u32; acc as usize];
        cur_len.fill(0);
        for (pt_idx, pt) in points
            .iter()
            .enumerate()
            .filter(|(_, pt)| pt.half_width > 0)
        {
            let pt_u32 = pt_idx as u32;
            let (reach, bounds) = pt_sub_bounds(pt);
            walk_ctx.walk(pt, reach, bounds, |sub_idx| {
                if cur_len[sub_idx] > 0
                    && cur_len[sub_idx] < RUN_MAX_LEN
                    && last_pt[sub_idx] + 1 == pt_u32
                {
                    cur_len[sub_idx] += 1;
                    let pos = (fill[sub_idx] - 1) as usize;
                    sub_points[pos] += 1 << RUN_SHIFT;
                } else {
                    let pos = fill[sub_idx] as usize;
                    sub_points[pos] = pt_u32;
                    fill[sub_idx] += 1;
                    cur_len[sub_idx] = 1;
                }
                last_pt[sub_idx] = pt_u32;
            });
        }

        SpatialIndex {
            sub_div,
            packed_runs: true,
            cell_table,
            sub_offsets,
            sub_points,
        }
    } else {
        // Respaldo para redes con más de 2^25 puntos: índices planos de `u32`.
        let mut counts = vec![0u32; total_subs];
        for pt in points.iter().filter(|pt| pt.half_width > 0) {
            let (reach, bounds) = pt_sub_bounds(pt);
            walk_ctx.walk(pt, reach, bounds, |sub_idx| {
                counts[sub_idx] += 1;
            });
        }

        let mut sub_offsets = Vec::with_capacity(total_subs + 1);
        let mut acc = 0u32;
        sub_offsets.push(0);
        for &c in &counts {
            acc += c;
            sub_offsets.push(acc);
        }

        let mut fill = sub_offsets[..total_subs].to_vec();
        let mut sub_points = vec![0u32; acc as usize];
        for (pt_idx, pt) in points
            .iter()
            .enumerate()
            .filter(|(_, pt)| pt.half_width > 0)
        {
            let (reach, bounds) = pt_sub_bounds(pt);
            walk_ctx.walk(pt, reach, bounds, |sub_idx| {
                let pos = fill[sub_idx] as usize;
                sub_points[pos] = pt_idx as u32;
                fill[sub_idx] += 1;
            });
        }

        SpatialIndex {
            sub_div,
            packed_runs: false,
            cell_table,
            sub_offsets,
            sub_points,
        }
    }
}

/// Decide si un tramo entrante con cota `hu` se corta al llegar a un punto que pisa un lago de
/// lámina `lake_floor`.
///
/// Un río más bajo que la lámina drenaría el lago hacia atrás; uno más alto desciende al lago, cuya
/// lámina se conserva como cota del tramo. La regla es la misma en `VerticalBiomes` y en
/// `VerticalScenic` (antes Biomes cortaba también los ríos más altos, `hu != lake_floor`). Se
/// tolera [`LAKE_ENTRY_TOLERANCE`] bloques de defecto, y en Biomes además el resguardo: allí el
/// tramo ya dentro del lago lleva `H = lake_floor - freeboard`, de modo que exigir
/// `hu >= lake_floor` cortaba todo río que recorriera dos puntos seguidos de un lago.
#[inline]
fn breaches_lake(
    touches_lake: bool,
    scenic_lake: bool,
    hu: i32,
    lake_floor: i32,
    freeboard: i32,
) -> bool {
    let entry_min = if scenic_lake {
        lake_floor - LAKE_ENTRY_TOLERANCE
    } else {
        lake_floor - freeboard - LAKE_ENTRY_TOLERANCE
    };
    touches_lake && hu < entry_min
}

#[inline]
pub(crate) fn round_fp(v_fp: i32) -> i32 {
    (v_fp + FP_SCALE / 2).div_euclid(FP_SCALE)
}

#[inline]
fn half_width_from_acc(acc: u32, threshold: u32, basin_hash: u64, kind: WorldKind) -> i32 {
    let relative =
        i32::try_from(acc.checked_div(threshold).unwrap_or(1).max(1).ilog2()).unwrap_or(0);
    let roll = basin_hash % 100;
    let scenic = kind == WorldKind::VerticalScenic;
    // Clásico admite abrir más cuencas anchas. En el relieve regional,
    // un incremento más moderado mantiene el cauce dentro de sus valles.
    let (narrow_limit, wide_cutoff) = if scenic { (55, 83) } else { (44, 76) };
    if roll < narrow_limit {
        (3 + i32::from(acc >= threshold)).min(4)
    } else if roll < wide_cutoff {
        (5 + relative).min(9)
    } else if scenic {
        (10 + relative).min(MAX_HALF_WIDTH)
    } else {
        (11 + relative + relative / 2).min(MAX_HALF_WIDTH)
    }
}

#[inline]
fn depth_from_half_width(hw: i32) -> i32 {
    2 + hw / 6
}

/// Acerca el nodo al fondo de su valle en el relieve regional, donde la rejilla
/// gruesa puede saltar entre lomas estrechas de una misma cuenca.
fn valley_position(
    (x_fp, z_fp): (i32, i32),
    cell: i32,
    ground: &impl Fn(i32, i32) -> i32,
) -> (i32, i32) {
    let (x, z) = (round_fp(x_fp), round_fp(z_fp));
    let shift = (cell / 5).min(12);
    let score = |dx: i32, dz: i32| {
        let (cx, cz) = (x + dx, z + dz);
        let center = ground(cx, cz);
        let lowest_bank = [(32, 0), (-32, 0), (0, 32), (0, -32)]
            .into_iter()
            .map(|(ox, oz)| ground(cx + ox, cz + oz))
            .min()
            .unwrap_or(center);
        center + 2 * (center - lowest_bank - 1).clamp(0, 30) + (dx.abs() + dz.abs()) / 4
    };
    let (_, dx, dz) = std::iter::once((0, 0))
        .chain(D8_NEIGHBORS.map(|(dx, dz)| (dx * shift, dz * shift)))
        .map(|(dx, dz)| (score(dx, dz), dx, dz))
        .min()
        .unwrap_or_default();
    (x_fp + dx * FP_SCALE, z_fp + dz * FP_SCALE)
}

/// Desplazamiento entero determinista dentro de `±(cell / 4)` en unidades de `1/16` de bloque.
#[inline]
fn node_jitter_fp(seed: u32, cx: usize, cz: usize, cell: i32) -> (i32, i32) {
    let max_j = i64::from(cell) * i64::from(FP_SCALE) / 4;
    if max_j <= 0 {
        return (0, 0);
    }
    let span = (2 * max_j + 1) as u64;
    let h = mix_node_hash(seed, cx as u64, cz as u64);
    let jx = ((h % span) as i64 - max_j) as i32;
    let jz = (((h >> 32) % span) as i64 - max_j) as i32;
    (jx, jz)
}

#[inline]
fn mix_node_hash(seed: u32, cx: u64, cz: u64) -> u64 {
    let mut h = u64::from(seed).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^= cx.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = h.rotate_left(27).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= cz.wrapping_mul(0xD6E8_FEB8_6659_FD93);
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    h.wrapping_mul(0x94D0_49BB_1331_11EB)
}

/// Evalúa un punto Catmull-Rom uniforme en aritmética entera de 64 bits.
#[inline]
fn catmull_rom_fp(
    p0: (i64, i64),
    p1: (i64, i64),
    p2: (i64, i64),
    p3: (i64, i64),
    t: i64,
    sub: i64,
) -> (i32, i32) {
    let x = eval_cr_axis(p0.0, p1.0, p2.0, p3.0, t, sub);
    let z = eval_cr_axis(p0.1, p1.1, p2.1, p3.1, t, sub);
    (x, z)
}

#[inline]
fn eval_cr_axis(c0: i64, c1: i64, c2: i64, c3: i64, t: i64, s: i64) -> i32 {
    let s2 = s * s;
    let s3 = s2 * s;
    let t2 = t * t;
    let t3 = t2 * t;
    let a0 = 2 * c1;
    let a1 = -c0 + c2;
    let a2 = 2 * c0 - 5 * c1 + 4 * c2 - c3;
    let a3 = -c0 + 3 * c1 - 3 * c2 + c3;
    let num = a0 * s3 + a1 * s2 * t + a2 * s * t2 + a3 * t3;
    let denom = 2 * s3;
    // División redondeada simétrica respecto a cero.
    let rounded = if num >= 0 {
        (num + denom / 2) / denom
    } else {
        (num - denom / 2) / denom
    };
    rounded as i32
}

#[inline]
fn isqrt_u64(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = 1u64 << ((64 - n.leading_zeros()).div_ceil(2));
    loop {
        let y = (x + n / x) >> 1;
        if y >= x {
            return x;
        }
        x = y;
    }
}

#[inline]
fn isqrt_i64(n: i64) -> i64 {
    if n <= 0 {
        0
    } else {
        isqrt_u64(n as u64) as i64
    }
}

pub(crate) fn compute_network_hash(
    grid_hash: u64,
    params: NetworkParams,
    points: &[RiverPoint],
    features: &RiverFeatures,
    river_index: &SpatialIndex,
    bank_index: &SpatialIndex,
) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    let mut mix_u64 = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x1000_0000_01B3);
    };
    mix_u64(grid_hash);
    mix_u64(u64::from(params.threshold));
    mix_u64(params.freeboard as u64);
    mix_u64(params.max_incision as u64);
    mix_u64(params.bank_width as u64);
    mix_u64(points.len() as u64);
    for pt in points {
        mix_u64(pt.x_fp as u64);
        mix_u64(pt.z_fp as u64);
        mix_u64(pt.half_width as u64);
        mix_u64(pt.water as u64);
        mix_u64(pt.depth as u64);
        mix_u64(u64::from(pt.flow));
        mix_u64(u64::from(pt.river));
        mix_u64(u64::from(pt.is_outlet));
        mix_u64(u64::from(pt.downstream.unwrap_or(u32::MAX)));
    }
    mix_u64(u64::from(features.preserve_seabed));
    mix_u64(features.lakes.len() as u64);
    for lake in &features.lakes {
        for word in [
            lake.x as u64,
            lake.z as u64,
            lake.radius as u64,
            lake.depth as u64,
            lake.water_y as u64,
            u64::from(lake.river),
            u64::from(lake.noise_seed),
            u64::from(lake.flow),
        ] {
            mix_u64(word);
        }
    }
    mix_u64(features.islands.len() as u64);
    for island in &features.islands {
        for word in [
            island.x as u64,
            island.z as u64,
            island.along as u64,
            island.across as u64,
            island.crest_y as u64,
            u64::from(island.flow),
        ] {
            mix_u64(word);
        }
    }
    mix_u64(features.forks.len() as u64);
    for fork in &features.forks {
        for word in [fork.split, fork.secondary, fork.rejoin.unwrap_or(u32::MAX)] {
            mix_u64(u64::from(word));
        }
    }
    for index in [river_index, bank_index, &features.index] {
        mix_u64(index.sub_div as u64);
        mix_u64(u64::from(index.packed_runs));
        match &index.cell_table {
            CellTable::Empty => mix_u64(0),
            CellTable::SparseU16 {
                macro_w,
                macro_dir,
                macro_cells,
            } => {
                mix_u64(1);
                mix_u64(*macro_w as u64);
                mix_u64(macro_dir.len() as u64);
                mix_u64(macro_cells.len() as u64);
                for &slot in macro_dir.iter().chain(macro_cells) {
                    mix_u64(u64::from(slot));
                }
            }
            CellTable::FlatU32(slots) => {
                mix_u64(2);
                mix_u64(slots.len() as u64);
                for &slot in slots {
                    mix_u64(u64::from(slot));
                }
            }
        }
        mix_u64(index.sub_offsets.len() as u64);
        mix_u64(index.sub_points.len() as u64);
        for &word in index.sub_offsets.iter().chain(&index.sub_points) {
            mix_u64(u64::from(word));
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tilted_plane(
        size: usize,
        cell: i32,
        _base_h: i32,
        _slope_x: i32,
    ) -> (HydroGrid, NetworkParams) {
        // Plano con pendiente suave y continua hacia X negativo; vaguada en `cz = size / 2` y mar
        // en `cx == 0` (`height <= sea_level = 5`) sin saltos de acantilado.
        let gp = GridParams { cell, size };
        let half = (size as i32 * cell) / 2;
        let mut h = vec![0i32; size * size];
        for cz in 0..size {
            for cx in 0..size {
                let wx = -half + (cx as i32) * cell + cell / 2;
                let wz = -half + (cz as i32) * cell + cell / 2;
                h[cz * size + cx] = tilted_dem(wx, wz, half, cell);
            }
        }
        let grid = HydroGrid::from_heights(h, gp, 5);
        let params = NetworkParams {
            grid: gp,
            threshold: 16,
            ..NetworkParams::default()
        };
        (grid, params)
    }

    fn tilted_dem(x: i32, z: i32, half: i32, cell: i32) -> i32 {
        // Desciende suavemente hasta cota 3 (< sea_level=5) en la primera celda oeste.
        let east_dist = (x + half - cell / 2).max(0);
        let slope = east_dist / 8;
        let ridge = (z.abs() - cell / 2).max(0) / 12;
        3 + slope + ridge
    }

    #[test]
    fn a_plano_sintetico_traza_rio_monotono_hasta_outlet() {
        let (grid, params) = tilted_plane(16, 32, 3, 4);
        let half = 16 * 32 / 2;
        let net = RiverNetwork::bake_with_height_fn(
            grid,
            42,
            params,
            WorldKind::VerticalBiomes,
            1,
            &|x, z| tilted_dem(x, z, half, 32),
        );
        let st = net.stats();
        assert!(
            st.live_rivers >= 1,
            "debe haber al menos un río vivo: {st:?}"
        );
        assert!(st.live_points > 10, "debe muestrear puntos finos: {st:?}");
        assert!(st.outlets_reached >= 1, "debe alcanzar el outlet marino");

        for (i, pt) in net.live_points().iter().enumerate() {
            if let Some(d) = net.downstream_point(i) {
                assert!(
                    pt.water >= net.live_points()[d].water,
                    "H subió aguas abajo: {} < {} en punto {i}",
                    pt.water,
                    net.live_points()[d].water
                );
            } else {
                assert!(pt.is_outlet, "punto vivo terminal no es outlet en {i}");
                assert_eq!(pt.water, 5, "en outlet marino H debe ser sea_level");
            }
        }
    }

    #[test]
    fn b_confluencia_sin_hueco_y_h_monotona_al_unirse() {
        // Dos laderas simétricas en V que convergen hacia una vaguada central al oeste con
        // pendiente continua (~1:8) sin escalones que disparen el tope de incisión.
        let size = 16usize;
        let cell = 32i32;
        let half = (size as i32 * cell) / 2;
        let conf_dem = |x: i32, z: i32| -> i32 {
            let east = (x + half - cell / 2).max(0);
            let slope = east / 8;
            let cz_f = z + half;
            let dist_upper = (cz_f - 4 * cell - cell / 2).abs();
            let dist_lower = (cz_f - 11 * cell - cell / 2).abs();
            let dist_mid = (cz_f - 8 * cell - cell / 2).abs();
            let valley = if x > 0 {
                dist_upper.min(dist_lower)
            } else {
                dist_mid
            };
            3 + slope + valley / 16
        };
        let mut h = vec![0i32; size * size];
        for cz in 0..size {
            for cx in 0..size {
                let wx = -half + (cx as i32) * cell + cell / 2;
                let wz = -half + (cz as i32) * cell + cell / 2;
                h[cz * size + cx] = conf_dem(wx, wz);
            }
        }
        let gp = GridParams { cell, size };
        let grid = HydroGrid::from_heights(h, gp, 5);
        let params = NetworkParams {
            grid: gp,
            threshold: 12,
            ..NetworkParams::default()
        };
        let net = RiverNetwork::bake_with_height_fn(
            grid,
            7,
            params,
            WorldKind::VerticalBiomes,
            1,
            &conf_dem,
        );
        assert!(
            net.stats().live_rivers >= 2,
            "esperados >= 2 ramales: {:?}",
            net.stats()
        );
        for (i, pt) in net.live_points().iter().enumerate() {
            if let Some(d) = net.downstream_point(i) {
                let next = &net.live_points()[d];
                assert!(pt.water >= next.water, "H subió en confluencia o tramo");
                let dx = (next.x - pt.x).abs();
                let dz = (next.z - pt.z).abs();
                assert!(
                    dx <= pt.half_width + next.half_width && dz <= pt.half_width + next.half_width,
                    "salto excesivo entre puntos ({},{}) -> ({},{})",
                    pt.x,
                    pt.z,
                    next.x,
                    next.z
                );
            }
        }
    }

    #[test]
    fn c_hoya_profunda_corta_por_tope_de_incision_y_reinicia() {
        // La hoya queda más de `MAX_INCISION` por debajo de la meseta (95): con `MAX_INCISION = 24`
        // bastaba una de 45; con 60 hace falta una más profunda (valor anterior: 45).
        const PIT: i32 = 95 - MAX_INCISION - 20;
        // Meseta alta que desciende sobre un cañón/hoya profundo > MAX_INCISION en el tramo medio.
        let size = 12usize;
        let cell = 32i32;
        let gp = GridParams { cell, size };
        let mut h = vec![0i32; size * size];
        for cz in 0..size {
            let off = (cz as i32 - 6).abs();
            for cx in 0..size {
                h[cz * size + cx] = if cx == 0 {
                    0
                } else {
                    80 + (cx as i32) * 4 + off * 4
                };
            }
        }
        let grid = HydroGrid::from_heights(h, gp, 5);
        let params = NetworkParams {
            grid: gp,
            threshold: 10,
            ..NetworkParams::default()
        };
        let half = (size as i32 * cell) / 2;
        // Introducimos una depresión localizada de 30 bloques en `x ≈ -96..-32` invisible para
        // la rejilla gruesa (que en ese centro queda fuera o por encima).
        let pit_net = RiverNetwork::bake_with_height_fn(
            grid,
            99,
            params,
            WorldKind::VerticalBiomes,
            1,
            &|x, _z| {
                if x < -half + cell {
                    0
                } else if x > -half + 2 * cell && x < -half + 4 * cell {
                    PIT
                } else {
                    95 + ((x + half) / cell) * 2
                }
            },
        );
        assert!(
            pit_net.stats().incision_cuts > 0,
            "la hoya profunda debió provocar cortes por incisión"
        );
        for pt in pit_net.live_points() {
            // Ningún punto vivo puede superar MAX_INCISION respecto a su eje local.
            let axis_h = if pt.x < -half + cell {
                0
            } else if pt.x > -half + 2 * cell && pt.x < -half + 4 * cell {
                PIT
            } else {
                95 + ((pt.x + half) / cell) * 2
            };
            assert!(
                axis_h - pt.water <= MAX_INCISION,
                "punto vivo supera MAX_INCISION: axis={axis_h}, water={}",
                pt.water
            );
        }
    }

    #[test]
    fn d_determinismo_1_vs_n_hilos_y_fuera_de_rejilla() {
        let gp = GridParams { cell: 64, size: 64 };
        let params = NetworkParams {
            grid: gp,
            threshold: RIVER_THRESHOLD,
            ..NetworkParams::default()
        };
        let n1 = RiverNetwork::bake_with_threads(WorldKind::VerticalBiomes, 20261027, params, 1);
        let n4 = RiverNetwork::bake_with_threads(WorldKind::VerticalBiomes, 20261027, params, 4);
        assert_eq!(n1.hash(), n4.hash());
        assert_eq!(n1.stats(), n4.stats());
        assert_eq!(n1.live_points(), n4.live_points());

        // Fuera de la rejilla y en mundos sin ríos siempre devuelve None.
        assert_eq!(n1.river_at(-100_000, 0), None);
        assert_eq!(n1.bank_at(-100_000, 0), None);
        assert_eq!(n1.river_at(i32::MIN, i32::MAX), None);
        let plain = RiverNetwork::bake(WorldKind::Plain, 20261027, params);
        assert_eq!(plain.stats().live_rivers, 0);
        assert_eq!(plain.river_at(0, 0), None);
        assert_eq!(plain.bank_at(0, 0), None);
    }

    #[test]
    fn e_indice_espacial_compacto_bordes_y_rangos_largos() {
        // Tamaño no múltiplo de `MACRO_DIM` (4) para ejercitar la tabla dispersa en los bordes.
        let size = 13usize;
        let cell = 16i32;
        let gp = GridParams { cell, size };
        let mut h = vec![0i32; size * size];
        for (cz, row) in h.chunks_mut(size).enumerate() {
            let off = (cz as i32 - 6).abs();
            for (cx, v) in row.iter_mut().enumerate() {
                *v = if cx == 0 {
                    0
                } else {
                    80 + (cx as i32) * 4 + off * 4
                };
            }
        }
        let grid = HydroGrid::from_heights(h, gp, 5);
        let params = NetworkParams {
            grid: gp,
            threshold: 2,
            bank_width: 8,
            ..NetworkParams::default()
        };
        let net = RiverNetwork::bake_with_height_fn(
            grid,
            77,
            params,
            WorldKind::VerticalBiomes,
            1,
            &|x, z| {
                let half = (size as i32 * cell) / 2;
                let off = ((z + half) / cell - 6).abs();
                let cx = (x + half) / cell;
                if cx <= 0 {
                    0
                } else {
                    80 + cx * 4 + off * 4
                }
            },
        );
        assert!(net.stats().live_points > 0);
        assert_eq!(net.memory_breakdown().total_bytes(), net.stats().byte_size);

        let all_pts: Vec<u32> = (0..net.points.len() as u32).collect();
        let bank_w = params.bank_width;
        let max_d_fp = i64::from(bank_w) * i64::from(FP_SCALE);
        let orig = net.grid().origin();
        let span = size as i32 * cell;
        for z in (orig[1] - 2..=orig[1] + span + 2).step_by(3) {
            for x in (orig[0] - 2..=orig[0] + span + 2).step_by(3) {
                let in_bounds = x >= net.world_min_x
                    && x <= net.world_max_x
                    && z >= net.world_min_z
                    && z <= net.world_max_z;
                let brute_river = if in_bounds {
                    net.river_at_in(&all_pts, false, x, z)
                } else {
                    None
                };
                assert_eq!(net.river_at(x, z), brute_river, "river_at({x},{z})");

                let brute_bank = if in_bounds {
                    let x_fp = i64::from(x) * i64::from(FP_SCALE);
                    let z_fp = i64::from(z) * i64::from(FP_SCALE);
                    let mut min_cap = None;
                    let mut adj_floor = None;
                    let mut in_channel = false;
                    for pt in &net.points {
                        let dx = x_fp - i64::from(pt.x_fp);
                        let dz = z_fp - i64::from(pt.z_fp);
                        let d2 = dx * dx + dz * dz;
                        let hw_fp = i64::from(pt.half_width) * i64::from(FP_SCALE);
                        if d2 <= hw_fp * hw_fp {
                            in_channel = true;
                            break;
                        }
                        accumulate_bank_point(
                            d2,
                            hw_fp,
                            pt.water,
                            bank_w,
                            max_d_fp,
                            &mut min_cap,
                            &mut adj_floor,
                        );
                    }
                    if in_channel {
                        None
                    } else {
                        finalize_bank_cap(min_cap, adj_floor)
                    }
                } else {
                    None
                };
                assert_eq!(net.bank_at(x, z), brute_bank, "bank_at({x},{z})");

                let expected_col = if let Some(s) = brute_river {
                    HydroColumn::Channel(s)
                } else {
                    match (brute_bank, net.levee_at(x, z)) {
                        (None, None) => HydroColumn::None,
                        (cap, levee) => HydroColumn::Bank { cap, levee },
                    }
                };
                assert_eq!(net.column_at(x, z), expected_col, "column_at({x},{z})");
            }
        }

        // Más de `RUN_MAX_LEN` (128) puntos consecutivos sobre la misma subcelda en la esquina borde.
        let synth_gp = GridParams { cell: 32, size: 13 };
        let synth_grid = HydroGrid::from_heights(vec![50; 13 * 13], synth_gp, 5);
        let synth_orig = synth_grid.origin();
        let px = synth_orig[0] + 12 * 32 + 10;
        let pz = synth_orig[1] + 12 * 32 + 10;
        let total_pts = (RUN_MAX_LEN as usize) * 2 + 44;
        let synth_pts: Vec<RiverPoint> = (0..total_pts)
            .map(|i| RiverPoint {
                x_fp: px * FP_SCALE,
                z_fp: pz * FP_SCALE,
                x: px,
                z: pz,
                half_width: 2,
                water: 40 + (i as i32 % 3),
                depth: 3,
                flow: 0,
                river: 1,
                is_outlet: i + 1 == total_pts,
                downstream: if i + 1 == total_pts {
                    None
                } else {
                    Some((i + 1) as u32)
                },
            })
            .collect();
        let idx = build_spatial_index(&synth_pts, &synth_grid, 8, 4);
        assert!(idx.packed_runs);
        assert_eq!(idx.cell_table.get(0, 0, 13), 0);
        let slot = idx.cell_table.get(12, 12, 13);
        assert!(slot > 0);
        let sx = (10 * idx.sub_div) / 32;
        let sz = (10 * idx.sub_div) / 32;
        let sub_idx = (slot as usize - 1) * (idx.sub_div * idx.sub_div) + sz * idx.sub_div + sx;
        let bucket = &idx.sub_points
            [idx.sub_offsets[sub_idx] as usize..idx.sub_offsets[sub_idx + 1] as usize];
        // 300 puntos seguidos deben partirse exactamente en 128 + 128 + 44 = 3 rangos.
        assert_eq!(bucket.len(), 3);
        let mut decoded = Vec::new();
        for_each_candidate(&synth_pts, bucket, idx.packed_runs, |pt_idx, _| {
            decoded.push(pt_idx);
            true
        });
        assert_eq!(decoded, (0..total_pts).collect::<Vec<_>>());

        // Red vacía (`CellTable::Empty`).
        let plain = RiverNetwork::bake(WorldKind::Plain, 20261027, params);
        assert_eq!(
            plain.memory_breakdown().total_bytes(),
            plain.stats().byte_size
        );
        assert_eq!(plain.column_at(0, 0), HydroColumn::None);
    }

    #[test]
    fn f_talud_bitramo_sube_1_a_1_en_ribera_y_empinado_en_pared() {
        // Ribera: 1:1 hasta `BANK_NEAR`; pared del cañón: `BANK_WALL_SLOPE` bloques por columna.
        for d in 0..=BANK_NEAR {
            assert_eq!(bank_ramp(d), d);
        }
        assert_eq!(bank_ramp(BANK_NEAR + 1), BANK_NEAR + BANK_WALL_SLOPE);
        // El extremo del talud cubre la incisión máxima sin ensanchar `BANK_WIDTH`.
        assert_eq!(bank_ramp(BANK_WIDTH), MAX_INCISION);
        for d in 1..=BANK_WIDTH {
            assert!(
                bank_ramp(d) > bank_ramp(d - 1),
                "no estrictamente creciente en {d}"
            );
        }
        // `bank_ramp_inv` es la inversa por la izquierda: el mayor `d` con `ramp(d) <= r`.
        for r in 0..=MAX_INCISION {
            let d = bank_ramp_inv(r);
            assert!(bank_ramp(d) <= r, "ramp({d}) > {r}");
            assert!(bank_ramp(d + 1) > r, "ramp({}) <= {r}", d + 1);
        }

        // `accumulate_bank_point` aplica el talud: un punto de cauce (`hw = 2`, `H = 100`) y una
        // columna a `d` columnas del borde dan `cap = H + 1 + bank_ramp(d)`.
        let hw = 2;
        let hw_fp = i64::from(hw * FP_SCALE);
        let max_d_fp = i64::from(BANK_WIDTH * FP_SCALE);
        for d in [2, 5, BANK_NEAR, BANK_NEAR + 1, 18, BANK_WIDTH] {
            let dist_fp = i64::from((hw + d) * FP_SCALE);
            let (mut cap, mut floor) = (None, None);
            accumulate_bank_point(
                dist_fp * dist_fp,
                hw_fp,
                100,
                BANK_WIDTH,
                max_d_fp,
                &mut cap,
                &mut floor,
            );
            assert_eq!(
                finalize_bank_cap(cap, floor),
                Some(100 + 1 + bank_ramp(d)),
                "cap incorrecto a d = {d}"
            );
        }
        // Fuera de `BANK_WIDTH` no hay talud.
        let far = i64::from((hw + BANK_WIDTH + 2) * FP_SCALE);
        let (mut cap, mut floor) = (None, None);
        accumulate_bank_point(
            far * far,
            hw_fp,
            100,
            BANK_WIDTH,
            max_d_fp,
            &mut cap,
            &mut floor,
        );
        assert_eq!(finalize_bank_cap(cap, floor), None);
    }

    #[test]
    fn g_breaches_lake_unificado_en_biomes_un_rio_mas_alto_no_corta() {
        let lake = 120;
        let fb = FREEBOARD;
        // `VerticalBiomes` (`scenic_lake = false`): un río más alto que la lámina entra al lago.
        for hu in [lake + 30, lake + 1, lake, lake - fb] {
            assert!(
                !breaches_lake(true, false, hu, lake, fb),
                "Biomes cortó un río con hu = {hu} sobre la lámina {lake}"
            );
        }
        // Hasta la tolerancia (más el resguardo) no corta; un bloque más abajo, sí.
        assert!(!breaches_lake(
            true,
            false,
            lake - fb - LAKE_ENTRY_TOLERANCE,
            lake,
            fb
        ));
        assert!(breaches_lake(
            true,
            false,
            lake - fb - LAKE_ENTRY_TOLERANCE - 1,
            lake,
            fb
        ));
        // `VerticalScenic` (`scenic_lake = true`): la misma regla, sin resguardo.
        assert!(!breaches_lake(true, true, lake + 5, lake, fb));
        assert!(!breaches_lake(
            true,
            true,
            lake - LAKE_ENTRY_TOLERANCE,
            lake,
            fb
        ));
        assert!(breaches_lake(
            true,
            true,
            lake - LAKE_ENTRY_TOLERANCE - 1,
            lake,
            fb
        ));
        // Sin lago en la sección nunca corta, por baja que sea la cota.
        assert!(!breaches_lake(false, false, i32::MIN / 2, lake, fb));
        assert!(!breaches_lake(false, true, i32::MIN / 2, lake, fb));
    }

    #[test]
    fn h_hoya_entre_24_y_60_bloques_ya_no_corta_el_rio() {
        // Meseta que desciende al mar con una hoya localizada de ~40 bloques bajo la meseta:
        // con el tope antiguo (24) el río se cortaba; con el nuevo (60) sigue vivo y monótono.
        let size = 12usize;
        let cell = 32i32;
        let gp = GridParams { cell, size };
        let mut h = vec![0i32; size * size];
        for cz in 0..size {
            let off = (cz as i32 - 6).abs();
            for cx in 0..size {
                h[cz * size + cx] = if cx == 0 {
                    0
                } else {
                    80 + (cx as i32) * 4 + off * 4
                };
            }
        }
        let half = (size as i32 * cell) / 2;
        let dem = |x: i32, _z: i32| -> i32 {
            if x < -half + cell {
                0
            } else if x > -half + 2 * cell && x < -half + 4 * cell {
                55
            } else {
                95 + ((x + half) / cell) * 2
            }
        };
        let bake = |max_incision: i32| {
            let grid = HydroGrid::from_heights(h.clone(), gp, 5);
            let params = NetworkParams {
                grid: gp,
                threshold: 10,
                max_incision,
                ..NetworkParams::default()
            };
            RiverNetwork::bake_with_height_fn(grid, 99, params, WorldKind::VerticalBiomes, 1, &dem)
        };
        let old = bake(24);
        let new = bake(MAX_INCISION);
        assert!(old.stats().incision_cuts > 0, "con 24 la hoya debió cortar");
        assert!(
            new.stats().live_length > old.stats().live_length,
            "con {MAX_INCISION} debe vivir más río: {} vs {}",
            new.stats().live_length,
            old.stats().live_length
        );
        let pts = new.live_points();
        for (idx, pt) in pts.iter().enumerate() {
            assert!(dem(pt.x, pt.z) - pt.water <= MAX_INCISION);
            if let Some(down) = new.downstream_point(idx) {
                assert!(pt.water >= pts[down].water, "H subió aguas abajo en {idx}");
            }
        }
    }
}
