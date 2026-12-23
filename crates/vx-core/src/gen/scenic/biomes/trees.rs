//! Árboles del mundo de biomas (F13-P6a): descripción en **partes** y siluetas por especie.
//!
//! Un árbol no se dibuja directamente en la sección: se **describe** como un
//! `TreeBlueprint` (especie + lista de `TreePart`) y el plan de la columna lo estampa. Eso
//! deja el gancho de **P6b** preparado: las partes de hoy son cajas de bloques completos
//! (`size` en bloques), y P6b podrá emitir ramas con `size` en **octavos** (formas F6) sin
//! tocar el generador ni la colocación: solo hay que añadir variantes de `PartKind` y
//! aprender a escribirlas en el estampado.
//!
//! **Tamaño fino (P6b), regla dura:** hoy todas las partes son cajas de **bloques enteros**
//! (`size` con valores >= 1). Si P6b añade tamaño en octavos para las formas F6, los tres
//! lados tendrán que ser **SIEMPRE PARES** (2, 4, 6, ..., 16 octavos; nunca 1, 3, 5, …): un
//! lado impar rompe la rejilla de medios bloques y deja costuras entre secciones.
//!
//! Reglas:
//!
//! * **Función pura**: todo sale de `hash3`/`hash2` y de `rnd(seed, sal)`, sin RNG ni
//!   estado. Dos llamadas con la misma ancla dan exactamente el mismo árbol.
//! * **Variedad**: la altura, el radio y la altura de copa se sortean con una **campana**
//!   (media de dos hashes), así la mayoría son medianos y unos pocos salen emergentes; la copa
//!   se desplaza respecto del tronco, se compone de varios pisos/lóbulos y la tasa de huecos
//!   (1 de cada 5..13 bloques no se pone) es distinta por ancla.
//! * **Inclinación**: robles viejos, pinos de ladera, acacias, palmeras, árboles muertos y
//!   mangles quiebran el tronco; hay ramas cortas (`PartKind::Branch`) y raíces
//!   (`PartKind::Root`) donde tienen sentido.
//! * **Alcance acotado**: ninguna parte se aleja más de `MAX_REACH` bloques en horizontal
//!   (x o z) de la esquina mínima del tronco. El plan reserva `super::BORDER` columnas de
//!   margen para que las copas crucen el borde de la sección sin cortarse; una de holgura se
//!   queda aquí, y el test unitario del final lo verifica.
//! * **Copas huecas**: ~1 de cada 5-13 bloques de copa no se pone, así que dos copas vecinas
//!   que se solapan se entretejen en vez de quedar macizas.
//! * **Troncos de 1-2 bloques de ancho** (selva 2×2; el resto 1×1).

use super::super::vertical::SEA_LEVEL;
use super::super::{hash3, rnd};

use crate::{
    BlockId, CACTUS, LEAVES, LEAVES_ACACIA, LEAVES_BIRCH, LEAVES_JUNGLE, LEAVES_PALM, LEAVES_PINE,
    LEAVES_SWAMP, WOOD, WOOD_ACACIA, WOOD_BIRCH, WOOD_DEAD, WOOD_JUNGLE, WOOD_PALM, WOOD_PINE,
};

/// Especies de árbol (y matorral) del mundo de biomas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Species {
    /// Roble de copa redonda.
    Oak,
    /// Abedul esbelto de copa pequeña.
    Birch,
    /// Pino/abeto de copa cónica por pisos.
    Pine,
    /// Árbol de selva: tronco 2×2, copa ancha y lianas.
    Jungle,
    /// Acacia de copa plana.
    Acacia,
    /// Palmera de tronco curvo y corona radial.
    Palm,
    /// Cactus con brazos.
    Cactus,
    /// Árbol muerto (sin hojas).
    Dead,
    /// Árbol de pantano: tronco inclinado y copa rala.
    SwampTree,
    /// Matorral bajo (bola de hojas).
    Shrub,
}

impl Species {
    /// Nombre legible.
    pub const fn name(self) -> &'static str {
        match self {
            Species::Oak => "roble",
            Species::Birch => "abedul",
            Species::Pine => "pino",
            Species::Jungle => "arbol de selva",
            Species::Acacia => "acacia",
            Species::Palm => "palmera",
            Species::Cactus => "cactus",
            Species::Dead => "arbol muerto",
            Species::SwampTree => "arbol de pantano",
            Species::Shrub => "matorral",
        }
    }
}

/// Tipo de parte: lo que P6b usará para decidir la forma fina.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    /// Tronco (bloques verticales de 1-2 de ancho).
    Trunk,
    /// Rama (hoy bloques; en P6b, formas F6 pares de 1/8).
    Branch,
    /// Copa (hojas).
    Canopy,
    /// Liana colgante (hojas).
    Vine,
    /// Cuerpo o brazo de cactus.
    Cactus,
    /// Raíz (hoy bloque de tronco; en P6b, forma fina).
    Root,
}

/// Una parte del árbol: caja de `size` bloques desde `(x, y, z)`.
///
/// **Gancho de P6b:** hoy `size` está en bloques (1..=6) y el estampado escribe vóxeles. Para
/// ramas finas habrá que añadir un campo de fracción (octavos) o un `PartKind` nuevo y que el
/// estampado escriba la forma F6; la lista de partes no cambia de forma. Si algún día se
/// añaden tamaños finos, sus tres lados deben ser SIEMPRE pares (ver la cabecera del módulo).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreePart {
    /// Qué es (tronco, rama, copa…).
    pub kind: PartKind,
    /// Esquina mínima en coordenadas de bloque.
    pub x: i32,
    /// Altura de la esquina mínima.
    pub y: i32,
    /// Coordenada Z de la esquina mínima.
    pub z: i32,
    /// Tamaño en bloques de la caja.
    pub size: [u8; 3],
    /// Material con el que se escribe.
    pub material: BlockId,
}

/// Árbol ya resuelto: sus partes y su caja envolvente.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeBlueprint {
    /// Especie de la que sale.
    pub species: Species,
    /// Primer bloque de tronco (suelo + 1).
    pub base_y: i32,
    /// Caja envolvente `[min_x, min_y, min_z, max_x, max_y, max_z]` (inclusive) de las
    /// partes de bloque.
    pub bounds: [i32; 6],
    /// P6b: caja envolvente de bloques **y** piezas finas (celdas). Es la que decide qué
    /// secciones estampan el árbol.
    pub reach: [i32; 6],
    /// Partes, en orden de emisión (tronco primero).
    ///
    /// Desde P6b las ramas (`PartKind::Branch`) siguen aquí como **descripción lógica**
    /// (la celda que ocupan), pero no se estampan como bloques: su geometría está en `fine`.
    pub parts: Vec<TreePart>,
    /// P6b: piezas finas (formas F6) de ramas, puntas y pie del tronco.
    pub fine: Vec<FinePart>,
}

/// Pieza fina de P6b: una caja **dentro de una sola celda**, en dieciseisavos de bloque de
/// mundo. Origen y tamaño son pares en los tres ejes (la rejilla de F6), y la caja nunca
/// cruza el borde de su celda.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FinePart {
    /// Rama, raíz o pie del tronco.
    pub kind: PartKind,
    /// Esquina mínima en dieciseisavos de bloque de mundo (`celda * 16 + desplazamiento`).
    pub origin: [i32; 3],
    /// Tamaño en dieciseisavos (2..=16, par).
    pub size: [u8; 3],
    /// Material (madera de la especie).
    pub material: BlockId,
}

impl FinePart {
    /// Celda de bloque que contiene la pieza.
    #[inline]
    pub fn cell(&self) -> [i32; 3] {
        self.origin.map(|v| v.div_euclid(16))
    }
}

/// Lista de partes en construcción: las cajas de bloque (a las que se accede como un
/// `Vec<TreePart>`, así los ayudantes de copa y tronco no cambian) y las piezas finas.
#[derive(Default)]
pub struct Parts {
    list: Vec<TreePart>,
    fine: Vec<FinePart>,
}

impl std::ops::Deref for Parts {
    type Target = Vec<TreePart>;
    fn deref(&self) -> &Self::Target {
        &self.list
    }
}

