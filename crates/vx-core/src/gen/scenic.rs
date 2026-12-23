//! Mundo «Paisaje»: relieve escénico de 256 bloques de alto.
//!
//! Todo es función pura de `(x, z, semilla)` (y de `y` en los dos rasgos 3D), igual que el
//! resto de `gen`: sin depender del orden de los workers. La igualdad entre plataformas
//! de sus funciones de punto flotante aún no se ha verificado. El relieve se
//! compone de capas baratas:
//!
//! 1. **Continentalidad** con *domain warp*: océano, plataforma somera y tierra.
//! 2. **Costa acantilada** en terrazas, con arcos marinos tallados por ruido 3D solo en la
//!    franja del nivel del mar.
//! 3. **Mesetas** escalonadas, con cañones entre ellas y lagos colgados en las cimas planas.
//! 4. **Agujas** (pináculos) celulares: perfil cónico con estrías verticales.
//! 5. **Farallones** en el agua somera junto a los acantilados.
//! 6. **Lagos de cuenca** con dique y orilla de arena.
//! 7. **Pilares flotantes** que cuelgan del cielo.
//! 8. **Estratos**: bandas horizontales de material según la altura, onduladas por columna.
//! 9. **Árboles** en rejilla con jitter (tres siluetas), sembrados sobre la columna final.
//!
//! Las columnas 2D cuestan casi todo; [`ColumnPlan`] las calcula **una vez por columna de
//! secciones** y después rellena cualquier `sy` (ver [`super::generate_column`]).

use super::{fbm2, hash2, hash3, mix, smooth};
use crate::{
    idx, BlockId, Section, AIR, DIRT, GRASS, GRAVEL, LEAVES, ROCK, SAND, SANDSTONE, SEC,
    SEC_VOLUME, STONE, WATER, WOOD,
};

/// Secciones verticales de una columna de este mundo (256 bloques).
pub const SECTIONS_HIGH: i32 = 8;
/// Nivel del mar del mundo «Paisaje».
pub const SEA_LEVEL: i32 = 62;
const WORLD_TOP: i32 = SECTIONS_HIGH * SEC as i32;

/// Continentalidad de la línea de costa (el fBm de valor se concentra cerca de 0,4-0,5:
/// con 0,36 algo más de la mitad del mundo es tierra).
const COAST: f32 = 0.36;

/// Margen de columnas alrededor de la sección: la copa más ancha (4) + pendiente (1) + 1.
const BORDER: i32 = 6;
const SPAN: usize = SEC + 2 * BORDER as usize;

// Sales por capa. Arbitrarias, pero fijas: cambiarlas cambia el mundo.
const S_WARP_X: u32 = 0x5EED_0001;
const S_WARP_Z: u32 = 0x5EED_0002;
const S_CONT: u32 = 0x5EED_0003;
const S_HILLS: u32 = 0x5EED_0004;
const S_CLIFF: u32 = 0x5EED_0005;
const S_MESA_REGION: u32 = 0x5EED_0006;
const S_MESA: u32 = 0x5EED_0007;
const S_LAKE: u32 = 0x5EED_0008;
const S_SPIRE_REGION: u32 = 0x5EED_0009;
const S_FANTASY: u32 = 0x5EED_000A;
const S_SPIRE: u32 = 0x5EED_000B;
const S_STACK: u32 = 0x5EED_000C;
const S_BASIN: u32 = 0x5EED_000D;
const S_FLOAT: u32 = 0x5EED_000E;
const S_TREE: u32 = 0x5EED_000F;
const S_FOREST: u32 = 0x5EED_0010;
/// Sal de los estratos por altura: la comparten `gen::strata` (la tabla de material por
/// altura) y el relieve de este módulo (las vetas de las agujas). Generador: no se toca.
pub(crate) const S_STRATA: u32 = 0x5EED_0011;
const S_STRATA_WARP: u32 = 0x5EED_0012;
const S_ARCH: u32 = 0x5EED_0013;
const S_LEAF: u32 = 0x5EED_0014;

