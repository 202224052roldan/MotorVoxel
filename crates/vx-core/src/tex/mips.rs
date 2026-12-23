//! Cadena de mips en espacio lineal (F4 · paso P3).
//!
//! Para cada capa RGBA8 sRGB de 32x32 este módulo genera los **seis niveles** de la
//! cadena (32, 16, 8, 4, 2, 1), que ocupan `4096 + 1024 + 256 + 64 + 16 + 4 = 5460`
//! bytes (spec §2.1-2.2 y §8.3). El nivel 0 se conserva **byte a byte**; cada nivel
//! siguiente es un *box* 2x2 de cuatro texeles del nivel anterior, promediado en
//! **lineal**:
//!
//! ```text
//! mip[m + 1] = srgb( media( linear(mip[m]) ) )
//! ```
//!
//! Promediar los bytes sRGB directamente oscurece la imagen: un tablero de negro y
//! blanco daría 128 en vez de 188 (ver la prueba del tablero). Aquí se decodifica a
//! lineal, se promedia y se vuelve a codificar, como en la spec §2.2.
//!
//! **Definición exacta del encadenado.** Cada nivel parte de los bytes **ya
//! cuantizados** del nivel anterior, no de valores de punto flotante acumulados. La
//! referencia independiente en f64 de las pruebas usa la misma definición (necesaria
//! para que la comparación tenga sentido) pero implementa las curvas sRGB con `powf`,
//! no con las tablas de este módulo.
//!
//! # Determinismo
//!
//! La ruta oficial son **solo enteros** con dos tablas `const` de 64 bits:
//!
//! * No llama a `powf`, `libm` ni a ninguna función de punto flotante: un mismo
//!   byte de entrada da siempre el mismo byte de salida en cualquier compilador, hilo y
//!   ejecución (sin depender de los redondeos de la libm de la plataforma).
//! * No hay estado global mutable, ni cachés, ni `unsafe`. Las tablas son datos
//!   inmutables de `rodata`.
//! * El alfa es lineal: en F4 vale 255 en el nivel 0 (spec §6.4-4) y se promedia como
//!   byte, así que sigue valiendo 255 en todos los niveles. No hay premultiplicación
//!   ni transparencias.
//!
//! # Representación
//!
//! [`TileMips`] guarda los seis niveles **contiguos** en un único `Vec<u8>`. El nivel
//! `l` empieza en la función libre [`level_offset`] y mide [`level_len`] bytes; su lado
//! en texeles es [`level_size`]. Son funciones libres (no métodos de `TileMips`) para
//! poder usarlas también en contexto `const`. Eso es exactamente el formato que el
//! uploader de P4 necesita (`write_texture` con `bytes_per_row = size * 4` y
//! `rows_per_image = size`), sin metadatos intercalados.
//!
//! [`TileMipImages`] es el conjunto de cadenas en orden de capa, igual que
//! [`super::TileImages`] en P2.
//!
//! # Tablas
//!
//! `SRGB_TO_LINEAR_Q32` y `SRGB_STEP_BOUNDS_Q32` son la EOTF y las cotas de la OETF
//! de IEC 61966-2-1 (la curva sRGB «por tramos») cuantizadas a punto fijo Q32.32: la
//! decodificación redondea al entero más cercano y las cotas usan **techo**, para que
//! la comparación con la media entera sea exacta (lo explica el comentario de cada
//! tabla). Su procedencia matemática y el programa que las generó están documentados
//! ahí; la prueba `las_tablas_coinciden_con_la_curva_srgb` las vuelve a derivar en
//! f64 desde la definición y comprueba el error de cuantización de cada una.
//!
//! # Límites
//!
//! Lo que se comprueba aquí es el determinismo **de esta implementación**: mismas
//! entradas -> mismos bytes en cualquier compilador, porque no hay punto flotante en
//! la ruta. No se afirma nada sobre la portabilidad de las recetas de P2 (vive en su
//! propio módulo) ni sobre el redondeo que aplique la GPU al muestrear mips.

use super::{TileDef, TileId, TileMap, LAYERS, MIPS, TILE};

