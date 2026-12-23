//! Mapa de clima tileable de las nubes, generado en CPU al arrancar.
//!
//! Misma disciplina que `vx_core::tex::noise`: solo `+ - * /`, `sqrt`, `floor` y enteros,
//! sin `sin`/`cos` de la libm ni `mul_add`. Así el mapa es idéntico bit a bit en Windows,
//! Linux y macOS, y con uno o varios hilos (cada texel es función pura de su posición).
//!
//! Canales (`Rgba8Unorm`, lineal):
//!
//! | Canal | Contenido |
//! |---|---|
//! | R | Cobertura macro: fbm de Perlin remodelado por Worley (formas algodonosas) |
//! | G | Detalle Worley de alta frecuencia para los bordes |
//! | B | Tipo de nube y perfil vertical (lo leerán las volumétricas de la fase B) |
//! | A | Densidad de precipitación (lluvia de F3) |
//!
//! Todos los periodos son enteros en `[0, 1)²`, así que la textura encaja en sus bordes.

/// Mapa de clima con su cadena de mips completa (`levels[0]` = 512², último = 1²).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WeatherMap {
    /// Lado del nivel 0 en texeles.
    pub size: u32,
    /// Texeles RGBA8 de cada nivel, fila a fila.
    pub levels: Vec<Vec<u8>>,
}

impl WeatherMap {
    /// Bytes de todos los niveles.
    pub fn bytes(&self) -> u64 {
        self.levels.iter().map(|level| level.len() as u64).sum()
    }
}

/// Genera el mapa de 512² con la semilla del mundo.
pub fn weather_map(seed: u64) -> WeatherMap {
    weather_map_sized(seed, super::WEATHER_MAP_SIZE)
}

/// Genera el mapa con un lado potencia de dos (los tests usan lados pequeños).
pub fn weather_map_sized(seed: u64, size: u32) -> WeatherMap {
    assert!(
        size.is_power_of_two(),
        "el lado del mapa de clima debe ser potencia de dos"
    );
    let size_usize = size as usize;
    let mut base = vec![0u8; size_usize * size_usize * 4];
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 4);
    let rows_per_chunk = size_usize.div_ceil(threads);
    std::thread::scope(|scope| {
        for (chunk_index, chunk) in base.chunks_mut(rows_per_chunk * size_usize * 4).enumerate() {
            scope.spawn(move || {
                let first_row = chunk_index * rows_per_chunk;
                for (offset, texel) in chunk.chunks_exact_mut(4).enumerate() {
                    let row = first_row + offset / size_usize;
                    let column = offset % size_usize;
                    texel.copy_from_slice(&texel_at(seed, column, row, size_usize));
                }
            });
        }
    });
    let mut levels = vec![base];
    let mut side = size_usize;
    while side > 1 {
        let next = downsample(levels.last().map_or(&[][..], Vec::as_slice), side);
        side /= 2;
        levels.push(next);
    }
    WeatherMap { size, levels }
}

/// Los cuatro canales de un texel.
fn texel_at(seed: u64, column: usize, row: usize, size: usize) -> [u8; 4] {
    let u = (column as f32 + 0.5) / size as f32;
    let v = (row as f32 + 0.5) / size as f32;
    let seeds = [0x5245_u64, 0x4752, 0x424c, 0x414c].map(|tag| splitmix64(seed ^ (tag << 48)));

    let billows = fbm(
        u,
        v,
        seeds[0],
        &[(4, 0.50), (8, 0.25), (16, 0.15), (32, 0.10)],
        perlin,
    );
    let shape = fbm(
        u,
        v,
        seeds[0] ^ 1,
        &[(4, 0.625), (8, 0.25), (16, 0.125)],
        worley_inv,
    );
    let coverage = remap(billows, (1.0 - shape) * 0.55, 1.0, 0.0, 1.0);
    // El fbm se concentra cerca de la media: se estira a todo el rango (medido con
    // semilla 42: p5 ≈ 0,12, p95 ≈ 0,55 antes de estirar).
    let coverage = remap(coverage, 0.08, 0.58, 0.0, 1.0);
    let detail = fbm(
        u,
        v,
        seeds[1],
        &[(16, 0.625), (32, 0.25), (64, 0.125)],
        worley_inv,
    );
    let kind = fbm(u, v, seeds[2], &[(2, 0.6), (4, 0.3), (8, 0.1)], perlin);
    // El fbm de Perlin se concentra cerca de 0,5 (p5 ≈ 0,31, p95 ≈ 0,70): se estira como el
    // canal R para cubrir estratos, cúmulos y torres en las volumétricas (B4).
    let kind = super::volumetric::stretch_cloud_type(kind);
    let rain = fbm(u, v, seeds[3], &[(2, 0.65), (4, 0.35)], perlin);
    let rain = (0.5 + 0.5 * rain) * coverage;
    [coverage, detail, kind, rain].map(quantize)
}

/// Suma de octavas `(periodo, peso)`; los pesos suman 1.
fn fbm(
    u: f32,
    v: f32,
    seed: u64,
    octaves: &[(i32, f32)],
    noise: fn(f32, f32, i32, u64) -> f32,
) -> f32 {
    octaves
        .iter()
        .enumerate()
        .map(|(index, &(period, weight))| {
            noise(u, v, period, seed.wrapping_add(index as u64)) * weight
        })
        .sum()
}