impl std::ops::DerefMut for Parts {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.list
    }
}

impl TreeBlueprint {
    /// ¿Su caja envolvente toca la sección `[ox, ox+31] × [y0, y1] × [oz, oz+31]`?
    #[inline]
    pub fn touches(&self, ox: i32, y0: i32, y1: i32, oz: i32) -> bool {
        let b = self.reach;
        !(b[3] < ox
            || b[0] > ox + crate::SEC as i32 - 1
            || b[5] < oz
            || b[2] > oz + crate::SEC as i32 - 1
            || b[4] < y0
            || b[1] > y1)
    }
}

/// Alcance horizontal máximo de una parte desde la esquina mínima del tronco, en x y en z.
///
/// El plan de la columna reserva `super::BORDER` (7) columnas de margen alrededor de la
/// sección para que las copas crucen el borde sin cortarse; aquí se usa una menos, así que la
/// silueta entera cabe con holgura. El test unitario de este módulo lo comprueba.
const MAX_REACH: i32 = super::BORDER - 1;

/// Construye el plano de un árbol. `seed` es la semilla del ancla (`hash2` de la celda).
pub fn blueprint(seed: u32, species: Species, x: i32, z: i32, base_y: i32) -> TreeBlueprint {
    let mut parts = Parts::default();
    match species {
        Species::Oak => oak(&mut parts, seed, x, z, base_y),
        Species::Birch => birch(&mut parts, seed, x, z, base_y),
        Species::Pine => pine(&mut parts, seed, x, z, base_y),
        Species::Jungle => jungle(&mut parts, seed, x, z, base_y),
        Species::Acacia => acacia(&mut parts, seed, x, z, base_y),
        Species::Palm => palm(&mut parts, seed, x, z, base_y),
        Species::Cactus => cactus(&mut parts, seed, x, z, base_y),
        Species::Dead => dead_branched(&mut parts, seed, x, z, base_y),
        Species::SwampTree => dead(&mut parts, seed, x, z, base_y, true),
        Species::Shrub => shrub(&mut parts, seed, x, z, base_y),
    }
    if species_has_flare(species) {
        root_flare(&mut parts, seed, x, z, base_y, species);
    }
    let mut bounds = [i32::MAX, i32::MAX, i32::MAX, i32::MIN, i32::MIN, i32::MIN];
    for part in parts.list.iter() {
        bounds[0] = bounds[0].min(part.x);
        bounds[1] = bounds[1].min(part.y);
        bounds[2] = bounds[2].min(part.z);
        bounds[3] = bounds[3].max(part.x + i32::from(part.size[0]) - 1);
        bounds[4] = bounds[4].max(part.y + i32::from(part.size[1]) - 1);
        bounds[5] = bounds[5].max(part.z + i32::from(part.size[2]) - 1);
    }
    let mut reach = bounds;
    for fine in &parts.fine {
        let cell = fine.cell();
        reach[0] = reach[0].min(cell[0]);
        reach[1] = reach[1].min(cell[1]);
        reach[2] = reach[2].min(cell[2]);
        reach[3] = reach[3].max(cell[0]);
        reach[4] = reach[4].max(cell[1]);
        reach[5] = reach[5].max(cell[2]);
    }
    TreeBlueprint {
        species,
        base_y,
        bounds,
        reach,
        parts: parts.list,
        fine: parts.fine,
    }
}

/// Añade una caja de 1×1×1.
#[inline]
fn cell(parts: &mut Parts, kind: PartKind, x: i32, y: i32, z: i32, material: BlockId) {
    parts.push(TreePart {
        kind,
        x,
        y,
        z,
        size: [1, 1, 1],
        material,
    });
}

/// Añade una caja de `size` bloques.
#[inline]
fn band(
    parts: &mut Parts,
    kind: PartKind,
    x: i32,
    y: i32,
    z: i32,
    size: [u8; 3],
    material: BlockId,
) {
    parts.push(TreePart {
        kind,
        x,
        y,
        z,
        size,
        material,
    });
}

/// Copa elipsoidal con huecos deterministas (1 de cada `hole` bloques no se pone).
#[allow(clippy::too_many_arguments)]
fn blob(
    parts: &mut Parts,
    seed: u32,
    salt: u32,
    kind: PartKind,
    cx: i32,
    cy: i32,
    cz: i32,
    rx: i32,
    ry: i32,
    rz: i32,
    material: BlockId,
    hole: u32,
) {
    let (rx, ry, rz) = (rx.max(1) as i64, ry.max(1) as i64, rz.max(1) as i64);
    let limit = rx * rx * ry * ry * rz * rz;
    for dy in -ry..=ry {
        for dz in -rz..=rz {
            for dx in -rx..=rx {
                let value = dx * dx * ry * ry * rz * rz
                    + dy * dy * rx * rx * rz * rz
                    + dz * dz * rx * rx * ry * ry;
                if value > limit {
                    continue;
                }
                let (wx, wy, wz) = (cx + dx as i32, cy + dy as i32, cz + dz as i32);
                // Hueco determinista: 1 de cada `hole` bloques de copa no se pone.
                if hash3(wx, wy, wz, seed ^ salt).is_multiple_of(hole.max(1)) {
                    continue;
                }
                cell(parts, kind, wx, wy, wz, material);
            }
        }
    }
}

/// Disco plano de hojas de radio `r` y `thickness` capas.
#[allow(clippy::too_many_arguments)]
fn disc(
    parts: &mut Parts,
    seed: u32,
    salt: u32,
    cx: i32,
    cy: i32,
    cz: i32,
    r: i32,
    thickness: i32,
    material: BlockId,
    hole: u32,
) {
    let r = r.max(1);
    for dy in 0..thickness {
        for dz in -r..=r {
            for dx in -r..=r {
                if dx * dx + dz * dz > r * r {
                    continue;
                }
                if dy > 0 && dx * dx + dz * dz > (r - 1) * (r - 1) {
                    continue;
                }
                let (wx, wy, wz) = (cx + dx, cy + dy, cz + dz);
                if hash3(wx, wy, wz, seed ^ salt).is_multiple_of(hole.max(1)) {
                    continue;
                }
                cell(parts, PartKind::Canopy, wx, wy, wz, material);
            }
        }
    }
}

/// Entero uniforme en `[lo, hi]` a partir de la semilla del ancla.
#[inline]
fn between(seed: u32, salt: u32, lo: i32, hi: i32) -> i32 {
    if hi <= lo {
        return lo;
    }
    let span = (hi - lo + 1) as f32;
    let v = (lo as f32 + rnd(seed, salt) * span).floor();
    (v as i32).clamp(lo, hi)
}

/// Entero en `[lo, hi]` con distribución de **campana** (media de dos hashes): la mayoría de
/// los árboles salen medianos y solo unos pocos en los extremos (emergentes o enanos).
#[inline]
fn bell(seed: u32, salt: u32, lo: i32, hi: i32) -> i32 {
    if hi <= lo {
        return lo;
    }
    let span = (hi - lo + 1) as f32;
    let u = (rnd(seed, salt) + rnd(seed, salt ^ 0x9E37_79B9)) * 0.5;
    let v = (lo as f32 + u * span).floor();
    (v as i32).clamp(lo, hi)
}

/// ¿Ocurre el suceso de probabilidad `p` en esta ancla?
#[inline]
fn maybe(seed: u32, salt: u32, p: f32) -> bool {
    rnd(seed, salt) < p
}

/// Signo ±1 derivado del ancla (inclinaciones y ramas).
#[inline]
fn side(seed: u32, salt: u32) -> i32 {
    if rnd(seed, salt) < 0.5 {
        -1
    } else {
        1
    }
}

/// Eje horizontal del ancla: 0 = x, 1 = z.
#[inline]
fn axis(seed: u32, salt: u32) -> usize {
    if rnd(seed, salt) < 0.5 {
        0
    } else {
        1
    }
}

/// Desplazamiento de un centro de copa respecto del ancla en un eje.
///
/// `base` es lo que ya se ha desplazado el tronco en ese eje y `r` el radio de la copa; el
/// resultado se acota para que `|base + desplazamiento| + r <= MAX_REACH`.
#[inline]
fn crown_shift(seed: u32, salt: u32, base: i32, r: i32, range: i32) -> i32 {
    let room = (MAX_REACH - r - base.abs()).clamp(0, range.max(0));
    if room == 0 {
        0
    } else {
        between(seed, salt, -room, room)
    }
}

