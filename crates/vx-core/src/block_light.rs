//! Propagación de luz de bloque (F7-P5) por **columna de mundo**, en CPU.
//!
//! El canal `block` es un escalar 0..15 por celda, independiente del canal de cielo. A
//! diferencia del cielo, aquí **ningún paso es gratis**: cada avance en cualquiera de las
//! seis direcciones cuesta 1 más el filtro del material de destino (agua y hojas suman 1;
//! un sólido no se atraviesa). No se reutiliza el descenso vertical sin atenuación del
//! cielo, porque esa regla describe una fuente direccional (el sol), no una lámpara.
//!
//! **Emisión por datos, no por alfa.** `EmissionTable` es una tabla explícita
//! material -> nivel; una tabla vacía (valor por defecto) significa «no hay emisores» y
//! devuelve exactamente el resultado de F7-P4, byte a byte. La emisión no se deduce del
//! canal alfa de ninguna textura. La colocación y la retirada de fuentes usan las
//! ediciones F6 que ya existen: colocar un bloque del material emisor crea la fuente y
//! romperlo la retira; la capa de edición es la fuente de verdad de la geometría, así que
//! no hace falta un almacén de fuentes por coordenada ni un historial que pueda crecer.
//!
//! **Fuente en celda opaca.** La tabla solo admite materiales sólidos (opacos para la
//! luz). La celda del emisor siembra su nivel y lo reparte a las seis vecinas, pero su
//! coste de transmisión sigue siendo opaco: los demás sólidos **no** se vuelven
//! conductores y la luz solo sale por celdas de aire, agua u hojas (con su filtro). Una
//! fuente rodeada de sólidos no ilumina nada, que es la respuesta correcta para la
//! política escalar por bloque del motor.
//!
//! Las formas F6 se tratan con la misma política conservadora que el cielo para la
//! **transmisión**: una celda con cualquier microcubo sólido es opaca entera. La emisión,
//! en cambio, no es un punto sin forma. Para cada celda F6 con piezas emisoras se calcula
//! una rejilla local 8³ transitoria y se determina a qué caras de la celda llega cada
//! fuente por aire (o si toca la cara directamente). La celda emite por cada cara solo el
//! máximo de las piezas que la alcanzan: una fuente encerrada por otras piezas de la
//! **misma** celda no ilumina ninguna vecina y una fuente fuerte escondida no se escapa
//! por la cara de una débil visible. La rejilla local no se guarda ni se cachea: son 2 KiB
//! de pila por celda emisora y se liberan al terminar; no hay rejilla fina global ni
//! historial de coordenadas. Una celda con `CellParts` **vacío** (borrada) es aire
//! explícito.
//!
//! El volumen de trabajo es el mismo que el del cielo (`SKY_SPAN` = 62 de huella y la
//! altura real del mundo 96/256): halo de 15 por lado, columna completa en vertical. La
//! unidad de trabajo sigue siendo la columna, así que las secciones de una columna
//! comparten propagación. Las columnas ausentes se clasifican opacas y nunca aportan luz
//! desconocida: el resultado es conservador (nunca mayor que con la escena completa) y se
//! recalcula cuando la columna aparece.
//!
//! Los dos volúmenes (cielo y bloque) **no coexisten**: `sky::propagate` devuelve y libera
//! el suyo antes de que este módulo reserve el del canal block. El pico transitorio es el
//! de un volumen, no la suma; el coste añadido es la segunda clasificación de materiales,
//! que se mide en `block_bench`.

use std::collections::BTreeMap;

use crate::boxels::{is_solid, CellParts};
use crate::light::{LightSection, MAX_LIGHT};
use crate::sky::{
    column_span, partial_cost, transmission_cost, volume_index, SkyColumnLight, SkyColumnSource,
    SkyError, OPAQUE_COST, SKY_HALO, SKY_SPAN,
};
use crate::{BlockId, SEC, SEC_VOLUME};

/// Nivel máximo de una fuente (los dos canales comparten el rango 0..=15).
pub const MAX_EMISSION: u8 = MAX_LIGHT;

/// Error de la tabla de emisión. Se devuelve en vez de recortar niveles o ignorar filas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmissionError {
    /// Nivel 0 o mayor que 15: una fila así no emite o no cabe en el canal.
    Level { block: BlockId, level: u8 },
    /// Material no sólido (aire, agua, plantas): su celda no puede representar un emisor.
    Material(BlockId),
    /// El material aparece dos veces: la tabla sería ambigua.
    Duplicate(BlockId),
}

