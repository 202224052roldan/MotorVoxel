//! Pruebas de la cadena de mips (F4 · paso P3).
//!
//! La **referencia independiente** de estas pruebas no reutiliza el código que vigila:
//! implementa la curva sRGB por tramos con `powf` en f64, promedia en lineal y
//! encadena los niveles desde los bytes **ya cuantizados** del nivel anterior (la
//! misma definición que la implementación). Si el módulo usara punto flotante, esta
//! referencia seguiría siendo válida: sirve para medir el error de la ruta entera, no
//! para repetirla.
//!
//! Nombres de prueba en español, como el resto del repositorio.

use super::super::{
    render_all, render_all_threads, render_tile, BottomRule, Recipe, TileDef, TileId, TileMap,
    TileSet, LAYERS, MIPS, TILE,
};
use super::*;
use std::collections::BTreeSet;

const TRANSPARENTE_IMPOSIBLE: u8 = 255;

fn mapa() -> TileMap {
    TileMap::new()
}

/// Hash FNV-1a de 64 bits (independiente del que usan las pruebas de P1/P2).
fn hash64(bytes: &[u8]) -> u64 {
    let mut hash = 0xCBF2_9CE4_8422_2325u64;
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01B3);
    }
    hash
}

/// Imagen base de 32x32 construida píxel a píxel.
fn base_from(mut pixel: impl FnMut(usize, usize) -> [u8; 4]) -> Vec<u8> {
    let size = TILE as usize;
    let mut base = Vec::with_capacity(BASE_BYTES);
    for y in 0..size {
        for x in 0..size {
            base.extend_from_slice(&pixel(x, y));
        }
    }
    assert_eq!(base.len(), BASE_BYTES);
    base
}

/// Imagen base uniforme (los cuatro canales iguales en todos los texeles).
fn uniforme(color: [u8; 4]) -> Vec<u8> {
    base_from(|_, _| color)
}

// ---------------------------------------------------------------------------
// Referencia independiente en f64 (curva sRGB por tramos, sin tablas)
// ---------------------------------------------------------------------------