/// Acota un desplazamiento adicional `shift` para que un centro ya desplazado `base`, con
/// radio `r`, no se salga de `MAX_REACH` (lóbulos de copa y matorrales).
#[inline]
fn clamp_shift(base: i32, shift: i32, r: i32) -> i32 {
    let limit = MAX_REACH - r;
    shift.clamp(-limit - base, limit - base)
}

/// ¿Cae el punto `(px, pz)` dentro del alcance horizontal del ancla `(ax, az)`?
#[inline]
fn inside_reach(px: i32, pz: i32, ax: i32, az: i32) -> bool {
    (px - ax).abs() <= MAX_REACH && (pz - az).abs() <= MAX_REACH
}

/// Tramo vertical de tronco de `width`×`width` desde `(x, y, z)`.
fn trunk(parts: &mut Parts, x: i32, y: i32, z: i32, width: u8, len: i32, material: BlockId) {
    band(
        parts,
        PartKind::Trunk,
        x,
        y,
        z,
        [width, len.max(1) as u8, width],
        material,
    );
}

/// Rama (P6b): avanza `len` pasos en la horizontal `(dx, dz)` y sube o baja un bloque cada
/// dos pasos (`rise`).
///
/// La celda de cada paso queda en `parts` como `PartKind::Branch` (descripción lógica, la de
/// siempre) y la **geometría** es un camino de piezas finas: tramos horizontales, un escalón
/// vertical tras cada dos pasos y una punta más fina, con el grosor afinándose de 8/16 a 4/16
/// de bloque. El escalón es el que da la silueta en zigzag de las ramas de bloque finas.
#[allow(clippy::too_many_arguments)]
fn limb(
    parts: &mut Parts,
    x: i32,
    y: i32,
    z: i32,
    dx: i32,
    dz: i32,
    len: i32,
    rise: i32,
    material: BlockId,
) {
    let (mut bx, mut bz, mut by) = (x, z, y);
    for step in 1..=len.max(1) {
        bx += dx;
        bz += dz;
        if step % 2 == 0 {
            by += rise;
        }
        cell(parts, PartKind::Branch, bx, by, bz, material);
    }
    let mut path = Vec::with_capacity(len.max(1) as usize * 2 + 1);
    let (mut cx, mut cy, mut cz) = (x, y, z);
    for step in 1..=len.max(1) {
        cx += dx;
        cz += dz;
        path.push([cx, cy, cz]);
        if step % 2 == 0 && rise != 0 {
            cy += rise;
            path.push([cx, cy, cz]);
        }
    }
    // Punta: una celda más, hacia arriba si la rama sube o sigue recta, en la misma dirección
    // si baja (rama vencida).
    let tip = if rise >= 0 {
        [cx, cy + 1, cz]
    } else {
        [cx + dx, cy, cz + dz]
    };
    if inside_reach(tip[0], tip[2], x, z) {
        path.push(tip);
    }
    let n = path.len();
    let thick: Vec<u8> = (0..n)
        .map(|i| if i + 1 < n && i * 2 < n { 8 } else { 4 })
        .collect();
    fine_run(parts, PartKind::Branch, material, [x, y, z], &path, &thick);
}

/// Camino de piezas finas: cada celda de `cells` recibe un tramo recto o un codo según de dónde
/// viene y adónde va. `start` es la celda anterior a la primera (el tronco), de la que sale.
fn fine_run(
    parts: &mut Parts,
    kind: PartKind,
    material: BlockId,
    start: [i32; 3],
    cells: &[[i32; 3]],
    thick: &[u8],
) {
    for (i, &here) in cells.iter().enumerate() {
        let prev = if i == 0 { start } else { cells[i - 1] };
        let dir_in = [here[0] - prev[0], here[1] - prev[1], here[2] - prev[2]];
        let dir_out = cells
            .get(i + 1)
            .map(|next| [next[0] - here[0], next[1] - here[1], next[2] - here[2]]);
        segment(parts, kind, material, here, dir_in, dir_out, thick[i]);
    }
}

/// Eje de una dirección unitaria de eje (`None` si no es de eje).
#[inline]
fn axis_of(dir: [i32; 3]) -> Option<usize> {
    let nonzero = dir.iter().filter(|&&v| v != 0).count();
    if nonzero != 1 || dir.iter().any(|v| v.abs() > 1) {
        return None;
    }
    (0..3).find(|&a| dir[a] != 0)
}

/// Tramo de rama en una celda, de grosor `t` (4, 8 o 12: centrado en una rejilla par).
///
/// Recto: una pieza de lado a lado. Codo: la pieza de entrada llega hasta el borde lejano del
/// núcleo central y la de salida arranca ahí, sin solaparse. Punta (`dir_out = None`): solo la
/// pieza de entrada, que termina en el centro de la celda.
fn segment(
    parts: &mut Parts,
    kind: PartKind,
    material: BlockId,
    cell_at: [i32; 3],
    dir_in: [i32; 3],
    dir_out: Option<[i32; 3]>,
    t: u8,
) {
    let Some(ain) = axis_of(dir_in) else {
        return;
    };
    let (lo_c, hi_c) = (8 - t / 2, 8 + t / 2);
    let mut push = |along: usize, range: (u8, u8)| {
        let mut lo = [lo_c; 3];
        let mut hi = [hi_c; 3];
        lo[along] = range.0;
        hi[along] = range.1;
        fine_box(parts, kind, material, cell_at, lo, hi);
    };
    let entry = if dir_in[ain] > 0 {
        (0, hi_c)
    } else {
        (lo_c, 16)
    };
    match dir_out {
        Some(out) if out == dir_in => push(ain, (0, 16)),
        Some(out) => {
            push(ain, entry);
            if let Some(aout) = axis_of(out).filter(|&a| a != ain) {
                let exit = if out[aout] > 0 { (hi_c, 16) } else { (0, lo_c) };
                push(aout, exit);
            }
        }
        None => push(ain, entry),
    }
}

/// Añade una caja fina `[lo, hi)` (dieciseisavos, pares) dentro de la celda `cell_at`.
fn fine_box(
    parts: &mut Parts,
    kind: PartKind,
    material: BlockId,
    cell_at: [i32; 3],
    lo: [u8; 3],
    hi: [u8; 3],
) {
    debug_assert!(
        (0..3).all(|a| lo[a].is_multiple_of(2)
            && hi[a].is_multiple_of(2)
            && lo[a] < hi[a]
            && hi[a] <= 16),
        "caja fina fuera de la rejilla par: {lo:?}..{hi:?}"
    );
    parts.fine.push(FinePart {
        kind,
        origin: std::array::from_fn(|a| cell_at[a] * 16 + i32::from(lo[a])),
        size: std::array::from_fn(|a| hi[a] - lo[a]),
        material,
    });
}

/// ¿La especie lleva pie de tronco ensanchado?
fn species_has_flare(species: Species) -> bool {
    matches!(
        species,
        Species::Oak
            | Species::Birch
            | Species::Pine
            | Species::Jungle
            | Species::Acacia
            | Species::Dead
    )
}

