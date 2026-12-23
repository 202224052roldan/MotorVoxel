//! Ruido determinista y periódico para las recetas de texturas (F4 · paso P2).
//!
//! Todo aquí es aritmética de punto flotante IEEE (+ - * /, sqrt y floor): sin
//! dependencias de la libm, sin 'sin/cos' de la plataforma y sin 'mul_add'.
//! Eso hace que el resultado sea reproducible bit a bit entre ejecuciones, hilos y
//! compiladores sin 'fast-math'.
//!
//! **Periodicidad.** El dominio de un tile es [0,1) x [0,1). Un período entero positivo
//! 'p' significa que la función se repite al desplazar una unidad completa de tile:
//! 'value_tiled(u + 1, v, ...) == value_tiled(u, v, ...)'. Lo que NO se garantiza es que
//! el primer y el último texel de la imagen coincidan: son vecinos en el muestreo, no el
//! mismo punto.

/// Mezclador de 64 bits (splitmix64, spec §4.2).
#[inline]
pub const fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Hash de una celda entera a [0,1) con 24 bits de resolución (spec §4.2).
///
/// Los paréntesis son explícitos a propósito: primero se empaquetan las dos coordenadas
/// como enteros sin signo (32 bits cada una) y después se mezcla la semilla.
#[inline]
pub fn h01(i: i32, j: i32, seed: u64) -> f32 {
    let packed = ((i as u32 as u64) | ((j as u32 as u64) << 32)) ^ seed;
    (splitmix64(packed) >> 40) as f32 * (1.0 / 16_777_216.0)
}

/// Envuelve un índice de celda en '0..period' conservando el signo matemático.
#[inline]
pub fn wrap(i: i32, period: i32) -> i32 {
    debug_assert!(period > 0);
    i.rem_euclid(period)
}

/// Parte fraccionaria determinista.
#[inline]
pub fn fract(x: f32) -> f32 {
    x - x.floor()
}

/// Interpolación suave de Hermite.
#[inline]
pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Value noise periódico con un período entero por eje (1..=32).
///
/// La celda se envuelve en cada eje por separado, así que el patrón tilea aunque el
/// período sea distinto en 'u' y en 'v' (p. ej. vetas verticales de la madera con 4 y 1).
pub fn value_tiled(u: f32, v: f32, period_u: i32, period_v: i32, seed: u64) -> f32 {
    debug_assert!(period_u > 0 && period_u <= 32, "período u fuera de 1..=32");
    debug_assert!(period_v > 0 && period_v <= 32, "período v fuera de 1..=32");
    let x = u * period_u as f32;
    let y = v * period_v as f32;
    let (i, j) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = (x - i as f32, y - j as f32);
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);

    let a = h01(wrap(i, period_u), wrap(j, period_v), seed);
    let b = h01(wrap(i + 1, period_u), wrap(j, period_v), seed);
    let c = h01(wrap(i, period_u), wrap(j + 1, period_v), seed);
    let d = h01(wrap(i + 1, period_u), wrap(j + 1, period_v), seed);

    let ab = a + (b - a) * sx;
    let cd = c + (d - c) * sx;
    ab + (cd - ab) * sy
}

/// fBm periódico: suma de 'octaves' octavas de value noise, con el período duplicado
/// en cada octava (hasta 32) y amplitud halvada.
pub fn fbm_tiled(u: f32, v: f32, period_u: i32, period_v: i32, octaves: u32, seed: u64) -> f32 {
    debug_assert!(octaves > 0);
    let mut amplitude = 1.0f32;
    let mut total = 0.0f32;
    let mut norm = 0.0f32;
    let mut pu = period_u;
    let mut pv = period_v;
    let mut octave = 0u32;
    while octave < octaves {
        let octave_seed = seed ^ (0x9E37 + octave as u64 * 0x1000);
        total += amplitude * value_tiled(u, v, pu, pv, octave_seed);
        norm += amplitude;
        amplitude *= 0.5;
        pu = (pu * 2).min(32);
        pv = (pv * 2).min(32);
        octave += 1;
    }
    total / norm
}

/// Worley F1 periódico.
///
/// Cada celda tiene un punto de característica pseudoaleatorio. Al evaluar los 9 vecinos
/// se **envuelve la identidad** de la celda (para que el patrón tilee) pero se conserva la
/// **posición espacial** del vecino (desplazamiento -1, 0, +1): si se envolviera también la
/// posición, el tile tendría una costura en cada borde.
///
/// Devuelve la distancia al punto de característica más cercano, en unidades de celda
/// (0 = justo encima de un punto) y saturada a 1.
pub fn worley_tiled(u: f32, v: f32, period_u: i32, period_v: i32, seed: u64) -> f32 {
    debug_assert!(period_u > 0 && period_u <= 32, "período u fuera de 1..=32");
    debug_assert!(period_v > 0 && period_v <= 32, "período v fuera de 1..=32");
    let x = u * period_u as f32;
    let y = v * period_v as f32;
    let (ci, cj) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = (x - ci as f32, y - cj as f32);
    let mut best = f32::MAX;
    let mut dj = -1i32;
    while dj <= 1 {
        let mut di = -1i32;
        while di <= 1 {
            let (ni, nj) = (ci + di, cj + dj);
            let (wi, wj) = (wrap(ni, period_u), wrap(nj, period_v));
            let hx = h01(wi, wj, seed);
            let hy = h01(wi, wj, seed ^ 0x5BD1_E995);
            let dx = (di as f32 + hx) - fx;
            let dy = (dj as f32 + hy) - fy;
            let distance = (dx * dx + dy * dy).sqrt();
            if distance < best {
                best = distance;
            }
            di += 1;
        }
        dj += 1;
    }
    best.min(1.0)
}

const PI: f32 = core::f32::consts::PI;
const TAU: f32 = core::f32::consts::TAU;

/// Seno de 't' vueltas: 'sin(2 * PI * t)', sin llamar a la libm.
///
/// Se reduce el ángulo a [-PI/2, PI/2] por simetría y se evalúa el polinomio de Taylor de
/// séptimo orden con multiplicaciones y sumas. Error máximo ~2e-4 en el intervalo, muy por
/// debajo de lo que se aprecia en una paleta de 6 colores. Determinista por construcción:
/// no hay tabla de la plataforma ni instrucción trigonométrica.
pub fn sin_turns(t: f32) -> f32 {
    let r = fract(t);
    let x = if r < 0.25 {
        TAU * r
    } else if r <= 0.75 {
        PI * (1.0 - 2.0 * r)
    } else {
        TAU * (r - 1.0)
    };
    let x2 = x * x;
    x * (1.0 + x2 * (-1.0 / 6.0 + x2 * (1.0 / 120.0 + x2 * (-1.0 / 5040.0))))
}
