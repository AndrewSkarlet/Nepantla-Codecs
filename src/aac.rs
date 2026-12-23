// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Whether AAC is in fact HE-AAC, without decoding it.
//!
//! Many files say that they are AAC-LC, and have inside each frame the data for the high frequencies (SBR) and for the
//! stereo (PS). A decoder that does not know about it plays them with half of the sample rate, and without any warning.
//!
//! The data is in a *fill element*, which goes at the end of the frame (ISO/IEC 14496-3, clause 4.4.2.7). To get to it from
//! the start all the frame has to be decoded, so this goes from the end to the start.

/// How sure [`Sbr`] has to be: one frame of AAC-LC in 70 looks by chance as if it had SBR
const FEWEST: u32 = 3;

/// Looks for SBR in the first frames of a stream
///
/// ```
/// let mut sbr = nepantla_codecs::aac::Sbr::new();
/// # let frames: [&[u8]; 0] = [];
/// for frame in frames.iter().take(8) {
///     sbr.look(frame);
/// }
/// if sbr.found() {
///     println!("it is HE-AAC");
/// }
/// ```
#[derive(Clone, Copy, Debug, Default)]
pub struct Sbr {
    frames: u32,
    with_it: u32,
}

impl Sbr {
    /// Nothing has been looked at yet
    pub fn new() -> Self {
        Self::default()
    }

    /// Looks at a frame (`raw_data_block`), without the header of ADTS
    pub fn look(&mut self, frame: &[u8]) {
        self.frames += 1;
        self.with_it += ends_with_sbr(frame) as u32;
    }

    /// Whether almost all of them have it. With fewer than three frames, all of them
    pub fn found(&self) -> bool {
        self.with_it > 0
            && if self.frames < FEWEST { self.with_it == self.frames } else { self.with_it * 4 >= self.frames * 3 }
    }
}

fn ends_with_sbr(frame: &[u8]) -> bool {
    let bits = |from: usize, count: usize| {
        (from..from + count).fold(0usize, |all, i| all << 1 | (frame[i / 8] >> (7 - i % 8)) as usize & 1)
    };
    // The last element is the end, 0b111, and after it there are only zeros up to a whole byte
    let Some(last) = frame.iter().rposition(|b| *b != 0) else { return false };
    let end = last * 8 + 8 - frame[last].trailing_zeros() as usize;
    if end < 3 || bits(end - 3, 3) != 7 {
        return false;
    }
    sbr_before(end - 3, 3, &bits)
}

/// Whether the element that ends in that bit can be SBR. If it can only have filling, there can be another one before
fn sbr_before(end: usize, deeper: u32, bits: &impl Fn(usize, usize) -> usize) -> bool {
    (1..=269).any(|size| {
        // Its type (6) and how many bytes it has: from 15 on, with 8 bits more
        let header = if size < 15 { 7 } else { 15 };
        let Some(start) = end.checked_sub(header + 8 * size) else { return false };
        let same_size = || match size {
            ..15 => bits(start + 3, 4) == size,
            _ => bits(start + 3, 4) == 15 && bits(start + 7, 8) == size - 14,
        };
        bits(start, 3) == 6
            && same_size()
            && match bits(start + header, 4) {
                // SBR, without and with a check sum
                13 | 14 => true,
                // Filling
                0 | 1 => deeper > 0 && sbr_before(start, deeper - 1, bits),
                _ => false,
            }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::BitWriter;

    /// Something that is not SBR, and then the fill elements: their types and their sizes
    fn frame(random: &mut u32, elements: &[(u32, usize)]) -> Vec<u8> {
        let mut w = BitWriter::default();
        let mut next = || {
            *random ^= *random << 13;
            *random ^= *random >> 17;
            *random ^= *random << 5;
            *random
        };
        for _ in 0..40 + next() % 60 {
            w.put(next() & 0x1fff, 13);
        }
        for (kind, size) in elements {
            w.put(6, 3);
            if *size < 15 {
                w.put(*size as u32, 4);
            } else {
                w.put(15, 4);
                w.put(*size as u32 - 14, 8);
            }
            w.put(*kind, 4);
            w.put(if *kind < 2 { 0 } else { next() & 15 }, 4);
            (1..*size).for_each(|_| w.put(if *kind < 2 { 0xa5 } else { next() & 255 }, 8));
        }
        w.put(7, 3);
        w.align();
        w.data
    }

    #[test]
    fn it_finds_sbr_whatever_its_size_and_not_where_there_is_none() {
        let mut random = 0x1234_5678;
        for elements in [&[(13, 1)][..], &[(13, 14)], &[(14, 15)], &[(13, 60), (0, 7)], &[(13, 269), (1, 20), (0, 1)]] {
            for _ in 0..50 {
                assert!(ends_with_sbr(&frame(&mut random, elements)), "{elements:?}");
            }
        }
        for elements in [&[][..], &[(0, 12)], &[(1, 200)], &[(11, 5)]] {
            let mut seem = 0;
            for _ in 0..200 {
                let mut sbr = Sbr::new();
                (0..8).for_each(|_| sbr.look(&frame(&mut random, elements)));
                seem += sbr.with_it;
                assert!(!sbr.found(), "{elements:?}");
            }
            assert!(seem < 80, "{seem} of 1600");
        }
        assert!(![&[][..], &[0; 20], &[0xff; 3], &[7]].iter().any(|f| ends_with_sbr(f)));
    }
}
