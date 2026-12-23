//! Núcleo del mundo: identificadores de bloque, rejilla de bits empaquetada,
//! paleta por sección y generación determinista.
//!
//! Decisiones de diseño:
//! * Sección de 32³ (entra en L2 con paleta, 8× menos draw calls que 16³).
//! * Paleta por sección + índices empaquetados a 1-16 bits (4-16 KB frente a 64-128 KB crudos).
//! * Orden de memoria con X contigua: el mesher avanza en X, que es el eje caliente.
#![forbid(unsafe_code)]

pub mod block_light;
pub mod boxels;
mod cell_key;
pub mod fasthash;
pub mod gen;
pub mod light;
pub mod lod;
pub mod mesh_input;
pub mod relight;
pub mod save;
pub mod sim;
pub mod sky;
pub mod tex;
pub mod water;
pub mod world;

/// Id de bloque: **material (8 bits) << 5 | estado (5 bits)** dentro del mismo 'u16'.
///
/// F13-P5 introduce el estado dentro del id (decisión D13-1,
/// [ADR-006](../../../docs/decisiones.md)):
///
/// * bits 0..=4 → **estado** (0..=31), estable; el estado 0 significa «material puro» y
///   reproduce exactamente el motor anterior;
/// * bits 5..=12 → **material** (0..=255), el mismo espacio que el catálogo F4;
/// * el ancho no cambia (sigue 'u16') ni la paleta por sección, así que **no cambia ningún
///   byte por sección**. Lo que cambia es la semántica del valor.
///
/// El estado **volátil** (nivel de agua, temporizadores, daño) **no** va aquí: va en capas
/// 'u8' paralelas (ADR-001 §4-bis, spec §7.4). El id solo lleva estado estable.
///
/// Se mantiene el alias y **no** se convierte en 'newtype' a propósito: media docena de
/// crates usan 'BlockId' como 'u16' en buffers, paletas y vértices, y romperlos no entra en
/// el alcance de esta sub-fase (AGENTS §1.3). La API canónica es [block_id] y los accesores
/// [material_of], [state_of], [material_id], más el trait [BlockIdExt].
pub type BlockId = u16;

/// Bits del campo de estado dentro del id.
pub const STATE_BITS: u32 = 5;
/// Estado máximo representable (2^5 - 1).
pub const MAX_STATE: u8 = (1 << STATE_BITS) - 1;
/// Máscara del campo de estado dentro del id.
pub const STATE_MASK: BlockId = MAX_STATE as BlockId;
/// Máscara del material: 'id & MATERIAL_MASK' es el id del mismo material con estado 0.
pub const MATERIAL_MASK: BlockId = !STATE_MASK;
/// Materiales direccionables por el id (campo de 8 bits).
pub const MATERIAL_COUNT: usize = 256;
/// Ids distintos direccionables: 13 bits (8 de material + 5 de estado).
pub const ID_SPACE: usize = 1 << (8 + STATE_BITS);
/// Tope de entradas de la paleta de una sección: el espacio entero de ids (8 192).
///
/// Antes de F13-P5 el tope efectivo era 256 porque 'bits_for' saturaba en 8 bits y nadie
/// lo comprobaba; ahora la paleta puede crecer hasta el espacio de ids y el índice sube de
/// ancho en consecuencia. El contrato 'contrato_ids_por_seccion' fija que el mundo generado
/// no pasa de 256.
pub const MAX_PALETTE: usize = ID_SPACE;
/// Entradas que caben en la tabla directa del mesher ('mesh_input'), indexadas por material.
pub const LUT_ENTRIES: usize = 256;

/// Construye el id de un material con su estado.
///
/// El estado debe caber en 5 bits: un valor mayor es un error de programación y **no** se
/// recorta en silencio.
#[inline(always)]
pub const fn block_id(material: u8, state: u8) -> BlockId {
    assert!(
        state <= MAX_STATE,
        "estado de bloque fuera de 5 bits (0..=31)"
    );
    ((material as BlockId) << STATE_BITS) | (state as BlockId)
}