// Rejillas y alcances de los rasgos celulares. Vivían dentro de `ColumnPlan::build`; se
// subieron aquí para que el mundo vertical (F13-P2, `gen/scenic/vertical.rs`) recoja los
// **mismos** rasgos con su propio margen en vez de copiar los números. Los valores no
// cambian: el mundo Paisaje es byte a byte el mismo.
const SPIRE_CELL: i32 = 40;
/// r máx 23 × faldón 1,9 × estría 1,28 = 56.
const SPIRE_REACH: i32 = 57;
const STACK_CELL: i32 = 22;
/// r máx 6,5 × 1,9 × 1,28 = 16.
const STACK_REACH: i32 = 17;
pub(crate) const BASIN_CELL: i32 = 256;
/// r máx 80 × (1,2 + warp 0,64) = 148.
pub(crate) const BASIN_REACH: i32 = 150;
const FLOAT_CELL: i32 = 72;
/// r máx 11, sin estrías.
const FLOAT_REACH: i32 = 12;

pub mod biomes;
pub mod vertical;

#[inline(always)]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    smooth(((x - e0) / (e1 - e0)).clamp(0.0, 1.0))
}

#[inline(always)]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// k-ésimo valor en [0,1) derivado de un hash de celda.
#[inline(always)]
pub(crate) fn rnd(h: u32, k: u32) -> f32 {
    (mix(h.wrapping_add(k.wrapping_mul(0x9E37_79B9))) >> 8) as f32 / 16_777_216.0
}

/// Escalona una altura: tramos planos y subidas casi verticales en la fracción `rise`.
#[inline]
fn terrace(h: f32, step: f32, rise: f32) -> f32 {
    let q = h / step;
    let k = q.floor();
    (k + smoothstep(1.0 - rise, 1.0, q - k)) * step
}

/// Ruido de valor 3D (solo se usa en franjas estrechas: arcos marinos).
fn value_noise3(x: f32, y: f32, z: f32, seed: u32) -> f32 {
    let (x0, y0, z0) = (x.floor(), y.floor(), z.floor());
    let (tx, ty, tz) = (smooth(x - x0), smooth(y - y0), smooth(z - z0));
    let (xi, yi, zi) = (x0 as i32, y0 as i32, z0 as i32);
    let r = |dx: i32, dy: i32, dz: i32| {
        (hash3(xi + dx, yi + dy, zi + dz, seed) >> 8) as f32 / 16_777_216.0
    };
    let c00 = lerp(r(0, 0, 0), r(1, 0, 0), tx);
    let c10 = lerp(r(0, 0, 1), r(1, 0, 1), tx);
    let c01 = lerp(r(0, 1, 0), r(1, 1, 0), tx);
    let c11 = lerp(r(0, 1, 1), r(1, 1, 1), tx);
    lerp(lerp(c00, c10, tz), lerp(c01, c11, tz), ty)
}

/// Relieve base de una columna, sin rasgos celulares.
#[derive(Clone, Copy)]
struct Base {
    ground: f32,
    /// Agua hasta esta altura (inclusive) si queda por encima del suelo.
    water: i32,
    cont: f32,
    cliff: f32,
    mesa: f32,
    spires: f32,
    fantasy: f32,
}

