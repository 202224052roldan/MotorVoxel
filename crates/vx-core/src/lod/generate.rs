//! Generación directa de macro-secciones ×2 y ×4 para `VerticalBiomes` y `VerticalScenic`.
//!
//! Evalúa el terreno una sola vez por celda gruesa (rejilla `36×36` con margen de 2 macro-celdas
//! para garantizar continuidad entre macro-columnas vecinas) reutilizando las funciones puras de
//! `gen::scenic::biomes`:
//!
//! * **Exacto / compartido:** relieve natural, clima entero, modificador de relieve por bioma,
//!   cuencas lacustres, regiones de Paisaje (terrazas, agujas, farallones, arcos marinos, lagos y
//!   pilares flotantes), estratos, bandas de badlands/alta montaña, materiales de superficie y
//!   campos de cuevas 3D (`S_CAVE` y `S_BIGCAVE` con el mismo jitter por columna).
//! * **Simplificaciones explícitas (documentadas para PR 3):**
//!   1. **Relajación de pendiente:** 1 pasada sobre la rejilla macro (en ×1 son 5 pasadas de paso 1)
//!      con límite proporcional al paso, suficiente para suavizar laderas sin contaminar el borde.
//!   2. **Transiciones de bioma:** se evalúa `base_surface` sin `transition_field` de 6 bloques.
//!   3. **Decoración de cuevas:** se omiten estalactitas/estalagmitas de 1 bloque (desaparecen
//!      bajo mayoría ≥ 50 %).
//!   4. **Árboles:** se reutiliza la rejilla de anclas de `5×5` y las funciones puras de densidad
//!      y especie (`plantable`, `tree_density`, `species_for`, `regions::species`), pero en lugar
//!      de construir `TreeBlueprint` y piezas finas F6 se estampan copas aproximadas como cajas de
//!      hojas en celdas de aire (omitiendo cactus, árboles muertos y especies demasiado finas en
//!      ×4).

use crate::gen::biome::{self, BiomeId, ScenicBiome};
use crate::gen::hydro::{HydroColumn, HydroLayer, RiverSample};
use crate::gen::scenic::biomes::trees::Species;
use crate::gen::scenic::biomes::{
    alpine_band, altitude_factor, badlands_band, base_surface, grass_of, is_gentle, karst_at,
    neighbor_surface_biome, plantable, pre_relax_column, regions, scenic_column_raw, shore_rim,
    slope_factor, species_for, surface_noise, terrain_lake, tree_density, CaveField, SurfaceSite,
    BIG_CAVE_THRESHOLD, CAVE_THRESHOLD, RELAX_SOFT_SLOPE, RELAX_STEP, ROOF_LAYERS, S_ALPINE_STRATA,
    S_BIGCAVE, S_CAVE, S_CAVE_JITTER, S_TREE,
};
use crate::gen::scenic::{cells, jitter, rnd, BASIN_CELL, BASIN_REACH};
use crate::gen::strata::{strata_for, StrataTable};
use crate::gen::vertical::{BEDROCK_LAYERS, MAX_TERRAIN, MAX_Y, MIN_TERRAIN, MIN_Y, SEA_LEVEL};
use crate::gen::{fbm2, hash2, WorldKind};
use crate::{
    BlockId, Section, AIR, DIRT, ICE, LEAVES, LEAVES_ACACIA, LEAVES_BIRCH, LEAVES_JUNGLE,
    LEAVES_PALM, LEAVES_PINE, LEAVES_SWAMP, ROCK, SEC, SEC_VOLUME, STONE, WATER, WOOD_JUNGLE,
};

use super::{MacroKey, MacroLevel, MacroSection};

/// Margen de 2 macro-celdas alrededor del núcleo `32×32`: permite 1 pasada de `shore_rim`,
/// 1 pasada de relajación y cálculo de pendiente/árboles sin costuras entre macro-columnas.
const MACRO_BORDER: i32 = 2;
const MACRO_SPAN: usize = SEC + 2 * MACRO_BORDER as usize;
const STRIDE: usize = SEC * SEC;
const TREE_CELL: i32 = 5;

#[derive(Clone, Copy)]
struct MacroColumn {
    ground: i32,
    water: i32,
    top: BlockId,
    soil: BlockId,
    soil_depth: i32,
    biome: BiomeId,
    scenic: Option<ScenicBiome>,
    arch: bool,
    muted: bool,
    streak: bool,
    float_lo: i32,
    float_hi: i32,
    karst: bool,
    frozen: bool,
    drop: i16,
    warp: i8,
    /// La capa de hidrografía talló un cauce en esta macro-celda (agua del río).
    river: bool,
    /// Caballón protector junto al cauce (sin agua propia): bloquea cuevas y arcos.
    levee: bool,
}

impl Default for MacroColumn {
    fn default() -> Self {
        Self {
            ground: 0,
            water: 0,
            top: AIR,
            soil: AIR,
            soil_depth: 0,
            biome: BiomeId::Meadow,
            scenic: None,
            arch: false,
            muted: false,
            streak: false,
            float_lo: 1,
            float_hi: 0,
            karst: false,
            frozen: false,
            drop: 0,
            warp: 0,
            river: false,
            levee: false,
        }
    }
}