/// Pie del tronco (P6b): contrafuertes bajos de madera pegados a la base, en algunas de las
/// caras del tronco. Son piezas finas `PartKind::Root`; el estampado solo las pone si debajo
/// hay suelo (en ladera no quedan flotando).
fn root_flare(parts: &mut Parts, seed: u32, x: i32, z: i32, base_y: i32, species: Species) {
    let Some(material) = parts
        .list
        .iter()
        .find(|p| p.kind == PartKind::Trunk)
        .map(|p| p.material)
    else {
        return;
    };
    let width = if species == Species::Jungle { 2 } else { 1 };
    let mut k = 0u32;
    for (axis_i, sign) in [(0usize, 1i32), (0, -1), (2, 1), (2, -1)] {
        for along in 0..width {
            k += 1;
            if !maybe(seed, 0x3A0 + k, 0.6) {
                continue;
            }
            let mut cell_at = [x, base_y, z];
            let other = if axis_i == 0 { 2 } else { 0 };
            cell_at[other] += along;
            cell_at[axis_i] += if sign > 0 { width } else { -1 };
            let length = [6u8, 8, 10][between(seed, 0x3B0 + k, 0, 2) as usize];
            let height = [4u8, 6, 8][between(seed, 0x3C0 + k, 0, 2) as usize];
            let side_w = if maybe(seed, 0x3D0 + k, 0.5) { 8u8 } else { 12 };
            let mut lo = [0u8; 3];
            let mut hi = [16u8; 3];
            lo[1] = 0;
            hi[1] = height;
            let (o0, o1) = ((16 - side_w) / 2, (16 + side_w) / 2);
            lo[other] = o0;
            hi[other] = o1;
            if sign > 0 {
                lo[axis_i] = 0;
                hi[axis_i] = length;
            } else {
                lo[axis_i] = 16 - length;
                hi[axis_i] = 16;
            }
            fine_box(parts, PartKind::Root, material, cell_at, lo, hi);
        }
    }
}

/// Raíz zancuda: sale `len` bloques en horizontal de la base y sube `rise` en el extremo
/// (raíces de selva y del mangle del pantano).
#[allow(clippy::too_many_arguments)]
fn prop_root(
    parts: &mut Parts,
    x: i32,
    y: i32,
    z: i32,
    dx: i32,
    dz: i32,
    len: i32,
    rise: i32,
    material: BlockId,
) {
    let mut bx = x;
    let mut bz = z;
    for _ in 0..len.max(1) {
        bx += dx;
        bz += dz;
        cell(parts, PartKind::Root, bx, y, bz, material);
    }
    for step in 1..=rise.max(1) {
        cell(parts, PartKind::Root, bx, y + step, bz, material);
    }
}

/// Ocho direcciones horizontales (ejes y diagonales) para repartir las ramas alrededor del
/// tronco. Avanzar `+3` en el índice reparte bien hasta ocho ramas.
const DIRS8: [(i32, i32); 8] = [
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
    (0, -1),
    (1, -1),
];

/// Rama ramificada (P6b): un camino en zigzag desde la celda de tronco `from` en la dirección
/// `dir` (eje o diagonal; las diagonales alternan un paso en x y otro en z), de hasta `len`
/// pasos horizontales, con un escalón hacia arriba antes de cada paso con probabilidad `up`.
/// Emite las celdas lógicas (`PartKind::Branch`) y la geometría fina, que se afina de 12/16
/// (junto al tronco) a 8/16 y a 4/16 en la punta. Se corta antes de salir del alcance del
/// ancla. Devuelve el camino.
#[allow(clippy::too_many_arguments)]
fn grow_branch(
    parts: &mut Parts,
    seed: u32,
    salt: u32,
    anchor: (i32, i32),
    from: [i32; 3],
    dir: (i32, i32),
    len: i32,
    up: f32,
    material: BlockId,
) -> Vec<[i32; 3]> {
    let mut path = Vec::with_capacity(len.max(1) as usize * 2);
    let mut cur = from;
    let diagonal = dir.0 != 0 && dir.1 != 0;
    let mut x_turn = maybe(seed, salt, 0.5);
    for step in 0..len.max(1) {
        if step > 0 && maybe(seed, salt.wrapping_add(0x10 + step as u32), up) {
            cur[1] += 1;
            path.push(cur);
        }
        let mut next = cur;
        if diagonal {
            if x_turn {
                next[0] += dir.0;
            } else {
                next[2] += dir.1;
            }
            x_turn = !x_turn;
        } else {
            next[0] += dir.0;
            next[2] += dir.1;
        }
        if !inside_reach(next[0], next[2], anchor.0, anchor.1) {
            break;
        }
        cur = next;
        path.push(cur);
    }
    for c in &path {
        cell(parts, PartKind::Branch, c[0], c[1], c[2], material);
    }
    let n = path.len();
    let thick: Vec<u8> = (0..n)
        .map(|i| {
            if i * 3 < n {
                12
            } else if i * 3 < 2 * n {
                8
            } else {
                4
            }
        })
        .collect();
    fine_run(parts, PartKind::Branch, material, from, &path, &thick);
    path
}

/// Ramita (P6b): sale de `from` en la horizontal `dir`, `len` celdas, y termina subiendo una;
/// toda de 4/16. Devuelve la punta, si cabe en el alcance.
fn twig(
    parts: &mut Parts,
    anchor: (i32, i32),
    from: [i32; 3],
    dir: (i32, i32),
    len: i32,
    material: BlockId,
) -> Option<[i32; 3]> {
    let mut path = Vec::with_capacity(len.max(1) as usize + 1);
    let mut cur = from;
    for _ in 0..len.max(1) {
        let next = [cur[0] + dir.0, cur[1], cur[2] + dir.1];
        if !inside_reach(next[0], next[2], anchor.0, anchor.1) {
            break;
        }
        cur = next;
        path.push(cur);
    }
    path.first()?;
    path.push([cur[0], cur[1] + 1, cur[2]]);
    for c in &path {
        cell(parts, PartKind::Branch, c[0], c[1], c[2], material);
    }
    let thick = vec![4u8; path.len()];
    fine_run(parts, PartKind::Branch, material, from, &path, &thick);
    path.last().copied()
}

/// Racimo de hojas en una punta: bola de radio `r` (acotado para no salir del alcance).
#[allow(clippy::too_many_arguments)]
fn cluster(
    parts: &mut Parts,
    seed: u32,
    salt: u32,
    anchor: (i32, i32),
    at: [i32; 3],
    r: i32,
    ry: i32,
    material: BlockId,
    hole: u32,
) {
    let room = MAX_REACH - (at[0] - anchor.0).abs().max((at[2] - anchor.1).abs());
    let r = r.min(room);
    if r < 1 {
        return;
    }
    blob(
        parts,
        seed,
        salt,
        PartKind::Canopy,
        at[0],
        at[1],
        at[2],
        r,
        ry,
        r,
        material,
        hole,
    );
}

/// Perpendicular horizontal de una dirección (para las ramitas).
#[inline]
fn perpendicular(dir: (i32, i32), sign: i32) -> (i32, i32) {
    let (dx, dz) = if dir.0 != 0 && dir.1 != 0 {
        (dir.0, 0)
    } else {
        (-dir.1, dir.0)
    };
    (dx * sign, dz * sign)
}

/// Roble (P6b): tronco alto, de tres a seis ramas en zigzag a distintas alturas con ramitas, un
/// racimo de hojas en cada punta y una copa en lo alto. Los veteranos son más altos y ramudos.
fn oak(parts: &mut Parts, seed: u32, x: i32, z: i32, base_y: i32) {
    let veteran = maybe(seed, 0x01, 0.18);
    let mut height = bell(seed, 0x02, 7, 11);
    if veteran {
        height += 3;
    }
    trunk(parts, x, base_y, z, 1, height, WOOD);
    let top = base_y + height - 1;
    let anchor = (x, z);
    let hole = between(seed, 0x0B, 6, 10) as u32;
    let count = between(seed, 0x03, 3, if veteran { 6 } else { 5 });
    let first = between(seed, 0x04, 0, 7);
    for b in 0..count {
        let salt = 0x40 + b as u32 * 0x40;
        let by = base_y + height * (40 + 50 * b / count.max(1)) / 100;
        let dir = DIRS8[((first + b * 3) % 8) as usize];
        let len = between(seed, salt + 1, 2, 4);
        let path = grow_branch(
            parts,
            seed,
            salt + 2,
            anchor,
            [x, by, z],
            dir,
            len,
            0.45,
            WOOD,
        );
        let Some(&tip) = path.last() else {
            continue;
        };
        if path.len() >= 3 && maybe(seed, salt + 3, 0.6) {
            let mid = path[path.len() / 2];
            let side_dir = perpendicular(dir, side(seed, salt + 4));
            if let Some(end) = twig(parts, anchor, mid, side_dir, 1, WOOD) {
                cluster(parts, seed, salt + 5, anchor, end, 1, 1, LEAVES, hole + 2);
            }
        }
        let r = bell(seed, salt + 6, 1, 2);
        cluster(
            parts,
            seed,
            salt + 7,
            anchor,
            [tip[0], tip[1] + 1, tip[2]],
            r,
            1,
            LEAVES,
            hole,
        );
    }
    let r = bell(seed, 0x06, 2, 3);
    blob(
        parts,
        seed,
        0x07,
        PartKind::Canopy,
        x,
        top + 1,
        z,
        r,
        bell(seed, 0x08, 1, 2),
        r,
        LEAVES,
        hole,
    );
}

