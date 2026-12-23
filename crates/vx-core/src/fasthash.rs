//! Hasher entero y rápido para mapas indexados por coordenada.
//!
//! El `HashMap` de `std` usa SipHash, pensado para resistir colisiones provocadas por un
//! atacante. Aquí las claves son coordenadas de sección, de columna o de celda que genera el
//! propio motor, y esos mapas se consultan miles de veces por frame y por tick: lo que importa
//! es que la búsqueda cueste una multiplicación por palabra y no una ronda de SipHash.
//!
//! Dos garantías:
//!
//! * **Sin estado aleatorio.** El hasher no lleva semilla, así que el mismo conjunto de claves
//!   insertadas en el mismo orden produce la misma tabla en todas las corridas y máquinas.
//!   Aun así, **el orden de iteración de un mapa hash no es parte de ningún contrato**: quien
//!   recorra uno de estos mapas tiene que ordenar antes de decidir nada (AGENTS §9).
//! * **Sin `unsafe` ni dependencias.** Es la mezcla multiplicativa de FxHash con un giro final
//!   para repartir la entropía también por los bits bajos, que son los que usa la tabla para
//!   elegir cubeta.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

/// Constante multiplicativa de FxHash (64 bits).
const SEED: u64 = 0x517c_c1b7_2722_0a95;

/// Hasher de coordenadas: una rotación, un XOR y una multiplicación por palabra.
#[derive(Clone, Copy, Debug, Default)]
pub struct CoordHasher {
    state: u64,
}

impl CoordHasher {
    #[inline(always)]
    fn add(&mut self, word: u64) {
        self.state = (self.state.rotate_left(5) ^ word).wrapping_mul(SEED);
    }
}

impl Hasher for CoordHasher {
    #[inline]
    fn finish(&self) -> u64 {
        // La multiplicación deja la mejor mezcla en los bits altos; la tabla usa los bajos
        // para la cubeta y los altos para la etiqueta. El giro reparte ambos.
        self.state.rotate_left(26)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        // `[i32; N]` llega aquí como un solo corte de `4 · N` bytes: se consume de ocho en ocho.
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let mut word = [0u8; 8];
            word.copy_from_slice(chunk);
            self.add(u64::from_le_bytes(word));
        }
        let rest = chunks.remainder();
        if !rest.is_empty() {
            let mut word = [0u8; 8];
            word[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(word));
        }
    }

    #[inline]
    fn write_u8(&mut self, value: u8) {
        self.add(u64::from(value));
    }

    #[inline]
    fn write_u16(&mut self, value: u16) {
        self.add(u64::from(value));
    }

    #[inline]
    fn write_u32(&mut self, value: u32) {
        self.add(u64::from(value));
    }

    #[inline]
    fn write_u64(&mut self, value: u64) {
        self.add(value);
    }

    #[inline]
    fn write_usize(&mut self, value: usize) {
        self.add(value as u64);
    }

    #[inline]
    fn write_i32(&mut self, value: i32) {
        self.add(u64::from(value as u32));
    }

    #[inline]
    fn write_i64(&mut self, value: i64) {
        self.add(value as u64);
    }
}

/// Constructor de [`CoordHasher`] (sin semilla).
pub type CoordBuildHasher = BuildHasherDefault<CoordHasher>;

/// `HashMap` con [`CoordHasher`]. Se crea con `FastMap::default()`.
pub type FastMap<K, V> = HashMap<K, V, CoordBuildHasher>;

/// `HashSet` con [`CoordHasher`]. Se crea con `FastSet::default()`.
pub type FastSet<K> = HashSet<K, CoordBuildHasher>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::{BuildHasher, Hash};

    fn hash_of<T: Hash>(value: &T) -> u64 {
        CoordBuildHasher::default().hash_one(value)
    }

    #[test]
    fn el_hash_no_depende_de_la_corrida() {
        // Sin semilla aleatoria: dos constructores dan el mismo valor.
        assert_eq!(hash_of(&[3i32, -7, 12]), hash_of(&[3i32, -7, 12]));
        assert_ne!(hash_of(&[3i32, -7, 12]), hash_of(&[3i32, -7, 13]));
    }

    #[test]
    fn las_coordenadas_vecinas_no_chocan_en_los_bits_bajos() {
        // Un disco de columnas con sus 33 secciones: las cubetas de una tabla de 2^14 se
        // reparten sin amontonarse (la peor no pasa de unas pocas claves).
        let mut buckets = vec![0u32; 1 << 14];
        let mut keys = 0u32;
        for x in -12..=12i32 {
            for z in -12..=12i32 {
                for y in -8..=24i32 {
                    let index = (hash_of(&[x, y, z]) & ((1 << 14) - 1)) as usize;
                    buckets[index] += 1;
                    keys += 1;
                }
            }
        }
        let worst = buckets.iter().copied().max().unwrap_or(0);
        assert!(keys > 20_000);
        assert!(worst <= 12, "cubeta más cargada: {worst}");
    }

    #[test]
    fn el_mapa_guarda_y_recupera_coordenadas_negativas() {
        let mut map: FastMap<[i32; 3], u32> = FastMap::default();
        let mut expected = 0u32;
        for x in -40..40i32 {
            for z in -40..40i32 {
                map.insert([x, x ^ z, z], expected);
                expected += 1;
            }
        }
        assert_eq!(map.len(), 6_400);
        assert_eq!(map.get(&[-40, 0, -40]), Some(&0));
        assert_eq!(map.get(&[39, 0, 39]), Some(&6_399));
        assert!(!map.contains_key(&[40, 0, 40]));
        let set: FastSet<[i32; 2]> = map.keys().map(|key| [key[0], key[2]]).collect();
        assert_eq!(set.len(), 6_400);
    }
}