/// Tronco simplificado para árboles de selva (2×2 bloques) a paso ×2.
#[derive(Clone, Copy)]
struct MacroTrunk {
    x: u8,
    z: u8,
    y_lo: i32,
    y_hi: i32,
    mat: BlockId,
}

/// Copa de árbol simplificada en coordenadas locales de macro-columna (`0..32` en XZ) y altura
/// global en bloques (`y_lo..=y_hi`).
#[derive(Clone, Copy)]
struct MacroCanopy {
    x0: u8,
    x1: u8,
    z0: u8,
    z1: u8,
    y_lo: i32,
    y_hi: i32,
    mat: BlockId,
    trunk: Option<MacroTrunk>,
}

impl MacroCanopy {
    #[inline]
    fn min_y(&self) -> i32 {
        self.trunk
            .map_or(self.y_lo, |trunk| trunk.y_lo.min(self.y_lo))
    }
}

/// Plan 2D de una macro-columna (`32×32` macro-celdas en XZ): calcula el relieve, los biomas,
/// los pilares flotantes y las copas simplificadas una sola vez para todas las bandas `my`.
pub struct MacroColumnPlan {
    level: MacroLevel,
    mx: i32,
    mz: i32,
    ox: i32,
    oz: i32,
    cols: Vec<MacroColumn>,
    /// Estratos por altura (tabla compartida de `gen::strata` con el ×1 y el horizonte).
    strata: StrataTable,
    canopies: Vec<MacroCanopy>,
    max_ground: i32,
    water_min: i32,
    rock_water_top: i32,
    min_float_lo: i32,
    max_float_hi: i32,
    max_tree_hi: i32,
    karst_any: bool,
    seed: u32,
}

impl MacroColumnPlan {
    /// Nivel del último bloque de agua natural en la columna local del núcleo.
    pub fn water_level(&self, x: usize, z: usize) -> i32 {
        let border = MACRO_BORDER as usize;
        self.cols[(z + border) * MACRO_SPAN + x + border].water
    }

    /// Construye el plan directo de una macro-columna para `VerticalBiomes` o `VerticalScenic`.
    ///
    /// Devuelve `None` para otros `WorldKind` (clásicos, `Scenic`, `Vertical`).
    pub fn build(kind: WorldKind, mx: i32, mz: i32, level: MacroLevel, seed: u32) -> Option<Self> {
        Self::build_with(kind, mx, mz, level, seed, None)
    }