/// Bytes de una imagen base RGBA8 de `TILE x TILE` (4096).
pub const BASE_BYTES: usize = (TILE * TILE * 4) as usize;

/// Bytes del nivel 0 de la cadena (= [`BASE_BYTES`]).
pub const MIP0_BYTES: usize = BASE_BYTES;

/// Bytes de una cadena completa de una capa: 4096 + 1024 + 256 + 64 + 16 + 4 = 5460.
pub const TILE_MIP_BYTES: usize = level_offset_const(MIPS);

/// Bytes del catálogo completo con todos sus niveles: `LAYERS * 5460` (sin metadatos).
///
/// En F4 eran 19 capas (103 740 B). F13-P6a añadió las capas de los biomas **al final** del
/// catálogo: el tamaño de una cadena no cambia y el total crece con `LAYERS`.
pub const LAYERS_MIP_BYTES: usize = LAYERS as usize * TILE_MIP_BYTES;

/// Lado en texeles de un nivel: `TILE >> level` (32, 16, 8, 4, 2, 1).
///
/// Solo está definido para `level < MIPS`; con un nivel mayor el resultado no
/// significa nada y por eso [`TileMips::try_level`] devuelve `None`.
#[inline]
pub const fn level_size(level: u32) -> u32 {
    debug_assert!(level < MIPS, "nivel de mip fuera de 0..MIPS");
    TILE >> level
}

/// Bytes de un nivel: `size^2 * 4` (4096, 1024, 256, 64, 16, 4).
#[inline]
pub const fn level_len(level: u32) -> usize {
    debug_assert!(level < MIPS, "nivel de mip fuera de 0..MIPS");
    level_len_const(level)
}

/// Desplazamiento del nivel dentro de los bytes de [`TileMips`].
#[inline]
pub const fn level_offset(level: u32) -> usize {
    debug_assert!(level <= MIPS, "nivel de mip fuera de 0..=MIPS");
    level_offset_const(level)
}

/// Versión evaluable en `const` de [`level_len`].
const fn level_len_const(level: u32) -> usize {
    let size = level_size(level) as usize;
    size * size * 4
}

/// Versión evaluable en `const` de [`level_offset`].
const fn level_offset_const(level: u32) -> usize {
    let mut offset = 0usize;
    let mut index = 0u32;
    while index < level {
        offset += level_len_const(index);
        index += 1;
    }
    offset
}

/// Bytes de un nivel a partir de su lado (`size^2 * 4`).
const fn level_len_from_size(size: u32) -> usize {
    let size = size as usize;
    size * size * 4
}

// La suma de los seis niveles tiene que dar el número que publica la spec §2.1 y §8.3.
const _: () = assert!(TILE_MIP_BYTES == 5460);
// La regla es la fórmula, no el total histórico de F4: si el catálogo crece, el total
// crece con él sin cambiar el tamaño de una cadena.
const _: () = assert!(LAYERS_MIP_BYTES == LAYERS as usize * TILE_MIP_BYTES);
const _: () = assert!(MIPS == 6);
const _: () = assert!(TILE == 32);

/// El tamaño de la imagen base no es el de un tile RGBA8 (`TILE x TILE x 4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MipInputError {
    /// Bytes que se esperaban (4096).
    pub expected: usize,
    /// Bytes recibidos.
    pub found: usize,
}

impl core::fmt::Display for MipInputError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "la imagen base mide {} bytes y la cadena de mips necesita {} (TILE x TILE x RGBA8)",
            self.found, self.expected
        )
    }
}

impl core::error::Error for MipInputError {}

// ---------------------------------------------------------------------------
// Tablas de la curva sRGB (solo enteros en la ruta oficial)
// ---------------------------------------------------------------------------

