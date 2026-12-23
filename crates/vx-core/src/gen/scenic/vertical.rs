//! Mundo «Vertical» (F13-P2): el relieve de Paisaje reescalado a -256..+799.
//!
//! Este módulo es hijo de [super] (Paisaje) a propósito: reutiliza **su** función de
//! relieve (base), **su** colección de rasgos celulares ([super::features]) y **sus**
//! constantes de costa, en vez de copiarlas. Lo que añade es el rango (33 secciones,
//! sy de -8 a 24), el re-centrado del nivel del mar (~384), un desplazamiento de gran
//! escala para aprovechar la altura, el fondo de roca de -256, las cuevas 3D y un
//! gen_version propio.
//!
//! Reglas que no se rompen:
//!
//! * **Función pura** de (x, y, z, semilla): no hay estado global ni RNG, y el orden de
//!   los workers no cambia nada. Mismo (x, y, z) -> mismo bloque, en cualquier sección.
//! * **Continuidad entre secciones**: los rasgos se recogen con los mismos alcances que
//!   Paisaje, así que una columna del interior del plan calcula lo mismo que la columna
//!   equivalente del plan vecino (lo comprueba los_planes_vecinos_coinciden_en_el_borde).
//! * **Coste**: la columna de 33 secciones no recorre 33 x 32^3 vóxeles. El plan marca qué
//!   bandas tienen contenido, cuáles son agua uniforme y cuáles son roca maciza; las
//!   primeras se devuelven con Section::uniform, y las demás se rellenan por segmentos
//!   (roca / suelo / superficie / agua / pilar), no con una cadena de if por vóxel. Las
//!   cuevas se tallan en celdas de 2 bloques cuando la columna es kárstica. Con eso, la
//!   columna completa cuesta ~1,1-1,3 x la de 8 secciones de Paisaje (el plan solo usa
//!   margen de 1 columna para la pendiente, sin copas de árboles).
//!
//! Lo que **no** hace: árboles (son contenido de P6), arcos marinos, agua simulada, biomas
//! ni luz. Tampoco escribe disco: WorldKey fija la identidad, no hay formato de partida.

use super::super::strata::{self, StrataTable};
use super::super::{fbm2, hash2, hash3, WorldKind};
use super::{
    base, features, smoothstep, COAST, SEA_LEVEL as SCENIC_SEA, S_BASIN, S_STRATA, S_WARP_X,
    S_WARP_Z,
};

use crate::{
    BlockId, Section, AIR, DIRT, GRASS, GRAVEL, ROCK, SAND, SEC, SEC_VOLUME, STONE, WATER,
};

/// Primera sección vertical del mundo (y = -256).
pub const SY_MIN: i32 = -8;
/// Última sección vertical del mundo (y = 768..=799).
pub const SY_MAX: i32 = 24;
/// Secciones verticales de una columna: 33 (de -8 a 24, ambos inclusive).
pub const SECTIONS_HIGH: i32 = SY_MAX - SY_MIN + 1;
/// Primer bloque del mundo (inclusive).
pub const MIN_Y: i32 = SY_MIN * SEC as i32;
/// Último bloque del mundo (inclusive).
pub const MAX_Y: i32 = (SY_MAX + 1) * SEC as i32 - 1;
/// Nivel del mar re-centrado (decisión D13-4 opción A: Paisaje usa 62).
pub const SEA_LEVEL: i32 = 384;
/// Capas no minables del fondo: -256 y -255.
pub const BEDROCK_LAYERS: i32 = 2;
/// Altura máxima del relieve (por encima solo hay aire hasta +799).
pub const MAX_TERRAIN: i32 = 780;
/// Altura mínima del relieve (suelo del océano más profundo).
pub const MIN_TERRAIN: i32 = 32;

/// Amplificación del relieve escénico por encima del nivel del mar.
const V_SCALE: f32 = 1.6;
/// Amplificación del relieve escénico por debajo del nivel del mar (océanos profundos).
const V_DEEP: f32 = 10.0;
/// Amplitud del desplazamiento de gran escala (+-, solo en tierra).
const V_LARGE_AMP: f32 = 260.0;
/// Frecuencia del desplazamiento de gran escala (longitud de onda ~625 bloques).
const V_LARGE_FREQ: f32 = 0.0016;
/// Sal de la capa de desplazamiento de gran escala.
const S_VLARGE: u32 = 0x5EED_0015;
/// Sal de las cuevas 3D.
const S_CAVE: u32 = 0x5EED_0016;
/// Sal de la máscara kárstica.
const S_KARST: u32 = 0x5EED_0017;