    /// Como [`MacroColumnPlan::build`], pero aplica además la capa de hidrografía `hydro`
    /// (ríos de `--rivers`): el mismo paso 2-ter que el ×1 (`biomes.rs`), sobre la rejilla gruesa.
    ///
    /// Con `hydro = None` el resultado es **bit a bit idéntico** al de `build`.
    ///
    /// * **×2:** basta la consulta en el centro de la macro-celda (un cauce de 5 bloques ocupa
    ///   2-3 celdas).
    /// * **×4:** si el centro no es cauce pero sí talud (`Bank`), se muestrean los 4 subcentros de
    ///   la celda y se toma el cauce de menor `water` (empate: menor índice de río); así un río de
    ///   5 bloques cuyo eje cae entre dos centros no se punteaa. En el resto del mundo (sin río)
    ///   el coste es una sola consulta por celda.
    pub fn build_with(
        kind: WorldKind,
        mx: i32,
        mz: i32,
        level: MacroLevel,
        seed: u32,
        hydro: Option<&dyn HydroLayer>,
    ) -> Option<Self> {
        if !kind.is_biomes() {
            return None;
        }
        let scenic = kind == WorldKind::VerticalScenic;
        let step = level.step_i32();
        let span = level.world_span();
        let ox = mx * span;
        let oz = mz * span;
        let ax0 = ox - MACRO_BORDER * step;
        let az0 = oz - MACRO_BORDER * step;
        let ax1 = ox + span + MACRO_BORDER * step;
        let az1 = oz + span + MACRO_BORDER * step;

        // 1) Cuencas lacustres en el área de la macro-columna.
        let mut lakes = Vec::new();
        cells(
            ax0 - BASIN_REACH,
            ax1 + BASIN_REACH,
            az0 - BASIN_REACH,
            az1 + BASIN_REACH,
            BASIN_CELL,
            |cx, cz| lakes.extend(terrain_lake(cx, cz, seed, hydro)),
        );

        // 2) Muestreo directo en el centro de cada macro-celda (36×36 = 1 296 puntos).
        let mut grounds = vec![0i32; MACRO_SPAN * MACRO_SPAN];
        let mut waters = vec![0i32; MACRO_SPAN * MACRO_SPAN];
        let mut biomes_grid = vec![BiomeId::Meadow; MACRO_SPAN * MACRO_SPAN];
        let mut cols = vec![MacroColumn::default(); MACRO_SPAN * MACRO_SPAN];
        let half = step / 2;
        for j in 0..MACRO_SPAN {
            let z = az0 + j as i32 * step + half;
            for i in 0..MACRO_SPAN {
                let x = ax0 + i as i32 * step + half;
                let k = j * MACRO_SPAN + i;
                let (ground, water_level, biome) = if scenic {
                    let col = scenic_column_raw(x, z, seed, &lakes);
                    cols[k].scenic = col.scenic;
                    cols[k].arch = col.features.arch;
                    cols[k].muted = col.features.needle;
                    cols[k].streak = col.features.streak;
                    if let Some([lo, hi]) = col.features.floating {
                        cols[k].float_lo = lo;
                        cols[k].float_hi = hi;
                    }
                    (col.ground, col.water, col.biome)
                } else {
                    let (g, w, _, b) = pre_relax_column(x, z, seed, &lakes);
                    (g, w, b)
                };
                grounds[k] = ground;
                waters[k] = water_level;
                biomes_grid[k] = biome;
            }
        }

        // 2-pre) Ribera de lagos de Paisaje sobre la cuadrícula macro.
        let mut shores = vec![0i32; MACRO_SPAN * MACRO_SPAN];
        if scenic {
            for j in 1..MACRO_SPAN - 1 {
                for i in 1..MACRO_SPAN - 1 {
                    let k = j * MACRO_SPAN + i;
                    let neighbors = [k - 1, k + 1, k - MACRO_SPAN, k + MACRO_SPAN]
                        .map(|n| (grounds[n], waters[n]));
                    shores[k] = shore_rim(waters[k], neighbors);
                }
            }
            for (ground, &rim) in grounds.iter_mut().zip(&shores) {
                *ground = (*ground).max(rim.min(MAX_TERRAIN));
            }
        }

        // 2-bis) Una pasada de relajación en biomas suaves (mantiene continuidad exacta en el
        // núcleo 2..34 con el margen de 2 macro-celdas).
        let relax_step = RELAX_STEP * step;
        let soft_slope = RELAX_SOFT_SLOPE * step;
        let snapshot = grounds.clone();
        for j in 1..MACRO_SPAN - 1 {
            for i in 1..MACRO_SPAN - 1 {
                let k = j * MACRO_SPAN + i;
                if cols[k].scenic.is_some() || shores[k] > 0 {
                    continue;
                }
                if !is_gentle(biomes_grid[k]) && local_relief(&snapshot, i, j).0 > soft_slope {
                    continue;
                }
                let avg = (snapshot[k - 1]
                    + snapshot[k + 1]
                    + snapshot[k - MACRO_SPAN]
                    + snapshot[k + MACRO_SPAN])
                    / 4;
                grounds[k] = grounds[k].clamp(
                    (avg - relax_step).max(MIN_TERRAIN),
                    (avg + relax_step).min(MAX_TERRAIN),
                );
            }
        }

        // 2-ter) Hidrografía: el cauce se talla sobre el relieve ya relajado y antes de los
        // materiales (misma decisión que `biomes.rs`, ver allí el porqué). El fondo nunca sube
        // el terreno, el agua queda al menos un bloque sobre el fondo y las orillas de lagos
        // contiguos se restituyen salvo en el propio cauce.
        if let Some(hydro) = hydro {
            let mut rivers = vec![false; MACRO_SPAN * MACRO_SPAN];
            let mut levees = vec![false; MACRO_SPAN * MACRO_SPAN];
            for j in 0..MACRO_SPAN {
                let z = az0 + j as i32 * step + half;
                for i in 0..MACRO_SPAN {
                    let x = ax0 + i as i32 * step + half;
                    let k = j * MACRO_SPAN + i;
                    let mut column = hydro.column_at(x, z);
                    if step == 4 && matches!(column, HydroColumn::Bank { .. }) {
                        if let Some(sample) = best_subcenter_river(hydro, x, z) {
                            column = HydroColumn::Channel(sample);
                        }
                    }
                    match column {
                        HydroColumn::None => {}
                        HydroColumn::Channel(sample) => {
                            let bed = sample
                                .bed
                                .clamp(MIN_TERRAIN, MAX_TERRAIN - 1)
                                .min(grounds[k]);
                            let water = sample.water.clamp(bed + 1, MAX_TERRAIN).max(waters[k]);
                            if scenic || bed < grounds[k] || water > waters[k] {
                                grounds[k] = bed;
                                waters[k] = water;
                                rivers[k] = true;
                            }
                        }
                        HydroColumn::Bank { cap, levee } => {
                            if let Some(bank_cap) = cap {
                                grounds[k] =
                                    grounds[k].min(bank_cap.clamp(MIN_TERRAIN, MAX_TERRAIN));
                            }
                            if let Some(levee_min) = levee {
                                let submerged = grounds[k] < waters[k] && waters[k] >= levee_min;
                                if !submerged {
                                    grounds[k] =
                                        grounds[k].max(levee_min.clamp(MIN_TERRAIN, MAX_TERRAIN));
                                }
                                levees[k] = true;
                            }
                        }
                    }
                }
            }
            for k in 0..MACRO_SPAN * MACRO_SPAN {
                if shores[k] > 0 && !rivers[k] {
                    grounds[k] = grounds[k].max(shores[k].min(MAX_TERRAIN));
                }
                cols[k].river = rivers[k];
                cols[k].levee = levees[k];
            }
        }

        // 3) Materiales de superficie (reutilizando `base_surface` con pendiente escalada al paso).
        for j in 1..MACRO_SPAN - 1 {
            let z = az0 + j as i32 * step + half;
            for i in 1..MACRO_SPAN - 1 {
                let x = ax0 + i as i32 * step + half;
                let k = j * MACRO_SPAN + i;
                let g = grounds[k];
                let water = waters[k];
                let (raw_slope, drop) = local_relief(&grounds, i, j);
                let slope = raw_slope / step;
                let biome = biomes_grid[k];
                let warp = if biome == BiomeId::Alpine {
                    ((fbm2(x as f32 * 0.03, z as f32 * 0.03, seed ^ S_ALPINE_STRATA, 2) - 0.5)
                        * 14.0) as i8
                } else {
                    0
                };
                let noise = surface_noise(seed, x, z);
                let site = SurfaceSite {
                    biome,
                    scenic: cols[k].scenic,
                    g,
                    water,
                    slope,
                    seed,
                    x,
                    z,
                };
                let (top, soil, soil_depth) = base_surface(&noise, &site);
                let frozen = matches!(biome, BiomeId::Tundra | BiomeId::Alpine)
                    || (biome == BiomeId::Taiga && g >= biome::SNOW_LINE - 20);
                cols[k] = MacroColumn {
                    ground: g,
                    water,
                    top,
                    soil,
                    soil_depth,
                    biome,
                    karst: karst_at(x, z, seed),
                    frozen,
                    drop: drop.clamp(0, i16::MAX as i32) as i16,
                    warp,
                    ..cols[k]
                };
            }
        }

        // 4) Copas simplificadas de árboles: mismas anclas 5×5, densidad y especie que ×1, pero
        // estampadas como bloques de hojas aproximados sin construir `TreeBlueprint`.
        let mut canopies = Vec::new();
        let mut max_tree_hi = i32::MIN;
        let tree_margin = step;
        cells(
            ox - tree_margin,
            ox + span + tree_margin,
            oz - tree_margin,
            oz + span + tree_margin,
            TREE_CELL,
            |cx, cz| {
                let h = hash2(cx, cz, seed ^ S_TREE);
                let (px, pz) = jitter(cx, cz, TREE_CELL, h);
                let (tx, tz) = (px as i32, pz as i32);
                let local_mx = (tx - ox).div_euclid(step);
                let local_mz = (tz - oz).div_euclid(step);
                let gi = local_mx + MACRO_BORDER;
                let gj = local_mz + MACRO_BORDER;
                if gi < 1 || gj < 1 || gi >= MACRO_SPAN as i32 - 1 || gj >= MACRO_SPAN as i32 - 1 {
                    return;
                }
                let k = gj as usize * MACRO_SPAN + gi as usize;
                let c = cols[k];
                if c.ground < c.water || !plantable(c.top) {
                    return;
                }
                let (raw_slope, _) = local_relief(&grounds, gi as usize, gj as usize);
                let slope = raw_slope / step;
                let attenuation = altitude_factor(c.ground) * slope_factor(slope);
                let density = c
                    .scenic
                    .map_or_else(|| tree_density(c.biome, c.ground), regions::tree_density)
                    * attenuation;
                if density <= 0.0 {
                    return;
                }
                let mut species_biome = c.biome;
                let mut mixed = density;
                let neighbor = c
                    .scenic
                    .is_none()
                    .then(|| neighbor_surface_biome(c.biome, seed, tx, tz, c.ground))
                    .flatten();
                if let Some(other) = neighbor {
                    let other_density = tree_density(other, c.ground) * attenuation;
                    let fraction = 0.35;
                    mixed = density * (1.0 - fraction) + other_density * fraction;
                    if rnd(h, 11) < fraction {
                        species_biome = other;
                    }
                }
                if mixed <= 0.0 || rnd(h, 3) > mixed {
                    return;
                }
                let Some(species) = c.scenic.map_or_else(
                    || species_for(species_biome, c.ground, h),
                    |s| Some(regions::species(s)),
                ) else {
                    return;
                };
                if let Some(canopy) =
                    approx_canopy(species, h, c.ground + 1, local_mx, local_mz, level)
                {
                    max_tree_hi = max_tree_hi.max(canopy.y_hi);
                    canopies.push(canopy);
                }
            },
        );

        // 5) Estratos globales compartidos con ×1 y cotas del núcleo 32×32.
        let strata = strata_for(kind, seed).expect("mundo vertical");
        let mut max_ground = i32::MIN;
        let mut water_min = i32::MAX;
        let mut rock_water_top = i32::MIN;
        let mut min_float_lo = i32::MAX;
        let mut max_float_hi = i32::MIN;
        let mut karst_any = false;
        let b = MACRO_BORDER as usize;
        for j in b..b + SEC {
            for i in b..b + SEC {
                let c = &cols[j * MACRO_SPAN + i];
                max_ground = max_ground.max(c.ground);
                water_min = water_min.min(c.water);
                rock_water_top = rock_water_top.max(c.ground).max(c.water);
                karst_any |= c.karst;
                if c.float_lo <= c.float_hi {
                    min_float_lo = min_float_lo.min(c.float_lo.max(c.water + 1));
                    max_float_hi = max_float_hi.max(c.float_hi);
                }
            }
        }

        Some(Self {
            level,
            mx,
            mz,
            ox,
            oz,
            cols,
            strata,
            canopies,
            max_ground,
            water_min,
            rock_water_top,
            min_float_lo,
            max_float_hi,
            max_tree_hi,
            karst_any,
            seed,
        })
    }

