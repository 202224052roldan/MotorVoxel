//! Ruido 3D de las nubes volumétricas (ADR-010, fase B): referencia en CPU.
//!
//! El juego genera las texturas en la GPU con `clouds_noise3d.wgsl` (un compute shader al
//! arrancar: un 128³ en CPU tardaría segundos en el i5-4210M). Esta versión en CPU hace las
//! **mismas operaciones en el mismo orden** y sirve para comprobar el shader en los tests:
//! la GPU puede fusionar multiplicaciones y sumas (FMA), así que se compara con una
//! tolerancia de unos pocos niveles de 8 bits, no bit a bit.
//!
//! Este ruido solo da el **detalle dentro** de cada nube. Dónde hay nubes lo decide el mapa
//! de clima, que sí es idéntico bit a bit en todas las máquinas (criterio 5 del ADR-010).
//!
//! Canales (`Rgba8Unorm`):
//!
//! | Textura | R | G | B | A |
//! |---|---|---|---|---|
//! | Forma ([`VolumeKind::Shape`]) | Perlin-Worley | Worley P4 | Worley P8 | Worley P16 |
//! | Erosión ([`VolumeKind::Erosion`]) | Worley P8 | Worley P16 | Worley P32 | fbm de los tres |
//!
//! Todas las octavas tienen periodo entero en `[0, 1)³`: la textura encaja en sus caras.

/// Lado de la textura de forma en Alto.
pub const SHAPE_SIZE_HIGH: u32 = 64;
/// Lado de la textura de forma en Ultra.
pub const SHAPE_SIZE_ULTRA: u32 = 128;
/// Lado de la textura de erosión (solo Ultra).
pub const EROSION_SIZE: u32 = 32;

/// Qué textura 3D se genera. El valor numérico viaja al shader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeKind {
    /// Forma base de las nubes.
    Shape = 0,
    /// Erosión de alta frecuencia para los bordes (Ultra).
    Erosion = 1,
}

/// Semilla de 32 bits del shader a partir de la del mundo.
pub fn volume_seed(seed: u64) -> u32 {
    (seed ^ (seed >> 32)) as u32 ^ 0x4e55_4245 // «NUBE»
}

/// Mezclador de 32 bits (finalizador tipo Murmur3), idéntico en `clouds_noise3d.wgsl`.
pub fn hash3(x: u32, y: u32, z: u32, seed: u32) -> u32 {
    let mut v = x.wrapping_mul(0x8da6_b343)
        ^ y.wrapping_mul(0xd816_3841)
        ^ z.wrapping_mul(0xcb1a_b31f)
        ^ seed;
    v ^= v >> 16;
    v = v.wrapping_mul(0x7feb_352d);
    v ^= v >> 15;
    v = v.wrapping_mul(0x846c_a68b);
    v ^ (v >> 16)
}

/// Doce gradientes: las aristas del cubo (Perlin mejorado).
const GRADIENTS: [[f32; 3]; 12] = [
    [1.0, 1.0, 0.0],
    [-1.0, 1.0, 0.0],
    [1.0, -1.0, 0.0],
    [-1.0, -1.0, 0.0],
    [1.0, 0.0, 1.0],
    [-1.0, 0.0, 1.0],
    [1.0, 0.0, -1.0],
    [-1.0, 0.0, -1.0],
    [0.0, 1.0, 1.0],
    [0.0, -1.0, 1.0],
    [0.0, 1.0, -1.0],
    [0.0, -1.0, -1.0],
];

fn wrap(i: i32, period: i32) -> u32 {
    i.rem_euclid(period) as u32
}

fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Perlin 3D periódico, llevado a `[0, 1]`.
pub fn perlin3(p: [f32; 3], period: u32, seed: u32) -> f32 {
    let scaled = p.map(|c| c * period as f32);
    let cell = scaled.map(f32::floor);
    let f = [0, 1, 2].map(|k| scaled[k] - cell[k]);
    let base = cell.map(|c| c as i32);
    let period_i = period as i32;
    let corner = |dx: i32, dy: i32, dz: i32| {
        let h = hash3(
            wrap(base[0] + dx, period_i),
            wrap(base[1] + dy, period_i),
            wrap(base[2] + dz, period_i),
            seed,
        );
        let g = GRADIENTS[(h % 12) as usize];
        g[0] * (f[0] - dx as f32) + g[1] * (f[1] - dy as f32) + g[2] * (f[2] - dz as f32)
    };
    let u = f.map(fade);
    let x00 = lerp(corner(0, 0, 0), corner(1, 0, 0), u[0]);
    let x10 = lerp(corner(0, 1, 0), corner(1, 1, 0), u[0]);
    let x01 = lerp(corner(0, 0, 1), corner(1, 0, 1), u[0]);
    let x11 = lerp(corner(0, 1, 1), corner(1, 1, 1), u[0]);
    let y0 = lerp(x00, x10, u[1]);
    let y1 = lerp(x01, x11, u[1]);
    (lerp(y0, y1, u[2]) * 0.5 + 0.5).clamp(0.0, 1.0)
}

/// Worley F1 3D periódico invertido (`1 − F1`): 1 en un punto de la red, 0 lejos.
pub fn worley3(p: [f32; 3], period: u32, seed: u32) -> f32 {
    let scaled = p.map(|c| c * period as f32);
    let cell = scaled.map(f32::floor);
    let f = [0, 1, 2].map(|k| scaled[k] - cell[k]);
    let base = cell.map(|c| c as i32);
    let period_i = period as i32;
    let mut best = 4.0f32;
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let h = hash3(
                    wrap(base[0] + dx, period_i),
                    wrap(base[1] + dy, period_i),
                    wrap(base[2] + dz, period_i),
                    seed,
                );
                // Tres coordenadas de 10 bits del mismo hash.
                let px = (h & 1023) as f32 * (1.0 / 1024.0);
                let py = ((h >> 10) & 1023) as f32 * (1.0 / 1024.0);
                let pz = ((h >> 20) & 1023) as f32 * (1.0 / 1024.0);
                let ox = dx as f32 + px - f[0];
                let oy = dy as f32 + py - f[1];
                let oz = dz as f32 + pz - f[2];
                best = best.min(ox * ox + oy * oy + oz * oz);
            }
        }
    }
    1.0 - best.sqrt().min(1.0)
}

/// Valores de un texel en `[0, 1]` (antes de cuantizar).
pub fn volume_texel(seed: u32, size: u32, kind: VolumeKind, x: u32, y: u32, z: u32) -> [f32; 4] {
    let inv = 1.0 / size as f32;
    let p = [x, y, z].map(|c| (c as f32 + 0.5) * inv);
    match kind {
        VolumeKind::Shape => {
            let w4 = worley3(p, 4, seed);
            let w8 = worley3(p, 8, seed.wrapping_add(1));
            let w16 = worley3(p, 16, seed.wrapping_add(2));
            let billows = perlin3(p, 4, seed.wrapping_add(3)) * 0.5
                + perlin3(p, 8, seed.wrapping_add(4)) * 0.3
                + perlin3(p, 16, seed.wrapping_add(5)) * 0.2;
            let cells = w4 * 0.625 + w8 * 0.25 + w16 * 0.125;
            let low = (1.0 - cells) * 0.55;
            let shape = ((billows - low) / (1.0 - low)).clamp(0.0, 1.0);
            [shape, w4, w8, w16]
        }
        VolumeKind::Erosion => {
            let w8 = worley3(p, 8, seed.wrapping_add(10));
            let w16 = worley3(p, 16, seed.wrapping_add(11));
            let w32 = worley3(p, 32, seed.wrapping_add(12));
            [w8, w16, w32, w8 * 0.625 + w16 * 0.25 + w32 * 0.125]
        }
    }
}

/// Cuantiza como `Rgba8Unorm` (redondeo al más cercano).
pub fn quantize(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}
