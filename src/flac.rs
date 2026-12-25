// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! FLAC, frame by frame, with whole numbers. Of 4 to 32 bits, also when the channels are joined: the difference between two
//! channels of 32 bits needs 33, and a decoder that only has 32 for it gives noise as loud as it can be.
//!
//! Written from RFC 9639. It takes the frames that a container or a reader of FLAC files finds, and does not open files.
//!
//! ```no_run
//! use nepantla_codecs::flac::Decoder;
//!
//! # let (stream_info, frames): (Vec<u8>, Vec<Vec<u8>>) = Default::default();
//! let mut decoder = Decoder::new(&stream_info)?;
//! for frame in &frames {
//!     let channels = decoder.decode(frame)?;
//!     println!("{} samples in {} channels", channels[0].len(), channels.len());
//! }
//! # Ok::<(), nepantla_codecs::Error>(())
//! ```

use crate::bits::BitReader;
use crate::{Error, Result};

/// What the `STREAMINFO` block says (8.2), without what goes before its 34 bytes
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamInfo {
    /// Samples of each channel in the longest frame
    pub longest_frame: u32,
    /// Sample rate, in Hz
    pub sample_rate: u32,
    /// From 1 to 8
    pub channels: u32,
    /// Bits of each sample
    pub bits: u32,
    /// Samples of each channel, if it says it
    pub frames: Option<u64>,
    /// The MD5 of the samples, if it has it
    pub md5: Option<[u8; 16]>,
}

impl StreamInfo {
    /// Reads the block
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut bits = BitReader::new(data);
        bits.skip(16)?;
        let longest_frame = bits.read(16)?;
        bits.skip(48)?;
        let (sample_rate, channels, depth) = (bits.read(20)?, bits.read(3)? + 1, bits.read(5)? + 1);
        let frames = (bits.read(4)? as u64) << 32 | bits.read(32)? as u64;
        let md5: [u8; 16] = data.get(18..34).and_then(|b| b.try_into().ok()).ok_or(Error::Truncated)?;
        if depth < 4 || longest_frame < 16 {
            return Err(Error::Invalid("the information of a FLAC stream"));
        }
        Ok(Self {
            longest_frame,
            sample_rate,
            channels,
            bits: depth,
            frames: Some(frames).filter(|n| *n > 0),
            md5: Some(md5).filter(|md5| md5.iter().any(|b| *b != 0)),
        })
    }
}

/// How the channels of a frame are (9.1.3)
#[derive(Clone, Copy, PartialEq)]
enum Joined {
    No,
    /// Left and difference
    LeftSide,
    /// Difference and right
    SideRight,
    /// Average and difference
    MidSide,
}

/// Decodes frames, each one on its own
#[derive(Clone, Debug)]
pub struct Decoder {
    info: StreamInfo,
    /// With 64 bits, because the difference of two channels has one more than they have
    work: Vec<Vec<i64>>,
    output: Vec<Vec<i32>>,
}

impl Decoder {
    /// With the `STREAMINFO` block, without what goes before its 34 bytes
    pub fn new(stream_info: &[u8]) -> Result<Self> {
        Ok(Self { info: StreamInfo::parse(stream_info)?, work: Vec::new(), output: Vec::new() })
    }