    #[inline]
    fn row_material(&self, y: i32) -> BlockId {
        if y < 0 {
            if y < -128 {
                ROCK
            } else {
                STONE
            }
        } else {
            self.strata.band(y)
        }
    }

    #[inline]
    fn rock_at(&self, c: &MacroColumn, y: i32) -> BlockId {
        if c.muted {
            return if c.streak { ROCK } else { STONE };
        }
        if (c.biome == BiomeId::Badlands || c.scenic == Some(ScenicBiome::TerracedPlateaus))
            && y >= 300
        {
            return badlands_band(y, self.seed);
        }
        self.row_material(y)
    }

    /// Genera directamente la macro-sección `(mx, my, mz)` del plan.
    pub fn macro_section(&self, my: i32) -> MacroSection {
        let key = MacroKey::new(self.level, [self.mx, my, self.mz]);
        let step = self.level.step_i32();
        let span = self.level.world_span();
        let half = step / 2;
        let oy = my * span;
        let y_hi_sec = oy + span - 1;
        let bedrock_top = MIN_Y + BEDROCK_LAYERS - 1;

        if oy > MAX_Y || y_hi_sec < MIN_Y {
            return MacroSection::uniform(key, AIR);
        }
        let max_content = self
            .rock_water_top
            .max(self.max_float_hi)
            .max(self.max_tree_hi);
        if oy > max_content {
            return MacroSection::uniform(key, AIR);
        }
        let float_here = self.min_float_lo <= self.max_float_hi
            && self.min_float_lo <= y_hi_sec
            && self.max_float_hi >= oy;
        let tree_here = self
            .canopies
            .iter()
            .any(|t| t.min_y() <= y_hi_sec && t.y_hi >= oy);
        if oy > self.max_ground && y_hi_sec < self.water_min && !float_here && !tree_here {
            return MacroSection::uniform(key, WATER);
        }
        if y_hi_sec < 0 && oy > bedrock_top && !self.karst_any {
            return MacroSection::uniform(key, STONE);
        }

        let mut rows = [STONE; SEC];
        for (ly, cell) in rows.iter_mut().enumerate() {
            *cell = self.row_material(oy + ly as i32 * step + half);
        }
        let mut raw = vec![AIR; SEC_VOLUME];
        for (plane, &mat) in raw.chunks_exact_mut(STRIDE).zip(rows.iter()) {
            plane.fill(mat);
        }
        // Fondo no minable en `y = -256..-255`.
        if oy <= bedrock_top {
            for ly in 0..SEC {
                let y0 = oy + ly as i32 * step;
                if y0 <= bedrock_top {
                    raw[ly * STRIDE..(ly + 1) * STRIDE].fill(ROCK);
                }
            }
        }

        let b = MACRO_BORDER as usize;
        for lz in 0..SEC {
            let cz = self.oz + lz as i32 * step + half;
            for lx in 0..SEC {
                let cx = self.ox + lx as i32 * step + half;
                let c = &self.cols[(lz + b) * MACRO_SPAN + lx + b];
                let base = lz * SEC + lx;
                // Mayor índice `ly` cuyo solape vertical con `..=c.ground` es ≥ 50 % del paso.
                let solid_top_world = c.ground - (half - 1);
                let mut top_solid_ly = (solid_top_world - oy).div_euclid(step);
                // Cauce: la celda de la lámina de agua se fuerza a agua y el fondo sólido nunca
                // la tapa (en ×4 un río somero ocupa menos de media celda y se perdería).
                let river_water_ly = c.river.then(|| (c.water - oy).div_euclid(step));
                if let Some(w) = river_water_ly {
                    top_solid_ly = top_solid_ly.min(w - 1);
                }
                let terraced =
                    c.biome == BiomeId::Badlands || c.scenic == Some(ScenicBiome::TerracedPlateaus);
                let own_rock = c.muted || (terraced && (c.ground - c.soil_depth) >= 300);

                for (ly, &row) in rows.iter().enumerate() {
                    let y0 = oy + ly as i32 * step;
                    let y1 = y0 + step - 1;
                    let y_mid = y0 + half;
                    let at = base + ly * STRIDE;

                    if y0 > MAX_Y {
                        raw[at] = AIR;
                        continue;
                    }
                    let ly_i32 = ly as i32;
                    if ly_i32 <= top_solid_ly {
                        if y0 <= bedrock_top {
                            raw[at] = ROCK;
                        } else if ly_i32 == top_solid_ly {
                            raw[at] = if c.top != AIR {
                                c.top
                            } else if own_rock {
                                self.rock_at(c, c.ground)
                            } else {
                                row
                            };
                        } else if c.top != AIR
                            && c.soil_depth > 0
                            && y_mid > c.ground - c.soil_depth
                        {
                            raw[at] = c.soil;
                        } else if own_rock {
                            raw[at] = self.rock_at(c, y_mid);
                        }
                        // Bandas de alta montaña en cara expuesta.
                        if c.warp != 0
                            && c.drop > 0
                            && ly_i32 < top_solid_ly
                            && y_mid >= c.ground - i32::from(c.drop)
                            && y0 > bedrock_top
                        {
                            raw[at] = alpine_band(y_mid + i32::from(c.warp), self.seed);
                        }
                    } else if c.water > c.ground
                        && ((c.water.min(y1) - y0 + 1) * 2 >= step
                            || river_water_ly == Some(ly_i32))
                    {
                        raw[at] = if c.frozen && step == 2 && c.water >= y0 && c.water <= y1 {
                            ICE
                        } else {
                            WATER
                        };
                    } else {
                        raw[at] = AIR;
                    }

                    // Arcos marinos en `ArchCoast`.
                    if c.arch
                        && !c.river
                        && !c.levee
                        && y_mid >= SEA_LEVEL - 3
                        && y_mid <= (SEA_LEVEL + 12).min(c.ground - 3)
                        && regions::marine_arch(cx, y_mid, cz, self.seed)
                    {
                        raw[at] = if y_mid <= c.water { WATER } else { AIR };
                    }
                }

                // Pilar flotante por encima del agua (solape vertical ≥ 50 % del paso).
                if c.float_lo <= c.float_hi {
                    let eff_lo = c.float_lo.max(c.water + 1);
                    let eff_hi = c.float_hi;
                    if eff_lo <= eff_hi && eff_lo <= y_hi_sec && eff_hi >= oy {
                        let top_float_ly = ((eff_hi - (half - 1)) - oy).div_euclid(step);
                        for ly in 0..SEC {
                            let y0 = oy + ly as i32 * step;
                            let y1 = y0 + step - 1;
                            if y0 > MAX_Y {
                                break;
                            }
                            let ov = eff_hi.min(y1) - eff_lo.max(y0) + 1;
                            if ov * 2 >= step {
                                let y_mid = y0 + half;
                                raw[base + ly * STRIDE] = if ly as i32 == top_float_ly {
                                    grass_of(c.biome)
                                } else if y_mid >= eff_hi - 2 {
                                    DIRT
                                } else {
                                    self.rock_at(c, y_mid)
                                };
                            }
                        }
                    }
                }
            }
        }

        self.carve_caves(oy, y_hi_sec, bedrock_top, &mut raw);
        if tree_here {
            self.stamp_canopies(oy, y_hi_sec, &mut raw);
        }
        MacroSection::new(key, Section::from_raw(&raw))
    }