fn remap(value: f32, old_lo: f32, old_hi: f32, new_lo: f32, new_hi: f32) -> f32 {
    let span = old_hi - old_lo;
    if span.abs() < 1.0e-6 {
        return new_lo;
    }
    (new_lo + (value - old_lo) / span * (new_hi - new_lo)).clamp(0.0, 1.0)
}

fn quantize(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Media entera 2×2 de un nivel RGBA8 de lado `side`.
fn downsample(level: &[u8], side: usize) -> Vec<u8> {
    let half = side / 2;
    let mut out = vec![0u8; half * half * 4];
    for row in 0..half {
        for column in 0..half {
            for channel in 0..4 {
                let at = |r: usize, c: usize| u32::from(level[(r * side + c) * 4 + channel]);
                let sum = at(2 * row, 2 * column)
                    + at(2 * row, 2 * column + 1)
                    + at(2 * row + 1, 2 * column)
                    + at(2 * row + 1, 2 * column + 1);
                out[(row * half + column) * 4 + channel] = ((sum + 2) >> 2) as u8;
            }
        }
    }
    out
}

/// Mezclador de 64 bits (el mismo que `vx_core::tex::noise::splitmix64`).
const fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn cell_hash(i: i32, j: i32, seed: u64) -> u64 {
    splitmix64((i as u32 as u64 | (j as u32 as u64) << 32) ^ seed)
}

/// Dieciséis gradientes unitarios a pasos de 22,5° (literales: sin `sin`/`cos`).
const GRADIENTS: [(f32, f32); 16] = [
    (1.0, 0.0),
    (0.923_879_5, 0.382_683_43),
    (0.707_106_77, 0.707_106_77),
    (0.382_683_43, 0.923_879_5),
    (0.0, 1.0),
    (-0.382_683_43, 0.923_879_5),
    (-0.707_106_77, 0.707_106_77),
    (-0.923_879_5, 0.382_683_43),
    (-1.0, 0.0),
    (-0.923_879_5, -0.382_683_43),
    (-0.707_106_77, -0.707_106_77),
    (-0.382_683_43, -0.923_879_5),
    (0.0, -1.0),
    (0.382_683_43, -0.923_879_5),
    (0.707_106_77, -0.707_106_77),
    (0.923_879_5, -0.382_683_43),
];

/// Perlin 2D periódico en `[0, 1)²` con periodo `period` celdas, normalizado a `[0, 1]`.
fn perlin(u: f32, v: f32, period: i32, seed: u64) -> f32 {
    let (x, y) = (u * period as f32, v * period as f32);
    let (i, j) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = (x - i as f32, y - j as f32);
    let fade = |t: f32| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let (i0, j0) = (i.rem_euclid(period), j.rem_euclid(period));
    let (i1, j1) = ((i0 + 1) % period, (j0 + 1) % period);
    let dot = |ci: i32, cj: i32, dx: f32, dy: f32| {
        let (gx, gy) = GRADIENTS[(cell_hash(ci, cj, seed) >> 60) as usize];
        gx * dx + gy * dy
    };
    let (sx, sy) = (fade(fx), fade(fy));
    let a = dot(i0, j0, fx, fy);
    let b = dot(i1, j0, fx - 1.0, fy);
    let c = dot(i0, j1, fx, fy - 1.0);
    let d = dot(i1, j1, fx - 1.0, fy - 1.0);
    let bottom = a + (b - a) * sx;
    let top = c + (d - c) * sx;
    let value = bottom + (top - bottom) * sy;
    (value * 0.707_106_77 + 0.5).clamp(0.0, 1.0)
}

/// Worley F1 periódico invertido (`1 − F1`): 1 cerca de un punto, 0 lejos.
fn worley_inv(u: f32, v: f32, period: i32, seed: u64) -> f32 {
    let (x, y) = (u * period as f32, v * period as f32);
    let (ci, cj) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = (x - ci as f32, y - cj as f32);
    let mut best = 4.0f32;
    for dj in -1..=1 {
        let wj = (cj + dj).rem_euclid(period);
        for di in -1..=1 {
            let wi = (ci + di).rem_euclid(period);
            let hash = cell_hash(wi, wj, seed);
            let hx = (hash >> 40) as f32 * (1.0 / 16_777_216.0);
            let hy = ((hash >> 16) & 0xff_ffff) as f32 * (1.0 / 16_777_216.0);
            let dx = di as f32 + hx - fx;
            let dy = dj as f32 + hy - fy;
            best = best.min(dx * dx + dy * dy);
        }
    }
    1.0 - best.sqrt().min(1.0)
}

#[cfg(test)]
pub(super) mod probe {
    //! Acceso de los tests a las funciones de ruido.
    pub fn perlin(u: f32, v: f32, period: i32, seed: u64) -> f32 {
        super::perlin(u, v, period, seed)
    }
    pub fn worley_inv(u: f32, v: f32, period: i32, seed: u64) -> f32 {
        super::worley_inv(u, v, period, seed)
    }
}
