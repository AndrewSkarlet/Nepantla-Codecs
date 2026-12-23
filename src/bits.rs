// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::error::{Error, Result};

/// Reads bits, the most significant first
#[derive(Clone)]
pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    /// Position in bits
    pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn left(&self) -> usize {
        self.data.len() * 8 - self.pos
    }

    /// `n` bits, 32 at most
    pub fn read(&mut self, n: u32) -> Result<u32> {
        debug_assert!(n <= 32);
        if n as usize > self.left() {
            return Err(Error::Truncated);
        }
        if n == 0 {
            return Ok(0);
        }
        let first = self.pos / 8;
        let mut word = [0u8; 8];
        let bytes = &self.data[first..self.data.len().min(first + 8)];
        word[..bytes.len()].copy_from_slice(bytes);
        let value = u64::from_be_bytes(word) << (self.pos % 8) >> (64 - n);
        self.pos += n as usize;
        Ok(value as u32)
    }

    pub fn flag(&mut self) -> Result<bool> {
        Ok(self.read(1)? != 0)
    }

    /// `n` bits as a two's complement number
    pub fn signed(&mut self, n: u32) -> Result<i32> {
        let value = self.read(n)?;
        Ok(if n == 0 { 0 } else { (value << (32 - n)) as i32 >> (32 - n) })
    }

    pub fn skip(&mut self, n: usize) -> Result<()> {
        if n > self.left() {
            return Err(Error::Truncated);
        }
        self.pos += n;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_across_bytes() {
        let mut b = BitReader::new(&[0b1010_0101, 0xff, 0x00, 0x12, 0x34, 0x56, 0x78, 0x9a]);
        assert_eq!(b.read(3), Ok(0b101));
        assert_eq!(b.signed(3), Ok(1));
        assert_eq!(b.signed(3), Ok(3));
        assert_eq!(b.signed(1), Ok(-1));
        b.skip(14).unwrap();
        assert_eq!(b.read(32), Ok(0x1234_5678));
        assert_eq!(b.left(), 8);
        assert_eq!(b.read(9), Err(Error::Truncated));
        assert_eq!(b.read(8), Ok(0x9a), "a read that fails does not move");
        assert_eq!((b.read(0), b.read(1)), (Ok(0), Err(Error::Truncated)));
    }
}