    /// Talla cuevas 3D directamente en la rejilla gruesa compartiendo `CaveField::build_span`.
    fn carve_caves(&self, oy: i32, y_hi_sec: i32, bedrock_top: i32, raw: &mut [BlockId]) {
        if !self.karst_any
            || y_hi_sec < MIN_Y + BEDROCK_LAYERS
            || oy > self.max_ground - ROOF_LAYERS
        {
            return;
        }
        let step = self.level.step_i32();
        let half = step / 2;
        let span = self.level.world_span();
        let field = (y_hi_sec >= biome::DEEP_TOP)
            .then(|| CaveField::build_span(self.ox, oy, self.oz, span, self.seed, S_CAVE, 8));
        let big = (oy < biome::DEEP_TOP)
            .then(|| CaveField::build_span(self.ox, oy, self.oz, span, self.seed, S_BIGCAVE, 16));
        let field_axes: Vec<(usize, f32)> = match field.as_ref() {
            Some(f) => (0..SEC)
                .map(|i| f.axis(i * step as usize + half as usize))
                .collect(),
            None => Vec::new(),
        };
        let big_axes: Vec<(usize, f32)> = match big.as_ref() {
            Some(f) => (0..SEC)
                .map(|i| f.axis(i * step as usize + half as usize))
                .collect(),
            None => Vec::new(),
        };
        let b = MACRO_BORDER as usize;
        for lz in 0..SEC {
            let cz = self.oz + lz as i32 * step + half;
            let fz = field_axes.get(lz).copied().unwrap_or((0, 0.0));
            let bz = big_axes.get(lz).copied().unwrap_or((0, 0.0));
            for lx in 0..SEC {
                let c = &self.cols[(lz + b) * MACRO_SPAN + lx + b];
                if !c.karst || c.river || c.levee {
                    continue;
                }
                let carve_top = (c.ground - ROOF_LAYERS).min(y_hi_sec);
                if oy > carve_top {
                    continue;
                }
                let cx = self.ox + lx as i32 * step + half;
                let jitter = (rnd(hash2(cx, cz, self.seed ^ S_CAVE_JITTER), 1) - 0.5) * 0.06;
                let fx = field_axes.get(lx).copied().unwrap_or((0, 0.0));
                let bx = big_axes.get(lx).copied().unwrap_or((0, 0.0));
                let base = lz * SEC + lx;
                for ly in 0..SEC {
                    let y_mid = oy + ly as i32 * step + half;
                    if y_mid > carve_top || y_mid <= bedrock_top {
                        continue;
                    }
                    let is_deep = y_mid < biome::DEEP_TOP;
                    let (value, threshold) = if is_deep {
                        let Some(big) = big.as_ref() else {
                            continue;
                        };
                        (
                            big.sample_axes(bx, big_axes[ly], bz),
                            BIG_CAVE_THRESHOLD + jitter,
                        )
                    } else {
                        let Some(field) = field.as_ref() else {
                            continue;
                        };
                        (
                            field.sample_axes(fx, field_axes[ly], fz),
                            CAVE_THRESHOLD + jitter,
                        )
                    };
                    if value <= threshold {
                        continue;
                    }
                    let at = base + ly * STRIDE;
                    let cur = raw[at];
                    if cur != AIR && cur != WATER {
                        raw[at] = AIR;
                    }
                }
            }
        }
    }