/// Decodificación sRGB -> lineal en Q32.32: `round(2^32 * eotf(v / 255))`.
///
/// `eotf` es la función de transferencia eléctrica->lineal de IEC 61966-2-1, con
/// los mismos dos tramos que la referencia de las pruebas:
///
/// ```text
/// eotf(x) = x / 12.92                       si x <= 0.04045
///         = ((x + 0.055) / 1.055) ^ 2.4     si x >  0.04045
/// ```
///
/// **Procedimiento reproducible** (Python 3; la aritmética f64 solo genera la tabla,
/// el código de producción no la ejecuta):
///
/// ```python
/// import math
/// def eotf(x):
///     return x / 12.92 if x <= 0.04045 else ((x + 0.055) / 1.055) ** 2.4
/// q = lambda x: int(math.floor(x * 2**32 + 0.5))    # redondeo half-up a Q32.32
/// dec = [q(eotf(i / 255.0)) for i in range(256)]
/// ```
///
/// Garantías que cumplen las tablas generadas (y repite la prueba
/// `las_tablas_coinciden_con_la_curva_srgb`):
///
/// * Estrictamente crecientes (la curva es monótona y los pasos son enormes).
/// * `dec[0] == 0` y `dec[255] == 2^32` (negro y blanco exactos).
/// * Cada valor se desvía de la curva real menos de medio paso (2^-33 ≈ 1.2e-10 en
///   lineal), muy por debajo de lo que puede mover un LSB de 8 bits.
/// * La ida y vuelta por las dos tablas devuelve el mismo byte para los 256 valores
///   uniformes, también en los tonos oscuros.
const SRGB_TO_LINEAR_Q32: [u64; 256] = [
    0, 1303638, 2607277, 3910915, 5214554, 6518192, 7821831, 9125469, 10429108, 11732746, 13036385,
    14373262, 15790479, 17286028, 18861100, 20516859, 22254445, 24074974, 25979540, 27969217,
    30045058, 32208097, 34459351, 36799819, 39230483, 41752310, 44366252, 47073245, 49874213,
    52770066, 55761699, 58849999, 62035836, 65320072, 68703557, 72187129, 75771618, 79457840,
    83246606, 87138715, 91134956, 95236110, 99442951, 103756241, 108176738, 112705190, 117342336,
    122088910, 126945637, 131913236, 136992419, 142183890, 147488347, 152906483, 158438983,
    164086527, 169849787, 175729433, 181726125, 187840520, 194073270, 200425020, 206896410,
    213488075, 220200647, 227034750, 233991006, 241070029, 248272432, 255598822, 263049800,
    270625965, 278327911, 286156228, 294111500, 302194310, 310405235, 318744849, 327213722,
    335812420, 344541505, 353401536, 362393069, 371516656, 380772844, 390162179, 399685202,
    409342452, 419134464, 429061771, 439124900, 449324378, 459660727, 470134468, 480746117,
    491496188, 502385193, 513413639, 524582032, 535890876, 547340670, 558931911, 570665096,
    582540715, 594559259, 606721216, 619027069, 631477301, 644072393, 656812822, 669699062,
    682731588, 695910869, 709237375, 722711571, 736333921, 750104887, 764024929, 778094504,
    792314068, 806684075, 821204974, 835877217, 850701250, 865677518, 880806466, 896088534,
    911524162, 927113788, 942857848, 958756776, 974811004, 991020962, 1007387080, 1023909783,
    1040589497, 1057426646, 1074421652, 1091574933, 1108886910, 1126357997, 1143988612, 1161779166,
    1179730072, 1197841741, 1216114580, 1234548998, 1253145399, 1271904188, 1290825768, 1309910540,
    1329158903, 1348571255, 1368147994, 1387889515, 1407796211, 1427868476, 1448106700, 1468511273,
    1489082583, 1509821018, 1530726963, 1551800803, 1573042920, 1594453697, 1616033513, 1637782748,
    1659701780, 1681790986, 1704050740, 1726481418, 1749083392, 1771857033, 1794802713, 1817920800,
    1841211663, 1864675669, 1888313183, 1912124571, 1936110195, 1960270418, 1984605602, 2009116106,
    2033802290, 2058664511, 2083703126, 2108918492, 2134310962, 2159880891, 2185628631, 2211554533,
    2237658948, 2263942226, 2290404715, 2317046762, 2343868714, 2370870917, 2398053714, 2425417449,
    2452962464, 2480689102, 2508597703, 2536688606, 2564962150, 2593418673, 2622058511, 2650882000,
    2679889476, 2709081272, 2738457722, 2768019157, 2797765909, 2827698309, 2857816685, 2888121368,
    2918612683, 2949290960, 2980156522, 3011209697, 3042450808, 3073880179, 3105498132, 3137304990,
    3169301073, 3201486702, 3233862197, 3266427875, 3299184056, 3332131055, 3365269190, 3398598775,
    3432120126, 3465833556, 3499739379, 3533837907, 3568129451, 3602614323, 3637292833, 3672165290,
    3707232003, 3742493280, 3777949427, 3813600753, 3849447561, 3885490158, 3921728847, 3958163933,
    3994795718, 4031624505, 4068650595, 4105874288, 4143295886, 4180915687, 4218733990, 4256751094,
    4294967296,
];