/// Material (0..=255) al que pertenece un id, ignorando el estado.
#[inline(always)]
pub const fn material_of(id: BlockId) -> u8 {
    (id >> STATE_BITS) as u8
}

/// Estado estable (0..=31) que lleva un id.
#[inline(always)]
pub const fn state_of(id: BlockId) -> u8 {
    (id & STATE_MASK) as u8
}

/// El id del mismo material con estado 0: la forma canónica que comparan los consumidores
/// que tratan el id como material (is_opaque, TileMap, transmission_cost, meshers…).
#[inline(always)]
pub const fn material_id(id: BlockId) -> BlockId {
    id & MATERIAL_MASK
}

/// Cambia el estado de un id conservando el material.
#[inline(always)]
pub const fn with_state(id: BlockId, state: u8) -> BlockId {
    block_id(material_of(id), state)
}

/// ¿Los dos ids son el mismo material (sin importar el estado)?
#[inline(always)]
pub const fn same_material(a: BlockId, b: BlockId) -> bool {
    material_id(a) == material_id(b)
}

/// Accesores de conveniencia sobre 'BlockId' ('id.material()', 'id.state()').
///
/// Es un trait para no cambiar el tipo 'BlockId' (ver la nota del alias). Se trae con
/// 'use vx_core::BlockIdExt;'.
pub trait BlockIdExt: Copy {
    /// Material al que pertenece el id.
    fn material(self) -> u8;
    /// Estado estable del id.
    fn state(self) -> u8;
    /// El id con estado 0 (forma canónica de material).
    fn material_id(self) -> BlockId;
    /// El mismo material con otro estado.
    fn with_state(self, state: u8) -> BlockId;
    /// ¿Mismo material que el otro id?
    fn same_material(self, other: BlockId) -> bool;
}

impl BlockIdExt for BlockId {
    #[inline(always)]
    fn material(self) -> u8 {
        material_of(self)
    }
    #[inline(always)]
    fn state(self) -> u8 {
        state_of(self)
    }
    #[inline(always)]
    fn material_id(self) -> BlockId {
        material_id(self)
    }
    #[inline(always)]
    fn with_state(self, state: u8) -> BlockId {
        with_state(self, state)
    }
    #[inline(always)]
    fn same_material(self, other: BlockId) -> bool {
        same_material(self, other)
    }
}

// Los ids de material conservan la **identidad numérica** de F4 en el campo de material
// (1 piedra, 5 agua, 7 hojas, 16 hierba alta…): las capas de textura y las semillas del
// catálogo no se mueven. Lo que cambia es el valor del id, que ahora lleva el material
// desplazado cinco bits con estado 0.
pub const AIR: BlockId = block_id(0, 0);
pub const STONE: BlockId = block_id(1, 0);
pub const DIRT: BlockId = block_id(2, 0);
pub const GRASS: BlockId = block_id(3, 0);
pub const SAND: BlockId = block_id(4, 0);
pub const WATER: BlockId = block_id(5, 0);
pub const WOOD: BlockId = block_id(6, 0);
pub const LEAVES: BlockId = block_id(7, 0);
// Materiales ya registrados en el catálogo F4; se conservan sus identidades.
pub const ROCK: BlockId = block_id(9, 0);
pub const GRAVEL: BlockId = block_id(10, 0);
pub const SANDSTONE: BlockId = block_id(15, 0);
/// Mineral de oro (13): material ya registrado en el catálogo F4. F7-P5 lo usa como
/// **material de prueba** para la tabla de emisión opt-in; no lo genera ningún mundo y
/// **no** es luminoso por defecto (la tabla de emisión nace vacía).
pub const GOLD_ORE: BlockId = block_id(13, 0);