impl std::fmt::Display for EmissionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Level { block, level } => {
                write!(
                    f,
                    "emisión del bloque {block}: nivel {level} fuera de 1..=15"
                )
            }
            Self::Material(block) => {
                write!(f, "emisión del bloque {block}: no es un material sólido")
            }
            Self::Duplicate(block) => write!(f, "emisión del bloque {block}: fila duplicada"),
        }
    }
}

impl std::error::Error for EmissionError {}

/// Tabla explícita material -> nivel de emisión (1..=15).
///
/// Ordenada por `BlockId` para que la iteración sea determinista y la consulta sea una
/// búsqueda binaria. La tabla **vacía** es el valor por defecto y significa «no hay
/// fuentes»: la propagación devuelve el resultado de P4 sin tocar el canal `block`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EmissionTable {
    entries: Vec<(BlockId, u8)>,
}

impl EmissionTable {
    /// Valida y ordena las filas. Rechaza niveles fuera de 1..=15, materiales no sólidos
    /// y materiales repetidos.
    ///
    /// La emisión es una propiedad del **material**, no del estado: cada fila se normaliza
    /// al id del material con estado 0 (F13-P5), que es la clave que devuelve [Self::entries].
    pub fn new(entries: impl IntoIterator<Item = (BlockId, u8)>) -> Result<Self, EmissionError> {
        let mut entries: Vec<(BlockId, u8)> = entries
            .into_iter()
            .map(|(block, level)| (crate::material_id(block), level))
            .collect();
        entries.sort_unstable_by_key(|(block, _)| *block);
        let mut out: Vec<(BlockId, u8)> = Vec::with_capacity(entries.len());
        for (block, level) in entries {
            if level == 0 || level > MAX_EMISSION {
                return Err(EmissionError::Level { block, level });
            }
            if !is_solid(block) {
                return Err(EmissionError::Material(block));
            }
            if out.last().is_some_and(|(last, _)| *last == block) {
                return Err(EmissionError::Duplicate(block));
            }
            out.push((block, level));
        }
        Ok(Self { entries: out })
    }

    /// Nivel de emisión de un material; 0 si no está en la tabla.
    ///
    /// Consulta por **material**: el estado del id no altera la emisión (F13-P5).
    #[inline]
    pub fn emission(&self, block: BlockId) -> u8 {
        let key = crate::material_id(block);
        match self.entries.binary_search_by_key(&key, |(block, _)| *block) {
            Ok(index) => self.entries[index].1,
            Err(_) => 0,
        }
    }

    /// ¿La tabla no tiene ninguna fila? Con `true` no se propaga el canal block.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Número de materiales emisores.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Filas ordenadas por material.
    #[inline]
    pub fn entries(&self) -> &[(BlockId, u8)] {
        &self.entries
    }
}

/// Contadores de una propagación de bloque. Publica el trabajo y la memoria retenida por
/// la cola, igual que `SkyStats` para el cielo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockLightStats {
    /// Celdas del volumen (incluido el halo).
    pub volume_cells: usize,
    /// Celdas del volumen cuya pieza/material declara emisión.
    pub emitters: usize,
    /// Celdas del **núcleo** con nivel de bloque mayor que 0 al terminar.
    pub lit_cells: usize,
    /// Entradas totales empujadas a la cola (semillas + mejoras de nivel).
    pub queued: u64,
    /// Pico simultáneo de entradas vivas en la cola (suma de los 16 buckets).
    pub peak_queue: usize,
    /// Pico de entradas vivas de cada bucket de nivel (índice 0..=15).
    pub bucket_peak: [usize; 16],
    /// Capacidad retenida por cada bucket al terminar (`Vec::capacity`), no longitud viva.
    pub bucket_capacity: [usize; 16],
}

impl BlockLightStats {
    /// Suma de la capacidad retenida por los 16 buckets, en entradas.
    pub fn queue_capacity_cells(&self) -> usize {
        self.bucket_capacity.iter().sum()
    }

    /// Memoria retenida por los buckets (4 B por entrada `u32`).
    pub fn queue_capacity_bytes(&self) -> usize {
        self.queue_capacity_cells() * std::mem::size_of::<u32>()
    }
}

/// Direcciones de las seis caras, en el orden `[-X, +X, -Y, +Y, -Z, +Z]`.
const FACE_DELTAS: [[i32; 3]; 6] = [
    [-1, 0, 0],
    [1, 0, 0],
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
];

