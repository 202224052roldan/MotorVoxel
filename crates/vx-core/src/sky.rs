//! Propagación de luz de cielo (F7-P4) por **columna de mundo**, en CPU.
//!
//! La luz nace a 15 en el techo real de la columna (96 bloques en los mundos clásicos,
//! 256 en Paisaje) y desciende en vertical sin atenuación por distancia; extenderse en
//! horizontal o hacia arriba resta 1 por paso. El agua y las hojas cobran un filtro extra
//! por celda (ver transmission_cost). La hierba alta cruzada no filtra: es geometría
//! cutout sin espesor, no una capa translúcida.
//!
//! El volumen de propagación tiene una huella de 62x62 (32 del núcleo + 15 de halo por
//! lado) porque un nivel 15 no puede influir a más de 15 bloques. Cada celda ocupa **un
//! byte**: nibble alto = nivel de cielo, nibble bajo = coste de transmisión (0, 1 o 0xF
//! opaco). Para una columna Scenic son 984 064 B (62*62*256); para una clásica, 369 024 B.
//! No se reserva ninguna rejilla fina de 8^3 por celda: las formas F6 se resuelven con una
//! política explícita por proyección (ver partial_cost): una celda cuyas piezas tapan una
//! cara entera en algún eje (losa, muro, escalón) es opaca entera, lo que evita fugas a
//! través de suelos de losas; una pieza fina (rama, poste) filtra como las hojas. No se
//! inventan sombras subcelda que el formato escalar por bloque no puede representar.
//!
//! Una columna vecina **ausente** se trata como desconocida y, en la propagación, como
//! **opaca**: nunca como cielo libre. Es conservador (la luz calculada no puede ser mayor
//! que la del mundo completo), deja una zona más oscura en el borde cargado y se recalcula
//! cuando la columna aparece. Las pruebas comparan contra la escena completa y verifican
//! que la ausencia nunca aumenta la luz.
//!
//! Este módulo no conoce el streamer ni la GPU: recibe nueve columnas inmutables
//! (Arc<Section> y snapshots de formas) y devuelve las secciones de luz. La unidad de
//! trabajo es la columna completa; así una misma propagación alimenta sus 3/8 secciones y
//! no se paga el halo una vez por sección.

use std::sync::Arc;

use crate::boxels::{CellParts, ShapeSection};
use crate::light::{LightSection, MAX_LIGHT};
use crate::tex::foliage;
use crate::{is_opaque, BlockId, Section, AIR, LEAVES, SEC, SEC_VOLUME, WATER};

/// Celdas de halo horizontal: el alcance máximo de un nivel 15.
pub const SKY_HALO: usize = MAX_LIGHT as usize;

/// Huella horizontal del volumen de propagación: 32 de núcleo + 15 por lado.
pub const SKY_SPAN: usize = SEC + 2 * SKY_HALO;

/// Altura máxima de columna que acepta P4, en bloques: 32 secciones (1 024 bloques).
///
/// Los mundos actuales usan 96 (clásicos) o 256 (Paisaje); este límite deja aire para
/// pruebas y futuros mundos verticales, pero acota la memoria transitoria del volumen a
/// `SKY_SPAN² · 1 024` = 3 936 256 B (~3,75 MiB) por trabajo y garantiza que los índices
/// caben en `u32`. Una altura mayor se rechaza con `SkyError::HeightLimit`; no se envuelve
/// ni se recorta.
pub const MAX_COLUMN_HEIGHT: usize = 32 * SEC;

/// Coste de transmisión de una celda opaca en el nibble bajo.
pub const OPAQUE_COST: u8 = 0x0F;

/// Celda del volumen a cielo pleno y sin filtro: nivel 15 en el nibble alto, coste 0.
const FULL_SKY: u8 = MAX_LIGHT << 4;

/// Error de construcción de una entrada de propagación. Se devuelve en vez de recortar
/// alturas, columnas o snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkyError {
    /// La altura pedida no es un múltiplo positivo de SEC.
    Height(usize),
    /// La altura pedida excede MAX_COLUMN_HEIGHT o no cabe en los índices del volumen.
    HeightLimit { height: usize, max: usize },
    /// Desplazamiento de columna fuera de -1..=1.
    Offset([i8; 2]),
    /// La columna tiene un número de secciones distinto de altura / SEC.
    Sections {
        offset: [i8; 2],
        expected: usize,
        found: usize,
    },
    /// La columna tiene un número de snapshots distinto del de secciones.
    Shapes {
        offset: [i8; 2],
        expected: usize,
        found: usize,
    },
    /// La columna central no está presente: no se inventa luz sin datos.
    MissingCenter,
    /// El plano de entrada superior no tiene `SKY_SPAN²` niveles válidos.
    Entry(usize),
    /// Error del payload de luz al empaquetar el resultado.
    Light(crate::light::LightError),
}