    /// What the stream says of itself
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// The samples of a frame: one list for each channel
    pub fn decode(&mut self, frame: &[u8]) -> Result<&[Vec<i32>]> {
        let mut bits = BitReader::new(frame);
        // The sync code, and whether the frames can have different lengths, which does not matter here
        if bits.read(15)? != 0b111_1111_1111_1100 {
            return Err(Error::Invalid("no sync code in FLAC"));
        }
        bits.skip(1)?;
        let (length, rate, channels, depth) = (bits.read(4)?, bits.read(4)?, bits.read(4)?, bits.read(3)?);
        bits.skip(1)?;
        // The number of the frame, or of its sample: as many bytes as ones there are at the start (9.1.5)
        let first = bits.read(8)? as u8;
        bits.skip(8 * (first.leading_ones() as usize).saturating_sub(1))?;
        let length = match length {
            0 => return Err(Error::Invalid("the length of a FLAC frame")),
            1 => 192,
            2..=5 => 144 << length,
            6 => bits.read(8)? + 1,
            7 => bits.read(16)? + 1,
            _ => 1 << length,
        } as usize;
        match rate {
            12 => bits.skip(8)?,
            13 | 14 => bits.skip(16)?,
            15 => return Err(Error::Invalid("the sample rate of a FLAC frame")),
            _ => {}
        }
        let depth = match depth {
            0 => self.info.bits,
            3 => return Err(Error::Invalid("the bits of a FLAC frame")),
            depth => [8, 12, 0, 16, 20, 24, 32][depth as usize - 1],
        };
        let (channels, joined) = match channels {
            0..=7 => (channels as usize + 1, Joined::No),
            8 => (2, Joined::LeftSide),
            9 => (2, Joined::SideRight),
            10 => (2, Joined::MidSide),
            _ => return Err(Error::Invalid("the channels of a FLAC frame")),
        };
        if length > self.info.longest_frame as usize || channels != self.info.channels as usize {
            return Err(Error::Invalid("a FLAC frame that is not of this stream"));
        }
        let head = frame.len() - bits.left() / 8;
        if bits.read(8)? != sum(&frame[..head], 8, 0x07) {
            return Err(Error::Checksum);
        }

        self.work.resize(channels, Vec::new());
        for (i, samples) in self.work.iter_mut().enumerate() {
            let is_side = matches!((joined, i), (Joined::LeftSide | Joined::MidSide, 1) | (Joined::SideRight, 0));
            samples.clear();
            samples.resize(length, 0);
            subframe(&mut bits, depth + is_side as u32, samples)?;
        }
        // Up to a whole byte, and the sum of all that went before
        bits.skip(bits.left() % 8)?;
        let end = frame.len() - bits.left() / 8;
        if bits.read(16)? != sum(&frame[..end], 16, 0x8005) {
            return Err(Error::Checksum);
        }

        if let [first, second] = &mut self.work[..] {
            for (a, b) in first.iter_mut().zip(second) {
                (*a, *b) = match joined {
                    Joined::No => break,
                    Joined::LeftSide => (*a, *a - *b),
                    Joined::SideRight => (*a + *b, *b),
                    // The average lost its last bit, which is the one of the difference
                    Joined::MidSide => {
                        let twice = *a << 1 | *b & 1;
                        ((twice + *b) >> 1, (twice - *b) >> 1)
                    }
                };
            }
        }
        self.output.resize(channels, Vec::new());
        for (output, samples) in self.output.iter_mut().zip(&self.work) {
            output.clear();
            for x in samples {
                output.push(fits(*x, depth)? as i32);
            }
        }
        Ok(&self.output)
    }
}

/// A sample that does not fit in its bits is damaged. Without this, a wrong one would make the next ones larger and larger
fn fits(x: i64, bits: u32) -> Result<i64> {
    if x >> (bits - 1) == x >> 63 {
        Ok(x)
    } else {
        Err(Error::Invalid("a FLAC sample is too large"))
    }
}

fn signed(bits: &mut BitReader, n: u32) -> Result<i64> {
    // Up to 33
    let high = bits.signed(n.min(32))? as i64;
    Ok(if n > 32 { high << (n - 32) | bits.read(n - 32)? as i64 } else { high })
}

