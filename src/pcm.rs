// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Where the audio of an AIFF, AIFF-C, CAF or RF64 file with plain samples is, and how they are. Also when the file is cut
//! short, as a download that did not finish: what there is of it can be heard.
//!
//! Written from *Audio Interchange File Format AIFF-C* (Apple, 1991), the *Apple Core Audio Format Specification 1.0* and
//! ITU-R BS.2088 (RF64, the WAV of more than 4 GB, and BW64). A plain WAV is not here.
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
    /// Which speaker each channel is for, with the bits of a WAV. 0 if it does not say it
    pub speakers: u32,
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
    } else if is_rf64(start) {
        rf64(&mut source, length)
    } else {
        Ok(None)
    }
}

fn is_rf64(start: &[u8]) -> bool {
    [&b"RF64"[..], b"BW64"].contains(&start.get(..4).unwrap_or(&[])) && start.get(8..12) == Some(b"WAVE")
}

fn number(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// The header of the chunk that starts at a place, or `None` if a whole one does not fit there. The sizes come from the
/// file, so the place can be anywhere
fn chunk_header<R: Read + Seek>(source: &mut Source<R>, at: u64, size: u64, length: u64) -> Result<Option<&[u8]>> {
    if at.checked_add(size).map_or(true, |end| end > length) {
        return Ok(None);
    }
    Ok(Some(source.bytes(at, size as usize)?).filter(|header| header.len() as u64 == size))
}

/// Samples that a file can say it has, in bytes, when it has fewer. A larger size is damage and not a file that is cut short
const LARGEST_SIZE: u64 = 1 << 40;

/// The rate and the frames are still to be checked
fn checked(mut pcm: Pcm, length: u64, size: Option<u64>) -> Option<Pcm> {
    let right = pcm.sample_rate > 0 && (1..=64).contains(&pcm.channels) && [8, 16, 24, 32, 64].contains(&pcm.bits);
    if !right || pcm.start > length {
        return None;
    }
    let left = length - pcm.start;
    let frame = pcm.frame_size() as u64;
    let size = size.filter(|size| *size <= left.max(LARGEST_SIZE));
    pcm.frames = pcm.frames.min(size.unwrap_or(left) / frame);
    pcm.frames_present = pcm.frames.min(left / frame);
    Some(pcm)
}

fn aiff<R: Read + Seek>(source: &mut Source<R>, length: u64) -> Result<Option<Pcm>> {
    let mut at = 12;
    let mut common: Option<Pcm> = None;
    while let Some(header) = chunk_header(source, at, 8, length)? {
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
    Some(Pcm { encoding, bits, little_endian, sample_rate, channels, start: 0, frames, frames_present: 0, speakers: 0 })
}

fn caf<R: Read + Seek>(source: &mut Source<R>, length: u64) -> Result<Option<Pcm>> {
    let mut at = 8;
    let mut description: Option<Pcm> = None;
    while let Some(header) = chunk_header(source, at, 12, length)? {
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
    Some(Pcm {
        encoding,
        bits,
        little_endian,
        sample_rate,
        channels,
        start: 0,
        frames: u64::MAX,
        frames_present: 0,
        speakers: 0,
    })
}

/// Goes through the chunks of an RF64: their type, where their data starts, and its real size
fn rf64_chunks<R: Read + Seek>(
    source: &mut Source<R>,
    length: u64,
    mut each: impl FnMut(&mut Source<R>, [u8; 4], u64, u64) -> Result<bool>,
) -> Result<()> {
    let little = |b: &[u8]| b.iter().rev().fold(0u64, |all, x| all << 8 | *x as u64);
    let (mut at, mut data_size, mut others) = (12, None, Vec::new());
    while let Some(header) = chunk_header(source, at, 8, length)? {
        let (kind, short) = ([header[0], header[1], header[2], header[3]], little(&header[4..8]));
        let mut size = short;
        if &kind == b"ds64" {
            // The sizes of the file and of the samples, how many of them there are, and the sizes of other large chunks
            let table = source.bytes(at + 8, short.min(28 + 12 * 64) as usize)?;
            // The samples have to fit in the size of the file that goes with them, if it is there. If not, they go until the end
            let whole = table.get(..8).map_or(0, little);
            data_size = table.get(8..16).map(little).filter(|size| whole == 0 || *size <= whole.max(length));
            let count = table.get(24..28).map_or(0, little) as usize;
            others = table.get(28..).unwrap_or(&[]).chunks_exact(12).take(count).map(<[u8]>::to_vec).collect();
        } else if short == u32::MAX as u64 {
            // It does not fit, so it is in the other chunk. Without it, until the end
            let long = match &kind {
                b"data" => data_size,
                _ => others.iter().find(|other| other.starts_with(&kind)).map(|other| little(&other[4..])),
            };
            size = long.unwrap_or(length - at - 8);
        }
        if !each(source, kind, at + 8, size)? {
            break;
        }
        at = at.saturating_add(8).saturating_add(size).saturating_add(size % 2);
    }
    Ok(())
}

fn rf64<R: Read + Seek>(source: &mut Source<R>, length: u64) -> Result<Option<Pcm>> {
    let (mut format, mut found) = (None, None);
    rf64_chunks(source, length, |source, kind, start, size| {
        match &kind {
            b"fmt " => format = wave_format(source.bytes(start, size.min(40) as usize)?),
            b"data" => found = format.and_then(|pcm| checked(Pcm { start, ..pcm }, length, Some(size))),
            _ => {}
        }
        Ok(&kind != b"data")
    })?;
    Ok(found)
}

fn wave_format(data: &[u8]) -> Option<Pcm> {
    let short = |at: usize| data.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32);
    let long = |at: usize| Some(short(at)? | short(at + 2)? << 16);
    let (tag, channels, sample_rate, frame, bits) = (short(0)?, short(2)?, long(4)?, short(12)?, short(14)?);
    // The extensible one has the real one after which speakers they are
    let (tag, speakers) = if tag == 0xfffe { (short(24)?, long(20)?) } else { (tag, 0) };
    // The bits can be fewer than the ones that they take
    let taken = (frame.checked_div(channels)? * 8).max(bits);
    let (encoding, bits) = match (tag, taken) {
        (1, 8) => (Encoding::Unsigned, 8),
        (1, taken) => (Encoding::Signed, taken),
        (3, taken) => (Encoding::Float, taken),
        (6, 8) => (Encoding::ALaw, 8),
        (7, 8) => (Encoding::MuLaw, 8),
        _ => return None,
    };
    let frames = u64::MAX;
    Some(Pcm {
        encoding,
        bits,
        little_endian: true,
        sample_rate,
        channels,
        start: 0,
        frames,
        frames_present: 0,
        speakers,
    })
}

/// An RF64 as a plain WAV with no samples, for a reader that does not know it: with its format, its tags and what else goes
/// next to them. The place of the samples goes at the end, because many readers do not look after it. `None` if it is not an
/// RF64
pub fn without_samples<R: Read + Seek>(reader: R) -> Result<Option<Vec<u8>>> {
    /// There can be an image in the tags
    const LARGEST: u64 = 64 << 20;
    let mut source = Source::new(reader);
    let length = source.length()?;
    if !is_rf64(source.bytes(0, 12)?) {
        return Ok(None);
    }
    let mut all = b"RIFF\0\0\0\0WAVE".to_vec();
    rf64_chunks(&mut source, length, |source, kind, start, size| {
        let content = match &kind {
            b"data" | b"ds64" => return Ok(true),
            _ if size > LARGEST || all.len() as u64 + size > LARGEST => return Ok(true),
            _ => source.bytes(start, size as usize)?,
        };
        all.extend(kind);
        all.extend((content.len() as u32).to_le_bytes());
        all.extend(content);
        all.resize(all.len().next_multiple_of(2), 0);
        Ok(true)
    })?;
    all.extend(b"data\0\0\0\0");
    let size = (all.len() as u32 - 8).to_le_bytes();
    all[4..8].copy_from_slice(&size);
    Ok(Some(all))
}