/// Abedul (P6b): tronco esbelto y alto, pocas ramas cortas con almohadillas de hojas y una copa
/// ovalada arriba (la silueta de vela de las referencias).
fn birch(parts: &mut Parts, seed: u32, x: i32, z: i32, base_y: i32) {
    let mut height = bell(seed, 0x20, 8, 13);
    if maybe(seed, 0x21, 0.16) {
        height += 2;
    }
    trunk(parts, x, base_y, z, 1, height, WOOD_BIRCH);
    let top = base_y + height - 1;
    let anchor = (x, z);
    let hole = between(seed, 0x29, 8, 13) as u32;
    let count = between(seed, 0x22, 2, 4);
    let first = between(seed, 0x23, 0, 7);
    for b in 0..count {
        let salt = 0x300 + b as u32 * 0x20;
        let by = base_y + height * (35 + 35 * b / count.max(1)) / 100;
        let dir = DIRS8[((first + b * 3) % 8) as usize];
        let len = between(seed, salt + 1, 1, 3);
        let path = grow_branch(
            parts,
            seed,
            salt + 2,
            anchor,
            [x, by, z],
            dir,
            len,
            0.3,
            WOOD_BIRCH,
        );
        if let Some(&tip) = path.last() {
            if maybe(seed, salt + 3, 0.75) {
                cluster(
                    parts,
                    seed,
                    salt + 4,
                    anchor,
                    tip,
                    bell(seed, salt + 5, 1, 2),
                    1,
                    LEAVES_BIRCH,
                    hole,
                );
            }
        }
    }
    // Copa ovalada (más alta que ancha) centrada algo por debajo del tope.
    let rx = bell(seed, 0x25, 2, 3);
    let ry = bell(seed, 0x26, 3, 4);
    blob(
        parts,
        seed,
        0x2A,
        PartKind::Canopy,
        x,
        top - ry / 2 + 1,
        z,
        rx,
        ry,
        rx,
        LEAVES_BIRCH,
        hole,
    );
}

fn pine(parts: &mut Parts, seed: u32, x: i32, z: i32, base_y: i32) {
    // En altura (alta montaña) el pino es enano y achaparrado; en la taiga es alto y esbelto.
    let high = base_y > SEA_LEVEL + 175;
    let mut height = if high {
        bell(seed, 0x30, 7, 12)
    } else {
        bell(seed, 0x30, 9, 18)
    };
    if !high && maybe(seed, 0x31, 0.10) {
        height += 4;
    }
    let height = height.min(24);
    // Pino de ladera: la mitad quiebran el tronco por encima de la mitad de su altura y la
    // copa sigue el quiebro (el eje inclinado es lo que se lee desde lejos).
    let lean = if maybe(seed, 0x32, 0.5) {
        side(seed, 0x33)
    } else {
        0
    };
    let lean_axis = axis(seed, 0x34);
    let knee = (height * 3 / 5).max(3);
    let (top_x, top_z) = if lean == 0 {
        (x, z)
    } else if lean_axis == 0 {
        (x + lean, z)
    } else {
        (x, z + lean)
    };
    if lean == 0 {
        trunk(parts, x, base_y, z, 1, height, WOOD_PINE);
    } else {
        trunk(parts, x, base_y, z, 1, knee, WOOD_PINE);
        trunk(
            parts,
            top_x,
            base_y + knee,
            top_z,
            1,
            height - knee,
            WOOD_PINE,
        );
    }
    // Copa cónica por pisos: radio decreciente, un desplazamiento por piso (viento) y huecos
    // distintos en cada piso. `wide` achata el cono en los pinos de altura.
    let wide = if high { 3 } else { 4 };
    let levels = 3 + height / 3;
    for i in 0..levels {
        let y = base_y + height - i * 2;
        if y <= base_y + 1 {
            break;
        }
        let mut r = (wide - (i + 1) / 2).max(1);
        if i > 1 && maybe(seed, 0x40 + i as u32, 0.22) {
            r = (r - 1).max(1);
        }
        let thickness = if r >= 3 { 2 } else { 1 };
        let (tx, tz) = if lean != 0 && y >= base_y + knee {
            (top_x, top_z)
        } else {
            (x, z)
        };
        let (sx, sz) = if i > 0 {
            (
                crown_shift(seed, 0x50 + i as u32, tx - x, r, 1),
                crown_shift(seed, 0x60 + i as u32, tz - z, r, 1),
            )
        } else {
            (0, 0)
        };
        let hole = between(seed, 0x70 + i as u32, 5, 9) as u32;
        disc(
            parts,
            seed,
            0x80 + i as u32,
            tx + sx,
            y,
            tz + sz,
            r,
            thickness,
            LEAVES_PINE,
            hole,
        );
    }
    // Punta: dos bloques de hojas y un remate.
    cell(
        parts,
        PartKind::Canopy,
        top_x,
        base_y + height + 1,
        top_z,
        LEAVES_PINE,
    );
    cell(
        parts,
        PartKind::Canopy,
        top_x,
        base_y + height + 2,
        top_z,
        LEAVES_PINE,
    );
    // Ramas secas bajas en los pinos altos: dan escala al tronco desnudo.
    if height >= 14 && maybe(seed, 0x90, 0.55) {
        let ay = base_y + 2 + between(seed, 0x91, 0, 2);
        for (k, (dx, dz)) in [(1, 0), (-1, 0), (0, 1), (0, -1)].into_iter().enumerate() {
            if maybe(seed, 0x92 + k as u32, 0.5) {
                limb(
                    parts,
                    x,
                    ay,
                    z,
                    dx,
                    dz,
                    between(seed, 0x96 + k as u32, 1, 2),
                    1,
                    WOOD_PINE,
                );
            }
        }
    }
}