/// Cotas de la codificación lineal -> sRGB:
/// `ceil(2^32 * eotf((k + 0.5) / 255))` para `k = 0..=254`.
///
/// La codificación devuelve `floor(255 * oetf(l) + 0.5)` (redondeo half-up al
/// entero más cercano) **sin llamar a `powf`**, contando cuántas cotas son
/// `<= l`:
///
/// ```text
/// n >= k + 1  <=>  255 * oetf(l) + 0.5 >= k + 1  <=>  oetf(l) >= (k + 0.5) / 255
///             <=>  l >= eotf((k + 0.5) / 255)        (monotonía estricta)
/// n(l) = #{k en 0..=254 : cota[k] <= l}
/// ```
///
/// Es decir: las cotas son los puntos medios entre colores de 8 bits **en espacio
/// sRGB**; no se redondea en espacio lineal (eso se desviaría hasta 1 LSB en las
/// zonas oscuras).
///
/// **Techo, no redondeo.** `l` es un entero (la media ya cuantizada a Q32.32), así
/// que la condición exacta es `l >= t_k` con
/// `t_k = 2^32 * eotf((k + 0.5) / 255)`; para que `cota[k] <= l` signifique eso mismo
/// con enteros, la cota tiene que ser `ceil(t_k)`. Con `round(t_k)`, las 128 cotas
/// que redondean hacia abajo contaban un escalón de más cuando `l` era exactamente
/// esa cota (detectado en revisión: un 2x2 de bytes 11/24/40/50 daba 35 en vez de
/// 34). Sigue cumpliendo el criterio de ≤1 LSB, pero el redondeo deja de coincidir con
/// la definición.
///
/// Se generan con el mismo programa que la tabla de decodificación:
///
/// ```text
/// c = lambda x: int(math.ceil(x * 2**32))
/// bnd = [c(eotf((k + 0.5) / 255.0)) for k in range(255)]
/// ```
const SRGB_STEP_BOUNDS_Q32: [u64; 255] = [
    651820, 1955458, 3259097, 4562735, 5866374, 7170012, 8473651, 9777289, 11080927, 12384566,
    13693649, 15072155, 16528387, 18063551, 19678822, 21375354, 23154273, 25016685, 26963674,
    28996302, 31115614, 33322635, 35618372, 38003817, 40479942, 43047709, 45708060, 48461926,
    51310223, 54253855, 57293711, 60430671, 63665601, 66999356, 70432781, 73966708, 77601962,
    81339356, 85179694, 89123770, 93172371, 97326272, 101586243, 105953043, 110427424, 115010131,
    119701900, 124503460, 129415534, 134438836, 139574075, 144821952, 150183163, 155658395,
    161248333, 166953651, 172775021, 178713107, 184768569, 190942061, 197234230, 203645720,
    210177169, 216829209, 223602469, 230497571, 237515134, 244655771, 251920091, 259308700,
    266822197, 274461179, 282226237, 290117958, 298136927, 306283723, 314558921, 322963093,
    331496808, 340160629, 348955118, 357880831, 366938322, 376128141, 385450834, 394906946,
    404497016, 414221580, 424081173, 434076325, 444207563, 454475412, 464880392, 475423022,
    486103818, 496923292, 507881954, 518980311, 530218867, 541598123, 553118579, 564780730,
    576585071, 588532092, 600622281, 612856125, 625234108, 637756710, 650424411, 663237686,
    676197010, 689302855, 702555690, 715955983, 729504198, 743200799, 757046245, 771040997,
    785185510, 799480238, 813925635, 828522150, 843270232, 858170327, 873222880, 888428333,
    903787126, 919299699, 934966488, 950787927, 966764451, 982896491, 999184475, 1015628832,
    1032229988, 1048988367, 1065904391, 1082978482, 1100211059, 1117602539, 1135153338, 1152863871,
    1170734550, 1188765786, 1206957989, 1225311567, 1243826925, 1262504470, 1281344605, 1300347730,
    1319514248, 1338844556, 1358339052, 1377998133, 1397822192, 1417811624, 1437966819, 1458288169,
    1478776062, 1499430887, 1520253029, 1541242873, 1562400803, 1583727203, 1605222452, 1626886930,
    1648721017, 1670725088, 1692899522, 1715244691, 1737760970, 1760448731, 1783308346, 1806340183,
    1829544612, 1852922001, 1876472715, 1900197120, 1924095581, 1948168459, 1972416118, 1996838917,
    2021437216, 2046211374, 2071161747, 2096288694, 2121592567, 2147073723, 2172732513, 2198569290,
    2224584405, 2250778208, 2277151048, 2303703273, 2330435229, 2357347263, 2384439720, 2411712943,
    2439167276, 2466803060, 2494620637, 2522620346, 2550802527, 2579167519, 2607715657, 2636447279,
    2665362720, 2694462314, 2723746395, 2753215296, 2782869348, 2812708883, 2842734230, 2872945718,
    2903343676, 2933928431, 2964700310, 2995659638, 3026806741, 3058141941, 3089665563, 3121377928,
    3153279359, 3185370175, 3217650697, 3250121244, 3282782134, 3315633684, 3348676211, 3381910032,
    3415335461, 3448952812, 3482762399, 3516764536, 3550959533, 3585347702, 3619929355, 3654704799,
    3689674346, 3724838302, 3760196976, 3795750674, 3831499703, 3867444367, 3903584973, 3939921822,
    3976455220, 4013185468, 4050112869, 4087237723, 4124560331, 4162080993, 4199800007, 4237717674,
    4275834290,
];