fn base(x: i32, z: i32, seed: u32) -> Base {
    let (fx, fz) = (x as f32, z as f32);
    let wx = fx + (fbm2(fx * 0.004, fz * 0.004, seed ^ S_WARP_X, 3) - 0.5) * 160.0;
    let wz = fz + (fbm2(fx * 0.004, fz * 0.004, seed ^ S_WARP_Z, 3) - 0.5) * 160.0;
    let cont = fbm2(wx * 0.0018, wz * 0.0018, seed ^ S_CONT, 5);
    let land = smoothstep(COAST, COAST + 0.06, cont);
    let inland = smoothstep(COAST + 0.03, COAST + 0.09, cont);

    let hills = fbm2(fx * 0.011, fz * 0.011, seed ^ S_HILLS, 4);
    let mut ground = SEA_LEVEL as f32 + 2.0 + land * (4.0 + hills * 22.0);

    // Costa acantilada: subida brusca justo tras la línea de costa, en escalones.
    let cliff = smoothstep(0.46, 0.56, fbm2(fx * 0.003, fz * 0.003, seed ^ S_CLIFF, 3));
    let rise = smoothstep(COAST, COAST + 0.006, cont);
    ground += cliff * rise * 18.0;
    ground = lerp(ground, terrace(ground, 9.0, 0.18), cliff);

    let mut water = SEA_LEVEL;
    let mesa = smoothstep(
        0.53,
        0.6,
        fbm2(fx * 0.0011, fz * 0.0011, seed ^ S_MESA_REGION, 3),
    ) * inland;
    let spires = smoothstep(
        0.53,
        0.6,
        fbm2(fx * 0.0011, fz * 0.0011, seed ^ S_SPIRE_REGION, 3),
    ) * inland
        * (1.0 - mesa);
    let fantasy = smoothstep(
        0.52,
        0.6,
        fbm2(fx * 0.0013, fz * 0.0013, seed ^ S_FANTASY, 3),
    ) * land;

    if cont < COAST {
        // Océano: plataforma somera junto a la costa y fondo que se hunde mar adentro.
        let deep = smoothstep(COAST, COAST - 0.1, cont);
        ground = SEA_LEVEL as f32 - 2.0 - deep * 26.0 + (hills - 0.5) * 4.0;
    } else if mesa > 0.0 {
        // Mesetas: base plana (para que las cimas lo sean) + escalones de 18 bloques.
        const STEP: f32 = 18.0;
        let floor = SEA_LEVEL as f32 + 8.0;
        let m = fbm2(fx * 0.007, fz * 0.007, seed ^ S_MESA, 4);
        let raw = smoothstep(0.42, 0.5, m) * (30.0 + 130.0 * smoothstep(0.5, 0.7, m));
        let stepped = floor + terrace(raw, STEP, 0.12);
        ground = lerp(ground, stepped, mesa);
        // Lagos colgados: solo en cimas planas y lejos del borde que cae.
        let k = (raw / STEP).floor();
        let into = raw - k * STEP;
        if mesa > 0.98 && k >= 1.0 && into > 2.5 && into < STEP * 0.88 - 1.0 {
            let ln = fbm2(fx * 0.03, fz * 0.03, seed ^ S_LAKE, 3);
            let depth = ((ln - 0.5) * 50.0).min(6.0) * smoothstep(2.5, 5.0, into);
            if depth >= 1.0 {
                let top = (floor + k * STEP) as i32;
                water = top;
                ground = top as f32 - depth;
            }
        }
    }

    Base {
        ground,
        water,
        cont,
        cliff,
        mesa,
        spires,
        fantasy,
    }
}

/// Aguja o farallón: pilar de perfil radial con estrías.
struct Pillar {
    x: f32,
    z: f32,
    r: f32,
    bottom: f32,
    top: f32,
    flutes: f32,
    phase: f32,
    /// Exponente del perfil: alto = cima plana (farallón), bajo = cono (aguja).
    sharp: i32,
}

/// Lago de cuenca circular con dique.
pub(crate) struct Basin {
    pub(crate) x: f32,
    pub(crate) z: f32,
    pub(crate) r: f32,
    pub(crate) level: i32,
}

/// Calcula el candidato a lago de cuenca de la celda `(cx, cz)`, si procede.
pub(crate) fn basin_in_cell(cx: i32, cz: i32, seed: u32) -> Option<Basin> {
    let h = hash2(cx, cz, seed ^ S_BASIN);
    if rnd(h, 3) > 0.7 {
        return None;
    }
    let (px, pz) = jitter(cx, cz, BASIN_CELL, h);
    let b = base(px as i32, pz as i32, seed);
    if b.cont < COAST + 0.03 || b.mesa > 0.1 || b.spires > 0.3 {
        return None;
    }
    Some(Basin {
        x: px,
        z: pz,
        r: 40.0 + 40.0 * rnd(h, 4),
        level: (b.ground as i32 - 2).max(SEA_LEVEL + 2),
    })
}

/// Pilar flotante colgante.
struct Floater {
    x: f32,
    z: f32,
    r: f32,
    mid: f32,
    hang: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TreeShape {
    Round,
    Umbrella,
    Conifer,
}

struct Tree {
    x: i32,
    z: i32,
    /// Primer bloque de tronco (suelo + 1).
    y: i32,
    trunk: i32,
    radius: i32,
    shape: TreeShape,
}

impl Tree {
    fn top(&self) -> i32 {
        self.y + self.trunk + self.radius + 4
    }
}

/// Columna ya resuelta.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Column {
    ground: i32,
    water: i32,
    /// Material de la cara superior; `AIR` = estratos expuestos (pared).
    top: BlockId,
    /// Bloque bajo la superficie y su espesor.
    soil: BlockId,
    soil_depth: i32,
    /// Desplazamiento de los estratos en esta columna.
    warp: i32,
    /// ¿Se tallan arcos marinos en esta columna?
    arch: bool,
    /// Roca apagada (agujas) en lugar de estratos de colores...
    muted: bool,
    /// ...con una veta oscura vertical en esta columna.
    streak: bool,
    /// Pilar flotante `[lo, hi]` (vacío si `lo > hi`).
    float_lo: i32,
    float_hi: i32,
}

