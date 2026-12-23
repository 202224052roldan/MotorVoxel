//! Clave de celda compartida por el frente del agua y los updates de bloque.

const BIAS: i64 = 1 << 20;
const MASK: u64 = (1 << 21) - 1;

/// Clave ordenable (y, z, x), con 21 bits por eje.
#[inline]
pub(crate) fn pack(x: i32, y: i32, z: i32) -> u64 {
    ((y as i64 + BIAS) as u64) << 42 | ((z as i64 + BIAS) as u64) << 21 | (x as i64 + BIAS) as u64
}

#[inline]
pub(crate) fn checked_pack([x, y, z]: [i32; 3]) -> Option<u64> {
    let range = -(BIAS as i32)..BIAS as i32;
    if range.contains(&x) && range.contains(&y) && range.contains(&z) {
        Some(pack(x, y, z))
    } else {
        None
    }
}

#[inline]
pub(crate) fn unpack(key: u64) -> (i32, i32, i32) {
    let x = (key & MASK) as i64 - BIAS;
    let z = ((key >> 21) & MASK) as i64 - BIAS;
    let y = ((key >> 42) & MASK) as i64 - BIAS;
    (x as i32, y as i32, z as i32)
}