fn jungle(parts: &mut Parts, seed: u32, x: i32, z: i32, base_y: i32) {
    let mut height = bell(seed, 0xA0, 12, 21);
    if maybe(seed, 0xA1, 0.15) {
        height += 4;
    }
    let height = height.min(26);
    // La copa se decide antes que el tronco: radio 5 solo si el tronco va recto (alcance).
    let r = if maybe(seed, 0xA2, 0.25) { 5 } else { 4 };
    let room = (MAX_REACH - r - 1).max(0);
    let bend_x = if room > 0 && maybe(seed, 0xA3, 0.5) {
        side(seed, 0xA4)
    } else {
        0
    };
    let bend_z = if room > 0 && maybe(seed, 0xA5, 0.5) {
        side(seed, 0xA6)
    } else {
        0
    };
    let knee = (height * 3 / 5).max(4);
    if bend_x == 0 && bend_z == 0 {
        trunk(parts, x, base_y, z, 2, height, WOOD_JUNGLE);
    } else {
        trunk(parts, x, base_y, z, 2, knee, WOOD_JUNGLE);
        trunk(
            parts,
            x + bend_x,
            base_y + knee,
            z + bend_z,
            2,
            height - knee,
            WOOD_JUNGLE,
        );
    }
    // Raíces tabulares: salen del tronco y suben en el extremo (silueta de selva).
    let roots = [
        (0, 0, -1, 0),
        (1, 0, 1, 0),
        (0, 0, 0, -1),
        (0, 1, 0, 1),
        (0, 0, -1, -1),
        (1, 1, 1, 1),
    ];
    for (k, &(ox, oz, dx, dz)) in roots.iter().enumerate() {
        if !maybe(seed, 0xB0 + k as u32, 0.8) {
            continue;
        }
        prop_root(
            parts,
            x + ox,
            base_y,
            z + oz,
            dx,
            dz,
            between(seed, 0xB8 + k as u32, 1, 2),
            between(seed, 0xC0 + k as u32, 1, 2),
            WOOD_JUNGLE,
        );
    }
    let cx0 = x + 1 + bend_x;
    let cz0 = z + 1 + bend_z;
    let (sx, sz) = (
        crown_shift(seed, 0xA7, cx0 - x, r, 2),
        crown_shift(seed, 0xA8, cz0 - z, r, 2),
    );
    let (cx, cz) = (cx0 + sx, cz0 + sz);
    let crown = base_y + height - 2;
    let main_ry = if r >= 5 { 1 } else { bell(seed, 0xA9, 1, 2) };
    let hole = between(seed, 0xAA, 6, 11) as u32;
    blob(
        parts,
        seed,
        0xAA,
        PartKind::Canopy,
        cx,
        crown,
        cz,
        r,
        main_ry,
        r,
        LEAVES_JUNGLE,
        hole,
    );
    // Piso intermedio y piso alto: la copa se lee en tres alturas.
    let r2 = bell(seed, 0xAB, 2, 3);
    let dx = clamp_shift(cx - x, between(seed, 0xAC, -2, 2), r2);
    let dz = clamp_shift(cz - z, between(seed, 0xAD, -2, 2), r2);
    blob(
        parts,
        seed,
        0xAD,
        PartKind::Canopy,
        cx + dx,
        crown - 3,
        cz + dz,
        r2,
        1,
        r2,
        LEAVES_JUNGLE,
        hole + 2,
    );
    let r3 = bell(seed, 0xAE, 1, 3);
    let dx3 = clamp_shift(cx - x, between(seed, 0xAF, -2, 2), r3);
    let dz3 = clamp_shift(cz - z, between(seed, 0xB1, -2, 2), r3);
    blob(
        parts,
        seed,
        0xB1,
        PartKind::Canopy,
        cx + dx3,
        crown + 2,
        cz + dz3,
        r3,
        1,
        r3,
        LEAVES_JUNGLE,
        hole + 4,
    );
    // Una rama corta bajo la copa (estructura visible entre el dosel).
    if maybe(seed, 0xE0, 0.4) {
        let by = base_y + height * 3 / 5;
        let (btx, btz) = if by >= base_y + knee {
            (x + bend_x, z + bend_z)
        } else {
            (x, z)
        };
        let (dx, dz) = if axis(seed, 0xE1) == 0 {
            (side(seed, 0xE2), 0)
        } else {
            (0, side(seed, 0xE2))
        };
        limb(parts, btx, by, btz, dx, dz, 2, 1, WOOD_JUNGLE);
    }
    // Lianas: cuelgan del borde del dosel con longitudes y anclas distintas.
    let rim = [
        (r, 0),
        (0, r),
        (-r, 0),
        (0, -r),
        (r - 1, 1),
        (1, r - 1),
        (-(r - 1), -1),
        (-1, -(r - 1)),
        (r - 1, -1),
        (1, -(r - 1)),
    ];
    let vine_top = crown - main_ry - 1;
    for (k, &(dx, dz)) in rim.iter().enumerate() {
        if !maybe(seed, 0xF0 + k as u32, 0.75) {
            continue;
        }
        let (lx, lz) = (cx + dx, cz + dz);
        if !inside_reach(lx, lz, x, z) {
            continue;
        }
        let length = between(seed, 0x100 + k as u32, 2, 6);
        for i in 1..=length {
            cell(parts, PartKind::Vine, lx, vine_top - i, lz, LEAVES_JUNGLE);
        }
    }
}

fn acacia(parts: &mut Parts, seed: u32, x: i32, z: i32, base_y: i32) {
    let mut height = bell(seed, 0x110, 6, 9);
    if maybe(seed, 0x111, 0.12) {
        height += 3;
    }
    let lean_axis = axis(seed, 0x112);
    let sign = side(seed, 0x113);
    // Un tercio de las acacias dibuja una S (el tronco vuelve sobre el ancla); el resto se
    // inclina una sola vez. La copa plana se apoya en el tope.
    let s_shape = maybe(seed, 0x114, 0.35);
    let (bx, bz);
    if s_shape {
        let a = (height / 3).max(2);
        let b = (height * 2 / 3).max(a + 1);
        trunk(parts, x, base_y, z, 1, a, WOOD_ACACIA);
        if lean_axis == 0 {
            trunk(parts, x + sign, base_y + a, z, 1, b - a, WOOD_ACACIA);
        } else {
            trunk(parts, x, base_y + a, z + sign, 1, b - a, WOOD_ACACIA);
        }
        trunk(parts, x, base_y + b, z, 1, height - b, WOOD_ACACIA);
        bx = 0;
        bz = 0;
    } else {
        let lower = (height / 2).max(2);
        trunk(parts, x, base_y, z, 1, lower, WOOD_ACACIA);
        if lean_axis == 0 {
            trunk(
                parts,
                x + sign,
                base_y + lower,
                z,
                1,
                height - lower,
                WOOD_ACACIA,
            );
            bx = sign;
            bz = 0;
        } else {
            trunk(
                parts,
                x,
                base_y + lower,
                z + sign,
                1,
                height - lower,
                WOOD_ACACIA,
            );
            bx = 0;
            bz = sign;
        }
    }
    let crown = base_y + height;
    let r = bell(seed, 0x115, 3, 4);
    let (sx, sz) = (
        crown_shift(seed, 0x116, bx, r, 2),
        crown_shift(seed, 0x117, bz, r, 2),
    );
    let cx = x + bx + sx;
    let cz = z + bz + sz;
    let hole = between(seed, 0x119, 6, 10) as u32;
    let thickness = if maybe(seed, 0x118, 0.3) { 2 } else { 1 };
    disc(
        parts,
        seed,
        0x11A,
        cx,
        crown,
        cz,
        r,
        thickness,
        LEAVES_ACACIA,
        hole,
    );
    // Segundo disco plano desplazado: la copa de acacia se lee como dos parasoles.
    let r2 = (r - 1).max(1);
    let dx = clamp_shift(cx - x, between(seed, 0x11B, -2, 2), r2);
    let dz = clamp_shift(cz - z, between(seed, 0x11C, -2, 2), r2);
    disc(
        parts,
        seed,
        0x11D,
        cx + dx,
        crown + 1,
        cz + dz,
        r2,
        1,
        LEAVES_ACACIA,
        hole + 2,
    );
    // Ramas de soporte del parasol (dos, en direcciones opuestas).
    let (bdx, bdz) = if lean_axis == 0 {
        [(1, 0), (-1, 0)][usize::from(sign < 0)]
    } else {
        [(0, 1), (0, -1)][usize::from(sign < 0)]
    };
    for (dx, dz) in [(bdx, bdz), (-bdx, -bdz)] {
        limb(
            parts,
            x + bx,
            crown - 1,
            z + bz,
            dx,
            dz,
            between(seed, 0x11E, 1, 2),
            1,
            WOOD_ACACIA,
        );
    }
}

fn palm(parts: &mut Parts, seed: u32, x: i32, z: i32, base_y: i32) {
    let mut height = bell(seed, 0x120, 7, 12);
    if maybe(seed, 0x121, 0.15) {
        height += 2;
    }
    let height = height.min(14);
    let lean_axis = axis(seed, 0x122);
    let sign = side(seed, 0x123);
    let second = maybe(seed, 0x124, 0.3);
    // Tronco curvo: uno o dos codos; el segundo solo en algunas palmeras.
    let step1 = (height / 3).max(2);
    let step2 = (height * 2 / 3).max(step1 + 1);
    let mut tx = x;
    let mut tz = z;
    for i in 0..height {
        if i == step1 || (second && i == step2) {
            if lean_axis == 0 {
                tx += sign;
            } else {
                tz += sign;
            }
        }
        cell(parts, PartKind::Trunk, tx, base_y + i, tz, WOOD_PALM);
    }
    let top = base_y + height;
    cell(parts, PartKind::Canopy, tx, top, tz, LEAVES_PALM);
    // Corona de 7-9 frondas radiales (8 direcciones, orden girado por hash) con caída.
    let dirs = [
        (1, 0),
        (-1, 0),
        (0, 1),
        (0, -1),
        (1, 1),
        (-1, -1),
        (1, -1),
        (-1, 1),
    ];
    let start = between(seed, 0x125, 0, 7) as usize;
    let count = between(seed, 0x126, 7, 9) as usize;
    for k in 0..count {
        let (dx, dz) = dirs[(start + k) % dirs.len()];
        let len = between(seed, 0x127 + k as u32, 2, 4);
        for step in 1..=len {
            let py = top + 1 - step / 2;
            let px = tx + dx * step;
            let pz = tz + dz * step;
            if inside_reach(px, pz, x, z) {
                cell(parts, PartKind::Canopy, px, py, pz, LEAVES_PALM);
            }
        }
    }
    // Cogollo: dos puntas nuevas en el centro de la corona.
    cell(parts, PartKind::Canopy, tx, top + 1, tz, LEAVES_PALM);
    if inside_reach(tx + 1, tz, x, z) {
        cell(parts, PartKind::Canopy, tx + 1, top + 1, tz, LEAVES_PALM);
    }
}