/// Por debajo de esta altura la roca es **piedra uniforme** (sin estratos de color): es el
/// basamento del mundo y permite devolver secciones enteras con Section::uniform(STONE).
///
/// Los estratos de color de Paisaje llegan hasta el fondo de su columna. Aquí son
/// **horizontales y solo por encima de 0** para que el material de una fila no dependa de
/// la columna: eso es lo que permite rellenar la roca por filas (spec §11, P2).
const STRATA_FLOOR: i32 = StrataTable::FLOOR;
/// Celda de la máscara kárstica (columnas con cuevas), en bloques.
const KARST_CELL: i32 = 96;
/// Porcentaje de celdas kársticas (0..=100). Ajusta cuevas frente a coste.
const KARST_PERCENT: u32 = 40;
/// Umbral del campo de cuevas (mismo orden que el 0,63 de gen::CaveLattice).
const CAVE_THRESHOLD: f32 = 0.66;
/// Lado de la celda de tallado de cuevas: 2 bloques (el campo varía despacio).
const CAVE_CELL: usize = 2;

/// Margen del plan alrededor de la sección: solo hace falta 1 columna para la pendiente.
const BORDER: i32 = 1;
const SPAN: usize = SEC + 2 * BORDER as usize;
/// Secciones verticales del mundo (para las tablas del plan).
const SECTIONS: usize = SECTIONS_HIGH as usize;
/// Paso en celdas de una columna dentro del array lineal de una sección (y * SEC²).
const STRIDE: usize = SEC * SEC;

/// Re-centra una altura del relieve de Paisaje al rango vertical.
///
/// offset es el desplazamiento de gran escala de la columna (solo tierra): así el rango
/// se aprovecha con montañas amplias sin convertir cada pendiente de Paisaje en un muro.
///
/// Se expone `pub` para que el mundo de biomas (F13-P6a, [`super::biomes`]) reutilice **el
/// mismo** re-centrado en vez de copiar los números: la forma del relieve es la de P2.
#[inline]
pub fn remap(y: f32, offset: f32) -> i32 {
    let scale = if y < SCENIC_SEA as f32 {
        V_DEEP
    } else {
        V_SCALE
    };
    let v = SEA_LEVEL as f32 + (y - SCENIC_SEA as f32) * scale + offset;
    v.clamp(MIN_TERRAIN as f32, MAX_TERRAIN as f32) as i32
}

/// Desplazamiento de gran escala (f32, +-V_LARGE_AMP) de una columna.
///
/// `pub` por la misma razón que [`remap`]: lo comparte el mundo de biomas.
#[inline]
pub fn large_offset(x: i32, z: i32, seed: u32) -> f32 {
    (fbm2(
        x as f32 * V_LARGE_FREQ,
        z as f32 * V_LARGE_FREQ,
        seed ^ S_VLARGE,
        4,
    ) - 0.5)
        * 2.0
        * V_LARGE_AMP
}

/// ¿Es esta columna kárstica (puede tener cuevas)? Depende solo de (x, z, semilla).
#[inline]
fn karst_at(x: i32, z: i32, seed: u32) -> bool {
    hash2(
        x.div_euclid(KARST_CELL),
        z.div_euclid(KARST_CELL),
        seed ^ S_KARST,
    )
    .rem_euclid(100)
        < KARST_PERCENT
}

/// Rellena el tramo [from, to] (índices locales de y) de una columna del array lineal.
#[inline]
fn fill_column(raw: &mut [BlockId], base: usize, from: usize, to: usize, mat: BlockId) {
    let mut at = base + from * STRIDE;
    for _ in from..=to {
        raw[at] = mat;
        at += STRIDE;
    }
}

/// Sección que contiene una altura (división euclídea: y = -1 es sy = -1).
#[inline]
pub fn section_of(y: i32) -> i32 {
    y.div_euclid(SEC as i32)
}