    fn stamp_canopies(&self, oy: i32, y_hi_sec: i32, raw: &mut [BlockId]) {
        let step = self.level.step_i32();
        for canopy in &self.canopies {
            if canopy.y_hi < oy || canopy.min_y() > y_hi_sec {
                continue;
            }
            if let Some(trunk) = canopy
                .trunk
                .filter(|t| t.y_lo <= t.y_hi && t.y_hi >= oy && t.y_lo <= y_hi_sec)
            {
                let ly0 = (trunk.y_lo - oy).max(0).div_euclid(step) as usize;
                let ly1 = (trunk.y_hi.min(y_hi_sec) - oy)
                    .div_euclid(step)
                    .min(SEC as i32 - 1);
                if ly1 >= ly0 as i32 {
                    for ly in ly0..=ly1 as usize {
                        let at = ly * STRIDE + usize::from(trunk.z) * SEC + usize::from(trunk.x);
                        if raw[at] == AIR {
                            raw[at] = trunk.mat;
                        }
                    }
                }
            }
            if canopy.y_lo > canopy.y_hi || canopy.y_hi < oy || canopy.y_lo > y_hi_sec {
                continue;
            }
            let ly0 = (canopy.y_lo - oy).max(0).div_euclid(step) as usize;
            let ly1 = (canopy.y_hi.min(y_hi_sec) - oy)
                .div_euclid(step)
                .min(SEC as i32 - 1);
            if ly1 < ly0 as i32 {
                continue;
            }
            for ly in ly0..=ly1 as usize {
                for lz in usize::from(canopy.z0)..=usize::from(canopy.z1) {
                    for lx in usize::from(canopy.x0)..=usize::from(canopy.x1) {
                        let at = ly * STRIDE + lz * SEC + lx;
                        if raw[at] == AIR {
                            raw[at] = canopy.mat;
                        }
                    }
                }
            }
        }
    }
}