/// Recorre en orden estable las celdas de lado `cell` que tocan `[x0, x1) × [z0, z1)`.
pub(crate) fn cells(x0: i32, x1: i32, z0: i32, z1: i32, cell: i32, mut f: impl FnMut(i32, i32)) {
    for cz in z0.div_euclid(cell)..=(z1 - 1).div_euclid(cell) {
        for cx in x0.div_euclid(cell)..=(x1 - 1).div_euclid(cell) {
            f(cx, cz);
        }
    }
}

/// Punto con jitter dentro de una celda (deja un margen para no pegarse al borde).
pub(crate) fn jitter(cx: i32, cz: i32, cell: i32, h: u32) -> (f32, f32) {
    let c = cell as f32;
    (
        cx as f32 * c + c * (0.15 + 0.7 * rnd(h, 1)),
        cz as f32 * c + c * (0.15 + 0.7 * rnd(h, 2)),
    )
}

/// Rasgos celulares que pueden influir en el área `[ax0, ax1) × [az0, az1)`.
///
/// Agujas, farallones, lagos de cuenca y pilares flotantes. Vive fuera de
/// [`ColumnPlan::build`] para que el mundo vertical (F13-P2, [`vertical`]) recoja
/// **exactamente** los mismos rasgos con su propio margen; el orden de recorrido es el de
/// [`cells`] y las condiciones son las mismas, así que construir un plan con el mismo área
/// devuelve el mismo resultado que antes de extraer la función.
fn features(
    ax0: i32,
    ax1: i32,
    az0: i32,
    az1: i32,
    seed: u32,
) -> (Vec<Pillar>, Vec<Basin>, Vec<Floater>) {
    let mut pillars = Vec::new();
    cells(
        ax0 - SPIRE_REACH,
        ax1 + SPIRE_REACH,
        az0 - SPIRE_REACH,
        az1 + SPIRE_REACH,
        SPIRE_CELL,
        |cx, cz| {
            let h = hash2(cx, cz, seed ^ S_SPIRE);
            let (px, pz) = jitter(cx, cz, SPIRE_CELL, h);
            let b = base(px as i32, pz as i32, seed);
            if b.spires <= 0.0 || rnd(h, 3) > b.spires * 0.8 || b.ground < b.water as f32 {
                return;
            }
            let tall = rnd(h, 4);
            let height = (25.0 + 125.0 * tall * tall) * (0.4 + 0.6 * b.spires);
            pillars.push(Pillar {
                x: px,
                z: pz,
                r: 5.0 + 6.0 * rnd(h, 5) + height * 0.08,
                bottom: b.ground - 2.0,
                top: b.ground + height,
                flutes: (5 + (h >> 28) % 5) as f32,
                phase: rnd(h, 6) * std::f32::consts::TAU,
                sharp: 1,
            });
        },
    );
    cells(
        ax0 - STACK_REACH,
        ax1 + STACK_REACH,
        az0 - STACK_REACH,
        az1 + STACK_REACH,
        STACK_CELL,
        |cx, cz| {
            let h = hash2(cx, cz, seed ^ S_STACK);
            let (px, pz) = jitter(cx, cz, STACK_CELL, h);
            let b = base(px as i32, pz as i32, seed);
            let shallow = b.cont > COAST - 0.04 && b.cont < COAST - 0.004;
            if !shallow || rnd(h, 3) > b.cliff * 0.75 {
                return;
            }
            pillars.push(Pillar {
                x: px,
                z: pz,
                r: 2.5 + 4.0 * rnd(h, 5),
                bottom: b.ground,
                top: SEA_LEVEL as f32 + 3.0 + 16.0 * rnd(h, 4),
                flutes: 4.0,
                phase: rnd(h, 6) * std::f32::consts::TAU,
                sharp: 6,
            });
        },
    );

    let mut basins = Vec::new();
    cells(
        ax0 - BASIN_REACH,
        ax1 + BASIN_REACH,
        az0 - BASIN_REACH,
        az1 + BASIN_REACH,
        BASIN_CELL,
        |cx, cz| {
            if let Some(basin) = basin_in_cell(cx, cz, seed) {
                basins.push(basin);
            }
        },
    );

    let mut floaters = Vec::new();
    cells(
        ax0 - FLOAT_REACH,
        ax1 + FLOAT_REACH,
        az0 - FLOAT_REACH,
        az1 + FLOAT_REACH,
        FLOAT_CELL,
        |cx, cz| {
            let h = hash2(cx, cz, seed ^ S_FLOAT);
            let (px, pz) = jitter(cx, cz, FLOAT_CELL, h);
            let b = base(px as i32, pz as i32, seed);
            if b.cont < COAST + 0.02 || rnd(h, 3) > 0.06 + 0.5 * b.fantasy {
                return;
            }
            let mid = 150.0 + 70.0 * rnd(h, 4);
            let hang = 14.0 + 40.0 * rnd(h, 5);
            if b.ground + 25.0 > mid - hang {
                return;
            }
            floaters.push(Floater {
                x: px,
                z: pz,
                r: 4.0 + 7.0 * rnd(h, 6),
                mid,
                hang,
            });
        },
    );
    (pillars, basins, floaters)
}