/// Una unidad en Q32.32 (el blanco exacto de la tabla de decodificación).
const ONE_Q32: u64 = 1 << 32;

// El blanco tiene que ser exactamente 1.0 y el negro 0: el box de un tile blanco debe
// devolver blanco, no 254 por un redondeo.
const _: () = assert!(ONE_Q32 == 4_294_967_296);
const _: () = assert!(SRGB_TO_LINEAR_Q32[0] == 0);
const _: () = assert!(SRGB_TO_LINEAR_Q32[255] == ONE_Q32);

/// Decodifica un byte sRGB a lineal en Q32.32.
#[inline]
fn decode_srgb(byte: u8) -> u64 {
    SRGB_TO_LINEAR_Q32[byte as usize]
}

/// Bits altos del lineal que indexan la tabla de arranque de la codificación.
const ENCODE_START_BITS: u32 = 12;

/// Tramos de la tabla de arranque (4096).
const ENCODE_START_LEN: usize = 1 << ENCODE_START_BITS;

/// Desplazamiento para quedarse con los `ENCODE_START_BITS` bits altos de un Q32.32.
const ENCODE_START_SHIFT: u32 = 32 - ENCODE_START_BITS;

/// Número de cotas que no superan el inicio de cada tramo de 1/4096 del rango lineal.
///
/// Se **calcula en tiempo de compilación** a partir de `SRGB_STEP_BOUNDS_Q32`, así que
/// no añade ninguna fuente de verdad nueva ni datos literales al archivo. La tabla
/// existe solo para que la búsqueda binaria de `encode_srgb` empiece con una ventana
/// de uno o dos candidatos en vez de recorrer las 255 cotas: los cargamentos
/// dependientes eran lo que dominaba el coste de P3 (ver la medición de la entrega).
///
/// Propiedad que la hace correcta (monotonía estricta de las cotas): si `l` cae en el
/// tramo `i`, su resultado está en `[START[i], START[i + 1]]`.
const fn encode_start_table() -> [u16; ENCODE_START_LEN] {
    let mut table = [0u16; ENCODE_START_LEN];
    let mut index = 0usize;
    let mut count = 0usize;
    while index < ENCODE_START_LEN {
        let limite = (index as u64) << ENCODE_START_SHIFT;
        while count < SRGB_STEP_BOUNDS_Q32.len() && SRGB_STEP_BOUNDS_Q32[count] <= limite {
            count += 1;
        }
        table[index] = count as u16;
        index += 1;
    }
    table
}