/// Cauce de menor `water` (empate: menor índice de río) entre los 4 subcentros de una
/// macro-celda ×4 de centro `(cx, cz)`: `(±1, ±1)` bloques. Orden fijo `(z, x)`: determinista.
fn best_subcenter_river(hydro: &dyn HydroLayer, cx: i32, cz: i32) -> Option<RiverSample> {
    let mut best: Option<RiverSample> = None;
    for dz in [-1, 1] {
        for dx in [-1, 1] {
            if let Some(sample) = hydro.river_at(cx + dx, cz + dz) {
                let better = best.is_none_or(|b| (sample.water, sample.river) < (b.water, b.river));
                if better {
                    best = Some(sample);
                }
            }
        }
    }
    best
}

#[inline]
fn local_relief(grounds: &[i32], i: usize, j: usize) -> (i32, i32) {
    let k = j * MACRO_SPAN + i;
    let g = grounds[k];
    let mut slope = 0;
    let mut lowest = g;
    for other in [
        grounds[k - 1],
        grounds[k + 1],
        grounds[k - MACRO_SPAN],
        grounds[k + MACRO_SPAN],
    ] {
        slope = slope.max((g - other).abs());
        lowest = lowest.min(other);
    }
    (slope, g - lowest)
}

/// Convierte una especie y su semilla de ancla en una copa aproximada en celdas macro.
///
/// Las especies sin copa densa (`Cactus`, `Dead`) se omiten; en ×4 también se omiten los
/// matorrales y palmeras finas cuyo volumen queda por debajo de 50 % de una celda `4³`.
fn approx_canopy(
    species: Species,
    h: u32,
    base_y: i32,
    anchor_mx: i32,
    anchor_mz: i32,
    level: MacroLevel,
) -> Option<MacroCanopy> {
    let var = (h >> 16) as i32;
    let (mat, y_lo, y_hi, r_x2, keep_x4, trunk_mat) = match species {
        Species::Oak => {
            let height = 8 + var.rem_euclid(4);
            (
                LEAVES,
                base_y + height - 3,
                base_y + height + 1,
                1,
                true,
                None,
            )
        }
        Species::Birch => {
            let height = 9 + var.rem_euclid(4);
            (
                LEAVES_BIRCH,
                base_y + height - 4,
                base_y + height + 1,
                1,
                true,
                None,
            )
        }
        Species::Pine => {
            let height = 10 + var.rem_euclid(7);
            (
                LEAVES_PINE,
                base_y + height / 3,
                base_y + height,
                1,
                true,
                None,
            )
        }
        Species::Jungle => {
            let height = 14 + var.rem_euclid(8);
            (
                LEAVES_JUNGLE,
                base_y + height - 6,
                base_y + height + 1,
                1,
                true,
                Some(WOOD_JUNGLE),
            )
        }
        Species::Acacia => {
            let height = 7 + var.rem_euclid(3);
            (
                LEAVES_ACACIA,
                base_y + height - 1,
                base_y + height + 1,
                1,
                true,
                None,
            )
        }
        Species::Palm => {
            let height = 7 + var.rem_euclid(3);
            (
                LEAVES_PALM,
                base_y + height - 1,
                base_y + height,
                1,
                false,
                None,
            )
        }
        Species::SwampTree => {
            let height = 7 + var.rem_euclid(3);
            (
                LEAVES_SWAMP,
                base_y + height - 2,
                base_y + height,
                1,
                true,
                None,
            )
        }
        Species::Shrub => (LEAVES, base_y, base_y + 1, 0, false, None),
        Species::Cactus | Species::Dead => return None,
    };
    let radius = match level {
        MacroLevel::Step2 => r_x2,
        MacroLevel::Step4 => {
            if !keep_x4 {
                return None;
            }
            0
        }
    };
    let x0 = (anchor_mx - radius).max(0);
    let x1 = (anchor_mx + radius).min(SEC as i32 - 1);
    let z0 = (anchor_mz - radius).max(0);
    let z1 = (anchor_mz + radius).min(SEC as i32 - 1);
    if x0 > x1 || z0 > z1 {
        return None;
    }
    let trunk = if level == MacroLevel::Step2
        && (0..SEC as i32).contains(&anchor_mx)
        && (0..SEC as i32).contains(&anchor_mz)
    {
        trunk_mat.map(|mat| MacroTrunk {
            x: anchor_mx as u8,
            z: anchor_mz as u8,
            y_lo: base_y,
            y_hi: y_lo - 1,
            mat,
        })
    } else {
        None
    };
    Some(MacroCanopy {
        x0: x0 as u8,
        x1: x1 as u8,
        z0: z0 as u8,
        z1: z1 as u8,
        y_lo,
        y_hi,
        mat,
        trunk,
    })
}