/// Columna ya resuelta, en coordenadas del mundo vertical.
#[derive(Clone, Copy, Default)]
struct Column {
    ground: i32,
    water: i32,
    /// Material de la cara superior; AIR = roca expuesta (pendiente).
    top: BlockId,
    soil: BlockId,
    soil_depth: i32,
    muted: bool,
    streak: bool,
    float_lo: i32,
    float_hi: i32,
    karst: bool,
}

/// Campo de cuevas 3D de una sección: retícula de 5^3 a 8 bloques, interpolada.
///
/// Las muestras se toman en **coordenadas globales**, así que dos secciones vecinas
/// comparten los nodos del borde y las cuevas no se cortan en la frontera.
struct CaveField {
    /// 5³ valores aplanados: índice (iy * 5 + iz) * 5 + ix.
    values: [f32; 125],
}

/// Curva de interpolación `smooth(t)` para las 8 fracciones de un nodo a otro.
///
/// Los índices de la retícula son enteros (paso de 8 bloques), así que `t` solo puede
/// valer 0/8, 1/8 … 7/8: una tabla evita tres `floor` y tres `smooth` por muestra.
/// Valores exactos en f32 de smooth(i/8) = t²(3 - 2t) para i = 0..8.
const SMOOTH8: [f32; 8] = [
    0.0,
    0.042_968_75,
    0.156_25,
    0.316_406_25,
    0.5,
    0.683_593_75,
    0.843_75,
    0.957_031_25,
];

impl CaveField {
    fn build(sx: i32, sy: i32, sz: i32, seed: u32) -> Self {
        let mut values = [0.0f32; 125];
        for iy in 0..5 {
            for iz in 0..5 {
                for ix in 0..5 {
                    let gx = sx * SEC as i32 + ix as i32 * 8;
                    let gy = sy * SEC as i32 + iy as i32 * 8;
                    let gz = sz * SEC as i32 + iz as i32 * 8;
                    values[(iy * 5 + iz) * 5 + ix] =
                        (hash3(gx, gy, gz, seed ^ S_CAVE) >> 8) as f32 / 16_777_216.0;
                }
            }
        }
        Self { values }
    }

    #[inline]
    fn sample(&self, lx: usize, ly: usize, lz: usize) -> f32 {
        let (ix, tx) = (lx >> 3, SMOOTH8[lx & 7]);
        let (iy, ty) = (ly >> 3, SMOOTH8[ly & 7]);
        let (iz, tz) = (lz >> 3, SMOOTH8[lz & 7]);
        let v = &self.values;
        let b = (iy * 5 + iz) * 5 + ix;
        let c00 = v[b] + (v[b + 1] - v[b]) * tx;
        let c10 = v[b + 5] + (v[b + 6] - v[b + 5]) * tx;
        let c01 = v[b + 25] + (v[b + 26] - v[b + 25]) * tx;
        let c11 = v[b + 30] + (v[b + 31] - v[b + 30]) * tx;
        let c0 = c00 + (c10 - c00) * tz;
        let c1 = c01 + (c11 - c01) * tz;
        c0 + (c1 - c0) * ty
    }
}

/// Columnas 2D resueltas de una sección del mundo vertical.
pub struct ColumnPlan {
    sx: i32,
    sz: i32,
    ox: i32,
    oz: i32,
    cols: Vec<Column>,
    /// Material de estrato por altura; índice y - STRATA_FLOOR (tabla compartida).
    strata: StrataTable,
    /// ¿Hay algún bloque en esta sección? Por encima del relieve y en los huecos de aire
    /// entre agua y pilares flotantes, la sección es aire uniforme sin recorrer nada.
    content: [bool; SECTIONS],
    /// ¿Toda la sección es agua? (océano sin fondo ni pilares en la banda)
    all_water: [bool; SECTIONS],
    max_ground: i32,
    karst_any: bool,
    seed: u32,
}