impl std::fmt::Display for SkyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Height(height) => write!(
                f,
                "la altura de la columna debe ser múltiplo positivo de {SEC}: {height}"
            ),
            Self::HeightLimit { height, max } => write!(
                f,
                "altura de columna {height} fuera del límite de P4 ({max} bloques)"
            ),
            Self::Offset(offset) => write!(f, "columna fuera de -1..=1: {offset:?}"),
            Self::Sections {
                offset,
                expected,
                found,
            } => write!(
                f,
                "columna {offset:?}: esperaba {expected} secciones, llegaron {found}"
            ),
            Self::Shapes {
                offset,
                expected,
                found,
            } => write!(
                f,
                "columna {offset:?}: esperaba {expected} snapshots de formas, llegaron {found}"
            ),
            Self::MissingCenter => f.write_str("falta la columna central de luz"),
            Self::Entry(len) => write!(f, "plano de entrada de cielo inválido ({len} celdas)"),
            Self::Light(error) => write!(f, "luz de columna: {error}"),
        }
    }
}

impl std::error::Error for SkyError {}

impl From<crate::light::LightError> for SkyError {
    fn from(error: crate::light::LightError) -> Self {
        Self::Light(error)
    }
}

/// Coste de transmisión de un material, según los datos reales del motor.
///
/// * 0: aire y la hierba alta (planos cutout sin espesor).
/// * 1: agua y hojas, los dos materiales de filtrado que genera el mundo actual.
/// * OPAQUE_COST: todo lo demás.
///
/// La tabla **no** se deriva del alfa de la textura: es una propiedad del material
/// declarada aquí y probada en sky/tests.rs.
///
/// Desde F13-P5 el id lleva estado: la tabla se consulta por **material**
/// (estado enmascarado), así que un mismo material filtra igual con cualquier estado.
#[inline]
pub fn transmission_cost(block: BlockId) -> u8 {
    let b = crate::material_id(block);
    if b == AIR || b == foliage::BLOCK {
        0
    } else if b == WATER || b == LEAVES {
        1
    } else if is_opaque(b) {
        OPAQUE_COST
    } else {
        // Material no opaco y sin regla de filtrado declarada: no se inventa
        // transmisión; se considera opaco para no crear fugas.
        OPAQUE_COST
    }
}

/// Filtro de una celda F6 con piezas que **no** tapa ninguna cara entera (rama, poste).
///
/// Vale lo mismo que hojas y agua: la luz pasa, pero deja una sombra suave de un nivel en
/// vez de la sombra de un bloque entero.
pub const PARTIAL_COST: u8 = 1;

/// Coste de transmisión de una celda editada F6 (ver [`CellParts::blocks_light`]).
///
/// * Sin piezas (borrado): aire, 0.
/// * Piezas que cubren la proyección completa en algún eje (losa, muro): OPAQUE_COST.
/// * Piezas finas: PARTIAL_COST.
#[inline]
pub fn partial_cost(parts: &CellParts) -> u8 {
    if parts.pieces().is_empty() {
        0
    } else if parts.blocks_light() {
        OPAQUE_COST
    } else {
        PARTIAL_COST
    }
}

/// Costes de transmisión de una sección para el volumen de oclusión de las luces móviles
/// (ADR-007), con **la misma regla** que la propagación de cielo: [`transmission_cost`] por
/// material y [`partial_cost`] en las celdas editadas F6.
///
/// Orden `(z * SEC + y) * SEC + x` (x más rápido, luego y, luego z): el de las filas e
/// imágenes de una textura 3D, para que el volumen copie sin reordenar.
pub fn section_costs(section: &Section, shapes: Option<&ShapeSection>) -> Vec<u8> {
    if shapes.is_none() && section.is_uniform() {
        return vec![transmission_cost(section.get(0, 0, 0)); SEC_VOLUME];
    }
    // Un coste por entrada de paleta; las celdas se recorren en el orden de la sección
    // (y, z, x) y se colocan en el de textura (z, y, x): x sigue siendo contiguo.
    let lut: Vec<u8> = section
        .palette()
        .iter()
        .map(|&b| transmission_cost(b))
        .collect();
    let mut costs = vec![0u8; SEC_VOLUME];
    for y in 0..SEC {
        for z in 0..SEC {
            let src = crate::idx(0, y, z);
            let dst = (z * SEC + y) * SEC;
            for x in 0..SEC {
                costs[dst + x] = lut
                    .get(section.palette_index(src + x))
                    .copied()
                    .unwrap_or(0);
            }
        }
    }
    if let Some(shapes) = shapes {
        for (&[x, y, z], parts) in shapes.cells() {
            let at = (usize::from(z) * SEC + usize::from(y)) * SEC + usize::from(x);
            costs[at] = partial_cost(parts);
        }
    }
    costs
}