/// Genera directamente una sola macro-sección para `VerticalBiomes` o `VerticalScenic`.
///
/// Devuelve `None` en otros `WorldKind`. Si vas a materializar varias bandas verticales `my` de
/// la misma macro-columna, construye [`MacroColumnPlan`] una vez para amortizar el relieve 2D.
pub fn generate_macro_section(kind: WorldKind, key: MacroKey, seed: u32) -> Option<MacroSection> {
    generate_macro_section_with(kind, key, seed, None)
}

/// Como [`generate_macro_section`], con capa de hidrografía opcional (`None` = idéntica).
pub fn generate_macro_section_with(
    kind: WorldKind,
    key: MacroKey,
    seed: u32,
    hydro: Option<&dyn HydroLayer>,
) -> Option<MacroSection> {
    let plan =
        MacroColumnPlan::build_with(kind, key.coord[0], key.coord[2], key.level, seed, hydro)?;
    Some(plan.macro_section(key.coord[1]))
}

/// Genera todas las macro-secciones verticales de una macro-columna (`vertical_my_range`).
pub fn generate_macro_column(
    kind: WorldKind,
    mx: i32,
    mz: i32,
    level: MacroLevel,
    seed: u32,
) -> Option<Vec<MacroSection>> {
    generate_macro_column_with(kind, mx, mz, level, seed, None)
}

/// Como [`generate_macro_column`], con capa de hidrografía opcional (`None` = idéntica).
pub fn generate_macro_column_with(
    kind: WorldKind,
    mx: i32,
    mz: i32,
    level: MacroLevel,
    seed: u32,
    hydro: Option<&dyn HydroLayer>,
) -> Option<Vec<MacroSection>> {
    let plan = MacroColumnPlan::build_with(kind, mx, mz, level, seed, hydro)?;
    Some(
        level
            .vertical_my_range()
            .map(|my| plan.macro_section(my))
            .collect(),
    )
}
