// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::io::{ErrorKind, Read, Seek, SeekFrom};

use crate::Result;

/// How much is read at a time
const STEP: usize = 32 * 1024;

/// A file, with the part that is being used in memory
pub(crate) struct Source<R> {
    reader: R,
    /// Where the reader is, if it is known
    at: Option<u64>,
    buffer: Vec<u8>,
    /// Where the buffer starts in the file
    start: u64,
}

impl<R: Read + Seek> Source<R> {
    pub fn new(reader: R) -> Self {
        Self { reader, at: None, buffer: Vec::new(), start: 0 }
    }

    #[allow(dead_code)] // Not every format needs it
    pub fn into_inner(self) -> R {
        self.reader
    }

    /// How many bytes the file has
    #[allow(dead_code)] // Not every format needs it
    pub fn length(&mut self) -> Result<u64> {
        self.at = None;
        Ok(self.reader.seek(SeekFrom::End(0))?)
    }

    /// The bytes from `from`, or fewer if the file ends before
    pub fn bytes(&mut self, from: u64, count: usize) -> Result<&[u8]> {
        let end = self.start + self.buffer.len() as u64;
        if from < self.start || from > end {
            self.buffer.clear();
            self.start = from;
        } else if from + count as u64 > end {
            self.buffer.drain(..(from - self.start) as usize);
            self.start = from;
        }
        let inside = (from - self.start) as usize;
        while self.buffer.len() < inside + count {
            let next = self.start + self.buffer.len() as u64;
            if self.at != Some(next) {
                self.at = None;
                self.reader.seek(SeekFrom::Start(next))?;
            }
            // It grows as the file has data, whatever the size that was asked for
            let had = self.buffer.len();
            self.buffer.resize(had + STEP, 0);
            let read = loop {
                match self.reader.read(&mut self.buffer[had..]) {
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    other => break other,
                }
            };
            self.buffer.truncate(had + *read.as_ref().unwrap_or(&0));
            let read = read?;
            self.at = Some(next + read as u64);
            if read == 0 {
                break;
            }
        }
        let to = self.buffer.len().min(inside + count);
        Ok(&self.buffer[inside.min(to)..to])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Gives a few bytes each time, and counts the jumps
    struct Slow(Cursor<Vec<u8>>, usize);

    impl Read for Slow {
        fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
            let count = to.len().min(1000);
            self.0.read(&mut to[..count])
        }
    }

    impl Seek for Slow {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.1 += 1;
            self.0.seek(to)
        }
    }

    #[test]
    fn it_gives_the_bytes_of_any_place() {
        let data: Vec<u8> = (0..200_000u32).map(|i| ((i * 7) ^ (i >> 8)) as u8).collect();
        let mut source = Source::new(Slow(Cursor::new(data.clone()), 0));
        for (from, count) in [(0, 10), (5, 3000), (2900, 40_000), (100, 50), (199_990, 100), (42_900, 5), (300_000, 4)]
        {
            let expected = &data[from.min(data.len())..(from + count).min(data.len())];
            assert_eq!(source.bytes(from as u64, count), Ok(expected), "{from}");
        }
        let jumps = source.reader.1;
        for i in 0..190 {
            assert_eq!(source.bytes(i * 1000, 1000).unwrap()[0], data[i as usize * 1000]);
        }
        assert_eq!(source.reader.1, jumps + 1, "one after another, there is nothing to jump");
    }
}
