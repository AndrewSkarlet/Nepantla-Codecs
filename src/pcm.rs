// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Where the audio of an AIFF, AIFF-C or CAF file with plain samples is, and how they are. Also when the file is cut short,
//! as a download that did not finish: what there is of it can be heard.
//!
//! Written from *Audio Interchange File Format AIFF-C* (Apple, 1991) and the *Apple Core Audio Format Specification 1.0*.
//!
//! ```no_run
//! let mut file = std::fs::File::open("song.aiff")?;
//! if let Some(pcm) = nepantla_codecs::pcm::find(&mut file)? {
//!     println!("{} Hz, {} of {} frames, from the byte {}", pcm.sample_rate, pcm.frames_present, pcm.frames, pcm.start);
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::io::{Read, Seek};

use crate::source::Source;
use crate::Result;

/// How each sample is
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    /// Whole numbers with sign
    Signed,
    /// Whole numbers without sign, only of 8 bits
    Unsigned,
    /// Floating point
    Float,
    /// G.711, A law
    ALaw,
    /// G.711, µ law
    MuLaw,
}

/// The samples of a file
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pcm {
    /// How they are
    pub encoding: Encoding,
    /// Bits that each one takes: 8, 16, 24, 32 or 64
    pub bits: u32,
    /// The lowest byte goes first
    pub little_endian: bool,
    /// Sample rate, in Hz
    pub sample_rate: u32,
    /// How many channels there are
    pub channels: u32,
    /// Where the first sample is in the file
    pub start: u64,
    /// Samples of each channel that the file says it has
    pub frames: u64,
    /// The ones that it really has: fewer if it is cut short
    pub frames_present: u64,
}

impl Pcm {
    /// Bytes of a sample of all the channels
    pub fn frame_size(&self) -> usize {
        (self.bits / 8 * self.channels) as usize
    }
}

/// Finds the samples. `None` if it is not one of these files, or if they are compressed
pub fn find<R: Read + Seek>(reader: R) -> Result<Option<Pcm>> {
    let mut source = Source::new(reader);
    let length = source.length()?;
    let start = source.bytes(0, 12)?;
    if start.starts_with(b"FORM") && [&b"AIFF"[..], b"AIFC"].contains(&start.get(8..12).unwrap_or(&[])) {
        aiff(&mut source, length)
    } else if start.starts_with(b"caff") {
        caf(&mut source, length)
    } else {
        Ok(None)
    }
}