const MICRO: usize = 8;
const MICRO_VOLUME: usize = MICRO * MICRO * MICRO;
/// Marca de microcubo sólido en la rejilla local; el nibble bajo lleva la emisión.
const SOLID_MICRO: u8 = 0x80;
const EMISSION_MASK: u8 = 0x0F;

#[inline]
fn micro_index(x: usize, y: usize, z: usize) -> usize {
    (y * MICRO + z) * MICRO + x
}

/// Avanza un microcubo en la rejilla 8³; `None` si cruza una cara de la celda.
#[inline]
fn micro_step(point: [usize; 3], delta: [i32; 3]) -> Option<[usize; 3]> {
    let mut out = point;
    for axis in 0..3 {
        let value = out[axis] as i32 + delta[axis];
        if !(0..MICRO as i32).contains(&value) {
            return None;
        }
        out[axis] = value as usize;
    }
    Some(out)
}

/// Niveles de salida por cara de una celda F6 con piezas emisoras.
///
/// La rejilla 8³ es local y transitoria: 512 B de ocupación, 512 B de alcance y una cola
/// de 512 `u16` (2 KiB de pila). Se construye una vez por celda emisora y se libera al
/// terminar; no se cachea ni se guarda en el volumen. Una cara recibe el máximo de las
/// piezas emisoras que la alcanzan por aire (o que la tocan directamente). El reparto se
/// hace por niveles decrecientes para que cada microcubo de aire se encole como mucho una
/// vez por nivel y la cola nunca supere los 512 huecos de la rejilla.
fn face_levels(parts: &CellParts, table: &EmissionTable) -> [u8; 6] {
    // Caso común y barato: una sola pieza emisora, sin otros obstáculos en la celda.
    // Su caja alcanza cada cara por aire o la toca directamente.
    if let [piece] = parts.pieces() {
        return [table.emission(piece.block); 6];
    }
    let mut grid = [0u8; MICRO_VOLUME];
    for piece in parts.pieces() {
        let min = piece.bounds.min();
        let max = piece.bounds.max();
        let value = SOLID_MICRO | table.emission(piece.block);
        for y in (min[1] / 2) as usize..(max[1] / 2) as usize {
            for z in (min[2] / 2) as usize..(max[2] / 2) as usize {
                for x in (min[0] / 2) as usize..(max[0] / 2) as usize {
                    grid[micro_index(x, y, z)] = value;
                }
            }
        }
    }

    let mut reach = [0u8; MICRO_VOLUME];
    let mut faces = [0u8; 6];
    for y in 0..MICRO {
        for z in 0..MICRO {
            for x in 0..MICRO {
                let value = grid[micro_index(x, y, z)];
                if value & SOLID_MICRO == 0 || value & EMISSION_MASK == 0 {
                    continue;
                }
                let level = value & EMISSION_MASK;
                for (face, delta) in FACE_DELTAS.iter().enumerate() {
                    match micro_step([x, y, z], *delta) {
                        None => faces[face] = faces[face].max(level),
                        Some(next) => {
                            let next = micro_index(next[0], next[1], next[2]);
                            if grid[next] == 0 && reach[next] < level {
                                reach[next] = level;
                            }
                        }
                    }
                }
            }
        }
    }

    let mut queue = [0u16; MICRO_VOLUME];
    for level in (1..=MAX_EMISSION).rev() {
        let mut head = 0usize;
        let mut tail = 0usize;
        for (index, value) in reach.iter().enumerate() {
            if *value == level {
                queue[tail] = index as u16;
                tail += 1;
            }
        }
        while head < tail {
            let index = queue[head] as usize;
            head += 1;
            let x = index % MICRO;
            let z = (index / MICRO) % MICRO;
            let y = index / (MICRO * MICRO);
            for delta in FACE_DELTAS {
                let Some(next) = micro_step([x, y, z], delta) else {
                    continue;
                };
                let next = micro_index(next[0], next[1], next[2]);
                if grid[next] == 0 && reach[next] < level {
                    reach[next] = level;
                    queue[tail] = next as u16;
                    tail += 1;
                }
            }
        }
    }

    for y in 0..MICRO {
        for z in 0..MICRO {
            for x in 0..MICRO {
                let value = reach[micro_index(x, y, z)];
                if value == 0 {
                    continue;
                }
                for (face, delta) in FACE_DELTAS.iter().enumerate() {
                    if micro_step([x, y, z], *delta).is_none() {
                        faces[face] = faces[face].max(value);
                    }
                }
            }
        }
    }
    faces
}

