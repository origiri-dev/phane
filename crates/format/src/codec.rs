//! Little-endian primitives: a growable writer and a bounds-checked reader.
//!
//! Every read checks the remaining length first, so a truncated or hostile
//! file yields [`FormatError::Truncated`] instead of a panic.

use crate::FormatError;

#[derive(Debug, Default)]
pub struct Writer {
    pub bytes: Vec<u8>,
}

impl Writer {
    pub fn var_uint(&mut self, mut value: u64) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                self.bytes.push(byte);
                return;
            }
            self.bytes.push(byte | 0x80);
        }
    }

    pub fn var_int(&mut self, value: i64) {
        self.var_uint(((value << 1) ^ (value >> 63)) as u64);
    }

    pub fn f32(&mut self, value: f32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub fn string(&mut self, value: &str) {
        self.var_uint(value.len() as u64);
        self.bytes.extend_from_slice(value.as_bytes());
    }

    pub fn raw(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// Pads with zeros to a multiple of `align`.
    pub fn align(&mut self, align: usize) {
        while !self.bytes.len().is_multiple_of(align) {
            self.bytes.push(0);
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn take(&mut self, len: usize) -> Result<&'a [u8], FormatError> {
        let end = self.pos.checked_add(len).ok_or(FormatError::Truncated)?;
        let bytes = self.data.get(self.pos..end).ok_or(FormatError::Truncated)?;
        self.pos = end;
        Ok(bytes)
    }

    pub fn var_uint(&mut self) -> Result<u64, FormatError> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.take(1)?[0];
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(FormatError::Malformed("varuint longer than 64 bits"))
    }

    pub fn var_u32(&mut self) -> Result<u32, FormatError> {
        u32::try_from(self.var_uint()?).map_err(|_| FormatError::Malformed("value exceeds 32 bits"))
    }

    pub fn var_int(&mut self) -> Result<i64, FormatError> {
        let v = self.var_uint()?;
        Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
    }

    pub fn f32(&mut self) -> Result<f32, FormatError> {
        Ok(f32::from_le_bytes(
            self.take(4)?.try_into().expect("4 bytes"),
        ))
    }

    pub fn u32(&mut self) -> Result<u32, FormatError> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().expect("4 bytes"),
        ))
    }

    pub fn u64(&mut self) -> Result<u64, FormatError> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().expect("8 bytes"),
        ))
    }

    pub fn string(&mut self) -> Result<String, FormatError> {
        let len = usize::try_from(self.var_uint()?).map_err(|_| FormatError::Truncated)?;
        String::from_utf8(self.take(len)?.to_vec())
            .map_err(|_| FormatError::Malformed("string is not UTF-8"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn var_numbers_round_trip() {
        let mut w = Writer::default();
        for v in [0u64, 1, 127, 128, 300, u64::from(u32::MAX), u64::MAX] {
            w.var_uint(v);
        }
        for v in [0i64, -1, 1, -64, 63, i64::MIN, i64::MAX] {
            w.var_int(v);
        }
        let mut r = Reader::new(&w.bytes);
        for v in [0u64, 1, 127, 128, 300, u64::from(u32::MAX), u64::MAX] {
            assert_eq!(r.var_uint().unwrap(), v);
        }
        for v in [0i64, -1, 1, -64, 63, i64::MIN, i64::MAX] {
            assert_eq!(r.var_int().unwrap(), v);
        }
        assert!(r.is_empty());
    }

    #[test]
    fn truncated_reads_fail() {
        assert_eq!(Reader::new(&[0x80]).var_uint(), Err(FormatError::Truncated));
        assert_eq!(Reader::new(&[1, 2]).f32(), Err(FormatError::Truncated));
        assert_eq!(
            Reader::new(&[5, b'a']).string(),
            Err(FormatError::Truncated)
        );
    }
}