fn number(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// The rate and the frames are still to be checked
fn checked(mut pcm: Pcm, length: u64, size: Option<u64>) -> Option<Pcm> {
    let right = pcm.sample_rate > 0 && (1..=64).contains(&pcm.channels) && [8, 16, 24, 32, 64].contains(&pcm.bits);
    if !right || pcm.start > length {
        return None;
    }
    let left = length - pcm.start;
    let frame = pcm.frame_size() as u64;
    pcm.frames = pcm.frames.min(size.unwrap_or(left) / frame);
    pcm.frames_present = pcm.frames.min(left / frame);
    Some(pcm)
}

fn aiff<R: Read + Seek>(source: &mut Source<R>, length: u64) -> Result<Option<Pcm>> {
    let mut at = 12;
    let mut common: Option<Pcm> = None;
    while at + 8 <= length {
        let header = source.bytes(at, 8)?;
        let (kind, size) = (number(header, 0), number(header, 4).unwrap_or(0) as u64);
        match &kind.unwrap_or(0).to_be_bytes() {
            b"COMM" => {
                let data = source.bytes(at + 8, 22)?;
                let Some(found) = aiff_common(data.get(..size.min(22) as usize).unwrap_or(data)) else {
                    return Ok(None);
                };
                common = Some(found);
            }
            b"SSND" => {
                // Before the samples: how many bytes to skip, and the size of a block, which nobody uses
                let (Some(mut pcm), Some(skip)) = (common, number(source.bytes(at + 8, 8)?, 0)) else {
                    return Ok(None);
                };
                pcm.start = at + 16 + skip as u64;
                return Ok(checked(pcm, length, Some(size.saturating_sub(8 + skip as u64))));
            }
            _ => {}
        }
        // They start at even places
        at += 8 + size + size % 2;
    }
    Ok(None)
}

fn aiff_common(data: &[u8]) -> Option<Pcm> {
    let (first, bits) = (number(data, 0)?, number(data, 4)? & 0xffff);
    let frames = (first & 0xffff) << 16 | number(data, 4)? >> 16;
    // An extended number of 80 bits: the exponent, and 64 bits of which the first one is the whole part
    let (exponent, fraction) =
        (number(data, 8)? >> 16 & 0x7fff, (number(data, 10)? as u64) << 32 | number(data, 14)? as u64);
    let shift = (16383 + 63u32).checked_sub(exponent).filter(|s| *s < 64)?;
    let sample_rate = u32::try_from(fraction >> shift).ok()?;
    use Encoding::*;
    let whole = bits.div_ceil(8) * 8;
    let (encoding, bits, little_endian) = match &data.get(18..22).map_or(*b"NONE", |b| [b[0], b[1], b[2], b[3]]) {
        b"NONE" | b"twos" => (Signed, whole, false),
        b"sowt" => (Signed, whole, true),
        b"in24" => (Signed, 24, false),
        b"in32" => (Signed, 32, false),
        b"raw " => (Unsigned, 8, false),
        b"fl32" | b"FL32" => (Float, 32, false),
        b"fl64" | b"FL64" => (Float, 64, false),
        b"alaw" | b"ALAW" => (ALaw, 8, false),
        b"ulaw" | b"ULAW" => (MuLaw, 8, false),
        _ => return None,
    };
    let channels = first >> 16;
    let frames = frames as u64;
    Some(Pcm { encoding, bits, little_endian, sample_rate, channels, start: 0, frames, frames_present: 0 })
}

fn caf<R: Read + Seek>(source: &mut Source<R>, length: u64) -> Result<Option<Pcm>> {
    let mut at = 8;
    let mut description: Option<Pcm> = None;
    while at + 12 <= length {
        let header = source.bytes(at, 12)?;
        let kind = number(header, 0).unwrap_or(0);
        let size = (number(header, 4).unwrap_or(0) as u64) << 32 | number(header, 8).unwrap_or(0) as u64;
        match &kind.to_be_bytes() {
            b"desc" => {
                let Some(found) = caf_description(source.bytes(at + 12, 32)?) else { return Ok(None) };
                description = Some(found);
            }
            b"data" => {
                let Some(mut pcm) = description else { return Ok(None) };
                // First how many times it was edited. The size can be -1: until the end
                pcm.start = at + 16;
                return Ok(checked(pcm, length, i64::try_from(size).ok().map(|size| (size as u64).saturating_sub(4))));
            }
            _ => {}
        }
        at = at.saturating_add(12).saturating_add(size);
    }
    Ok(None)
}

fn caf_description(data: &[u8]) -> Option<Pcm> {
    let rate = f64::from_bits((number(data, 0)? as u64) << 32 | number(data, 4)? as u64);
    let (flags, channels, bits) = (number(data, 12)?, number(data, 24)?, number(data, 28)?);
    let (encoding, bits) = match &number(data, 8)?.to_be_bytes() {
        // The bits can be fewer than the ones that they take
        b"lpcm" => {
            let taken = number(data, 16)?.checked_div(channels)?.checked_mul(8)?;
            (if flags & 1 != 0 { Encoding::Float } else { Encoding::Signed }, taken.max(bits))
        }
        b"alaw" => (Encoding::ALaw, 8),
        b"ulaw" => (Encoding::MuLaw, 8),
        _ => return None,
    };
    let sample_rate = if (1.0..4e9).contains(&rate) { rate as u32 } else { 0 };
    let little_endian = flags & 2 != 0;
    Some(Pcm { encoding, bits, little_endian, sample_rate, channels, start: 0, frames: u64::MAX, frames_present: 0 })
}