/// Datos inmutables de una columna de mundo para la propagación.
#[derive(Clone, Debug)]
struct SkyColumn {
    sections: Vec<Arc<Section>>,
    shapes: Vec<Option<Arc<ShapeSection>>>,
}

/// Entrada inmutable de la propagación: nueve columnas (centro + 8 vecinas).
///
/// Cada columna lleva sus secciones completas y los snapshots de formas de las mismas
/// secciones. El llamante construye esto en el hilo principal con Arc ya resueltos: el
/// worker no toca el mapa del streamer. No hay estado global y la entrada es determinista.
#[derive(Clone, Debug)]
pub struct SkyColumnSource {
    height: usize,
    columns: [[Option<SkyColumn>; 3]; 3],
    volume_cells: usize,
    /// F13-P4: nivel de cielo que **entra por arriba** en cada celda de la huella (62x62).
    /// `None` = cielo abierto (15), el caso de una columna completa que llega al techo del
    /// mundo. Una banda vertical lo rellena con [`entry_plane`] a partir de lo que hay encima.
    entry: Option<Arc<Vec<u8>>>,
}

impl Default for SkyColumnSource {
    /// Entrada por defecto **válida**: una sección de altura y ninguna columna.
    ///
    /// No es una entrada vacía propagable: `propagate` devuelve `MissingCenter` hasta que
    /// se registre el centro. La altura cero no se expone en ninguna ruta.
    fn default() -> Self {
        Self {
            height: SEC,
            columns: Default::default(),
            volume_cells: SKY_SPAN * SKY_SPAN * SEC,
            entry: None,
        }
    }
}

impl SkyColumnSource {
    /// Crea una entrada vacía para una altura en bloques (múltiplo positivo de 32).
    ///
    /// La altura se valida dos veces: contra `MAX_COLUMN_HEIGHT` y contra el producto
    /// `SKY_SPAN² · altura`, que debe caber en `usize` y en `u32` porque la cola guarda
    /// índices `u32`. No hay aritmética que pueda desbordar con una altura aceptada.
    pub fn new(height: usize) -> Result<Self, SkyError> {
        if height == 0 || !height.is_multiple_of(SEC) {
            return Err(SkyError::Height(height));
        }
        if height > MAX_COLUMN_HEIGHT {
            return Err(SkyError::HeightLimit {
                height,
                max: MAX_COLUMN_HEIGHT,
            });
        }
        let volume_cells = SKY_SPAN
            .checked_mul(SKY_SPAN)
            .and_then(|plane| plane.checked_mul(height))
            .ok_or(SkyError::HeightLimit {
                height,
                max: MAX_COLUMN_HEIGHT,
            })?;
        if volume_cells > u32::MAX as usize {
            return Err(SkyError::HeightLimit {
                height,
                max: MAX_COLUMN_HEIGHT,
            });
        }
        Ok(Self {
            height,
            columns: Default::default(),
            volume_cells,
            entry: None,
        })
    }

    /// Instala el plano de entrada superior de una banda (`SKY_SPAN²` niveles 0..=15).
    pub fn set_entry(&mut self, entry: Arc<Vec<u8>>) -> Result<(), SkyError> {
        if entry.len() != SKY_SPAN * SKY_SPAN || entry.iter().any(|level| *level > MAX_LIGHT) {
            return Err(SkyError::Entry(entry.len()));
        }
        self.entry = Some(entry);
        Ok(())
    }

    /// Altura en bloques de la columna.
    #[inline]
    pub fn height(&self) -> usize {
        self.height
    }

    /// Secciones verticales esperadas por columna.
    #[inline]
    pub fn sections_high(&self) -> usize {
        self.height / SEC
    }