/// Nieve (14): material ya registrado por el catálogo F4 desde P1; F13-P6a añade la
/// constante con nombre porque hasta ahora ningún mundo lo generaba.
pub const SNOW: BlockId = block_id(14, 0);

// --- F13-P6a: materiales de los biomas (17..=41, todos registrados en el catálogo F4) ---
//
// Se añaden **al final** de la tabla de capas (crates/vx-core/src/tex/mod.rs) para no
// renumerar ninguna capa existente: los 16 materiales de F4 conservan su id, su capa y sus
// píxeles. Ninguno lleva estado (F13-P5): el estado 0 es siempre el material puro.
/// Hierba seca (sabana, estepa).
pub const GRASS_DRY: BlockId = block_id(17, 0);
/// Hierba de selva.
pub const GRASS_JUNGLE: BlockId = block_id(18, 0);
/// Hierba fría (taiga, tundra).
pub const GRASS_COLD: BlockId = block_id(19, 0);
/// Hierba de pradera con flores.
pub const GRASS_MEADOW: BlockId = block_id(20, 0);
/// Tierra roja de badlands.
pub const DIRT_RED: BlockId = block_id(21, 0);
/// Arena roja.
pub const SAND_RED: BlockId = block_id(22, 0);
/// Roca roja de cañón.
pub const ROCK_RED: BlockId = block_id(23, 0);
/// Estrato de óxido de las mesas.
pub const STRATA_RUST: BlockId = block_id(24, 0);
/// Estrato hueso de las mesas.
pub const STRATA_PALE: BlockId = block_id(25, 0);
/// Hielo.
pub const ICE: BlockId = block_id(26, 0);
/// Tronco de abedul.
pub const WOOD_BIRCH: BlockId = block_id(27, 0);
/// Tronco de pino/abeto.
pub const WOOD_PINE: BlockId = block_id(28, 0);
/// Tronco de selva.
pub const WOOD_JUNGLE: BlockId = block_id(29, 0);
/// Tronco de acacia.
pub const WOOD_ACACIA: BlockId = block_id(30, 0);
/// Tronco de palmera.
pub const WOOD_PALM: BlockId = block_id(31, 0);
/// Tronco muerto (tundra, badlands, pantano).
pub const WOOD_DEAD: BlockId = block_id(32, 0);
/// Hojas de abedul.
pub const LEAVES_BIRCH: BlockId = block_id(33, 0);
/// Hojas de pino.
pub const LEAVES_PINE: BlockId = block_id(34, 0);
/// Hojas de selva.
pub const LEAVES_JUNGLE: BlockId = block_id(35, 0);
/// Hojas de acacia.
pub const LEAVES_ACACIA: BlockId = block_id(36, 0);
/// Hojas de palmera.
pub const LEAVES_PALM: BlockId = block_id(37, 0);
/// Hojas de pantano.
pub const LEAVES_SWAMP: BlockId = block_id(38, 0);
/// Cactus (desierto).
pub const CACTUS: BlockId = block_id(39, 0);
/// Caliza de las cuevas.
pub const LIMESTONE: BlockId = block_id(40, 0);
/// Cristal de las cavernas profundas.
pub const CRYSTAL: BlockId = block_id(41, 0);
/// Arcilla (F9, criterio 4 de ADR-001): sólido que se degrada a [`SAND`] en contacto con agua.
/// Añadida al final del catálogo para conservar todos los ids y capas existentes.
pub const CLAY: BlockId = block_id(42, 0);
/// Antorcha (JG-11): sólido colocable que emite luz de bloque. Se añade al final del
/// catálogo para conservar todos los ids y capas anteriores.
pub const TORCH: BlockId = block_id(43, 0);