impl ColumnPlan {
    pub fn build(sx: i32, sz: i32, seed: u32) -> Self {
        let ox = sx * SEC as i32;
        let oz = sz * SEC as i32;
        let (ax0, az0) = (ox - BORDER, oz - BORDER);
        let (ax1, az1) = (ax0 + SPAN as i32, az0 + SPAN as i32);

        // 1) Los mismos rasgos celulares que Paisaje (mismos alcances, mismo orden).
        let (pillars, basins, floaters) = features(ax0, ax1, az0, az1, seed);

        // 2) Alturas (en unidades de Paisaje) y re-centrado al rango vertical.
        let mut grounds = vec![0i32; SPAN * SPAN];
        let mut waters = vec![0i32; SPAN * SPAN];
        let mut floats = vec![(1i32, 0i32); SPAN * SPAN];
        let mut bases = Vec::with_capacity(SPAN * SPAN);
        for j in 0..SPAN {
            for i in 0..SPAN {
                let k = j * SPAN + i;
                let (x, z) = (ax0 + i as i32, az0 + j as i32);
                let b = base(x, z, seed);
                let (fx, fz) = (x as f32, z as f32);
                let mut g = b.ground;
                let mut water = b.water;
                for p in &pillars {
                    let (dx, dz) = (fx - p.x, fz - p.z);
                    let d2 = dx * dx + dz * dz;
                    let reach = p.r * 1.9;
                    if d2 > reach * reach {
                        continue;
                    }
                    let d = d2.sqrt();
                    let ang = dz.atan2(dx);
                    let wobble = 1.0
                        + 0.2 * (p.flutes * ang + p.phase).sin()
                        + 0.08 * (p.flutes * 2.3 * ang + p.phase * 1.7).sin();
                    let t = d / (p.r * wobble);
                    let span = p.top - p.bottom;
                    let h = if t < 1.0 {
                        if p.sharp == 1 {
                            p.bottom + span * (1.0 - t * t).sqrt()
                        } else {
                            p.bottom + span * (1.0 - t.powi(p.sharp))
                        }
                    } else {
                        let s = ((1.9 - t) / 0.9).clamp(0.0, 1.0);
                        p.bottom + span * 0.1 * s * s
                    };
                    g = g.max(h);
                }
                for bs in &basins {
                    let wx = (fbm2(fx * 0.02, fz * 0.02, seed ^ S_WARP_X, 2) - 0.5) * bs.r * 0.9;
                    let wz = (fbm2(fx * 0.02, fz * 0.02, seed ^ S_WARP_Z, 2) - 0.5) * bs.r * 0.9;
                    let (dx, dz) = (fx + wx - bs.x, fz + wz - bs.z);
                    let d = (dx * dx + dz * dz).sqrt() / bs.r;
                    if d > 1.2 {
                        continue;
                    }
                    let level = bs.level as f32;
                    if d < 1.0 {
                        let islands = (fbm2(fx * 0.06, fz * 0.06, seed ^ S_BASIN, 2) - 0.5) * 10.0;
                        let bowl = level - 1.0 - 14.0 * (1.0 - d * d) + islands.max(-2.0);
                        g = g.min(bowl);
                        water = water.max(bs.level);
                    } else if g < level + 1.0 {
                        g = level + 1.0;
                    }
                }
                for fl in &floaters {
                    let (dx, dz) = (fx - fl.x, fz - fl.z);
                    let t = (dx * dx + dz * dz).sqrt() / fl.r;
                    if t < 1.0 {
                        let hi = fl.mid + 3.0 * (1.0 - t * t);
                        let lo = fl.mid - 1.0 - fl.hang * (1.0 - t).powf(1.6);
                        floats[k] = (lo as i32, hi as i32);
                        break;
                    }
                }
                // El desplazamiento de gran escala solo actúa en tierra: si actuara en el
                // océano, el fondo podría quedar por encima del nivel del mar.
                let land = smoothstep(COAST, COAST + 0.06, b.cont);
                let offset = large_offset(x, z, seed) * land;
                let ground = remap(g, offset);
                let water = if water == SCENIC_SEA {
                    SEA_LEVEL
                } else {
                    remap(water as f32, offset)
                };
                let (lo, hi) = floats[k];
                grounds[k] = ground;
                waters[k] = water;
                floats[k] = (remap(lo as f32, offset), remap(hi as f32, offset));
                bases.push(b);
            }
        }

        // 3) Superficie: pendiente (en bloques verticales) y material por columna.
        let mut cols = vec![Column::default(); SPAN * SPAN];
        for j in 0..SPAN {
            for i in 0..SPAN {
                let k = j * SPAN + i;
                let g = grounds[k];
                let water = waters[k];
                let mut slope = 0;
                if i > 0 {
                    slope = slope.max((g - grounds[k - 1]).abs());
                }
                if i + 1 < SPAN {
                    slope = slope.max((g - grounds[k + 1]).abs());
                }
                if j > 0 {
                    slope = slope.max((g - grounds[k - SPAN]).abs());
                }
                if j + 1 < SPAN {
                    slope = slope.max((g - grounds[k + SPAN]).abs());
                }
                let (x, z) = (ax0 + i as i32, az0 + j as i32);
                // El agua manda: orilla de arena y fondo profundo de grava.
                let (top, soil, soil_depth) = if g < water {
                    if g >= water - 6 {
                        (SAND, SAND, 2)
                    } else {
                        (GRAVEL, GRAVEL, 1)
                    }
                } else if slope >= 3 {
                    // Pendiente fuerte: roca desnuda (los estratos deciden el material).
                    (AIR, AIR, 0)
                } else if g <= SEA_LEVEL + 1 {
                    (SAND, SAND, 3)
                } else {
                    (GRASS, DIRT, 3)
                };
                let muted = bases[k].spires > 0.5;
                let streak =
                    muted && fbm2(x as f32 * 0.35, z as f32 * 0.35, seed ^ S_STRATA, 2) > 0.58;
                let (float_lo, float_hi) = floats[k];
                cols[k] = Column {
                    ground: g,
                    water,
                    top,
                    soil,
                    soil_depth,
                    muted,
                    streak,
                    float_lo,
                    float_hi,
                    karst: karst_at(x, z, seed),
                };
            }
        }

        // 4) Estratos por altura (sin desfase por columna: así una sección de roca se
        // rellena por segmentos de una sola pasada y las bandas quedan horizontales).
        // La tabla vive en `gen::strata` porque el render del horizonte necesita los
        // **mismos** materiales para pintar los acantilados lejanos: una sola fuente.
        let strata = strata::strata_for(WorldKind::Vertical, seed).expect("mundo vertical");

        // 5) Resumen del núcleo: bandas con contenido, agua uniforme y extensión de cuevas.
        let mut max_ground = i32::MIN;
        let mut water_min = i32::MAX;
        let mut rock_water_top = i32::MIN;
        let mut karst_any = false;
        for j in 1..SPAN - 1 {
            for i in 1..SPAN - 1 {
                let c = &cols[j * SPAN + i];
                max_ground = max_ground.max(c.ground);
                water_min = water_min.min(c.water);
                rock_water_top = rock_water_top.max(c.ground).max(c.water);
                karst_any |= c.karst;
            }
        }
        // La roca y el agua forman un intervalo continuo desde el fondo hasta la superficie
        // (o el nivel de un lago colgado); los pilares flotantes son el único contenido
        // separado, y son raros, así que se marcan columna a columna.
        let mut content = [false; SECTIONS];
        let mut float_here = [false; SECTIONS];
        for j in 1..SPAN - 1 {
            for i in 1..SPAN - 1 {
                let c = &cols[j * SPAN + i];
                if c.float_lo <= c.float_hi {
                    let from =
                        (section_of(c.float_lo) - SY_MIN).clamp(0, SECTIONS_HIGH - 1) as usize;
                    let to = (section_of(c.float_hi) - SY_MIN).clamp(0, SECTIONS_HIGH - 1) as usize;
                    for flag in &mut content[from..=to] {
                        *flag = true;
                    }
                    for flag in &mut float_here[from..=to] {
                        *flag = true;
                    }
                }
            }
        }
        for (k, sy) in (SY_MIN..=SY_MAX).enumerate() {
            let y0 = sy * SEC as i32;
            content[k] |= y0 <= rock_water_top;
        }
        let mut all_water = [false; SECTIONS];
        for (k, sy) in (SY_MIN..=SY_MAX).enumerate() {
            let y0 = sy * SEC as i32;
            let y1 = y0 + SEC as i32 - 1;
            all_water[k] = y0 > max_ground && y1 <= water_min && !float_here[k];
        }

        Self {
            sx,
            sz,
            ox,
            oz,
            cols,
            strata,
            content,
            all_water,
            max_ground,
            karst_any,
            seed,
        }
    }