const ENCODE_START: [u16; ENCODE_START_LEN] = encode_start_table();

// La tabla tiene que empezar en 0 y no pasarse de las 255 cotas.
const _: () = assert!(ENCODE_START[0] == 0);
const _: () = assert!(ENCODE_START[ENCODE_START_LEN - 1] <= 255);

/// Codifica un valor lineal Q32.32 al byte sRGB más cercano (redondeo half-up).
///
/// Devuelve el número de cotas que no superan `linear`: un `u8` en `0..=255`.
#[inline]
fn encode_srgb(linear: u64) -> u8 {
    let bounds = &SRGB_STEP_BOUNDS_Q32;
    let index = (linear >> ENCODE_START_SHIFT) as usize;
    // El blanco exacto (2^32) cae un índice fuera de la tabla: se satura al último
    // tramo, que ya es el correcto porque todas las cotas son menores que 2^32.
    let index = index.min(ENCODE_START_LEN - 1);
    let mut low = usize::from(ENCODE_START[index]);
    let mut high = if index + 1 < ENCODE_START_LEN {
        usize::from(ENCODE_START[index + 1])
    } else {
        bounds.len()
    };
    while low < high {
        let mid = (low + high) >> 1;
        if mid < bounds.len() && bounds[mid] <= linear {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    low as u8
}

/// Media 2x2 en lineal de `size x size` RGBA8 sRGB a `(size / 2) x (size / 2)`.
///
/// Los tres canales de color se decodifican a lineal, se promedian con redondeo
/// half-up y se vuelven a codificar; el alfa es lineal y se promedia como byte (en F4
/// los cuatro valores son 255, así que el resultado sigue siendo 255).
fn downsample_linear(src: &[u8], size: u32) -> Vec<u8> {
    let size = size as usize;
    debug_assert!(
        size >= 2 && size.is_power_of_two(),
        "tamaño de nivel inválido"
    );
    debug_assert_eq!(src.len(), size * size * 4, "bytes del nivel de origen");

    let half = size / 2;
    let stride = size * 4;
    let mut out = vec![0u8; half * half * 4];
    for y in 0..half {
        let top = &src[(y * 2) * stride..][..stride];
        let bottom = &src[(y * 2 + 1) * stride..][..stride];
        for x in 0..half {
            let source = x * 2 * 4;
            let target = (y * half + x) * 4;
            for channel in 0..3 {
                let sum = decode_srgb(top[source + channel])
                    + decode_srgb(top[source + 4 + channel])
                    + decode_srgb(bottom[source + channel])
                    + decode_srgb(bottom[source + 4 + channel]);
                // Cuatro valores Q32.32 suman como mucho 2^34: no hay desbordamiento.
                // '+ 2' redondea half-up la división exacta entre 4.
                out[target + channel] = encode_srgb((sum + 2) >> 2);
            }
            let alpha = u32::from(top[source + 3])
                + u32::from(top[source + 7])
                + u32::from(bottom[source + 3])
                + u32::from(bottom[source + 7]);
            out[target + 3] = ((alpha + 2) >> 2) as u8;
        }
    }
    out
}

/// Cadena de seis niveles de **una** capa RGBA8 sRGB.
///
/// Los niveles van contiguos y sin metadatos: nivel 0 en `0..4096`, nivel 1 en
/// `4096..5120`, nivel 2 en `5120..5376`, nivel 3 en `5376..5440`, nivel 4
/// en `5440..5456` y nivel 5 en `5456..5460`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileMips {
    data: Vec<u8>,
}

impl TileMips {
    /// Construye la cadena a partir de la imagen base (nivel 0, `TILE x TILE`
    /// RGBA8 sRGB).
    ///
    /// El nivel 0 se copia **byte a byte**; los demás salen de un box 2x2 en lineal
    /// sobre los bytes ya cuantizados del nivel anterior.
    ///
    /// Devuelve [`MipInputError`] si la imagen no mide exactamente
    /// [`BASE_BYTES`]; nunca entra en pánico por un tamaño incorrecto.
    pub fn from_base(base: &[u8]) -> Result<TileMips, MipInputError> {
        if base.len() != BASE_BYTES {
            return Err(MipInputError {
                expected: BASE_BYTES,
                found: base.len(),
            });
        }
        let mut data = Vec::with_capacity(TILE_MIP_BYTES);
        data.extend_from_slice(base);
        let mut size = TILE;
        while size > 1 {
            let start = data.len() - level_len_from_size(size);
            let next = downsample_linear(&data[start..], size);
            data.extend_from_slice(&next);
            size /= 2;
        }
        debug_assert_eq!(data.len(), TILE_MIP_BYTES);
        Ok(TileMips { data })
    }

    /// Bytes del nivel 0, idénticos a la imagen base.
    #[inline]
    pub fn base(&self) -> &[u8] {
        self.level(0)
    }

    /// Bytes de la cadena completa (5460), listos para subir a la GPU.
    #[inline]
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// Bytes de la cadena completa (5460).
    #[inline]
    pub fn byte_len(&self) -> usize {
        self.data.len()
    }

    /// Bytes de un nivel, o `None` si `level >= MIPS`.
    #[inline]
    pub fn try_level(&self, level: u32) -> Option<&[u8]> {
        if level >= MIPS {
            return None;
        }
        let start = level_offset(level);
        self.data.get(start..start + level_len(level))
    }

    /// Bytes de un nivel.
    ///
    /// # Panics
    ///
    /// Si `level >= MIPS`. Para entradas potencialmente inválidas usar
    /// [`TileMips::try_level`].
    #[inline]
    pub fn level(&self, level: u32) -> &[u8] {
        self.try_level(level)
            .unwrap_or_else(|| panic!("nivel de mip {level} fuera de 0..{MIPS}"))
    }

    /// Recorre los niveles en orden: `(nivel, bytes)`.
    pub fn levels(&self) -> impl Iterator<Item = (u32, &[u8])> + '_ {
        (0..MIPS).map(|level| (level, self.level(level)))
    }
}