/// ¿Es una **superficie de hierba** (el material del que pueden nacer matas de hierba alta)?
///
/// El mesher visual decora el 1/8 de las caras superiores de hierba con plantas de dos planos
/// (F5). Los biomas de F13-P6a añaden cuatro variantes de hierba con la misma semántica; esta
/// función es la lista **cerrada** que usan `vx-mesh` para no hardcodear `GRASS` en dos
/// sitios. No cambia el comportamiento de los mundos existentes (solo usan `GRASS`).
#[inline]
pub fn is_grass_top(b: BlockId) -> bool {
    let m = material_id(b);
    m == GRASS || m == GRASS_DRY || m == GRASS_JUNGLE || m == GRASS_COLD || m == GRASS_MEADOW
}

/// Lado de la sección cúbica. 32 encaja exacto en una máscara de 32 bits (mesher binario).
pub const SEC: usize = 32;
pub const SEC_MASK: usize = SEC - 1;
pub const SEC_VOLUME: usize = SEC * SEC * SEC;

/// Índice lineal dentro de una sección: x contigua, luego z, luego y.
#[inline(always)]
pub const fn idx(x: usize, y: usize, z: usize) -> usize {
    (y << 10) | (z << 5) | x
}

/// ¿Este bloque es opaco a la luz/caras? (aire y agua no lo son)
///
/// Se decide por **material**: el estado no cambia la opacidad en F13-P5 (un material
/// opaco lo sigue siendo con cualquier estado, y el agua o el aire con estado tampoco
/// pasan a opacos).
#[inline(always)]
pub fn is_opaque(b: BlockId) -> bool {
    let m = material_id(b);
    m != AIR && m != WATER
}

/// Índices empaquetados a `width` bits por elemento (1, 2, 4, 8 o 16).
///
/// Se empaqueta sobre palabras de 64 bits y **nunca se cruza el borde de palabra al
/// leer** en el caso normal (width <= 32): la lectura es un shift + una máscara.
/// (`width = 0` significa "todos los índices son 0": sección uniforme.)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedIndices {
    width: u32,
    len: usize,
    words: Vec<u64>,
}

impl PackedIndices {
    pub fn new(width: u32, len: usize) -> Self {
        debug_assert!(width <= 32);
        let bits = width as usize * len;
        let words = (bits.div_ceil(64)).max(1);
        Self {
            width,
            len,
            words: vec![0; words],
        }
    }

    #[inline(always)]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Bytes que ocupa de verdad (el dato que importa para el presupuesto de memoria).
    pub fn byte_size(&self) -> usize {
        if self.width == 0 {
            0
        } else {
            self.words.len() * 8
        }
    }

    #[inline(always)]
    pub fn get(&self, i: usize) -> u32 {
        if self.width == 0 {
            return 0;
        }
        debug_assert!(i < self.len);
        let bit = i * self.width as usize;
        let word = bit >> 6;
        let off = (bit & 63) as u32;
        let mask = (1u64 << self.width) - 1;
        let mut v = (self.words[word] >> off) & mask;
        let end = off + self.width;
        if end > 64 {
            // Caso raro: el valor cruza la frontera de palabra.
            let extra = end - 64;
            v |= (self.words[word + 1] & ((1u64 << extra) - 1)) << (self.width - extra);
        }
        v as u32
    }

    #[inline(always)]
    pub fn set(&mut self, i: usize, value: u32) {
        if self.width == 0 {
            return;
        }
        debug_assert!(i < self.len);
        debug_assert!(value < (1u32 << self.width));
        let bit = i * self.width as usize;
        let word = bit >> 6;
        let off = (bit & 63) as u32;
        let mask = (1u64 << self.width) - 1;
        self.words[word] = (self.words[word] & !(mask << off)) | ((value as u64) << off);
        let end = off + self.width;
        if end > 64 {
            let extra = end - 64;
            let low = ((value as u64) >> (self.width - extra)) & ((1u64 << extra) - 1);
            self.words[word + 1] = (self.words[word + 1] & !((1u64 << extra) - 1)) | low;
        }
    }
}