    /// Material de los estratos a una altura y (por debajo del suelo).
    #[inline]
    fn strata_at(&self, y: i32) -> BlockId {
        if y < STRATA_FLOOR {
            return STONE;
        }
        self.strata.at(y)
    }

    /// Material de una columna de roca: estrato, o roca apagada en las agujas.
    #[inline]
    fn rock_material(c: &Column, rows: &[BlockId; SEC], ly: usize) -> BlockId {
        if c.muted {
            if c.streak {
                ROCK
            } else {
                STONE
            }
        } else {
            rows[ly]
        }
    }

    /// Rellena la sección sy de esta columna.
    ///
    /// Fuera de [-8, 24] devuelve aire uniforme, igual que Paisaje fuera de 0..8.
    pub fn section(&self, sy: i32) -> Section {
        if !(SY_MIN..=SY_MAX).contains(&sy) {
            return Section::uniform(AIR);
        }
        let k = (sy - SY_MIN) as usize;
        if !self.content[k] {
            return Section::uniform(AIR);
        }
        if self.all_water[k] {
            return Section::uniform(WATER);
        }
        let y0 = sy * SEC as i32;
        let y1 = y0 + SEC as i32 - 1;
        let bedrock_top = MIN_Y + BEDROCK_LAYERS - 1;
        // Piedra maciza profunda y sin cuevas: la sección más barata posible.
        if y1 < STRATA_FLOOR && y0 > bedrock_top && !self.karst_any {
            return Section::uniform(STONE);
        }

        // Material de estrato por altura local: es el mismo para todas las columnas, así que
        // la roca de la sección se rellena **por filas** y solo se corrigen las columnas que
        // tienen otra cosa (suelo, agua, aire o un pilar flotante). Es lo que mantiene el
        // coste de la columna de 33 secciones cerca del de 8 de Paisaje.
        let mut rows = [STONE; SEC];
        for (ly, cell) in rows.iter_mut().enumerate() {
            *cell = self.strata_at(y0 + ly as i32);
        }
        let mut raw = vec![AIR; SEC_VOLUME];
        for (plane, &mat) in raw.chunks_exact_mut(STRIDE).zip(rows.iter()) {
            plane.fill(mat);
        }
        // Fondo no minable.
        if y0 <= bedrock_top {
            let last = (bedrock_top.min(y1) - y0).max(0) as usize;
            for plane in raw.chunks_exact_mut(STRIDE).take(last + 1) {
                plane.fill(ROCK);
            }
        }
        // Roca apagada de las agujas: solo su tramo de roca.
        for lz in 0..SEC {
            for lx in 0..SEC {
                let c = &self.cols[(lz + 1) * SPAN + lx + 1];
                if !c.muted {
                    continue;
                }
                let mat = if c.streak { ROCK } else { STONE };
                let rock_top = (c.ground - c.soil_depth).min(y1);
                if rock_top < y0 {
                    continue;
                }
                let from = (y0.max(bedrock_top + 1) - y0) as usize;
                fill_column(&mut raw, lz * SEC + lx, from, (rock_top - y0) as usize, mat);
            }
        }
        // Correcciones por columna: suelo, superficie, agua, aire y pilar flotante.
        for lz in 0..SEC {
            for lx in 0..SEC {
                let c = &self.cols[(lz + 1) * SPAN + lx + 1];
                let base = lz * SEC + lx;
                if c.top != AIR && c.ground >= y0 {
                    if c.soil_depth > 0 {
                        let s_lo = (c.ground - c.soil_depth + 1).max(y0);
                        let s_hi = (c.ground - 1).min(y1);
                        if s_hi >= s_lo {
                            fill_column(
                                &mut raw,
                                base,
                                (s_lo - y0) as usize,
                                (s_hi - y0) as usize,
                                c.soil,
                            );
                        }
                    }
                    if c.ground <= y1 {
                        raw[base + (c.ground - y0) as usize * STRIDE] = c.top;
                    }
                }
                // Agua del suelo al nivel de agua de la columna.
                let w_lo = (c.ground + 1).max(y0);
                let w_hi = c.water.min(y1);
                if w_hi >= w_lo {
                    fill_column(
                        &mut raw,
                        base,
                        (w_lo - y0) as usize,
                        (w_hi - y0) as usize,
                        WATER,
                    );
                }
                // Aire por encima del agua (y del suelo).
                let a_lo = (c.ground.max(c.water) + 1).max(y0);
                if a_lo <= y1 {
                    fill_column(&mut raw, base, (a_lo - y0) as usize, SEC - 1, AIR);
                }
                // Pilar flotante por encima del agua.
                if c.float_lo <= c.float_hi {
                    let f_lo = c.float_lo.max(y0).max(c.water + 1);
                    let f_hi = c.float_hi.min(y1);
                    if f_hi >= f_lo {
                        for ly in (f_lo - y0) as usize..=(f_hi - y0) as usize {
                            let y = y0 + ly as i32;
                            raw[base + ly * STRIDE] = if y == c.float_hi {
                                GRASS
                            } else if y >= c.float_hi - 2 {
                                DIRT
                            } else {
                                Self::rock_material(c, &rows, ly)
                            };
                        }
                    }
                }
            }
        }
        self.carve_caves(sy, y0, y1, bedrock_top, &mut raw);
        Section::from_raw(&raw)
    }