    /// Registra una columna. sections debe tener altura / SEC elementos y shapes
    /// el mismo número (uno por sección; None si esa sección no tiene ediciones).
    pub fn set_column(
        &mut self,
        offset: [i8; 2],
        sections: Vec<Arc<Section>>,
        shapes: Vec<Option<Arc<ShapeSection>>>,
    ) -> Result<(), SkyError> {
        if offset.iter().any(|value| !(-1..=1).contains(value)) {
            return Err(SkyError::Offset(offset));
        }
        let expected = self.sections_high();
        if sections.len() != expected {
            return Err(SkyError::Sections {
                offset,
                expected,
                found: sections.len(),
            });
        }
        if shapes.len() != expected {
            return Err(SkyError::Shapes {
                offset,
                expected,
                found: shapes.len(),
            });
        }
        let index = |value: i8| (value + 1) as usize;
        self.columns[index(offset[0])][index(offset[1])] = Some(SkyColumn { sections, shapes });
        Ok(())
    }

    /// Secciones de una columna presente, para validar las identidades de un trabajo.
    pub fn column_sections(&self, offset: [i8; 2]) -> Option<&[Arc<Section>]> {
        if offset.iter().any(|value| !(-1..=1).contains(value)) {
            return None;
        }
        self.columns[(offset[0] + 1) as usize][(offset[1] + 1) as usize]
            .as_ref()
            .map(|column| column.sections.as_slice())
    }

    /// Snapshots de formas de una columna presente, en el mismo orden que las secciones.
    pub fn column_shapes(&self, offset: [i8; 2]) -> Option<&[Option<Arc<ShapeSection>>]> {
        if offset.iter().any(|value| !(-1..=1).contains(value)) {
            return None;
        }
        self.columns[(offset[0] + 1) as usize][(offset[1] + 1) as usize]
            .as_ref()
            .map(|column| column.shapes.as_slice())
    }

    /// Número de columnas presentes (0..=9).
    pub fn present_columns(&self) -> usize {
        self.columns
            .iter()
            .flatten()
            .filter(|column| column.is_some())
            .count()
    }

    /// ¿Están las nueve columnas? Solo así se garantiza la misma escena «junta».
    pub fn is_complete(&self) -> bool {
        self.present_columns() == 9
    }

    /// Celdas del volumen de propagación para esta altura (calculadas y comprobadas al
    /// construir; nunca se recalcula un producto que pueda desbordar).
    pub fn volume_cells(&self) -> usize {
        self.volume_cells
    }
}

/// Contadores de una propagación. Permiten medir el trabajo y el pico de cola sin
/// instrumentar el camino caliente a escondidas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkyStats {
    /// Celdas del volumen (incluido el halo).
    pub volume_cells: usize,
    /// Celdas alcanzadas por la pasada vertical directa.
    pub direct_cells: usize,
    /// Entradas totales empujadas a la cola de relajación (mejoras de nivel).
    ///
    /// La cola no es 0-1 BFS puro: los pasos tienen pesos 0 (bajar sin filtro), 1 (bajar
    /// con filtro) y 2 (horizontal/arriba con filtro). Se procesa por niveles de 15 a 1.
    pub queued: u64,
    /// Pico simultáneo de entradas vivas en la cola (suma de los 16 buckets).
    pub peak_queue: usize,
    /// Pico de entradas vivas de cada bucket de nivel (índice 0..=15).
    pub bucket_peak: [usize; 16],
    /// Capacidad **retenida** por cada bucket al terminar (`Vec::capacity`, no longitud).
    /// Las longitudes vivas son 0 al vaciarse; esto mide memoria asignada real.
    pub bucket_capacity: [usize; 16],
    /// Celdas del halo marcadas opacas por columnas ausentes o desconocidas.
    pub unknown_cells: usize,
}

impl SkyStats {
    /// Suma de la capacidad retenida por los 16 buckets, en entradas.
    pub fn queue_capacity_cells(&self) -> usize {
        self.bucket_capacity.iter().sum()
    }

    /// Memoria retenida por los buckets (4 B por entrada `u32`), no la longitud viva.
    pub fn queue_capacity_bytes(&self) -> usize {
        self.queue_capacity_cells() * std::mem::size_of::<u32>()
    }
}

/// Resultado de propagar una columna: una sección de luz por cada sección vertical.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyColumnLight {
    /// Luz de cada sección, de abajo arriba. En la ruta de cielo puro el canal block
    /// queda a 0; `block_light::propagate` fusiona el suyo en el mismo payload.
    pub sections: Vec<LightSection>,
    pub stats: SkyStats,
    /// Contadores del canal block, solo cuando la columna se propagó con emisores.
    pub block_stats: Option<crate::block_light::BlockLightStats>,
}