/// Las cadenas de todas las capas, en orden de capa (índice = capa de §2.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileMipImages {
    tiles: Vec<TileMips>,
}

impl TileMipImages {
    /// Filtra las imágenes preparadas/importadas con el mismo camino lineal de P3.
    pub fn from_images(images: &super::TileImages) -> Self {
        Self {
            tiles: images
                .layers()
                .map(|(_, image)| {
                    TileMips::from_base(image)
                        .expect("TileImages solo admite imágenes RGBA de 32x32")
                })
                .collect(),
        }
    }

    /// Número de capas generadas.
    #[inline]
    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    /// ¿No hay capas? (nunca en la tabla actual).
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    /// Cadena de una capa.
    ///
    /// # Panics
    ///
    /// Si `layer` no está en `0..self.len()`.
    #[inline]
    pub fn layer(&self, layer: u16) -> &TileMips {
        &self.tiles[layer as usize]
    }

    /// Cadena de una capa, o `None` si la capa no existe.
    #[inline]
    pub fn try_layer(&self, layer: u16) -> Option<&TileMips> {
        self.tiles.get(layer as usize)
    }

    /// Recorre las capas: `(capa, cadena)`.
    pub fn layers(&self) -> impl Iterator<Item = (u16, &TileMips)> + '_ {
        self.tiles
            .iter()
            .enumerate()
            .map(|(index, chain)| (index as u16, chain))
    }

    /// Bytes totales de todas las cadenas (`LAYERS_MIP_BYTES`).
    pub fn byte_len(&self) -> usize {
        self.tiles.iter().map(TileMips::byte_len).sum()
    }
}