    /// Talla las cuevas 3D de una sección que ya es roca.
    ///
    /// Solo actúa en columnas kársticas, bajo el suelo (deja techo) y por encima del fondo
    /// no minable. El campo se muestrea en coordenadas globales, así que las cuevas siguen
    /// de una sección a la vecina; el tallado va en celdas de [CAVE_CELL] bloques.
    fn carve_caves(&self, sy: i32, y0: i32, y1: i32, bedrock_top: i32, raw: &mut [BlockId]) {
        if !self.karst_any || y1 < MIN_Y + BEDROCK_LAYERS || y0 > self.max_ground - 2 {
            return;
        }
        let field = CaveField::build(self.sx, sy, self.sz, self.seed);
        for lz in 0..SEC {
            for lx in 0..SEC {
                let c = &self.cols[(lz + 1) * SPAN + lx + 1];
                if !c.karst {
                    continue;
                }
                let carve_top = (c.ground - 2).min(y1);
                let base = lz * SEC + lx;
                for cy in 0..(SEC / CAVE_CELL) {
                    let ly = cy * CAVE_CELL;
                    let y = y0 + ly as i32;
                    if y > carve_top || y <= bedrock_top {
                        continue;
                    }
                    if field.sample(lx, ly, lz) <= CAVE_THRESHOLD {
                        continue;
                    }
                    for extra in 0..CAVE_CELL {
                        let ly = ly + extra;
                        if ly >= SEC || y0 + ly as i32 > carve_top {
                            break;
                        }
                        let at = base + ly * STRIDE;
                        let b = raw[at];
                        if b != AIR && b != WATER {
                            raw[at] = AIR;
                        }
                    }
                }
            }
        }
    }