fn ref_eotf(x: f64) -> f64 {
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn ref_oetf(y: f64) -> f64 {
    if y <= 0.0031308 {
        y * 12.92
    } else {
        1.055 * y.powf(1.0 / 2.4) - 0.055
    }
}

/// Un byte sRGB a lineal exacto (f64).
fn ref_linear(byte: u8) -> f64 {
    ref_eotf(f64::from(byte) / 255.0)
}

/// Lineal exacto (f64) al byte sRGB más cercano, redondeo half-up.
fn ref_byte(linear: f64) -> u8 {
    let encoded = (255.0 * ref_oetf(linear.clamp(0.0, 1.0)) + 0.5).floor();
    encoded.clamp(0.0, 255.0) as u8
}

/// Box 2x2 en lineal de la referencia, sobre los bytes del nivel anterior.
fn ref_downscale(src: &[u8], size: usize) -> Vec<u8> {
    let half = size / 2;
    let stride = size * 4;
    let mut out = vec![0u8; half * half * 4];
    for y in 0..half {
        for x in 0..half {
            let target = (y * half + x) * 4;
            for channel in 0..3 {
                let mut sum = 0.0f64;
                for dy in 0..2 {
                    for dx in 0..2 {
                        let offset = (y * 2 + dy) * stride + (x * 2 + dx) * 4 + channel;
                        sum += ref_linear(src[offset]);
                    }
                }
                out[target + channel] = ref_byte(sum / 4.0);
            }
            let mut alpha = 0u32;
            for dy in 0..2 {
                for dx in 0..2 {
                    let offset = (y * 2 + dy) * stride + (x * 2 + dx) * 4 + 3;
                    alpha += u32::from(src[offset]);
                }
            }
            out[target + 3] = ((alpha + 2) / 4) as u8;
        }
    }
    out
}

/// Cadena completa de la referencia: 'levels[level]' son sus bytes.
fn ref_chain(base: &[u8]) -> Vec<Vec<u8>> {
    assert_eq!(base.len(), BASE_BYTES);
    let mut levels = vec![base.to_vec()];
    let mut size = TILE as usize;
    while size > 1 {
        let next = ref_downscale(levels.last().expect("nivel anterior"), size);
        levels.push(next);
        size /= 2;
    }
    levels
}

/// Máximo error absoluto por canal (0..=3) entre la implementación y la referencia.
///
/// Devuelve '(error máximo, descripción del peor caso)'. El alfa se comprueba aparte:
/// en F4 tiene que ser 255 en todos los niveles.
fn error_vs_referencia(base: &[u8]) -> (usize, String) {
    let chain = TileMips::from_base(base).expect("la base de la prueba mide 4096 bytes");
    let reference = ref_chain(base);
    let mut worst = 0usize;
    let mut where_worst = String::from("sin diferencias");
    for level in 0..MIPS {
        let got = chain.level(level);
        let want = &reference[level as usize];
        assert_eq!(got.len(), want.len(), "nivel {level}: longitud");
        for (index, (&a, &b)) in got.iter().zip(want.iter()).enumerate() {
            if index % 4 == 3 {
                assert_eq!(a, TRANSPARENTE_IMPOSIBLE, "nivel {level}: alfa");
                assert_eq!(b, TRANSPARENTE_IMPOSIBLE, "referencia: alfa");
                continue;
            }
            let diff = a.abs_diff(b) as usize;
            if diff > worst {
                worst = diff;
                let size = level_size(level) as usize;
                where_worst = format!(
                    "nivel {level}, texel ({}, {}), canal {}: implementación {a}, referencia {b}",
                    (index / 4) % size,
                    (index / 4) / size,
                    index % 4
                );
            }
        }
    }
    (worst, where_worst)
}

// ---------------------------------------------------------------------------
// Contrato de la cadena
// ---------------------------------------------------------------------------

#[test]
fn la_cadena_tiene_seis_niveles_con_las_dimensiones_de_la_spec() {
    // 32 -> 16 -> 8 -> 4 -> 2 -> 1 (spec §2.1).
    assert_eq!(MIPS, 6);
    let lados = [32u32, 16, 8, 4, 2, 1];
    for (level, &lado) in lados.iter().enumerate() {
        let level = level as u32;
        assert_eq!(level_size(level), lado, "nivel {level}: lado");
        assert_eq!(
            level_len(level),
            (lado * lado * 4) as usize,
            "nivel {level}: bytes"
        );
    }

    // 4096 + 1024 + 256 + 64 + 16 + 4 = 5460.
    let mut offset = 0usize;
    for level in 0..MIPS {
        assert_eq!(level_offset(level), offset, "nivel {level}: offset");
        offset += level_len(level);
    }
    assert_eq!(offset, TILE_MIP_BYTES);
    assert_eq!(TILE_MIP_BYTES, 5460);
    assert_eq!(MIP0_BYTES, (TILE * TILE * 4) as usize);
    assert_eq!(MIP0_BYTES, 4096);
    // El total es `LAYERS * 5460`; en F4 eran 19 capas (103 740 B) y F13-P6a añade las de
    // los biomas al final, sin cambiar el tamaño de una cadena.
    let layers = usize::from(LAYERS);
    assert!(layers >= 19);
    assert_eq!(LAYERS_MIP_BYTES, LAYERS as usize * TILE_MIP_BYTES);

    // La cadena real concatena los seis niveles en ese mismo orden.
    let chain = TileMips::from_base(&uniforme([7, 8, 9, 255])).expect("base válida");
    assert_eq!(chain.byte_len(), TILE_MIP_BYTES);
    assert_eq!(chain.bytes().len(), TILE_MIP_BYTES);
    let mut offset = 0usize;
    let mut niveles = 0usize;
    for (level, data) in chain.levels() {
        assert_eq!(level_offset(level), offset, "nivel {level}: offset real");
        assert_eq!(
            data,
            &chain.bytes()[offset..offset + data.len()],
            "nivel {level}: debe ser un tramo contiguo de 'bytes'"
        );
        assert_eq!(data.len(), level_len(level));
        offset += data.len();
        niveles += 1;
    }
    assert_eq!(niveles, MIPS as usize);
    assert_eq!(offset, TILE_MIP_BYTES);
    assert_eq!(chain.try_level(MIPS), None);
    assert_eq!(chain.level(MIPS - 1).len(), 4);
}

#[test]
fn el_mip_cero_se_conserva_byte_a_byte() {
    let base = base_from(|x, y| {
        [
            (x * 7 + y) as u8,
            (x + y * 11) as u8,
            ((x * y) % 256) as u8,
            255,
        ]
    });
    let chain = TileMips::from_base(&base).expect("base válida");
    assert_eq!(chain.base(), base.as_slice(), "el nivel 0 no se toca");
    assert_eq!(chain.level(0), base.as_slice());
    assert_eq!(&chain.bytes()[..BASE_BYTES], base.as_slice());
}

#[test]
fn los_uniformes_preservan_los_256_valores_de_canal() {
    // Un box de cuatro texeles iguales tiene que devolver exactamente ese texel: si el
    // redondeo de las tablas se desviara medio escalón, los tonos oscuros se moverían.
    for value in 0..=255u8 {
        let esperado = [value, value, value, 255];
        let chain = TileMips::from_base(&uniforme(esperado)).expect("base válida");
        for (level, data) in chain.levels() {
            for pixel in data.chunks_exact(4) {
                assert_eq!(
                    pixel, esperado,
                    "gris {value} en el nivel {level}: el uniforme debe conservarse"
                );
            }
        }
    }

    // Y por canal, con combinaciones que no son grises (incluidos tonos oscuros).
    for (r, g, b) in [
        (0u8, 0u8, 0u8),
        (1, 2, 3),
        (10, 11, 12),
        (13, 0, 255),
        (255, 0, 0),
        (0, 255, 0),
        (0, 0, 255),
        (254, 255, 128),
        (77, 13, 201),
    ] {
        let esperado = [r, g, b, 255];
        let chain = TileMips::from_base(&uniforme(esperado)).expect("base válida");
        for (level, data) in chain.levels() {
            assert!(
                data.chunks_exact(4).all(|pixel| pixel == esperado),
                "({r}, {g}, {b}) en el nivel {level}"
            );
        }
    }
}

#[test]
fn el_tablero_negro_blanco_da_188_y_no_128() {
    // Tablero 2x2 de negro y blanco. El promedio en **lineal** de 0 y 255 es 0.5, que
    // codificado en sRGB es 188; promediar los bytes sRGB daría 128 (oscurece).
    let base = base_from(|x, y| {
        if (x + y) % 2 == 0 {
            [0, 0, 0, 255]
        } else {
            [255, 255, 255, 255]
        }
    });
    let chain = TileMips::from_base(&base).expect("base válida");
    let mip1 = chain.level(1);
    for pixel in mip1.chunks_exact(4) {
        assert_eq!(
            pixel,
            [188, 188, 188, 255],
            "el primer mip del tablero debe ser 188 (lineal), no 128"
        );
    }

    // El promedio de bytes sRGB que NO hay que usar, calculado aquí para el contraste.
    let suma_naive: u32 = [0u32, 255, 0, 255].iter().sum();
    let naive_srgb = ((suma_naive + 2) / 4) as u8;
    assert_eq!(naive_srgb, 128);
    assert!(
        mip1[0] as i32 - naive_srgb as i32 >= 50,
        "la diferencia entre lineal y sRGB debe ser visible: {} vs {}",
        mip1[0],
        naive_srgb
    );

    // A partir del nivel 1 el tablero ya es uniforme: 188 se conserva hasta 1x1.
    for level in 2..MIPS {
        assert!(
            chain
                .level(level)
                .chunks_exact(4)
                .all(|pixel| pixel == [188, 188, 188, 255]),
            "nivel {level}: 188 debe conservarse"
        );
    }
}

#[test]
fn degradados_y_mezclas_coinciden_con_la_referencia_f64() {
    let mut casos: Vec<(&str, Vec<u8>)> = Vec::new();
    casos.push((
        "degradado horizontal",
        base_from(|x, y| {
            [
                (x * 255 / 31) as u8,
                (y * 255 / 31) as u8,
                ((x + y) * 255 / 62) as u8,
                255,
            ]
        }),
    ));
    casos.push((
        "degradado vertical oscuro",
        base_from(|x, _| [0, x as u8, (x * x) as u8, 255]),
    ));
    casos.push((
        "diagonal saturada",
        base_from(|x, y| {
            [
                (255 - x * 8) as u8,
                (y * 8) as u8,
                ((x * y) % 256) as u8,
                255,
            ]
        }),
    ));
    casos.push((
        "bloques 2x2 saturados",
        base_from(|x, y| match ((x / 2) % 2, (y / 2) % 2) {
            (0, 0) => [255, 0, 0, 255],
            (1, 0) => [0, 255, 0, 255],
            (0, 1) => [0, 0, 255, 255],
            _ => [255, 255, 255, 255],
        }),
    ));
    casos.push((
        "pseudoaleatorio",
        base_from(|x, y| {
            let mut h = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
                ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
            h ^= h >> 29;
            h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
            [
                (h & 0xFF) as u8,
                ((h >> 8) & 0xFF) as u8,
                ((h >> 16) & 0xFF) as u8,
                255,
            ]
        }),
    ));
    casos.push((
        "mezcla rojo y verde",
        base_from(|x, y| {
            if (x + y) % 2 == 0 {
                [255, 0, 0, 255]
            } else {
                [0, 255, 0, 255]
            }
        }),
    ));

    let mut peor = 0usize;
    for (nombre, base) in &casos {
        let (error, detalle) = error_vs_referencia(base);
        println!("[mips] {nombre}: error máximo {error} LSB ({detalle})");
        assert!(
            error <= 1,
            "{nombre}: error máximo {error} > 1 LSB contra la referencia f64 ({detalle})"
        );
        peor = peor.max(error);
    }
    println!("[mips] error máximo global de los degradados: {peor} LSB");

    // La mezcla de rojo y verde también demuestra que no se promedia el byte sRGB:
    // R y G pasan por 0.5 en lineal -> 188, mientras el promedio de bytes daría 127.
    let mezcla = &casos[5].1;
    let chain = TileMips::from_base(mezcla).expect("base válida");
    for pixel in chain.level(1).chunks_exact(4) {
        assert_eq!(pixel, [188, 188, 0, 255], "rojo+verde en lineal");
    }
}

#[test]
fn los_bordes_de_los_tramos_srgb_y_los_extremos_coinciden() {
    // 0.04045 * 255 = 10.31: el tramo lineal de la curva sRGB acaba entre 10 y 11.
    let valores = [
        0u8, 1, 2, 3, 4, 5, 9, 10, 11, 12, 13, 127, 128, 253, 254, 255,
    ];
    for &value in &valores {
        let chain =
            TileMips::from_base(&uniforme([value, value, value, 255])).expect("base válida");
        for (level, data) in chain.levels() {
            assert!(
                data.chunks_exact(4)
                    .all(|pixel| pixel == [value, value, value, 255]),
                "uniforme {value} en el nivel {level}"
            );
        }
        let (error, detalle) = error_vs_referencia(&uniforme([value, value, value, 255]));
        assert!(error <= 1, "uniforme {value}: {error} LSB ({detalle})");
    }

    // Mezclas 2x2 que cruzan la frontera de los tramos y los extremos.
    let parejas = [
        (0u8, 1u8),
        (1, 2),
        (9, 10),
        (10, 11),
        (10, 12),
        (11, 12),
        (12, 13),
        (127, 128),
        (253, 254),
        (254, 255),
    ];
    for (a, b) in parejas {
        let base = base_from(|x, _| {
            if x % 2 == 0 {
                [a, a, a, 255]
            } else {
                [b, b, b, 255]
            }
        });
        let (error, detalle) = error_vs_referencia(&base);
        assert!(error <= 1, "mezcla {a}/{b}: {error} LSB ({detalle})");
    }

    // Los extremos exactos: negro y blanco no se mueven en ningún nivel.
    for color in [[0, 0, 0, 255], [255, 255, 255, 255]] {
        let chain = TileMips::from_base(&uniforme(color)).expect("base válida");
        for (level, data) in chain.levels() {
            assert!(
                data.chunks_exact(4).all(|pixel| pixel == color),
                "extremo {color:?} en el nivel {level}"
            );
        }
    }
}

#[test]
fn las_cotas_clavadas_no_desplazan_un_escalon() {
    // Casos que discriminan «techo» de «redondeo al más cercano»: la media 2x2 de estos
    // cuatro bytes cae exactamente en una cota que, redondeada hacia abajo, contaba un
    // escalón de más (los detectó la revisión independiente de la entrega). Se congelan
    // aquí para que el defecto no vuelva.
    let casos: [([u8; 4], u8); 4] = [
        ([11, 24, 40, 50], 34),
        ([11, 49, 61, 127], 76),
        ([10, 38, 130, 220], 134),
        ([10, 101, 175, 245], 163),
    ];
    for (bytes, esperado) in casos {
        let base = base_from(|x, y| {
            let canal = if x < 2 && y < 2 { bytes[y * 2 + x] } else { 0 };
            [canal, 0, 0, 255]
        });
        let chain = TileMips::from_base(&base).expect("base válida");
        assert_eq!(
            chain.level(1)[0],
            esperado,
            "{bytes:?}: el mip 1 debe dar {esperado} (techo), no un escalón de más"
        );
        // Y la cadena completa coincide con la referencia f64 independiente.
        let (error, detalle) = error_vs_referencia(&base);
        assert_eq!(error, 0, "{bytes:?}: {error} LSB ({detalle})");
    }
}
#[test]
fn las_tablas_coinciden_con_la_curva_srgb() {
    // Procedencia: la decodificación es 'round(2^32 * eotf(x))' y las cotas son
    // 'ceil(2^32 * eotf((k + 0.5) / 255))', con eotf por tramos. Aquí se vuelven a
    // derivar con f64 y se mide cuánto se desvían (un paso de Q32.32).
    let escala = (1u64 << 32) as f64;
    assert_eq!(SRGB_TO_LINEAR_Q32.len(), 256);
    assert_eq!(SRGB_STEP_BOUNDS_Q32.len(), 255);
    assert_eq!(SRGB_TO_LINEAR_Q32[0], 0);

    for (value, &tabla) in SRGB_TO_LINEAR_Q32.iter().enumerate() {
        let exacto = ref_eotf(value as f64 / 255.0) * escala;
        let redondeado = (exacto + 0.5).floor();
        assert!(
            (tabla as f64 - redondeado).abs() <= 1.0,
            "tabla de decodificación en {value}: {tabla} vs {redondeado}"
        );
        assert!(
            (tabla as f64 - exacto).abs() <= 0.5,
            "error de cuantización en {value}: {} > medio paso",
            (tabla as f64 - exacto).abs()
        );
        if value > 0 {
            assert!(
                tabla > SRGB_TO_LINEAR_Q32[value - 1],
                "la tabla de decodificación debe ser estrictamente creciente en {value}"
            );
        }
    }
    assert_eq!(SRGB_TO_LINEAR_Q32[255], 1u64 << 32);

    // Las cotas son techos, no redondeos: `cota[k]` es el entero más pequeño para el que
    // la respuesta ya es `k + 1`, y eso es lo que hace exacta la comparación con una
    // media entera. Se comprueba de forma funcional (independiente de la libm): la cota
    // es exactamente el umbral donde el conteo cambia de escalón.
    for (k, &tabla) in SRGB_STEP_BOUNDS_Q32.iter().enumerate() {
        let exacto = ref_eotf((k as f64 + 0.5) / 255.0) * escala;
        // Cuantización: a lo sumo un paso de Q32.32 respecto de la curva real.
        assert!(
            (tabla as f64 - exacto).abs() <= 1.5,
            "cota {k}: {} se desvía más de un paso",
            (tabla as f64 - exacto).abs()
        );
        // Techo: la cota no puede quedar por debajo de la curva (eso sería 'round').
        assert!(
            tabla as f64 >= exacto - 1.5,
            "la cota {k} ({tabla}) está redondeada a la baja: la curva está en {exacto}"
        );
        assert_eq!(
            encode_srgb(tabla),
            (k + 1) as u8,
            "la cota {k} no es el umbral exacto del escalón {}",
            k + 1
        );
        if tabla > 0 {
            assert_eq!(
                encode_srgb(tabla - 1),
                k as u8,
                "un paso por debajo de la cota {k} debe seguir en el escalón {k}"
            );
        }
        if k > 0 {
            assert!(
                tabla > SRGB_STEP_BOUNDS_Q32[k - 1],
                "las cotas deben ser estrictamente crecientes en {k}"
            );
        }
        // La cota k tiene que caer entre los dos colores que separa.
        assert!(
            SRGB_TO_LINEAR_Q32[k] < tabla && tabla < SRGB_TO_LINEAR_Q32[k + 1],
            "la cota {k} no separa los colores {k} y {}",
            k + 1
        );
    }

    // Ida y vuelta exacta por las dos tablas para los 256 valores uniformes.
    for value in 0..=255u8 {
        assert_eq!(
            encode_srgb(decode_srgb(value)),
            value,
            "la ida y vuelta de la tabla debe devolver {value}"
        );
    }
}

#[test]
fn una_imagen_mal_dimensionada_es_un_error_explicito() {
    // Ni pánico ni imagen vacía: un error con el tamaño esperado y el recibido.
    for len in [0usize, 1, 4, 4095, 4097, 5460, 8192] {
        let base = vec![0u8; len];
        let error = TileMips::from_base(&base).expect_err("un tamaño distinto no es una cadena");
        assert_eq!(error.expected, BASE_BYTES);
        assert_eq!(error.found, len);
        let mensaje = error.to_string();
        assert!(
            mensaje.contains("4096"),
            "el mensaje debe decir el tamaño esperado: {mensaje}"
        );
        // El error implementa std::error::Error (se puede encadenar como fuente).
        let como_error: &dyn std::error::Error = &error;
        assert!(como_error.source().is_none());
    }

    // Un TileDef construido a mano sin capas tampoco genera una cadena vacía: error.
    let sin_capas = TileDef {
        block: 99,
        name: "sin capas",
        set: TileSet::All,
        base: 0,
        recipe: Recipe::Stone,
        seed: 0,
        layers: &[],
        bottom: BottomRule::Set,
    };
    assert!(render_tile(&sin_capas).is_empty(), "P2 devuelve 0 bytes");
    let error = render_tile_mips(&sin_capas).expect_err("0 bytes no es una cadena");
    assert_eq!(error.found, 0);
    assert_eq!(error.expected, BASE_BYTES);
}

#[test]
fn todas_las_capas_reales_cumplen_el_contrato() {
    let map = mapa();
    let p2 = render_all(&map);
    let images = render_all_mips(&map);

    assert_eq!(images.len(), LAYERS as usize);
    let layers = usize::from(LAYERS);
    assert!(layers >= 19, "el catálogo no puede perder capas de F4");
    assert!(!images.is_empty());
    assert_eq!(images.byte_len(), LAYERS_MIP_BYTES);

    let mut hashes = BTreeSet::new();
    for (layer, chain) in images.layers() {
        let tile = TileId::ALL[layer as usize];
        assert_eq!(map.layer_of(tile), Some(layer), "{tile:?}: orden de capa");

        // Mip 0 idéntico a P2, byte a byte.
        assert_eq!(
            chain.level(0),
            p2.layer(layer),
            "{tile:?}: el nivel 0 debe ser exactamente la imagen de P2"
        );
        assert_eq!(chain.byte_len(), TILE_MIP_BYTES);

        for (level, data) in chain.levels() {
            let size = level_size(level) as usize;
            assert_eq!(data.len(), size * size * 4, "{tile:?} nivel {level}: bytes");
            assert!(
                data.chunks_exact(4)
                    .all(|pixel| pixel[3] == TRANSPARENTE_IMPOSIBLE),
                "{tile:?} nivel {level}: el alfa debe seguir siendo 255"
            );
            if level > 0 {
                let anterior = chain.level(level - 1);
                assert!(
                    data.len() < anterior.len(),
                    "{tile:?} nivel {level}: debe tener menos bytes que el nivel anterior"
                );
            }
        }
        assert_eq!(
            chain.level(MIPS - 1).len(),
            4,
            "{tile:?}: el último mip es 1x1"
        );
        hashes.insert(hash64(chain.bytes()));
    }
    assert_eq!(
        hashes.len(),
        LAYERS as usize,
        "dos identidades no pueden compartir la cadena completa"
    );

    // La cadena del conjunto coincide con calcularla sobre la imagen de P2, y la
    // conveniencia de una capa ('mips_of_tile') coincide con el conjunto.
    for (layer, image) in p2.layers() {
        let tile = TileId::ALL[layer as usize];
        let directa = TileMips::from_base(image).expect("la imagen de P2 mide 4096 bytes");
        assert_eq!(images.layer(layer), &directa, "{tile:?}: cadena directa");
        assert_eq!(
            mips_of_tile(&map, tile).expect("identidad registrada"),
            directa,
            "{tile:?}: mips_of_tile"
        );

        // Y la cadena completa de cada capa real (nivel 0 incluido) se compara con la
        // referencia f64 en los seis niveles.
        let (error, detalle) = error_vs_referencia(image);
        assert!(
            error <= 1,
            "{tile:?}: error máximo {error} > 1 LSB contra la referencia ({detalle})"
        );
    }

    // render_tile_mips (conveniencia de una capa) coincide con la cadena del conjunto.
    for (index, def) in map.defs().iter().enumerate() {
        assert_eq!(
            render_tile_mips(def).expect("la primera capa siempre existe"),
            *images.layer(def.base),
            "{}: render_tile_mips",
            def.name
        );
        let _ = index;
    }
}

#[test]
fn determinismo_entre_ejecuciones_e_hilos() {
    let map = mapa();
    let secuencial = render_all_mips(&map);
    assert_eq!(
        secuencial,
        render_all_mips(&mapa()),
        "dos tablas iguales deben dar las mismas cadenas"
    );
    assert_eq!(
        secuencial,
        render_all_mips(&map),
        "la misma tabla debe dar las mismas cadenas"
    );

    for threads in [1usize, 2, 3, 7, 19, 64] {
        assert_eq!(
            render_all_mips_threads(&map, threads),
            secuencial,
            "con {threads} hilos"
        );
    }

    // Los hashes de cada capa y de cada nivel, 1 frente a 3 hilos.
    let uno = render_all_mips_threads(&map, 1);
    let tres = render_all_mips_threads(&map, 3);
    let hashes = |images: &TileMipImages| -> Vec<u64> {
        images
            .layers()
            .flat_map(|(layer, chain)| {
                chain
                    .levels()
                    .map(move |(level, data)| hash64(&[layer as u8, level as u8]) ^ hash64(data))
            })
            .collect()
    };
    assert_eq!(hashes(&uno), hashes(&tres), "1 frente a 3 hilos");
    assert_eq!(
        hashes(&uno).len(),
        LAYERS as usize * MIPS as usize,
        "cada capa x 6 niveles"
    );

    // El nivel 0 de todas las capas también coincide con el de P2 en 1 y en 3 hilos.
    let p2_uno = render_all(&map);
    let p2_tres = render_all_threads(&map, 3);
    assert_eq!(p2_uno, p2_tres, "P2 sigue siendo determinista");
    for (layer, chain) in uno.layers() {
        assert_eq!(chain.level(0), p2_uno.layer(layer), "capa {layer}: mip 0");
        assert_eq!(chain.level(0), p2_tres.layer(layer), "capa {layer}: mip 0");
    }
}

#[test]
fn el_promedio_se_hace_en_lineal_y_no_en_srgb() {
    // Un degradado de negro a gris medio: el promedio lineal sale más claro que el
    // promedio de los bytes sRGB (que oscurece las mezclas).
    let base = base_from(|x, _| {
        if x % 2 == 0 {
            [0, 0, 0, 255]
        } else {
            [85, 85, 85, 255]
        }
    });
    let chain = TileMips::from_base(&base).expect("base válida");
    let mip1 = chain.level(1);
    let valor = mip1[0];
    let suma_naive: u32 = [0u32, 85, 0, 85].iter().sum();
    let promedio_srgb = ((suma_naive + 2) / 4) as u8;
    assert_eq!(promedio_srgb, 43);
    assert!(
        valor > promedio_srgb,
        "el promedio lineal debe ser más claro: {valor} vs {promedio_srgb}"
    );
    // 0.5 * eotf(85/255) = 0.0454 -> oetf * 255 = 60.2 -> 60
    assert_eq!(valor, 60, "valor esperado del promedio lineal");
}
// ---------------------------------------------------------------------------
// Muestras visuales y benchmark (manuales, fuera de CI)
// ---------------------------------------------------------------------------

/// Lienzo RGB de 8 bits para volcar PPM (P6) sin dependencias.
struct Lienzo {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

impl Lienzo {
    /// Lienzo relleno de un color.
    fn new(width: usize, height: usize, fondo: [u8; 3]) -> Lienzo {
        let mut rgb = Vec::with_capacity(width * height * 3);
        for _ in 0..width * height {
            rgb.extend_from_slice(&fondo);
        }
        Lienzo { width, height, rgb }
    }

    /// Copia una imagen RGB de `w x h` en (x0, y0).
    fn pegar(&mut self, x0: usize, y0: usize, w: usize, h: usize, imagen: &[u8]) {
        assert_eq!(imagen.len(), w * h * 3);
        for y in 0..h {
            let destino = ((y0 + y) * self.width + x0) * 3;
            let origen = y * w * 3;
            self.rgb[destino..destino + w * 3].copy_from_slice(&imagen[origen..origen + w * 3]);
        }
    }

    /// Serializa a PPM binario (P6), portable y sin dependencias.
    fn ppm(&self) -> Vec<u8> {
        let mut out = format!("P6\n{} {}\n255\n", self.width, self.height).into_bytes();
        out.extend_from_slice(&self.rgb);
        out
    }
}

/// Escala una imagen RGBA `size x size` a RGB `(size * scale)^2` con vecino más cercano.
fn escalar_rgb(rgba: &[u8], size: usize, scale: usize) -> Vec<u8> {
    let lado = size * scale;
    let mut out = Vec::with_capacity(lado * lado * 3);
    for y in 0..lado {
        for x in 0..lado {
            let origen = ((y / scale) * size + (x / scale)) * 4;
            out.extend_from_slice(&rgba[origen..origen + 3]);
        }
    }
    out
}

/// Mip 1 con el método **incorrecto** (promedio de bytes sRGB), para la comparativa.
fn mip1_promedio_srgb(base: &[u8]) -> Vec<u8> {
    let size = TILE as usize;
    let half = size / 2;
    let stride = size * 4;
    let mut out = vec![0u8; half * half * 4];
    for y in 0..half {
        for x in 0..half {
            let target = (y * half + x) * 4;
            for channel in 0..4 {
                let mut sum = 0u32;
                for dy in 0..2 {
                    for dx in 0..2 {
                        sum += u32::from(base[(y * 2 + dy) * stride + (x * 2 + dx) * 4 + channel]);
                    }
                }
                out[target + channel] = ((sum + 2) / 4) as u8;
            }
        }
    }
    out
}

#[test]
fn la_ventana_de_codificacion_no_cambia_el_resultado() {
    // La codificación rápida arranca la búsqueda en una ventana sacada de una tabla
    // calculada en tiempo de compilación. Aquí se compara con el conteo completo de
    // cotas (implementación lenta e independiente de la ventana) en todos los puntos
    // críticos: las 255 cotas y sus vecinos, el rango entero muestreado y valores al
    // azar. Si la ventana estuviera mal, aparecería un byte distinto.
    fn encode_lento(linear: u64) -> u8 {
        SRGB_STEP_BOUNDS_Q32
            .iter()
            .filter(|&&cota| cota <= linear)
            .count() as u8
    }

    let mut comprobados = 0usize;
    let mut comprobar = |linear: u64| {
        assert_eq!(
            encode_srgb(linear),
            encode_lento(linear),
            "ventana de codificación incorrecta en {linear}"
        );
        comprobados += 1;
    };

    comprobar(0);
    comprobar(1);
    comprobar(1u64 << 32);
    for &cota in SRGB_STEP_BOUNDS_Q32.iter() {
        for delta in [0u64, 1, 2, 1 << 22, (1 << 22) + 1] {
            comprobar(cota.saturating_sub(delta));
            comprobar(cota + delta);
        }
    }
    for linear in (0..=(1u64 << 32)).step_by(1 << 20) {
        comprobar(linear);
    }
    let mut mezcla = 0x9E37_79B9_7F4A_7C15u64;
    for _ in 0..4096 {
        mezcla ^= mezcla >> 30;
        mezcla = mezcla.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        comprobar(mezcla & 0xFFFF_FFFF);
    }
    assert!(comprobados > 5000, "se han comparado {comprobados} valores");
}
/// Benchmark manual: P2 sola frente a P2 + cadena completa de P3, en 1 y 3 hilos.
///
/// No se ejecuta en CI:
/// `cargo test -p vx-core --release tex::mips::tests::bench_mips -- --ignored --nocapture`
#[test]
#[ignore = "benchmark manual: cargo test --release ... --ignored --nocapture"]
fn bench_mips() {
    use std::hint::black_box;
    use std::time::Instant;

    const CALENTAMIENTO: usize = 5;
    const REPETICIONES: usize = 25;

    let map = mapa();

    // Calentamiento: que las recetas, las tablas y el asignador estén calientes.
    for _ in 0..CALENTAMIENTO {
        black_box(render_all(&map));
        black_box(render_all_mips(&map));
        black_box(render_all_threads(&map, 3));
        black_box(render_all_mips_threads(&map, 3));
    }

    let mut p2_uno = [0.0f64; REPETICIONES];
    let mut p3_uno = [0.0f64; REPETICIONES];
    let mut p2_tres = [0.0f64; REPETICIONES];
    let mut p3_tres = [0.0f64; REPETICIONES];

    for repeticion in 0..REPETICIONES {
        // Se alterna el orden para no favorecer siempre a la misma medición.
        if repeticion % 2 == 0 {
            let t = Instant::now();
            black_box(render_all(&map));
            p2_uno[repeticion] = t.elapsed().as_secs_f64() * 1e3;
            let t = Instant::now();
            black_box(render_all_mips(&map));
            p3_uno[repeticion] = t.elapsed().as_secs_f64() * 1e3;

            let t = Instant::now();
            black_box(render_all_threads(&map, 3));
            p2_tres[repeticion] = t.elapsed().as_secs_f64() * 1e3;
            let t = Instant::now();
            black_box(render_all_mips_threads(&map, 3));
            p3_tres[repeticion] = t.elapsed().as_secs_f64() * 1e3;
        } else {
            let t = Instant::now();
            black_box(render_all_mips_threads(&map, 3));
            p3_tres[repeticion] = t.elapsed().as_secs_f64() * 1e3;
            let t = Instant::now();
            black_box(render_all_threads(&map, 3));
            p2_tres[repeticion] = t.elapsed().as_secs_f64() * 1e3;

            let t = Instant::now();
            black_box(render_all_mips(&map));
            p3_uno[repeticion] = t.elapsed().as_secs_f64() * 1e3;
            let t = Instant::now();
            black_box(render_all(&map));
            p2_uno[repeticion] = t.elapsed().as_secs_f64() * 1e3;
        }
    }

    // Los bytes tienen que coincidir aunque la medición los haya tirado.
    let p2 = render_all(&map);
    let p3 = render_all_mips(&map);
    assert_eq!(p3.layer(0).level(0), p2.layer(0));
    assert_eq!(p3, render_all_mips_threads(&map, 3));

    let mediana = |tiempos: &mut [f64]| {
        tiempos.sort_by(f64::total_cmp);
        (
            tiempos[REPETICIONES / 2],
            tiempos[0],
            tiempos[REPETICIONES - 1],
        )
    };
    let (p2_uno_med, p2_uno_min, p2_uno_max) = mediana(&mut p2_uno);
    let (p3_uno_med, p3_uno_min, p3_uno_max) = mediana(&mut p3_uno);
    let (p2_tres_med, p2_tres_min, p2_tres_max) = mediana(&mut p2_tres);
    let (p3_tres_med, p3_tres_min, p3_tres_max) = mediana(&mut p3_tres);

    println!("[bench] {REPETICIONES} repeticiones, {CALENTAMIENTO} de calentamiento, release");
    println!(
        "[bench] 1 hilo  P2 sola:  mediana {p2_uno_med:.4} ms (min {p2_uno_min:.4}, max {p2_uno_max:.4})"
    );
    println!(
        "[bench] 1 hilo  P2 + P3:  mediana {p3_uno_med:.4} ms (min {p3_uno_min:.4}, max {p3_uno_max:.4})"
    );
    println!(
        "[bench] 1 hilo  coste de P3: {:+.4} ms ({:+.2} %)",
        p3_uno_med - p2_uno_med,
        (p3_uno_med - p2_uno_med) / p2_uno_med * 100.0
    );
    println!(
        "[bench] 3 hilos P2 sola:  mediana {p2_tres_med:.4} ms (min {p2_tres_min:.4}, max {p2_tres_max:.4})"
    );
    println!(
        "[bench] 3 hilos P2 + P3:  mediana {p3_tres_med:.4} ms (min {p3_tres_min:.4}, max {p3_tres_max:.4})"
    );
    println!(
        "[bench] 3 hilos coste de P3: {:+.4} ms ({:+.2} %)",
        p3_tres_med - p2_tres_med,
        (p3_tres_med - p2_tres_med) / p2_tres_med * 100.0
    );
    // Los mínimos se publican como dato complementario de la mediana: describen el mejor
    // caso observado en la tanda. La mediana es el número con el que se decide si se
    // cumple el presupuesto; los mínimos solo ayudan a leer cuánto pesa el ruido de fondo.
    println!(
        "[bench] 1 hilo  coste con mínimos: {:+.4} ms ({:+.2} %)",
        p3_uno_min - p2_uno_min,
        (p3_uno_min - p2_uno_min) / p2_uno_min * 100.0
    );
    println!(
        "[bench] 3 hilos coste con mínimos: {:+.4} ms ({:+.2} %)",
        p3_tres_min - p2_tres_min,
        (p3_tres_min - p2_tres_min) / p2_tres_min * 100.0
    );
    println!(
        "[bench] coste por capa (1 hilo): {:.4} ms; por nivel: {:.4} ms",
        (p3_uno_med - p2_uno_med) / 19.0,
        (p3_uno_med - p2_uno_med) / 19.0 / 5.0
    );
}

/// Volcado de las 19 cadenas y de dos comparativas lineal vs bytes sRGB, fuera del repo.
///
/// `VOXEL_TEX_MIPS_DUMP=<carpeta> cargo test -p vx-core --release tex::mips::tests::dump_cadenas -- --ignored --nocapture`
#[test]
#[ignore = "volcado manual: VOXEL_TEX_MIPS_DUMP=<carpeta> cargo test --release ... --ignored"]
fn dump_cadenas() {
    let Some(directory) = std::env::var_os("VOXEL_TEX_MIPS_DUMP") else {
        eprintln!("VOXEL_TEX_MIPS_DUMP no definido: no se vuelca nada");
        return;
    };
    let directory = std::path::PathBuf::from(directory);
    let map = mapa();
    let p2 = render_all(&map);
    let images = render_all_mips(&map);
    std::fs::create_dir_all(&directory).expect("crear la carpeta de volcado");

    // 1) Las 19 cadenas completas y su manifiesto (capa, nivel, lado, bytes, offset, hash).
    let mut todas = Vec::with_capacity(images.byte_len());
    let mut manifiesto =
        String::from("capa\tbaldosa\tmaterial\tnivel\tlado\tbytes\toffset\thash\n");
    for (capa, cadena) in images.layers() {
        let tile = TileId::ALL[capa as usize];
        let def = map
            .def_of_tile(tile)
            .expect("toda identidad tiene material dueño");
        for (nivel, datos) in cadena.levels() {
            manifiesto.push_str(&format!(
                "{capa}\t{tile:?}\t{}\t{nivel}\t{}\t{}\t{}\t{:016x}\n",
                def.name,
                level_size(nivel),
                datos.len(),
                todas.len() + level_offset(nivel),
                hash64(datos)
            ));
        }
        todas.extend_from_slice(cadena.bytes());
    }
    assert_eq!(todas.len(), LAYERS_MIP_BYTES);
    std::fs::write(directory.join("cadenas_19_rgba8.bin"), &todas).expect("escribir las cadenas");
    std::fs::write(directory.join("manifest.txt"), &manifiesto).expect("escribir el manifiesto");

    // 2) Mosaico: 19 filas (capas) x 6 columnas (niveles), cada nivel ampliado a 32x32
    // con vecino más cercano; la fila 0 es la capa 0 (piedra) y la 18 la hierba alta.
    const LADO: usize = 32;
    const HUECO: usize = 2;
    let fondo = [24u8, 24, 28];
    let mut mosaico = Lienzo::new(
        MIPS as usize * LADO + (MIPS as usize + 1) * HUECO,
        LAYERS as usize * LADO + (LAYERS as usize + 1) * HUECO,
        fondo,
    );
    for (capa, cadena) in images.layers() {
        for (nivel, datos) in cadena.levels() {
            let size = level_size(nivel) as usize;
            let escala = LADO / size;
            let rgb = escalar_rgb(datos, size, escala);
            let x0 = HUECO + nivel as usize * (LADO + HUECO);
            let y0 = HUECO + capa as usize * (LADO + HUECO);
            mosaico.pegar(x0, y0, LADO, LADO, &rgb);
        }
    }
    std::fs::write(directory.join("mosaico_19x6.ppm"), mosaico.ppm()).expect("escribir el mosaico");

    // 3) Comparativa: promedio en lineal (correcto) frente a promedio de bytes sRGB.
    // Columnas: 0 = mip 0, 1 = mip 1 correcto (x2), 2 = mip 1 incorrecto (x2),
    // 3 = diferencia absoluta x4 en gris. Filas: 0 = tablero 2x2, 1 = degradado vertical.
    let patrones: [(&str, Vec<u8>); 3] = [
        (
            "tablero 2x2 negro/blanco",
            base_from(|x, y| {
                if (x + y) % 2 == 0 {
                    [0, 0, 0, 255]
                } else {
                    [255, 255, 255, 255]
                }
            }),
        ),
        (
            "dientes 0/64 por pixel (tonos oscuros)",
            base_from(|x, _| {
                if x % 2 == 0 {
                    [0, 0, 0, 255]
                } else {
                    [64, 64, 64, 255]
                }
            }),
        ),
        (
            "degradado vertical 0..255",
            base_from(|_, y| {
                let v = (y * 255 / 31) as u8;
                [v, v, v, 255]
            }),
        ),
    ];
    let ancho_panel = LADO;
    let mut comparativa = Lienzo::new(
        4 * ancho_panel + 5 * 4,
        patrones.len() * ancho_panel + (patrones.len() + 1) * 4,
        [16, 16, 20],
    );
    for (fila, (nombre, base)) in patrones.iter().enumerate() {
        let cadena = TileMips::from_base(base).expect("base válida");
        let correcto = cadena.level(1);
        let incorrecto = mip1_promedio_srgb(base);
        let size_mip1 = (TILE / 2) as usize;
        let mut diferencia = vec![0u8; size_mip1 * size_mip1 * 4];
        for pixel in 0..size_mip1 * size_mip1 {
            let mut peor = 0u8;
            for canal in 0..3 {
                let a = correcto[pixel * 4 + canal];
                let b = incorrecto[pixel * 4 + canal];
                peor = peor.max(a.abs_diff(b).saturating_mul(4));
            }
            diferencia[pixel * 4] = peor;
            diferencia[pixel * 4 + 1] = peor;
            diferencia[pixel * 4 + 2] = peor;
            diferencia[pixel * 4 + 3] = 255;
        }
        let y0 = 4 + fila * (ancho_panel + 4);
        comparativa.pegar(4, y0, LADO, LADO, &escalar_rgb(base, TILE as usize, 1));
        comparativa.pegar(
            4 + ancho_panel + 4,
            y0,
            LADO,
            LADO,
            &escalar_rgb(correcto, size_mip1, 2),
        );
        comparativa.pegar(
            4 + 2 * (ancho_panel + 4),
            y0,
            LADO,
            LADO,
            &escalar_rgb(&incorrecto, size_mip1, 2),
        );
        comparativa.pegar(
            4 + 3 * (ancho_panel + 4),
            y0,
            LADO,
            LADO,
            &escalar_rgb(&diferencia, size_mip1, 2),
        );
        let mut diferencia_maxima = 0u8;
        for pixel in 0..size_mip1 * size_mip1 {
            for canal in 0..3 {
                diferencia_maxima = diferencia_maxima
                    .max(correcto[pixel * 4 + canal].abs_diff(incorrecto[pixel * 4 + canal]));
            }
        }
        println!(
            "[dump] {nombre}: mip1 correcto (primer texel {}) vs bytes sRGB ({}); diferencia máxima {diferencia_maxima} LSB",
            correcto[0], incorrecto[0]
        );
    }
    std::fs::write(
        directory.join("comparativa_srgb_vs_lineal.ppm"),
        comparativa.ppm(),
    )
    .expect("escribir la comparativa");

    // 4) Nota de lectura de las muestras.
    std::fs::write(
        directory.join("LEEME.txt"),
        "Muestras de F4-P3 (mips en espacio lineal).\n\
         \n\
         cadenas_19_rgba8.bin : las 19 cadenas concatenadas (103740 B), RGBA8 sRGB.\n\
         manifest.txt         : capa, baldosa, material, nivel, lado, bytes, offset y hash FNV-1a de cada nivel.\n\
         p2/                  : volcado del paso P2 (nivel 0 de las 19 capas en .rgba) con su\n\
                                manifiesto de hashes; sirve para comprobar que el mip 0 no cambia.\n\
         mosaico_19x6.ppm     : 19 filas (capas 0..18) x 6 columnas (mips 32,16,8,4,2,1),\n\
                                cada nivel ampliado a 32x32 con vecino mas cercano, 2 px de separacion.\n\
         comparativa_srgb_vs_lineal.ppm : 3 filas x 4 columnas de 32x32.\n\
                                Fila 0: tablero 2x2 negro/blanco (188 vs 128, diferencia 60 LSB).\n\
                                Fila 1: dientes 0/64 por pixel, tonos oscuros (44 vs 32, diferencia 12 LSB).\n\
                                Fila 2: degradado vertical 0..255 (diferencia 0 LSB: un degradado suave no revela el defecto).\n\
                                Columna 0: mip 0. Columna 1: mip 1 correcto (promedio en lineal, x2).\n\
                                Columna 2: mip 1 incorrecto (promedio de bytes sRGB, x2).\n\
                                Columna 3: diferencia absoluta entre ambos, x4 en gris.\n",
    )
    .expect("escribir LEEME.txt");

    println!("[dump] cadenas en {}", directory.display());
    let _ = p2;
}
