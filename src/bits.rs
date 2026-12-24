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

    /// The next 16 bits without moving, with zeros after the end
    pub fn peek16(&self) -> u16 {
        let first = self.pos / 8;
        let byte = |i: usize| *self.data.get(first + i).unwrap_or(&0) as u32;
        ((byte(0) << 16 | byte(1) << 8 | byte(2)) >> (8 - self.pos % 8)) as u16
    }

    pub fn flag(&mut self) -> Result<bool> {
        Ok(self.read(1)? != 0)
    }

    /// `n` bits as a two's complement number
    pub fn signed(&mut self, n: u32) -> Result<i32> {
        let value = self.read(n)?;
        Ok(if n == 0 { 0 } else { (value << (32 - n)) as i32 >> (32 - n) })
    }

    /// How many zeros there are before the next one, which is read too
    pub fn zeros(&mut self) -> Result<u32> {
        let mut count = 0;
        loop {
            let left = self.left().min(32) as u32;
            let next = self.clone().read(left)?;
            if left == 0 {
                return Err(Error::Truncated);
            }
            let zeros = (next << (32 - left)).leading_zeros().min(left);
            self.pos += zeros as usize;
            count += zeros;
            if zeros < left {
                self.pos += 1;
                return Ok(count);
            }
        }
    }

    pub fn skip(&mut self, n: usize) -> Result<()> {
        if n > self.left() {
            return Err(Error::Truncated);
        }
        self.pos += n;
        Ok(())
    }
}

/// The opposite, to make files for the tests
#[cfg(test)]
#[derive(Default)]
pub(crate) struct BitWriter {
    pub data: Vec<u8>,
    free: u32,
}

#[cfg(test)]
impl BitWriter {
    pub fn put(&mut self, value: u32, n: u32) {
        assert!(n == 32 || value >> n == 0, "{value} does not fit in {n} bits");
        for i in (0..n).rev() {
            if self.free == 0 {
                self.data.push(0);
                self.free = 8;
            }
            self.free -= 1;
            *self.data.last_mut().unwrap() |= ((value >> i & 1) as u8) << self.free;
        }
    }

    pub fn put_signed(&mut self, value: i32, n: u32) {
        assert!(value >> (n - 1) == 0 || value >> (n - 1) == -1);
        self.put(value as u32 & (u32::MAX >> (32 - n)), n);
    }

    pub fn align(&mut self) {
        self.free = 0;
    }

    pub fn bits(&self) -> usize {
        self.data.len() * 8 - self.free as usize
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
        assert_eq!((b.left(), b.peek16()), (8, 0x9a00));
        assert_eq!(b.read(9), Err(Error::Truncated));
        assert_eq!(b.read(8), Ok(0x9a), "a read that fails does not move");
        let mut b = BitReader::new(&[0x28, 0, 0, 0, 0, 0x80, 0]);
        assert_eq!((b.zeros(), b.zeros(), b.zeros()), (Ok(2), Ok(1), Ok(35)));
        assert_eq!(b.zeros(), Err(Error::Truncated));
        let mut b = BitReader::new(&[]);
        assert_eq!((b.read(0), b.read(1)), (Ok(0), Err(Error::Truncated)));
    }
}