/// Vecinos de una celda del volumen: índice y cara por la que se llega a él.
///
/// La fórmula del volumen es la de `sky` (misma huella y misma altura); aquí no hay
/// ningún vecino «hacia abajo gratis».
#[inline]
fn neighbors(index: usize, height: usize) -> impl Iterator<Item = (usize, usize)> {
    let plane = SKY_SPAN * SKY_SPAN;
    let z = (index / SKY_SPAN) % SKY_SPAN;
    let y = index / plane;
    let x = index % SKY_SPAN;
    let mut out = [(0usize, 0usize); 6];
    let mut count = 0;
    if y > 0 {
        out[count] = (index - plane, 2);
        count += 1;
    }
    if y + 1 < height {
        out[count] = (index + plane, 3);
        count += 1;
    }
    if x > 0 {
        out[count] = (index - 1, 0);
        count += 1;
    }
    if x + 1 < SKY_SPAN {
        out[count] = (index + 1, 1);
        count += 1;
    }
    if z > 0 {
        out[count] = (index - SKY_SPAN, 4);
        count += 1;
    }
    if z + 1 < SKY_SPAN {
        out[count] = (index + SKY_SPAN, 5);
        count += 1;
    }
    out.into_iter().take(count)
}

/// Lo que la luz lee de una celda: coste de transmisión, emisión y, si la emisión sale
/// limitada por caras (celda F6 con piezas emisoras tapadas por otras), los niveles por cara.
///
/// F8-P5.3: es **la misma regla** que aplica [`classify`] y la que usa la luz incremental
/// (`crate::relight`). Está en un solo sitio para que las dos no puedan divergir.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellLight {
    /// Coste de transmisión (0, 1 o [`OPAQUE_COST`]).
    pub cost: u8,
    /// Nivel de emisión de la celda (0 si no emite).
    pub emission: u8,
    /// Niveles de salida por cara, en el orden `[-X, +X, -Y, +Y, -Z, +Z]`, solo cuando
    /// alguna cara difiere de `emission`.
    pub faces: Option<[u8; 6]>,
}

/// [`CellLight`] de una celda: `parts` son sus piezas editadas (si las hay) y `base` el
/// bloque del terreno, que solo se pide cuando la celda no tiene edición.
pub fn cell_light_with(
    parts: Option<&CellParts>,
    table: &EmissionTable,
    base: impl FnOnce() -> BlockId,
) -> CellLight {
    match parts {
        // Celda F6 con piezas: opaca si tapa una cara entera y filtrante si es fina (misma
        // regla que el cielo). La emisión se limita a las caras que alcanza cada pieza; el
        // nivel de la celda es el máximo.
        Some(parts) if !parts.pieces().is_empty() => {
            let emission = parts
                .pieces()
                .iter()
                .map(|piece| table.emission(piece.block))
                .max()
                .unwrap_or(0);
            let faces = if emission > 0 {
                let faces = face_levels(parts, table);
                faces.iter().any(|face| *face != emission).then_some(faces)
            } else {
                None
            };
            CellLight {
                cost: partial_cost(parts),
                emission,
                faces,
            }
        }
        // `CellParts` vacío = celda borrada = aire explícito.
        Some(_) => CellLight {
            cost: 0,
            emission: 0,
            faces: None,
        },
        None => {
            let block = base();
            CellLight {
                cost: transmission_cost(block),
                emission: table.emission(block),
                faces: None,
            }
        }
    }
}

/// [`cell_light_with`] con el bloque del terreno ya conocido.
pub fn cell_light(base: BlockId, parts: Option<&CellParts>, table: &EmissionTable) -> CellLight {
    cell_light_with(parts, table, || base)
}