/// Columnas 2D de una columna de secciones, más los árboles que la tocan.
pub struct ColumnPlan {
    ox: i32,
    oz: i32,
    cols: Vec<Column>,
    trees: Vec<Tree>,
    strata: Vec<BlockId>,
    /// Altura máxima ocupada: por encima, las secciones son aire uniforme.
    max_y: i32,
    seed: u32,
}

impl ColumnPlan {
    pub fn build(sx: i32, sz: i32, seed: u32) -> Self {
        let ox = sx * SEC as i32;
        let oz = sz * SEC as i32;
        let (ax0, az0) = (ox - BORDER, oz - BORDER);
        let (ax1, az1) = (ax0 + SPAN as i32, az0 + SPAN as i32);

        // 1) Rasgos celulares cuyo radio de influencia alcanza el área.
        let (pillars, basins, floaters) = features(ax0, ax1, az0, az1, seed);

        // 2) Alturas finales de cada columna del área (con borde, para pendientes y copas).
        let mut grounds = vec![0i32; SPAN * SPAN];
        let mut bases = Vec::with_capacity(SPAN * SPAN);
        let mut beach = vec![false; SPAN * SPAN];
        let mut floats = vec![(1i32, 0i32); SPAN * SPAN];
        for j in 0..SPAN {
            for i in 0..SPAN {
                let (x, z) = (ax0 + i as i32, az0 + j as i32);
                let mut b = base(x, z, seed);
                let (fx, fz) = (x as f32, z as f32);
                let mut g = b.ground;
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
                            // Bala: flancos casi verticales abajo, cima redondeada.
                            p.bottom + span * (1.0 - t * t).sqrt()
                        } else {
                            p.bottom + span * (1.0 - t.powi(p.sharp))
                        }
                    } else {
                        // Faldón de derrubios al pie.
                        let s = ((1.9 - t) / 0.9).clamp(0.0, 1.0);
                        p.bottom + span * 0.1 * s * s
                    };
                    g = g.max(h);
                }
                for bs in &basins {
                    // Orilla orgánica: la distancia se deforma con ruido (nada de círculos).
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
                        b.water = b.water.max(bs.level);
                    } else if g < level + 1.0 {
                        // Dique: el agua nunca queda colgando sobre un hueco.
                        g = level + 1.0;
                    }
                    if g <= level + 2.0 {
                        beach[j * SPAN + i] = true;
                    }
                }
                for fl in &floaters {
                    let (dx, dz) = (fx - fl.x, fz - fl.z);
                    let t = (dx * dx + dz * dz).sqrt() / fl.r;
                    if t < 1.0 {
                        let hi = fl.mid + 3.0 * (1.0 - t * t);
                        let lo = fl.mid - 1.0 - fl.hang * (1.0 - t).powf(1.6);
                        floats[j * SPAN + i] = (lo as i32, hi as i32);
                        break;
                    }
                }
                grounds[j * SPAN + i] = (g.floor() as i32).clamp(1, WORLD_TOP - 8);
                bases.push(b);
            }
        }

        // 3) Superficie según pendiente y entorno.
        let mut cols = vec![Column::default(); SPAN * SPAN];
        let mut max_y = 0;
        for j in 0..SPAN {
            for i in 0..SPAN {
                let k = j * SPAN + i;
                let g = grounds[k];
                let b = &bases[k];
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
                let warp = ((fbm2(x as f32 * 0.02, z as f32 * 0.02, seed ^ S_STRATA_WARP, 2) - 0.5)
                    * 10.0) as i32;
                let water = b.water;
                let (top, soil, soil_depth) = if g < water {
                    if g >= water - 6 {
                        (SAND, SAND, 2)
                    } else {
                        (GRAVEL, GRAVEL, 1)
                    }
                } else if slope >= 3 {
                    (AIR, AIR, 0)
                } else if beach[k] || g <= SEA_LEVEL + 1 {
                    (SAND, SAND, 3)
                } else {
                    (GRASS, DIRT, 3)
                };
                let arch = b.cliff > 0.4 && b.cont > COAST && b.cont < COAST + 0.03;
                let muted = b.spires > 0.5;
                let streak =
                    muted && fbm2(x as f32 * 0.35, z as f32 * 0.35, seed ^ S_STRATA, 2) > 0.58;
                let (float_lo, float_hi) = floats[k];
                cols[k] = Column {
                    ground: g,
                    water,
                    top,
                    soil,
                    soil_depth,
                    warp,
                    arch,
                    muted,
                    streak,
                    float_lo,
                    float_hi,
                };
                max_y = max_y.max(g).max(water).max(float_hi);
            }
        }

        // 4) Árboles: anclas en rejilla con jitter, sobre la columna final.
        let mut trees = Vec::new();
        const TREE_CELL: i32 = 7;
        cells(ax0 + 1, ax1 - 1, az0 + 1, az1 - 1, TREE_CELL, |cx, cz| {
            let h = hash2(cx, cz, seed ^ S_TREE);
            let (px, pz) = jitter(cx, cz, TREE_CELL, h);
            let (tx, tz) = (px as i32, pz as i32);
            let (i, j) = (tx - ax0, tz - az0);
            if i < 1 || j < 1 || i >= SPAN as i32 - 1 || j >= SPAN as i32 - 1 {
                return;
            }
            let k = j as usize * SPAN + i as usize;
            let c = cols[k];
            if c.top != GRASS || c.ground < c.water {
                return;
            }
            let b = &bases[k];
            let forest = fbm2(px * 0.008, pz * 0.008, seed ^ S_FOREST, 3);
            let density = (smoothstep(0.38, 0.6, forest) * 0.8 + 0.1)
                * (1.0 - 0.75 * b.mesa)
                * (1.0 + 0.3 * b.spires);
            if rnd(h, 3) > density {
                return;
            }
            let pick = rnd(h, 4);
            let shape = if c.ground > SEA_LEVEL + 70 || b.mesa > 0.5 {
                if pick < 0.7 {
                    TreeShape::Conifer
                } else {
                    TreeShape::Round
                }
            } else if b.spires > 0.3 || b.fantasy > 0.5 {
                if pick < 0.55 {
                    TreeShape::Umbrella
                } else {
                    TreeShape::Round
                }
            } else if pick < 0.15 {
                TreeShape::Conifer
            } else if pick < 0.3 {
                TreeShape::Umbrella
            } else {
                TreeShape::Round
            };
            let (trunk, radius) = match shape {
                TreeShape::Round => (4 + (rnd(h, 5) * 3.0) as i32, 2 + (rnd(h, 6) * 2.0) as i32),
                TreeShape::Umbrella => (6 + (rnd(h, 5) * 4.0) as i32, 3 + (rnd(h, 6) * 2.0) as i32),
                TreeShape::Conifer => (8 + (rnd(h, 5) * 5.0) as i32, 3),
            };
            let tree = Tree {
                x: tx,
                z: tz,
                y: c.ground + 1,
                trunk,
                radius,
                shape,
            };
            max_y = max_y.max(tree.top());
            trees.push(tree);
        });

        // 5) Estratos: bandas de 2-7 bloques con material por hash (independiente de x, z).
        let mut strata = Vec::with_capacity((WORLD_TOP + 32) as usize);
        let mut band = 0u32;
        while strata.len() < (WORLD_TOP + 32) as usize {
            let h = mix(band ^ seed ^ S_STRATA);
            let thick = 2 + (h % 6) as usize;
            let m = rnd(h, 1);
            let mat = if m < 0.5 {
                STONE
            } else if m < 0.72 {
                SANDSTONE
            } else if m < 0.9 {
                ROCK
            } else {
                GRAVEL
            };
            for _ in 0..thick {
                strata.push(mat);
            }
            band += 1;
        }

        Self {
            ox,
            oz,
            cols,
            trees,
            strata,
            max_y,
            seed,
        }
    }

    #[inline]
    fn strata_at(&self, y: i32) -> BlockId {
        self.strata[(y + 16).clamp(0, self.strata.len() as i32 - 1) as usize]
    }

    /// Roca de la columna: estratos de colores, o roca apagada en las agujas (la veta
    /// oscura la decide el plan por columna, así salen estrías verticales).
    #[inline]
    fn rock_at(&self, c: &Column, y: i32) -> BlockId {
        if !c.muted {
            self.strata_at(y + c.warp)
        } else if c.streak {
            ROCK
        } else {
            STONE
        }
    }

    /// Rellena la sección `sy` de esta columna.
    pub fn section(&self, sy: i32) -> Section {
        if !(0..SECTIONS_HIGH).contains(&sy) {
            return Section::uniform(AIR);
        }
        let y0 = sy * SEC as i32;
        if y0 > self.max_y {
            return Section::uniform(AIR);
        }
        let mut raw = vec![AIR; SEC_VOLUME];
        for lz in 0..SEC {
            for lx in 0..SEC {
                let c = &self.cols[(lz + BORDER as usize) * SPAN + lx + BORDER as usize];
                let (x, z) = (self.ox + lx as i32, self.oz + lz as i32);
                for ly in 0..SEC {
                    let y = y0 + ly as i32;
                    let mut b = if y <= c.ground {
                        if y == 0 {
                            STONE
                        } else if y == c.ground && c.top != AIR {
                            c.top
                        } else if y > c.ground - c.soil_depth {
                            c.soil
                        } else {
                            self.rock_at(c, y)
                        }
                    } else if y <= c.water {
                        WATER
                    } else if y >= c.float_lo && y <= c.float_hi {
                        if y == c.float_hi {
                            GRASS
                        } else if y >= c.float_hi - 2 {
                            DIRT
                        } else {
                            self.rock_at(c, y)
                        }
                    } else {
                        AIR
                    };
                    // Arcos marinos: túneles en la franja del mar dentro del acantilado.
                    if c.arch
                        && b != AIR
                        && b != WATER
                        && (SEA_LEVEL - 3..SEA_LEVEL + 12).contains(&y)
                    {
                        let fade = 1.0 - (y - SEA_LEVEL - 3).abs() as f32 / 10.0;
                        let n = value_noise3(
                            x as f32 / 9.0,
                            y as f32 / 6.0,
                            z as f32 / 9.0,
                            self.seed ^ S_ARCH,
                        );
                        if n * fade.max(0.0) > 0.5 {
                            b = if y <= SEA_LEVEL { WATER } else { AIR };
                        }
                    }
                    raw[idx(lx, ly, lz)] = b;
                }
            }
        }
        for t in &self.trees {
            if t.top() < y0 || t.y > y0 + SEC as i32 - 1 {
                continue;
            }
            self.stamp_tree(t, y0, &mut raw);
        }
        Section::from_raw(&raw)
    }

    fn stamp_tree(&self, t: &Tree, y0: i32, raw: &mut [BlockId]) {
        let mut put = |x: i32, y: i32, z: i32, b: BlockId| {
            let (lx, ly, lz) = (x - self.ox, y - y0, z - self.oz);
            if !(0..SEC as i32).contains(&lx)
                || !(0..SEC as i32).contains(&ly)
                || !(0..SEC as i32).contains(&lz)
            {
                return;
            }
            let i = idx(lx as usize, ly as usize, lz as usize);
            // Las hojas solo ocupan aire; el tronco también desplaza hojas.
            if raw[i] == AIR || (b == WOOD && raw[i] == LEAVES) {
                raw[i] = b;
            }
        };
        let r = t.radius;
        let crown = t.y + t.trunk;
        for dy in -r - 1..=r + 3 {
            let y = crown + dy;
            for dz in -r..=r {
                for dx in -r..=r {
                    let (x, z) = (t.x + dx, t.z + dz);
                    let d2 = (dx * dx + dz * dz) as f32;
                    let inside = match t.shape {
                        TreeShape::Round => {
                            let (rh, rv) = (r as f32 + 0.5, r as f32 * 0.8 + 0.5);
                            let dyf = (dy - 1) as f32;
                            d2 / (rh * rh) + dyf * dyf / (rv * rv) <= 1.0
                        }
                        TreeShape::Umbrella => {
                            let rr = r as f32 + 0.5;
                            (dy == 0 && d2 <= rr * rr) || (dy == 1 && d2 <= (rr - 1.2).powi(2))
                        }
                        TreeShape::Conifer => {
                            let rr =
                                (r as f32 + 0.3) * (1.0 - (dy + r + 1) as f32 / (2 * r + 5) as f32);
                            dy >= -r - 1 && (d2 <= rr * rr || (dx == 0 && dz == 0 && dy <= r + 2))
                        }
                    };
                    if inside && (hash3(x, y, z, self.seed ^ S_LEAF) & 15) != 0 {
                        put(x, y, z, LEAVES);
                    }
                }
            }
        }
        let trunk_top = match t.shape {
            TreeShape::Conifer => crown + r,
            _ => crown,
        };
        for y in t.y..trunk_top {
            put(t.x, y, t.z, WOOD);
        }
    }
}