/// Sección de 32³ con paleta local.
#[derive(Clone, Debug)]
pub struct Section {
    palette: Vec<BlockId>,
    indices: PackedIndices,
}

/// ¿Cuántos bits hacen falta para representar 'n' valores distintos?
///
/// Los tramos 1/2/4/8 son los del formato de F2 y **no se tocan**: con estado 0 una
/// sección tiene como mucho 256 ids distintos (solo hay 256 materiales), así que el
/// camino real sigue siendo de 8 bits como máximo.
///
/// F13-P5 amplía el final de la tabla: por encima de 256 valores el índice **sube** a 9-13
/// bits en vez de mentir con 8 (era el riesgo §7.3 de la spec: con estado en el id una
/// sección puede pasar de 256 ids distintos y antes se habría corrompido en silencio).
/// Coste medido del salto a 9 bits: 36 864 B frente a 32 768 B por sección (+12,5 %), solo
/// para secciones que de verdad tengan más de 256 ids; ninguna sección generada lo hace
/// (el contrato 'contrato_ids_por_seccion' lo vigila).
#[inline]
pub fn bits_for(n: usize) -> u32 {
    match n {
        0 | 1 => 0,
        2 => 1,
        3..=4 => 2,
        5..=16 => 4,
        17..=256 => 8,
        // Tope del espacio de ids: 13 bits (ID_SPACE = 8 192 valores).
        _ => (usize::BITS - (n - 1).leading_zeros()).clamp(9, ID_SPACE.trailing_zeros()),
    }
}

impl Section {
    pub fn uniform(block: BlockId) -> Self {
        Self {
            palette: vec![block],
            indices: PackedIndices::new(0, SEC_VOLUME),
        }
    }

    pub fn palette(&self) -> &[BlockId] {
        &self.palette
    }

    /// Construye la sección desde datos crudos calculando la paleta mínima.
    ///
    /// Dos cambios de rendimiento sobre el bucle ingenuo:
    /// * la pertenencia a la paleta se resuelve con una tabla directa de 256 entradas
    ///   (**material** -> índice), así que el caso real —menos de 16 materiales distintos—
    ///   cuesta una carga y una comparación por vóxel en vez de hasta 256 comparaciones
    ///   con ramas impredecibles. La clave es el material porque el estado no cambia la
    ///   paleta mientras no haya dos estados del mismo material en la sección;
    /// * los índices se empaquetan palabra a palabra (64/width por palabra) en lugar de
    ///   llamar a 'set' 32768 veces: eso recalculaba palabra, desplazamiento y máscara
    ///   por elemento y hacía un read-modify-write de la misma palabra por cada uno.
    ///
    /// **Estado en el id (F13-P5).** La clave de la tabla es el **material**, no el id: el
    /// camino rápido sigue siendo exacto mientras cada material tenga un solo id en la
    /// sección (el caso del mundo generado, todo con estado 0) y también cuando todos los
    /// ids de un material lleven el **mismo** estado. En cuanto un material aparece con dos
    /// ids distintos la tabla deja de ser exacta y el empaquetado cae al camino general
    /// (búsqueda lineal en la paleta: correcto, más lento). Así el coste por vóxel del
    /// camino rápido es el mismo que antes de F13-P5 (un desplazamiento en vez de una
    /// máscara). Si F9 mete muchos estados por material habrá que sustituir esa tabla por
    /// una de 8 192 entradas (13 bits) y medirlo (hoy el mundo generado solo usa estado 0).
    pub fn from_raw(raw: &[BlockId]) -> Self {
        debug_assert_eq!(raw.len(), SEC_VOLUME);
        const LIBRE: u16 = u16::MAX;
        let mut palette: Vec<BlockId> = Vec::with_capacity(8);
        // 'tabla' es exacta si cada material tiene un único id y caben todos los índices;
        // entonces el empaquetado no necesita verificar 'palette[idx] == b'.
        let mut tabla = [LIBRE; 256];
        let mut exacta = true;
        for &b in raw {
            let clave = material_of(b) as usize;
            let e = tabla[clave];
            if e != LIBRE && palette[e as usize] == b {
                continue;
            }
            if palette.len() >= MAX_PALETTE {
                // No puede pasar con ids de 13 bits (máximo 8 192 distintos); se corta en vez
                // de crecer sin límite si alguien llama con valores fuera de ese espacio.
                exacta = false;
                break;
            }
            match palette.iter().position(|&p| p == b) {
                // Colisión de material: la tabla solo puede representar uno de los dos ids.
                Some(_) => exacta = false,
                None => {
                    if e != LIBRE {
                        exacta = false;
                    } else {
                        tabla[clave] = palette.len() as u16;
                    }
                    palette.push(b);
                }
            }
        }
        let width = bits_for(palette.len());
        let mut indices = PackedIndices::new(width, SEC_VOLUME);
        if width > 0 {
            if exacta {
                // 64/width índices por palabra; `raw` y `words` avanzan a la par.
                let epw = 64 / width as usize;
                let sh = width as usize;
                for (trozo, word) in raw.chunks_exact(epw).zip(indices.words.iter_mut()) {
                    let mut acc = 0u64;
                    for (k, &b) in trozo.iter().enumerate() {
                        let pi = tabla[material_of(b) as usize];
                        acc |= (pi as u64) << (k * sh);
                    }
                    *word = acc;
                }
            } else {
                // Camino general (ids que no caben en un byte o paleta desbordada):
                // es el comportamiento original, valor a valor.
                for (i, &b) in raw.iter().enumerate() {
                    let pi = palette.iter().position(|&p| p == b).unwrap_or(0) as u32;
                    indices.set(i, pi);
                }
            }
        }
        Self { palette, indices }
    }