/// Clasifica el volumen: nibble bajo coste de transmisión, nibble alto emisión.
///
/// Es independiente de `sky::classify` a propósito: la política de emisión es de P5 y el
/// camino de cielo no se toca. Comparte `transmission_cost` (la tabla de materiales es
/// una propiedad del motor, no de un canal) y la geometría de columnas de `sky`.
fn classify(
    source: &SkyColumnSource,
    table: &EmissionTable,
    volume: &mut [u8],
    limits: &mut BTreeMap<usize, [u8; 6]>,
    stats: &mut BlockLightStats,
) {
    volume.fill(OPAQUE_COST);
    for dz in -1..=1i8 {
        for dx in -1..=1i8 {
            let (x0, x1, local_x0) = column_span(dx);
            let (z0, z1, local_z0) = column_span(dz);
            let Some(sections) = source.column_sections([dx, dz]) else {
                // Columna ausente: opaca y sin emisión conocida (nunca luz inventada).
                continue;
            };
            let shapes = source.column_shapes([dx, dz]);
            for (sy, section) in sections.iter().enumerate() {
                let shape = shapes
                    .and_then(|slots| slots.get(sy))
                    .and_then(|slot| slot.as_deref());
                // Sección uniforme, sin formas y que no emite (aire, piedra, agua): todas sus
                // celdas valen lo mismo, así que se escribe por filas (o no se toca si es
                // opaca: el volumen ya nace opaco y sin emisión). Una sección uniforme que
                // emite sigue por el camino general, que es quien cuenta sus emisores.
                if shape.is_none() {
                    if let Some(block) = section.uniform_block() {
                        let props = cell_light(block, None, table);
                        if props.emission == 0 && props.faces.is_none() {
                            if props.cost != OPAQUE_COST {
                                for ly in 0..SEC {
                                    let y = sy * SEC + ly;
                                    for vz in z0..z1 {
                                        let row = volume_index(x0, y, vz);
                                        volume[row..row + (x1 - x0)].fill(props.cost);
                                    }
                                }
                            }
                            continue;
                        }
                    }
                }
                for ly in 0..SEC {
                    let y = sy * SEC + ly;
                    for (vz, local_z) in (z0..z1).zip(local_z0..) {
                        let local_z = local_z as usize;
                        for (vx, local_x) in (x0..x1).zip(local_x0..) {
                            let local_x = local_x as usize;
                            let index = volume_index(vx, y, vz);
                            let parts = shape.and_then(|shape| {
                                shape.get([local_x as u8, ly as u8, local_z as u8])
                            });
                            let props =
                                cell_light_with(parts, table, || section.get(local_x, ly, local_z));
                            let (cost, level) = (props.cost, props.emission);
                            if let Some(faces) = props.faces {
                                limits.insert(index, faces);
                            }
                            if level > 0 {
                                stats.emitters += 1;
                            }
                            volume[index] = (level << 4) | cost;
                        }
                    }
                }
            }
        }
    }
}

/// Relajación por niveles (Dial) del canal block: pesos **1 + filtro(destino)** en las seis
/// direcciones y ninguna exención vertical.
///
/// Se siembran las celdas con emisión y se procesa de nivel 15 a 1. Termina porque cada
/// celda solo puede subir de nivel (0..=15) y el número de mejoras está acotado por
/// `15 · volumen`; el pico no se presenta como cota universal, se mide.
fn relax(
    volume: &mut [u8],
    height: usize,
    limits: &BTreeMap<usize, [u8; 6]>,
    stats: &mut BlockLightStats,
) {
    let mut buckets: [Vec<u32>; 16] = std::array::from_fn(|_| Vec::new());
    let mut live = 0usize;
    for (index, byte) in volume.iter().enumerate() {
        let level = byte >> 4;
        if level == 0 {
            continue;
        }
        let bucket = &mut buckets[level as usize];
        bucket.push(index as u32);
        stats.bucket_peak[level as usize] = stats.bucket_peak[level as usize].max(bucket.len());
        stats.queued += 1;
        live += 1;
        stats.peak_queue = stats.peak_queue.max(live);
    }
    for level in (1..=MAX_LIGHT as usize).rev() {
        while let Some(index) = buckets[level].pop() {
            live = live.saturating_sub(1);
            let index = index as usize;
            if (volume[index] >> 4) as usize != level {
                continue;
            }
            let faces = limits.get(&index);
            for (neighbor, face) in neighbors(index, height) {
                let source_level = faces.map_or(level, |faces| faces[face] as usize);
                if source_level == 0 {
                    continue;
                }
                let cost = volume[neighbor] & 0x0F;
                if cost == OPAQUE_COST {
                    continue;
                }
                let candidate = source_level.saturating_sub(1 + cost as usize);
                if candidate == 0 || candidate <= (volume[neighbor] >> 4) as usize {
                    continue;
                }
                volume[neighbor] = ((candidate as u8) << 4) | cost;
                let bucket = &mut buckets[candidate];
                bucket.push(neighbor as u32);
                stats.bucket_peak[candidate] = stats.bucket_peak[candidate].max(bucket.len());
                stats.queued += 1;
                live += 1;
                stats.peak_queue = stats.peak_queue.max(live);
            }
        }
    }
    stats.bucket_capacity = std::array::from_fn(|index| buckets[index].capacity());
    debug_assert!(live == 0, "la cola de bloque debe quedar vacía");
}