fn cactus(parts: &mut Parts, seed: u32, x: i32, z: i32, base_y: i32) {
    let mut height = bell(seed, 0x130, 2, 6);
    if maybe(seed, 0x131, 0.12) {
        height += 2;
    }
    let height = height.min(8);
    // Algunos cactus rematan torcidos un bloque (no todos son columnas perfectas).
    let lean = if maybe(seed, 0x132, 0.25) {
        side(seed, 0x133)
    } else {
        0
    };
    let lean_axis = axis(seed, 0x134);
    if lean == 0 {
        trunk(parts, x, base_y, z, 1, height, CACTUS);
    } else {
        trunk(parts, x, base_y, z, 1, height - 1, CACTUS);
        let (tx, tz) = if lean_axis == 0 {
            (x + lean, z)
        } else {
            (x, z + lean)
        };
        cell(parts, PartKind::Cactus, tx, base_y + height - 1, tz, CACTUS);
    }
    // Brazos en L: codo horizontal y tramo vertical, a alturas distintas.
    let arms = between(seed, 0x135, 0, 4);
    for arm in 0..arms {
        let (dx, dz) = if axis(seed, 0x136 + arm as u32) == 0 {
            (side(seed, 0x140 + arm as u32), 0)
        } else {
            (0, side(seed, 0x150 + arm as u32))
        };
        let ay = base_y + 1 + between(seed, 0x160 + arm as u32, 0, (height - 2).max(0));
        let mut ax = x;
        let mut az = z;
        for _ in 0..between(seed, 0x170 + arm as u32, 1, 2) {
            ax += dx;
            az += dz;
            cell(parts, PartKind::Cactus, ax, ay, az, CACTUS);
        }
        let up = between(seed, 0x180 + arm as u32, 1, 3);
        for k in 1..=up {
            cell(parts, PartKind::Cactus, ax, ay + k, az, CACTUS);
        }
        // Segundo codo (brazo que vuelve a doblar) en algunos brazos.
        if maybe(seed, 0x190 + arm as u32, 0.25) {
            let (dx2, dz2) = if dx == 0 {
                (side(seed, 0x1A0), 0)
            } else {
                (0, side(seed, 0x1A0))
            };
            cell(parts, PartKind::Cactus, ax + dx2, ay + up, az + dz2, CACTUS);
        }
    }
}

/// Árbol muerto (P6b): solo madera, como la fila de arriba de las referencias. Tronco alto y
/// muchas ramas en zigzag a todas las alturas, con ramitas, y una punta rota fina arriba.
fn dead_branched(parts: &mut Parts, seed: u32, x: i32, z: i32, base_y: i32) {
    let height = bell(seed, 0x1A0, 7, 12);
    trunk(parts, x, base_y, z, 1, height, WOOD_DEAD);
    let top = base_y + height - 1;
    let anchor = (x, z);
    let count = between(seed, 0x1A1, 5, 8);
    let first = between(seed, 0x1A2, 0, 7);
    for b in 0..count {
        let salt = 0x400 + b as u32 * 0x20;
        let by = base_y + height * (30 + 65 * b / count.max(1)) / 100;
        let dir = DIRS8[((first + b * 3) % 8) as usize];
        let len = between(seed, salt + 1, 3, 5);
        let path = grow_branch(
            parts,
            seed,
            salt + 2,
            anchor,
            [x, by, z],
            dir,
            len,
            0.5,
            WOOD_DEAD,
        );
        if path.len() >= 2 && maybe(seed, salt + 3, 0.7) {
            let mid = path[path.len() / 2];
            twig(
                parts,
                anchor,
                mid,
                perpendicular(dir, side(seed, salt + 4)),
                between(seed, salt + 5, 1, 2),
                WOOD_DEAD,
            );
        }
    }
    // Punta rota: una astilla fina sobre el tronco.
    let spike = [x, top + 1, z];
    cell(
        parts,
        PartKind::Branch,
        spike[0],
        spike[1],
        spike[2],
        WOOD_DEAD,
    );
    fine_run(
        parts,
        PartKind::Branch,
        WOOD_DEAD,
        [x, top, z],
        &[spike],
        &[4],
    );
}

fn dead(parts: &mut Parts, seed: u32, x: i32, z: i32, base_y: i32, leaves: bool) {
    let mut height = bell(seed, 0x1B0, 3, 7);
    if maybe(seed, 0x1B1, 0.12) {
        height += 2;
    }
    let height = height.min(9);
    let lean_axis = axis(seed, 0x1B2);
    let sign = side(seed, 0x1B3);
    let kinks = if leaves || maybe(seed, 0x1B4, 0.6) {
        2
    } else {
        1
    };
    // Tronco torcido: uno o dos quiebros de un bloque.
    let first = (height / 3).max(1);
    let second = (height * 2 / 3).max(first + 1);
    let mut run_y = base_y;
    let mut run_x = x;
    let mut run_z = z;
    for i in 0..height {
        let is_kink = i == first || (kinks > 1 && i == second);
        if is_kink {
            trunk(parts, run_x, run_y, run_z, 1, base_y + i - run_y, WOOD_DEAD);
            if lean_axis == 0 {
                run_x += sign;
            } else {
                run_z += sign;
            }
            run_y = base_y + i;
        }
    }
    trunk(
        parts,
        run_x,
        run_y,
        run_z,
        1,
        base_y + height - run_y,
        WOOD_DEAD,
    );
    // Posición del tronco a una altura dada (para colgar las ramas del sitio correcto).
    let trunk_at = |yy: i32| {
        let mut px = x;
        let mut pz = z;
        let d = yy - base_y;
        if d >= first {
            if lean_axis == 0 {
                px += sign;
            } else {
                pz += sign;
            }
        }
        if kinks > 1 && d >= second {
            if lean_axis == 0 {
                px += sign;
            } else {
                pz += sign;
            }
        }
        (px, pz)
    };
    // Ramas en direcciones y alturas distintas; algunas caen (árbol roto).
    let branch_count = if leaves {
        between(seed, 0x1B5, 2, 3)
    } else {
        between(seed, 0x1B5, 2, 4)
    };
    let mut tips = [(0i32, 0i32, 0i32); 4];
    for b in 0..branch_count {
        let by = base_y + between(seed, 0x1B6 + b as u32, 1, (height - 1).max(1));
        let (bx, bz) = trunk_at(by);
        let (dx, dz) = if axis(seed, 0x1C0 + b as u32) == 0 {
            (side(seed, 0x1D0 + b as u32), 0)
        } else {
            (0, side(seed, 0x1D0 + b as u32))
        };
        let len = between(seed, 0x1E0 + b as u32, 1, 3);
        let rise = between(seed, 0x1F0 + b as u32, -1, 1);
        limb(parts, bx, by, bz, dx, dz, len, rise, WOOD_DEAD);
        tips[b as usize] = (bx + dx * len, by + (len / 2) * rise, bz + dz * len);
    }
    if leaves {
        // Raíces zancudas de mangle.
        let roots = [(0, 0, -1, 0), (1, 0, 1, 0), (0, 0, 0, -1), (0, 1, 0, 1)];
        for (k, &(ox, oz, dx, dz)) in roots.iter().enumerate() {
            if !maybe(seed, 0x200 + k as u32, 0.75) {
                continue;
            }
            prop_root(
                parts,
                x + ox,
                base_y,
                z + oz,
                dx,
                dz,
                between(seed, 0x208 + k as u32, 1, 2),
                1,
                WOOD_DEAD,
            );
        }
        // Copa rala: manojos pequeños en las puntas de las ramas.
        for b in 0..branch_count {
            if !maybe(seed, 0x210 + b as u32, 0.8) {
                continue;
            }
            let (lx, ly, lz) = tips[b as usize];
            blob(
                parts,
                seed,
                0x218 + b as u32,
                PartKind::Canopy,
                lx,
                ly,
                lz,
                1,
                1,
                1,
                LEAVES_SWAMP,
                3,
            );
        }
    }
}