#[inline]
pub(crate) fn volume_index(x: usize, y: usize, z: usize) -> usize {
    (y * SKY_SPAN + z) * SKY_SPAN + x
}

/// Rango del volumen que cubre una columna con desplazamiento offset, y coordenada
/// local de la primera celda de ese rango.
#[inline]
pub(crate) fn column_span(offset: i8) -> (usize, usize, i32) {
    let start = 15 + i32::from(offset) * SEC as i32;
    let end = start + SEC as i32;
    let lo = start.max(0) as usize;
    let hi = end.min(SKY_SPAN as i32) as usize;
    let local_start = lo as i32 - start;
    (lo, hi, local_start)
}

/// Clasifica el volumen: nibble bajo con el coste de transmisión. Las columnas ausentes
/// se escriben como opacas y se cuentan en unknown_cells.
///
/// El coste se resuelve **por entrada de paleta** y se escribe por filas contiguas en `x`,
/// no celda a celda: una sección tiene unas pocas entradas de paleta y 32 768 celdas. Una
/// sección uniforme se resuelve de golpe (y si es opaca no se toca: el volumen ya nace
/// opaco). Las celdas con formas F6 se superponen después recorriendo solo esas celdas, en
/// vez de preguntar por cada celda de la sección si tiene forma.
fn classify(source: &SkyColumnSource, volume: &mut [u8], stats: &mut SkyStats) {
    volume.fill(OPAQUE_COST);
    let mut unknown = 0usize;
    // Coste por entrada de paleta de la sección en curso (se reutiliza entre secciones).
    let mut lut: Vec<u8> = Vec::new();
    for dz in -1..=1i8 {
        for dx in -1..=1i8 {
            let (x0, x1, local_x0) = column_span(dx);
            let (z0, z1, local_z0) = column_span(dz);
            let column = &source.columns[(dx + 1) as usize][(dz + 1) as usize];
            let Some(column) = column else {
                unknown += (x1 - x0) * (z1 - z0) * source.height;
                continue;
            };
            let (local_x0, local_z0) = (local_x0 as usize, local_z0 as usize);
            let width = x1 - x0;
            let depth = z1 - z0;
            for (section_y, section) in column.sections.iter().enumerate() {
                let shapes = column.shapes[section_y].as_deref();
                match section.uniform_block().map(transmission_cost) {
                    // Sección maciza: el volumen ya está a OPAQUE_COST.
                    Some(OPAQUE_COST) => {}
                    Some(cost) => {
                        for local_y in 0..SEC {
                            let y = section_y * SEC + local_y;
                            for vz in z0..z1 {
                                let row = volume_index(x0, y, vz);
                                volume[row..row + width].fill(cost);
                            }
                        }
                    }
                    None => {
                        lut.clear();
                        lut.extend(section.palette().iter().map(|&b| transmission_cost(b)));
                        for local_y in 0..SEC {
                            let y = section_y * SEC + local_y;
                            for (vz, local_z) in (z0..z1).zip(local_z0..) {
                                let row = volume_index(x0, y, vz);
                                let src = crate::idx(local_x0, local_y, local_z);
                                for (k, out) in volume[row..row + width].iter_mut().enumerate() {
                                    // Un índice fuera de la paleta se lee como aire, igual
                                    // que `Section::get`.
                                    *out = lut
                                        .get(section.palette_index(src + k))
                                        .copied()
                                        .unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                let Some(shapes) = shapes else {
                    continue;
                };
                for (&[x, y, z], parts) in shapes.cells() {
                    let (x, y, z) = (usize::from(x), usize::from(y), usize::from(z));
                    // Solo las celdas de la sección que caen dentro de la huella del volumen.
                    if x < local_x0
                        || x - local_x0 >= width
                        || z < local_z0
                        || z - local_z0 >= depth
                    {
                        continue;
                    }
                    let index = volume_index(
                        x0 + (x - local_x0),
                        section_y * SEC + y,
                        z0 + (z - local_z0),
                    );
                    volume[index] = partial_cost(parts);
                }
            }
        }
    }
    stats.unknown_cells = unknown;
}

/// Desciende la luz directa del cielo por cada columna del volumen. El descenso no
/// atenúa por distancia (solo por el filtro del material); se detiene en la primera
/// celda opaca. Devuelve cuántas celdas quedaron encendidas por esta pasada.
///
/// Se recorre **por planos**, de arriba abajo, con el nivel vivo de cada columna en una fila
/// de `SKY_SPAN²` bytes: cada plano del volumen se lee y se escribe de corrido. Bajar columna
/// a columna saltaba `SKY_SPAN²` bytes por celda, un fallo de caché por paso. Cuando todas
/// las columnas se han apagado (suelo macizo) no se mira el resto del volumen.
fn direct_pass(volume: &mut [u8], height: usize, entry: Option<&[u8]>) -> usize {
    let plane = SKY_SPAN * SKY_SPAN;
    // Nivel con el que la luz llega a la cara superior del plano en curso; 0 = columna
    // detenida (una celda opaca o el filtro la apagó).
    let mut levels: Vec<u8> = match entry {
        Some(entry) => entry.to_vec(),
        None => vec![MAX_LIGHT; plane],
    };
    let mut alive = levels.iter().filter(|level| **level > 0).count();
    let mut lit = 0usize;
    for y in (0..height).rev() {
        if alive == 0 {
            break;
        }
        let cells = &mut volume[y * plane..(y + 1) * plane];
        for (cell, level) in cells.iter_mut().zip(levels.iter_mut()) {
            if *level == 0 {
                continue;
            }
            let cost = *cell & 0x0F;
            let next = if cost == OPAQUE_COST {
                0
            } else {
                level.saturating_sub(cost)
            };
            *level = next;
            if next == 0 {
                alive -= 1;
                continue;
            }
            *cell = (next << 4) | cost;
            lit += 1;
        }
    }
    lit
}

#[inline]
fn level_of(volume: &[u8], index: usize) -> u8 {
    volume[index] >> 4
}

/// Relajación por niveles (Dial) con pesos **0, 1 y 2**, no 0-1 BFS.
///
/// Al propagar, un paso cuesta: 0 si es hacia abajo sin filtro, 1 si es hacia abajo con
/// filtro (agua/hojas), y 2 si es horizontal o ascendente sin filtro (1 + filtro con
/// filtro). Como el nivel del destino es exactamente `origen - peso`, y los pesos son
/// no negativos, se procesan los niveles de 15 a 1. Una relajación que mejora una celda
/// cuyo destino es el mismo nivel (peso 0) se empuja al bucket que se está vaciando; el
/// `while` continúa hasta vaciarlo, así que el orden sigue siendo decreciente en nivel y
/// no hay espera circular. Termina porque cada celda solo puede subir de nivel (0..=15):
/// hay a lo sumo 15 mejoras por celda y los empujes están acotados por
/// 15 · `volume.len()`; el pico medido no es una cota universal.
///
/// La firma del algoritmo es la del cierre bajo relajación: al terminar, para toda arista
/// y toda celda rige `nivel(destino) >= nivel(origen) - peso` (lo comprueba la prueba
/// `relaxation_closes_every_edge_and_buckets_are_reported`). Los buckets se quedan
/// vacíos; `bucket_capacity` mide la memoria retenida por cada uno.
fn propagate_levels(volume: &mut [u8], height: usize, stats: &mut SkyStats) {
    let mut buckets: [Vec<u32>; 16] = std::array::from_fn(|_| Vec::new());
    let mut queued_now = 0usize;

    // Semilla: solo las celdas que pueden mejorar a algún vecino. En mar abierto, todas
    // las celdas ya valen 15 y no se encola ninguna.
    //
    // El recorrido es el mismo de siempre (índice creciente: y, z, x), así que la cola se
    // llena en el mismo orden. Lo que cambia es el coste: las coordenadas salen de los
    // bucles (sin divisiones por celda) y un plano entero a cielo pleno y sin filtro, entre
    // dos planos iguales, se salta: ninguna de sus celdas puede mejorar a un vecino que ya
    // vale 15.
    let plane = SKY_SPAN * SKY_SPAN;
    let full: Vec<bool> = volume
        .chunks_exact(plane)
        .map(|cells| cells.iter().all(|&cell| cell == FULL_SKY))
        .collect();
    // ¿Puede una celda de nivel `level` mejorar a su vecino? `down` = paso hacia abajo.
    let improves = |volume: &[u8], level: u8, neighbor: usize, down: bool| {
        let cost = volume[neighbor] & 0x0F;
        if cost == OPAQUE_COST {
            return false;
        }
        let candidate = if down {
            level.saturating_sub(cost)
        } else {
            level.saturating_sub(1 + cost)
        };
        candidate > level_of(volume, neighbor)
    };
    for y in 0..height {
        let below_full = y == 0 || full[y - 1];
        let above_full = y + 1 == height || full[y + 1];
        if full[y] && below_full && above_full {
            continue;
        }
        for z in 0..SKY_SPAN {
            for x in 0..SKY_SPAN {
                let index = (y * SKY_SPAN + z) * SKY_SPAN + x;
                let level = level_of(volume, index);
                if level == 0 {
                    continue;
                }
                let seed = (y > 0 && improves(volume, level, index - plane, true))
                    || (y + 1 < height && improves(volume, level, index + plane, false))
                    || (x > 0 && improves(volume, level, index - 1, false))
                    || (x + 1 < SKY_SPAN && improves(volume, level, index + 1, false))
                    || (z > 0 && improves(volume, level, index - SKY_SPAN, false))
                    || (z + 1 < SKY_SPAN && improves(volume, level, index + SKY_SPAN, false));
                if seed {
                    let bucket = &mut buckets[level as usize];
                    bucket.push(index as u32);
                    stats.bucket_peak[level as usize] =
                        stats.bucket_peak[level as usize].max(bucket.len());
                    stats.queued += 1;
                    queued_now += 1;
                    stats.peak_queue = stats.peak_queue.max(queued_now);
                }
            }
        }
    }

    for level in (1..=MAX_LIGHT as usize).rev() {
        while let Some(index) = buckets[level].pop() {
            queued_now = queued_now.saturating_sub(1);
            let index = index as usize;
            if level_of(volume, index) as usize != level {
                continue;
            }
            for (neighbor, cost_down) in neighbor_deltas(index, height) {
                let cost = volume[neighbor] & 0x0F;
                if cost == OPAQUE_COST {
                    continue;
                }
                let candidate = if cost_down {
                    level.saturating_sub(cost as usize)
                } else {
                    level.saturating_sub(1 + cost as usize)
                };
                if candidate == 0 || candidate <= level_of(volume, neighbor) as usize {
                    continue;
                }
                volume[neighbor] = ((candidate as u8) << 4) | cost;
                let bucket = &mut buckets[candidate];
                bucket.push(neighbor as u32);
                stats.bucket_peak[candidate] = stats.bucket_peak[candidate].max(bucket.len());
                stats.queued += 1;
                queued_now += 1;
                stats.peak_queue = stats.peak_queue.max(queued_now);
            }
        }
    }
    stats.bucket_capacity = std::array::from_fn(|index| buckets[index].capacity());
    debug_assert!(queued_now == 0, "la cola de relajación debe quedar vacía");
}

/// Índices vecinos de una celda del volumen, con una marca de si el paso es hacia abajo
/// (coste 0 por distancia) o no. Solo se devuelven vecinos dentro del volumen.
#[inline]
fn neighbor_deltas(index: usize, height: usize) -> impl Iterator<Item = (usize, bool)> {
    let z = (index / SKY_SPAN) % SKY_SPAN;
    let y = index / (SKY_SPAN * SKY_SPAN);
    let x = index % SKY_SPAN;
    let plane = SKY_SPAN * SKY_SPAN;
    let mut out = [(0usize, false); 6];
    let mut count = 0;
    if y > 0 {
        out[count] = (index - plane, true);
        count += 1;
    }
    if y + 1 < height {
        out[count] = (index + plane, false);
        count += 1;
    }
    if x > 0 {
        out[count] = (index - 1, false);
        count += 1;
    }
    if x + 1 < SKY_SPAN {
        out[count] = (index + 1, false);
        count += 1;
    }
    if z > 0 {
        out[count] = (index - SKY_SPAN, false);
        count += 1;
    }
    if z + 1 < SKY_SPAN {
        out[count] = (index + SKY_SPAN, false);
        count += 1;
    }
    out.into_iter().take(count)
}

/// Lo que hay **encima** de una banda en una de las nueve columnas: secciones de abajo
/// arriba (la primera es la contigua a la banda) y sus formas F6.
#[derive(Clone, Debug, Default)]
pub struct AboveColumn {
    pub sections: Vec<Arc<Section>>,
    pub shapes: Vec<Option<Arc<ShapeSection>>>,
}

/// Plano de entrada de cielo de una banda (F13-P4): para cada celda de la huella 62x62, el
/// nivel con el que la luz directa llega a la cara superior del volumen de la banda tras
/// atravesar todo lo que hay encima.
///
/// Es exactamente lo que `direct_pass` habría calculado desde el techo del mundo: mismo
/// descenso, mismo filtro, misma parada en la primera celda opaca. Por eso la banda da los
/// mismos niveles que la columna completa. Una columna ausente entra como **0** (opaca,
/// la política conservadora de P4). Sin nada encima (la banda toca el techo) todo vale 15.
pub fn entry_plane(columns: &[[Option<AboveColumn>; 3]; 3]) -> Vec<u8> {
    let mut plane = vec![0u8; SKY_SPAN * SKY_SPAN];
    for dz in -1..=1i8 {
        for dx in -1..=1i8 {
            let (x0, x1, local_x0) = column_span(dx);
            let (z0, z1, local_z0) = column_span(dz);
            let Some(column) = &columns[(dx + 1) as usize][(dz + 1) as usize] else {
                continue;
            };
            for (vz, local_z) in (z0..z1).zip(local_z0..) {
                for (vx, local_x) in (x0..x1).zip(local_x0..) {
                    plane[vz * SKY_SPAN + vx] =
                        descend_column(column, local_x as usize, local_z as usize);
                }
            }
        }
    }
    plane
}

/// Nivel que sale por debajo de `column` para la celda `(local_x, local_z)`.
fn descend_column(column: &AboveColumn, local_x: usize, local_z: usize) -> u8 {
    let mut level = MAX_LIGHT;
    for (index, section) in column.sections.iter().enumerate().rev() {
        let shapes = column.shapes.get(index).and_then(|shape| shape.as_deref());
        if shapes.is_none() && section.is_uniform() {
            // Sección homogénea sin formas: se cruza de un golpe.
            let cost = transmission_cost(section.get(0, 0, 0));
            if cost == OPAQUE_COST {
                return 0;
            }
            level = level.saturating_sub(cost.saturating_mul(SEC as u8));
            if level == 0 {
                return 0;
            }
            continue;
        }
        for local_y in (0..SEC).rev() {
            let cost = match shapes {
                Some(shapes) => match shapes.get([local_x as u8, local_y as u8, local_z as u8]) {
                    Some(parts) => partial_cost(parts),
                    None => transmission_cost(section.get(local_x, local_y, local_z)),
                },
                None => transmission_cost(section.get(local_x, local_y, local_z)),
            };
            if cost == OPAQUE_COST {
                return 0;
            }
            level = level.saturating_sub(cost);
            if level == 0 {
                return 0;
            }
        }
    }
    level
}

/// Propaga la luz de cielo de una columna completa y devuelve las secciones del núcleo.
///
/// El núcleo son las 32x32 celdas centrales de cada sección: la misma escena calculada
/// con todas las vecinas presentes. Un halo desconocido nunca se lee como aire.
pub fn propagate(source: &SkyColumnSource) -> Result<SkyColumnLight, SkyError> {
    // Defensa: la construcción ya impide estas alturas; no se propaga un volumen vacío.
    if source.height == 0 || !source.height.is_multiple_of(SEC) {
        return Err(SkyError::Height(source.height));
    }
    if source.columns[1][1].is_none() {
        return Err(SkyError::MissingCenter);
    }
    let height = source.height;
    let mut volume = vec![OPAQUE_COST; source.volume_cells()];
    let mut stats = SkyStats {
        volume_cells: volume.len(),
        ..SkyStats::default()
    };
    classify(source, &mut volume, &mut stats);
    stats.direct_cells = direct_pass(
        &mut volume,
        height,
        source.entry.as_ref().map(|entry| entry.as_slice()),
    );
    propagate_levels(&mut volume, height, &mut stats);

    let sections_high = source.sections_high();
    let mut sections = Vec::with_capacity(sections_high);
    for section_y in 0..sections_high {
        let mut bytes = vec![0u8; SEC_VOLUME];
        for local_y in 0..SEC {
            let y = section_y * SEC + local_y;
            for local_z in 0..SEC {
                // Fila contigua del núcleo. Nibble bajo sky, alto block: P4 solo escribe
                // cielo.
                let src = volume_index(SKY_HALO, y, SKY_HALO + local_z);
                let dst = (local_y << 10) | (local_z << 5);
                for (out, &cell) in bytes[dst..dst + SEC]
                    .iter_mut()
                    .zip(&volume[src..src + SEC])
                {
                    *out = cell >> 4;
                }
            }
        }
        let section = LightSection::from_bytes(&bytes)?;
        sections.push(section);
    }
    Ok(SkyColumnLight {
        sections,
        stats,
        block_stats: None,
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod band_tests;

#[cfg(test)]
mod equiv_tests;