    /// Construye a partir de una función generadora (evita el buffer intermedio):
    /// `f(x, y, z) -> BlockId`.
    pub fn from_fn(mut f: impl FnMut(usize, usize, usize) -> BlockId) -> Self {
        let mut raw = vec![AIR; SEC_VOLUME];
        for y in 0..SEC {
            for z in 0..SEC {
                for x in 0..SEC {
                    raw[idx(x, y, z)] = f(x, y, z);
                }
            }
        }
        Self::from_raw(&raw)
    }

    #[inline(always)]
    pub fn get(&self, x: usize, y: usize, z: usize) -> BlockId {
        let pi = self.indices.get(idx(x, y, z)) as usize;
        self.palette.get(pi).copied().unwrap_or(AIR)
    }

    /// Cambia una celda **si el bloque ya está en la paleta** de la sección.
    ///
    /// Devuelve `false` si haría falta re-codificar la paleta (bloque nuevo, o sección
    /// uniforme): el llamante debe reconstruirla. Existe para parchear el raster cacheado de
    /// la autoridad de bloques sin reconstruir 32 768 celdas por cambio (F8-P5.2, riesgo R2).
    pub fn set(&mut self, x: usize, y: usize, z: usize, block: BlockId) -> bool {
        if self.indices.width() == 0 {
            return false;
        }
        let Some(index) = self.palette.iter().position(|&entry| entry == block) else {
            return false;
        };
        self.indices.set(idx(x, y, z), index as u32);
        true
    }

    /// Cuántos ids distintos (entradas de paleta) tiene la sección.
    ///
    /// Es la cantidad que el riesgo §7.3 de la spec vigila: por encima de
    /// [LUT_ENTRIES] el índice deja de caber en 8 bits y la descompresión del mesher
    /// ya no puede usar su tabla directa.
    pub fn distinct_ids(&self) -> usize {
        self.palette.len()
    }

    /// ¿La paleta cabe en la tabla directa de 256 entradas del mesher?
    #[inline]
    pub fn palette_fits_lut(&self) -> bool {
        self.palette.len() <= LUT_ENTRIES
    }