    /// Altura del terreno de una columna del núcleo (sin rasgos celulares ni cuevas).
    pub fn ground_at(&self, lx: i32, lz: i32) -> i32 {
        let i = (lx + BORDER).clamp(0, SPAN as i32 - 1) as usize;
        let j = (lz + BORDER).clamp(0, SPAN as i32 - 1) as usize;
        self.cols[j * SPAN + i].ground
    }

    /// Coordenada X del primer bloque de la columna de secciones.
    #[inline]
    pub fn ox(&self) -> i32 {
        self.ox
    }

    /// Coordenada Z del primer bloque de la columna de secciones.
    #[inline]
    pub fn oz(&self) -> i32 {
        self.oz
    }
}

/// Altura aproximada del terreno en coordenadas globales (sin rasgos ni cuevas).
pub fn base_height(x: i32, z: i32, seed: u32) -> i32 {
    let b = base(x, z, seed);
    let land = smoothstep(COAST, COAST + 0.06, b.cont);
    remap(b.ground, large_offset(x, z, seed) * land)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_plan_es_determinista_y_el_rango_es_el_del_mundo() {
        let a = ColumnPlan::build(3, -5, 20261027);
        let b = ColumnPlan::build(3, -5, 20261027);
        for j in 0..SPAN {
            for i in 0..SPAN {
                let ca = &a.cols[j * SPAN + i];
                let cb = &b.cols[j * SPAN + i];
                assert_eq!(ca.ground, cb.ground);
                assert_eq!(ca.water, cb.water);
                assert_eq!(ca.top, cb.top);
                assert_eq!(ca.karst, cb.karst);
            }
        }
        for sy in [SY_MIN, -1, 0, SY_MAX] {
            let sa = a.section(sy);
            let sb = b.section(sy);
            for y in 0..SEC {
                for z in 0..SEC {
                    for x in 0..SEC {
                        assert_eq!(sa.get(x, y, z), sb.get(x, y, z));
                    }
                }
            }
        }
    }

    /// El plan y el render del horizonte leen **la misma** tabla: si alguien cambia una,
    /// el acantilado lejano deja de coincidir con el cercano y esto lo dice.
    #[test]
    fn los_estratos_del_plan_son_la_tabla_exportada() {
        for seed in [20261027, 7, 0] {
            let plan = ColumnPlan::build(0, 0, seed);
            let table = strata::strata_for(WorldKind::Vertical, seed).expect("mundo vertical");
            for y in -8..(MAX_TERRAIN + 24) {
                assert_eq!(plan.strata_at(y), table.at(y), "seed {seed}, y {y}");
            }
        }
    }

    #[test]
    fn fuera_del_rango_es_aire_uniforme() {
        let plan = ColumnPlan::build(0, 0, 7);
        for sy in [i32::MIN, SY_MIN - 1, SY_MAX + 1, i32::MAX] {
            assert_eq!(plan.section(sy).palette(), &[AIR]);
        }
    }

    #[test]
    fn los_planes_vecinos_coinciden_en_el_borde() {
        // La continuidad del relieve la garantiza recoger los rasgos con los alcances de
        // Paisaje; aquí se comprueba columna a columna como en el módulo padre.
        for seed in [7, 20261027] {
            for &(sx, sz) in &[(0, 0), (-3, 5), (7, -2)] {
                let a = ColumnPlan::build(sx, sz, seed);
                for (dx, dz) in [(1, 0), (0, 1)] {
                    let b = ColumnPlan::build(sx + dx, sz + dz, seed);
                    for j in 1..SPAN - 1 {
                        for i in 1..SPAN - 1 {
                            let bi = i as i32 - dx * SEC as i32;
                            let bj = j as i32 - dz * SEC as i32;
                            if (1..SPAN as i32 - 1).contains(&bi)
                                && (1..SPAN as i32 - 1).contains(&bj)
                            {
                                let ca = a.cols[j * SPAN + i];
                                let cb = b.cols[bj as usize * SPAN + bi as usize];
                                assert_eq!(ca.ground, cb.ground, "suelo seed={seed}");
                                assert_eq!(ca.water, cb.water, "agua seed={seed}");
                                assert_eq!(ca.top, cb.top, "superficie seed={seed}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn el_fondo_es_roca_en_las_dos_primeras_capas() {
        let plan = ColumnPlan::build(1, 1, 20261027);
        let bottom = plan.section(SY_MIN);
        for z in 0..SEC {
            for x in 0..SEC {
                assert_eq!(bottom.get(x, 0, z), ROCK, "y=-256 debe ser fondo");
                assert_eq!(bottom.get(x, 1, z), ROCK, "y=-255 debe ser fondo");
            }
        }
    }

    #[test]
    fn hay_cuevas_por_debajo_del_nivel_del_mar() {
        // Busca celdas de aire bajo el suelo en la mitad inferior del rango, incluidas
        // alturas negativas: es la propiedad «cuevas hasta -256».
        let mut aire = 0usize;
        'busca: for sz in -4..4 {
            for sx in -4..4 {
                let plan = ColumnPlan::build(sx, sz, 20261027);
                for sy in [-7, -6, -5] {
                    let s = plan.section(sy);
                    for y in 0..SEC {
                        for z in 0..SEC {
                            for x in 0..SEC {
                                if s.get(x, y, z) == AIR {
                                    aire += 1;
                                    if aire > 64 {
                                        break 'busca;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(aire > 64, "no hay cuevas bajo y=-160 en 64 columnas");
    }
}