/// Altura aproximada del terreno (sin rasgos celulares ni árboles).
pub fn base_height(x: i32, z: i32, seed: u32) -> i32 {
    base(x, z, seed).ground as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dos planes vecinos deben resolver igual las columnas que comparten en su borde:
    /// si un rasgo alcanza más lejos que su `*_REACH`, aparecen costuras entre columnas.
    #[test]
    fn los_planes_vecinos_coinciden_en_el_borde() {
        for seed in [7, 20261027] {
            for &(sx, sz) in &[(0, 0), (-3, 5), (7, -2), (12, 20), (-15, -9), (22, 6)] {
                let a = ColumnPlan::build(sx, sz, seed);
                for (dx, dz) in [(1, 0), (0, 1)] {
                    let b = ColumnPlan::build(sx + dx, sz + dz, seed);
                    // Solo el interior tiene vecinos suficientes para calcular la pendiente.
                    for j in 1..SPAN - 1 {
                        for i in 1..SPAN - 1 {
                            let bi = i as i32 - dx * SEC as i32;
                            let bj = j as i32 - dz * SEC as i32;
                            if (1..SPAN as i32 - 1).contains(&bi)
                                && (1..SPAN as i32 - 1).contains(&bj)
                            {
                                assert_eq!(a.cols[j * SPAN + i], b.cols[bj as usize * SPAN + bi as usize],
                                    "costura seed={seed} sección=({sx},{sz}) vecina=({dx},{dz}) i={i} j={j}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn generate_column_equivale_a_secciones_sueltas() {
        let seed = 7;
        for &(sx, sz) in &[(0, 0), (4, -6), (-11, 3)] {
            let plan = ColumnPlan::build(sx, sz, seed);
            for sy in 0..SECTIONS_HIGH {
                let suelta = super::super::generate_section(
                    super::super::WorldKind::Scenic,
                    sx,
                    sy,
                    sz,
                    seed,
                );
                let de_plan = plan.section(sy);
                for y in 0..SEC {
                    for z in 0..SEC {
                        for x in 0..SEC {
                            assert_eq!(suelta.get(x, y, z), de_plan.get(x, y, z));
                        }
                    }
                }
            }
        }
    }

    /// Los árboles que cruzan el borde de una sección se dibujan igual desde las dos.
    #[test]
    fn los_arboles_no_se_cortan_entre_secciones() {
        let seed = 20261027;
        let mut comparados = 0;
        for sx in -4..4 {
            for sz in -4..4 {
                let a = ColumnPlan::build(sx, sz, seed);
                let b = ColumnPlan::build(sx + 1, sz, seed);
                let ta: Vec<_> = a.trees.iter().map(|t| (t.x, t.z, t.y, t.trunk)).collect();
                for t in &b.trees {
                    let ox_b = (sx + 1) * SEC as i32;
                    // Árboles de B cuya copa puede asomar en A.
                    if t.x - t.radius < ox_b {
                        assert!(
                            ta.contains(&(t.x, t.z, t.y, t.trunk)),
                            "árbol en ({}, {}) falta en la sección vecina",
                            t.x,
                            t.z
                        );
                        comparados += 1;
                    }
                }
            }
        }
        assert!(comparados > 0, "la prueba no comparó ningún árbol");
    }
}