/// Cadena de una capa a partir de su imagen base de P2.
///
/// Invariante de P2: `render_layer` devuelve exactamente `TILE * TILE * 4`
/// bytes, así que el `expect` de aquí solo saltaría si esa invariante se rompiera
/// (la vigila la prueba de P2 `las_diecinueve_capas_tienen_imagen_propia_y_opaca`).
fn chain_of(map: &TileMap, tile: TileId) -> TileMips {
    let base = super::render_identity(map, tile);
    TileMips::from_base(&base).expect("invariante de P2: la capa mide TILE * TILE * 4")
}

/// Cadena de mips de una identidad concreta, si está en el catálogo.
///
/// Es lo que necesitará el hot-reload (P9): regenerar una sola capa con sus mips sin
/// tocar el resto. Devuelve `None` si la identidad no está registrada.
pub fn mips_of_tile(map: &TileMap, tile: TileId) -> Option<TileMips> {
    map.def_of_tile(tile)?;
    Some(chain_of(map, tile))
}

/// Cadena de mips de la **primera capa propia** de un material, como
/// [`super::render_tile`].
///
/// Devuelve el error de tamaño si el `TileDef` fuera construido a mano sin capas
/// (la tabla real nunca lo hace: todo material registrado tiene al menos una).
pub fn render_tile_mips(def: &TileDef) -> Result<TileMips, MipInputError> {
    TileMips::from_base(&super::render_tile(def))
}

/// Genera todas las cadenas en el hilo llamante, en orden de capa.
///
/// El nivel 0 de cada capa es **el mismo** que devuelve [`super::render_all`]
/// (misma función de receta); la cadena solo añade los niveles 1..6.
pub fn render_all_mips(map: &TileMap) -> TileMipImages {
    let jobs: Vec<(u16, TileId)> = map.tiles().collect();
    let mut tiles = Vec::with_capacity(jobs.len());
    for (index, &(layer, tile)) in jobs.iter().enumerate() {
        assert_eq!(
            usize::from(layer),
            index,
            "la tabla de capas debe ser 0..L sin huecos"
        );
        tiles.push(chain_of(map, tile));
    }
    TileMipImages { tiles }
}

/// Genera las 19 cadenas en `threads` hilos con `std::thread::scope` y tramos
/// disjuntos, igual que [`super::render_all_threads`] en P2.
///
/// Cada hilo escribe en su propio tramo del vector de salida: no hay sincronización
/// adicional ni reordenación. El resultado es idéntico byte a byte al de
/// [`render_all_mips`] (probado con 1, 2, 3, 7 y 19 hilos).
pub fn render_all_mips_threads(map: &TileMap, threads: usize) -> TileMipImages {
    let jobs: Vec<(u16, TileId)> = map.tiles().collect();
    for (index, &(layer, _)) in jobs.iter().enumerate() {
        assert_eq!(
            usize::from(layer),
            index,
            "la tabla de capas debe ser 0..L sin huecos"
        );
    }

    let mut slots: Vec<Option<TileMips>> = (0..jobs.len()).map(|_| None).collect();
    let threads = threads.max(1).min(jobs.len().max(1));
    if threads <= 1 {
        for (slot, &(_, tile)) in slots.iter_mut().zip(jobs.iter()) {
            *slot = Some(chain_of(map, tile));
        }
    } else {
        let chunk = jobs.len().div_ceil(threads);
        std::thread::scope(|scope| {
            for (chunk_slots, chunk_jobs) in slots.chunks_mut(chunk).zip(jobs.chunks(chunk)) {
                scope.spawn(move || {
                    for (slot, &(_, tile)) in chunk_slots.iter_mut().zip(chunk_jobs.iter()) {
                        *slot = Some(chain_of(map, tile));
                    }
                });
            }
        });
    }
    TileMipImages {
        tiles: slots
            .into_iter()
            .map(|slot| slot.expect("cada tramo de capas se rellena"))
            .collect(),
    }
}

#[cfg(test)]
mod tests;