/// The samples of a channel (9.2)
fn subframe(bits: &mut BitReader, depth: u32, samples: &mut [i64]) -> Result<()> {
    if bits.flag()? {
        return Err(Error::Invalid("the start of a FLAC channel"));
    }
    let kind = bits.read(6)?;
    // Zeros at the end of all the samples, which are not written
    let wasted = if bits.flag()? { bits.zeros()? + 1 } else { 0 };
    let depth = depth.checked_sub(wasted).filter(|d| *d > 0).ok_or(Error::Invalid("the bits of a FLAC channel"))?;
    match kind {
        0 => samples.fill(signed(bits, depth)?),
        1 => {
            for x in samples.iter_mut() {
                *x = signed(bits, depth)?;
            }
        }
        8..=12 => {
            // As the others, with these numbers and without a shift (9.2.5)
            const FIXED: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
            let numbers = FIXED[kind as usize - 8];
            start(bits, depth, numbers.len(), samples)?;
            residual(bits, numbers.len(), samples)?;
            predict(numbers, 0, depth, samples)?;
        }
        32.. => {
            let order = kind as usize - 31;
            start(bits, depth, order, samples)?;
            let precision = bits.read(4)? + 1;
            let shift = bits.signed(5)?;
            if precision == 16 || shift < 0 {
                return Err(Error::Invalid("the prediction of a FLAC channel"));
            }
            let mut numbers = [0; 32];
            for x in &mut numbers[..order] {
                *x = bits.signed(precision)? as i64;
            }
            residual(bits, order, samples)?;
            predict(&numbers[..order], shift as u32, depth, samples)?;
        }
        _ => return Err(Error::Invalid("the kind of a FLAC channel")),
    }
    if wasted > 0 {
        samples.iter_mut().for_each(|x| *x <<= wasted);
    }
    Ok(())
}

/// The first samples, which can not be predicted
fn start(bits: &mut BitReader, depth: u32, order: usize, samples: &mut [i64]) -> Result<()> {
    if order > samples.len() {
        return Err(Error::Invalid("a FLAC frame is shorter than its prediction"));
    }
    for x in &mut samples[..order] {
        *x = signed(bits, depth)?;
    }
    Ok(())
}

/// What the prediction missed (9.2.7)
fn residual(bits: &mut BitReader, order: usize, samples: &mut [i64]) -> Result<()> {
    let wide = match bits.read(2)? {
        0 => 4,
        1 => 5,
        _ => return Err(Error::Invalid("the residual of a FLAC channel")),
    };
    let parts = 1usize << bits.read(4)?;
    let part = samples.len() / parts;
    if samples.len() % parts != 0 || part < order {
        return Err(Error::Invalid("the partitions of a FLAC channel"));
    }
    let mut from = order;
    for to in (1..=parts).map(|i| i * part) {
        let step = bits.read(wide)?;
        if step == (1 << wide) - 1 {
            // Without coding, with as many bits as it says
            let n = bits.read(5)?;
            for x in &mut samples[from..to] {
                *x = bits.signed(n)? as i64;
            }
        } else {
            for x in &mut samples[from..to] {
                let value = (bits.zeros()? as u64) << step | bits.read(step)? as u64;
                // The odd ones are negative
                *x = (value >> 1) as i64 ^ -((value & 1) as i64);
            }
        }
        from = to;
    }
    Ok(())
}

/// Each sample from the ones before, with the latest one first
fn predict(numbers: &[i64], shift: u32, depth: u32, samples: &mut [i64]) -> Result<()> {
    for i in numbers.len()..samples.len() {
        // 32 products of 33 bits and 15 fit in 64
        let sum: i64 = numbers.iter().zip(samples[i - numbers.len()..i].iter().rev()).map(|(a, b)| a * b).sum();
        samples[i] = fits((sum >> shift) + samples[i], depth)?;
    }
    Ok(())
}

/// A check sum of 8 or 16 bits
fn sum(data: &[u8], width: u32, polynomial: u32) -> u32 {
    let (top, mask) = (1 << (width - 1), (1u32 << width) - 1);
    data.iter().fold(0, |all, byte| {
        (0..8).fold(all ^ (*byte as u32) << (width - 8), |all, _| {
            (all << 1 ^ if all & top != 0 { polynomial } else { 0 }) & mask
        })
    })
}
