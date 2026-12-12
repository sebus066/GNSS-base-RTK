//! Lecture et écriture de champs binaires des charges utiles RTCM 3 (bit de poids fort d'abord).

use anyhow::{bail, Result};

/// Lecteur séquentiel de bits sur une charge utile RTCM.
pub struct BitReader<'a> {
    data: &'a [u8],
    /// Position courante, en bits depuis le début de la charge utile.
    pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn check(&self, n: u32) -> Result<()> {
        if self.pos + n as usize > self.data.len() * 8 {
            bail!("charge utile RTCM tronquée");
        }
        Ok(())
    }

    /// Lit `n` bits non signés (0 à 64).
    pub fn u(&mut self, n: u32) -> Result<u64> {
        self.check(n)?;
        let mut value = 0u64;
        for _ in 0..n {
            let bit = (self.data[self.pos / 8] >> (7 - self.pos % 8)) & 1;
            value = (value << 1) | u64::from(bit);
            self.pos += 1;
        }
        Ok(value)
    }

    /// Lit `n` bits en complément à deux (1 à 64).
    pub fn i(&mut self, n: u32) -> Result<i64> {
        let raw = self.u(n)?;
        if n == 0 || n >= 64 {
            return Ok(raw as i64);
        }
        let sign = 1u64 << (n - 1);
        Ok(if raw & sign != 0 {
            raw as i64 - (1i64 << n)
        } else {
            raw as i64
        })
    }

    /// Lit un champ à signe et module : un bit de signe, puis `n - 1` bits de module (GLONASS).
    pub fn sign_magnitude(&mut self, n: u32) -> Result<i64> {
        let negative = self.bit()?;
        let magnitude = self.u(n - 1)? as i64;
        Ok(if negative { -magnitude } else { magnitude })
    }

    pub fn bit(&mut self) -> Result<bool> {
        Ok(self.u(1)? == 1)
    }

    /// Saute `n` bits (champs réservés).
    pub fn skip(&mut self, n: u32) -> Result<()> {
        self.check(n)?;
        self.pos += n as usize;
        Ok(())
    }
}

/// Écriture de champs binaires, pour construire des trames de test.
#[cfg(test)]
pub(crate) struct BitWriter {
    bytes: Vec<u8>,
    pos: usize,
}

#[cfg(test)]
impl BitWriter {
    pub(crate) fn new() -> Self {
        Self {
            bytes: Vec::new(),
            pos: 0,
        }
    }

    /// Écrit les `n` bits de poids faible de `value`.
    pub(crate) fn put(&mut self, value: u64, n: u32) {
        for k in (0..n).rev() {
            if self.pos.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if (value >> k) & 1 == 1 {
                let last = self.bytes.len() - 1;
                self.bytes[last] |= 0x80 >> (self.pos % 8);
            }
            self.pos += 1;
        }
    }

    /// Écrit `value` en complément à deux sur `n` bits.
    pub(crate) fn put_i(&mut self, value: i64, n: u32) {
        let mask = if n >= 64 { u64::MAX } else { (1u64 << n) - 1 };
        self.put(value as u64 & mask, n);
    }

    /// Écrit `value` à signe et module sur `n` bits.
    pub(crate) fn put_sign_magnitude(&mut self, value: i64, n: u32) {
        self.put(u64::from(value < 0), 1);
        self.put(value.unsigned_abs(), n - 1);
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_fields_across_byte_boundaries() {
        let mut w = BitWriter::new();
        w.put(0xABC, 12);
        w.put_i(-5, 7);
        w.put(3, 2);
        let bytes = w.into_bytes();
        let mut r = BitReader::new(&bytes);
        assert_eq!(r.u(12).unwrap(), 0xABC);
        assert_eq!(r.i(7).unwrap(), -5);
        assert_eq!(r.u(2).unwrap(), 3);
    }

    #[test]
    fn sign_magnitude_and_truncation() {
        let mut w = BitWriter::new();
        w.put_sign_magnitude(-1234, 24);
        let bytes = w.into_bytes();
        let mut r = BitReader::new(&bytes);
        assert_eq!(r.sign_magnitude(24).unwrap(), -1234);
        assert!(r.u(16).is_err(), "lecture au-delà de la fin refusée");
    }
}