/// Propaga el canal `block` de una columna completa y devuelve sus secciones.
///
/// Cada sección lleva el nivel en el **nibble alto** y el nibble bajo a cero; el llamante
/// lo fusiona con el canal de cielo sin borrarlo.
fn channel(
    source: &SkyColumnSource,
    table: &EmissionTable,
) -> Result<(Vec<LightSection>, BlockLightStats), SkyError> {
    let height = source.height();
    let mut volume = vec![OPAQUE_COST; source.volume_cells()];
    let mut stats = BlockLightStats {
        volume_cells: volume.len(),
        ..BlockLightStats::default()
    };
    let mut limits = BTreeMap::new();
    classify(source, table, &mut volume, &mut limits, &mut stats);
    relax(&mut volume, height, &limits, &mut stats);

    let sections_high = source.sections_high();
    let mut sections = Vec::with_capacity(sections_high);
    let mut lit = 0usize;
    for section_y in 0..sections_high {
        let mut bytes = vec![0u8; SEC_VOLUME];
        for local_y in 0..SEC {
            let y = section_y * SEC + local_y;
            for local_z in 0..SEC {
                for local_x in 0..SEC {
                    let index = volume_index(SKY_HALO + local_x, y, SKY_HALO + local_z);
                    let level = volume[index] >> 4;
                    if level > 0 {
                        lit += 1;
                    }
                    bytes[(local_y << 10) | (local_z << 5) | local_x] = level << 4;
                }
            }
        }
        sections.push(LightSection::from_bytes(&bytes)?);
    }
    stats.lit_cells = lit;
    Ok((sections, stats))
}

/// Las paletas y las piezas bastan para descartar un volumen sin emisores.
fn has_emitters(source: &SkyColumnSource, table: &EmissionTable) -> bool {
    for z in -1..=1 {
        for x in -1..=1 {
            let offset = [x, z];
            if source.column_sections(offset).is_some_and(|sections| {
                sections.iter().any(|section| {
                    section
                        .palette()
                        .iter()
                        .any(|&block| table.emission(block) > 0)
                })
            }) || source.column_shapes(offset).is_some_and(|shapes| {
                shapes.iter().flatten().any(|shape| {
                    shape.cells().any(|(_, cell)| {
                        cell.pieces()
                            .iter()
                            .any(|piece| table.emission(piece.block) > 0)
                    })
                })
            }) {
                return true;
            }
        }
    }
    false
}

/// Propaga cielo **y** bloque de una columna y los fusiona en el mismo payload.
///
/// Con la tabla vacía devuelve exactamente `vx_core::sky::propagate`: mismos bytes, mismos
/// contadores y `block_stats = None`. Por eso la ruta `--skylight` sin emisores no cambia
/// ni un byte. Con emisores, el canal de cielo se calcula igual que en P4 y el de bloque se
/// superpone con un OR del nibble alto (nunca se borra un canal al recalcular el otro).
///
/// Varias fuentes se combinan por **máximo** (la relajación solo acepta mejoras), así que
/// retirar una fuente y recalcular la columna elimina su luz residual sin restar niveles:
/// no hay luz fantasma que sobreviva al recálculo regional.
pub fn propagate(
    source: &SkyColumnSource,
    table: &EmissionTable,
) -> Result<SkyColumnLight, SkyError> {
    let mut light = crate::sky::propagate(source)?;
    if table.is_empty() || source.height() == 0 {
        return Ok(light);
    }
    if !has_emitters(source, table) {
        light.block_stats = Some(BlockLightStats {
            volume_cells: source.volume_cells(),
            ..BlockLightStats::default()
        });
        return Ok(light);
    }
    let (sections, stats) = channel(source, table)?;
    debug_assert_eq!(
        sections.len(),
        light.sections.len(),
        "el canal block debe tener una sección por sección de cielo"
    );
    for (target, block) in light.sections.iter_mut().zip(sections.iter()) {
        target.merge_block_from(block);
    }
    light.block_stats = Some(stats);
    Ok(light)
}

#[cfg(test)]
mod tests;