    /// Bloque del índice **lineal** (x contiguo, luego z, luego y), sin coordenadas.
    ///
    /// Existe para el camino general de descompresión (paletas de más de 256 ids), donde
    /// la tabla directa no aplica y hay que resolver la paleta entrada a entrada.
    #[inline(always)]
    pub fn get_linear(&self, i: usize) -> BlockId {
        let pi = self.indices.get(i) as usize;
        self.palette.get(pi).copied().unwrap_or(AIR)
    }

    /// Índice de paleta de la celda lineal `i` (orden de [`idx`]), sin resolver el bloque.
    ///
    /// Permite precalcular una propiedad por entrada de paleta (p. ej. el coste de
    /// transmisión) y aplicarla a las 32³ celdas sin buscar cada bloque.
    #[inline(always)]
    pub fn palette_index(&self, i: usize) -> usize {
        self.indices.get(i) as usize
    }

    /// Bytes reales de esta sección (paleta + índices).
    pub fn byte_size(&self) -> usize {
        self.palette.len() * std::mem::size_of::<BlockId>() + self.indices.byte_size()
    }

    /// Número de bits por índice (0 = uniforme).
    pub fn bits_per_index(&self) -> u32 {
        self.indices.width()
    }

    pub fn is_uniform(&self) -> bool {
        self.indices.width() == 0
    }

    /// Bloque de una sección **uniforme** (el que devuelve `get` en toda celda), o `None`
    /// si la sección tiene más de un id.
    ///
    /// Es la consulta O(1) que permite razonar sobre una sección entera sin recorrer sus
    /// 32 768 celdas: la usa el streamer para decidir que una sección no puede producir
    /// geometría (F13-P8a). En una sección uniforme el índice empaquetado es 0 en todas
    /// las celdas, así que el bloque es la primera entrada de la paleta.
    #[inline]
    pub fn uniform_block(&self) -> Option<BlockId> {
        if self.is_uniform() {
            self.palette.first().copied()
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_roundtrip_8bits() {
        let mut p = PackedIndices::new(8, 1000);
        for i in 0..1000 {
            p.set(i, (i * 37 % 256) as u32);
        }
        for i in 0..1000 {
            assert_eq!(p.get(i), (i * 37 % 256) as u32, "i={i}");
        }
    }

    #[test]
    fn packed_roundtrip_4bits_boundaries() {
        // Anchos que cruzan fronteras de palabra: 4 bits (16 valores por palabra).
        let mut p = PackedIndices::new(4, 200);
        for i in 0..200 {
            p.set(i, (i % 16) as u32);
        }
        for i in 0..200 {
            assert_eq!(p.get(i), (i % 16) as u32, "i={i}");
        }
    }

    #[test]
    fn packed_roundtrip_16bits_crossing() {
        let mut p = PackedIndices::new(16, 100);
        for i in 0..100 {
            p.set(i, (65535 - i as u32) % 65536);
        }
        for i in 0..100 {
            assert_eq!(p.get(i), (65535 - i as u32) % 65536, "i={i}");
        }
    }

    #[test]
    fn uniform_section_is_tiny() {
        let s = Section::uniform(STONE);
        assert_eq!(s.bits_per_index(), 0);
        assert_eq!(s.byte_size(), 2); // solo la paleta
        assert_eq!(s.get(0, 0, 0), STONE);
        assert_eq!(s.get(31, 31, 31), STONE);
    }

    #[test]
    fn palette_widths() {
        let mut raw = vec![AIR; SEC_VOLUME];
        raw[0] = STONE;
        raw[1] = DIRT;
        let s = Section::from_raw(&raw);
        assert_eq!(s.get(0, 0, 0), STONE);
        assert_eq!(s.get(1, 0, 0), DIRT);
        assert_eq!(s.bits_per_index(), 2); // 3 valores distintos -> 2 bits
    }
}
