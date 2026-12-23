//! Primitivas del códec de F8-P4.1: escritor y lector little-endian, varints con tope y
//! FNV-1a de 64 bits.
//!
//! Todo es local a propósito (D-10: sin dependencias). Los varints son LEB128 sin signo; los
//! enteros con signo van en zigzag. El lector **siempre** acota: un varint de más de 10 bytes
//! o por encima del tope del campo es [`SaveError::Varint`], nunca un valor recortado ni un
//! desplazamiento que desborde.

use super::SaveError;

/// Bytes máximos de un varint de 64 bits (LEB128: 10 grupos de 7 bits).
const MAX_VARINT_BYTES: usize = 10;

/// FNV-1a de 64 bits, escrito a mano: es el hash de contenido del registro (F8-P4.1).
pub(super) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xCBF2_9CE4_8422_2325u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    hash
}

/// Escritor: solo añade bytes, nunca falla.
#[derive(Default)]
pub(super) struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn raw(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    pub(super) fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    pub(super) fn u16(&mut self, value: u16) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub(super) fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub(super) fn i32(&mut self, value: i32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    /// 24 bits little-endian (la caja de una pieza cabe en 18).
    pub(super) fn u24(&mut self, value: u32) {
        assert!(value < 1 << 24, "u24 fuera de rango");
        self.bytes.extend_from_slice(&value.to_le_bytes()[..3]);
    }

    /// Varint sin signo (LEB128). Siempre cabe en 10 bytes: no puede fallar.
    pub(super) fn uvarint(&mut self, mut value: u64) {
        loop {
            let byte = (value & 0x7F) as u8;
            value >>= 7;
            if value == 0 {
                self.bytes.push(byte);
                return;
            }
            self.bytes.push(byte | 0x80);
        }
    }

    /// Varint con signo (zigzag): los rangos verticales negativos gastan 1-2 bytes.
    pub(super) fn ivarint(&mut self, value: i32) {
        let zigzag = ((value << 1) ^ (value >> 31)) as u32;
        self.uvarint(u64::from(zigzag));
    }

    pub(super) fn len(&self) -> usize {
        self.bytes.len()
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(super) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// Lector acotado: ningún acceso puede salirse del búfer ni desbordar un entero.
pub(super) struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], SaveError> {
        let end = self.at.checked_add(len).ok_or(SaveError::Truncated {
            at: self.at,
            needed: len,
        })?;
        let slice = self.bytes.get(self.at..end).ok_or(SaveError::Truncated {
            at: self.at,
            needed: len,
        })?;
        self.at = end;
        Ok(slice)
    }

    pub(super) fn u8(&mut self) -> Result<u8, SaveError> {
        Ok(self.take(1)?[0])
    }

    pub(super) fn u16(&mut self) -> Result<u16, SaveError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    pub(super) fn u32(&mut self) -> Result<u32, SaveError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub(super) fn i32(&mut self) -> Result<i32, SaveError> {
        let bytes = self.take(4)?;
        Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub(super) fn u24(&mut self) -> Result<u32, SaveError> {
        let bytes = self.take(3)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0]))
    }

    /// Varint sin signo con tope: rechaza varints no canónicos (más de 10 bytes) y valores
    /// por encima de `max`, que es el tope del campo que lo lee.
    pub(super) fn uvarint(&mut self, max: u64) -> Result<u64, SaveError> {
        let start = self.at;
        let mut value = 0u64;
        for index in 0..MAX_VARINT_BYTES {
            let byte = self.u8()?;
            let payload = u64::from(byte & 0x7F);
            if index == MAX_VARINT_BYTES - 1 && payload > 1 {
                return Err(SaveError::Varint { at: start });
            }
            value |= payload << (index * 7);
            if byte & 0x80 == 0 {
                // Un grupo final a cero con más bytes delante es LEB128 sobrelongado: no es
                // canónico y rompería que codificar(decodificar(b)) == b.
                if index > 0 && payload == 0 {
                    return Err(SaveError::Varint { at: start });
                }
                if value > max {
                    return Err(SaveError::Varint { at: start });
                }
                return Ok(value);
            }
        }
        Err(SaveError::Varint { at: start })
    }

    /// Varint con signo (zigzag) acotado a `i32`.
    pub(super) fn ivarint(&mut self) -> Result<i32, SaveError> {
        let zigzag = self.uvarint(u64::from(u32::MAX))? as u32;
        Ok(((zigzag >> 1) as i32) ^ -((zigzag & 1) as i32))
    }

    pub(super) fn remaining(&self) -> usize {
        self.bytes.len() - self.at
    }

    /// El registro termina aquí: si sobran bytes, el llamante se equivocó de longitud.
    pub(super) fn expect_end(&self) -> Result<(), SaveError> {
        if self.remaining() == 0 {
            Ok(())
        } else {
            Err(SaveError::Trailing(self.remaining()))
        }
    }
}