fn shrub(parts: &mut Parts, seed: u32, x: i32, z: i32, base_y: i32) {
    let r = bell(seed, 0x220, 1, 3);
    let ry = if r >= 2 && maybe(seed, 0x221, 0.45) {
        2
    } else {
        1
    };
    let bx = crown_shift(seed, 0x222, 0, r, 1);
    let bz = crown_shift(seed, 0x223, 0, r, 1);
    let hole = between(seed, 0x224, 5, 9) as u32;
    blob(
        parts,
        seed,
        0x225,
        PartKind::Canopy,
        x + bx,
        base_y,
        z + bz,
        r,
        ry,
        r,
        LEAVES,
        hole,
    );
    // Segundo lóbulo (matorral bilobulado).
    if maybe(seed, 0x226, 0.45) {
        let r2 = (r - 1).max(1);
        let dx = clamp_shift(bx, between(seed, 0x227, -1, 1), r2);
        let dz = clamp_shift(bz, between(seed, 0x228, -1, 1), r2);
        blob(
            parts,
            seed,
            0x229,
            PartKind::Canopy,
            x + bx + dx,
            base_y,
            z + bz + dz,
            r2,
            1,
            r2,
            LEAVES,
            hole + 1,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Las diez especies del catálogo (biomes.rs las nombra; aquí no se añade ninguna).
    const SPECIES_ALL: [Species; 10] = [
        Species::Oak,
        Species::Birch,
        Species::Pine,
        Species::Jungle,
        Species::Acacia,
        Species::Palm,
        Species::Cactus,
        Species::Dead,
        Species::SwampTree,
        Species::Shrub,
    ];

    /// Anclas de prueba: coordenadas negativas, costa, ladera y altura de montaña (pino enano).
    const ANCHORS: [(i32, i32, i32); 4] =
        [(0, 0, 390), (-37, 52, 430), (123, -456, 560), (-1, -1, 620)];

    /// Semilla del ancla k (cualquier valor sirve: la semilla real es un hash de la celda).
    fn seed_of(k: u32) -> u32 {
        k.wrapping_mul(0x9E37_79B1) ^ 0x5EED_0031
    }

    #[test]
    fn determinista_y_dentro_del_alcance() {
        for &species in &SPECIES_ALL {
            for k in 0..64u32 {
                for &(ax, az, ay) in &ANCHORS {
                    let seed = seed_of(k);
                    let a = blueprint(seed, species, ax, az, ay);
                    let b = blueprint(seed, species, ax, az, ay);
                    assert_eq!(a, b, "{species:?} no es determinista");
                    assert!(!a.parts.is_empty(), "{species:?} sin partes");
                    let mut min = [i32::MAX; 3];
                    let mut max = [i32::MIN; 3];
                    for part in &a.parts {
                        let sx = i32::from(part.size[0]);
                        let sy = i32::from(part.size[1]);
                        let sz = i32::from(part.size[2]);
                        assert!(
                            sx >= 1 && sy >= 1 && sz >= 1,
                            "{species:?} con tamaño 0: {part:?}"
                        );
                        let x0 = part.x;
                        let x1 = part.x + sx - 1;
                        let z0 = part.z;
                        let z1 = part.z + sz - 1;
                        assert!(
                            x0 >= ax - MAX_REACH && x1 <= ax + MAX_REACH,
                            "{species:?}: {part:?} se sale del alcance en x (ancla {ax})"
                        );
                        assert!(
                            z0 >= az - MAX_REACH && z1 <= az + MAX_REACH,
                            "{species:?}: {part:?} se sale del alcance en z (ancla {az})"
                        );
                        // Altura creíble: ni bajo tierra ni copas de 40 bloques.
                        assert!(
                            part.y >= ay - 4 && part.y + sy - 1 <= ay + 40,
                            "{species:?}: {part:?} con altura increíble (ancla {ay})"
                        );
                        min[0] = min[0].min(part.x);
                        min[1] = min[1].min(part.y);
                        min[2] = min[2].min(part.z);
                        max[0] = max[0].max(x1);
                        max[1] = max[1].max(part.y + sy - 1);
                        max[2] = max[2].max(z1);
                    }
                    assert_eq!(
                        a.bounds,
                        [min[0], min[1], min[2], max[0], max[1], max[2]],
                        "{species:?} con bounds incoherentes"
                    );
                }
            }
        }
    }

    #[test]
    fn variedad_de_altura_y_copa() {
        for &species in &SPECIES_ALL {
            let mut heights = BTreeSet::new();
            let mut spans = BTreeSet::new();
            for k in 0..64u32 {
                let t = blueprint(seed_of(k) ^ 0x1234_5678, species, 5, -5, 400);
                heights.insert(t.bounds[4] - t.base_y);
                spans.insert(t.bounds[3] - t.bounds[0]);
            }
            let min_heights = if species == Species::Shrub { 2 } else { 3 };
            assert!(
                heights.len() >= min_heights,
                "{species:?}: solo {} alturas distintas",
                heights.len()
            );
            assert!(
                spans.len() >= 2,
                "{species:?}: solo {} anchos de copa distintos",
                spans.len()
            );
        }
    }

    #[test]
    fn ramas_raices_y_copas() {
        // Ramas cortas en las especies que las tienen.
        for &species in &[
            Species::Oak,
            Species::Pine,
            Species::Acacia,
            Species::Dead,
            Species::SwampTree,
        ] {
            let mut seen = false;
            for k in 0..128u32 {
                let t = blueprint(seed_of(k) ^ 0x55AA, species, 2, 3, 400);
                seen |= t.parts.iter().any(|p| p.kind == PartKind::Branch);
            }
            assert!(seen, "{species:?} sin ramas cortas en 128 anclas");
        }
        // Raíces en la selva y en el mangle del pantano.
        for &species in &[Species::Jungle, Species::SwampTree] {
            let mut seen = false;
            for k in 0..128u32 {
                let t = blueprint(seed_of(k) ^ 0xAA55, species, 2, 3, 400);
                seen |= t.parts.iter().any(|p| p.kind == PartKind::Root);
            }
            assert!(seen, "{species:?} sin raíces en 128 anclas");
        }
        // Todas las especies con copa la emiten.
        for &species in &SPECIES_ALL {
            if species == Species::Cactus || species == Species::Dead {
                continue;
            }
            let t = blueprint(seed_of(7), species, 0, 0, 400);
            assert!(
                t.parts.iter().any(|p| p.kind == PartKind::Canopy),
                "{species:?} sin copa"
            );
        }
    }

    #[test]
    fn presupuesto_de_partes() {
        for &species in &SPECIES_ALL {
            // La selva es el árbol grande del catálogo; el resto van más justos.
            let limit = if species == Species::Jungle { 300 } else { 220 };
            let mut sum = 0usize;
            let mut max = 0usize;
            let mut n = 0usize;
            for k in 0..128u32 {
                for &(ax, az, ay) in &ANCHORS {
                    let t = blueprint(seed_of(k) ^ 0xC0FF_EE00, species, ax, az, ay);
                    sum += t.parts.len();
                    max = max.max(t.parts.len());
                    n += 1;
                }
            }
            eprintln!(
                "[trees] {species:?}: media {:.1} partes, máximo {max}",
                sum as f64 / n as f64
            );
            assert!(
                max <= limit,
                "{species:?}: {max} partes supera el presupuesto {limit}"
            );
        }
    }
}
