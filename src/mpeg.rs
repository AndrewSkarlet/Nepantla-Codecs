// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The frames of MPEG audio (MP1, MP2 and MP3), without decoding them: how long a file really is, and each frame of it.
//!
//! The first frame of many files says how many of them there are (`Xing`, `Info` or `VBRI`). When it does not, the
//! length can only be known by going through all the file, and guessing it from its first frames can be very wrong.
//!
//! ```no_run
//! let mut reader = nepantla_codecs::mpeg::Reader::open(std::fs::File::open("song.mp3")?)?;
//! println!("{} samples", reader.frames());
//! while let Some((data, first_sample)) = reader.next_packet()? {
//!     println!("{} bytes for sample {first_sample}", data.len());
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::io::{Read, Seek};

use crate::source::Source;
use crate::{Error, Result};

/// The four bytes at the start of each frame
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    /// 1, 2 or 3
    pub layer: u8,
    /// Sample rate, in Hz. The ones below 32 kHz are of MPEG 2, and the ones below 16 kHz of MPEG 2.5
    pub sample_rate: u32,
    /// In kbit/s
    pub bit_rate: u32,
    /// 1 or 2
    pub channels: u8,
    /// Bytes of the whole frame
    pub size: usize,
    /// Samples of each channel in the frame
    pub frames: u32,
}

impl FrameHeader {
    /// Reads a header. The free format, which does not say its size, is not here
    pub fn parse(data: &[u8]) -> Result<Self> {
        let b: [u8; 4] = data.get(..4).and_then(|b| b.try_into().ok()).ok_or(Error::Truncated)?;
        if b[0] != 0xff || b[1] & 0xe0 != 0xe0 {
            return Err(Error::Invalid("no sync word"));
        }
        // How many times lower than in MPEG 1 the sample rate is
        let lower = match b[1] >> 3 & 3 {
            0 => 4,
            2 => 2,
            3 => 1,
            _ => return Err(Error::Invalid("MPEG version")),
        };
        let layer = 4 - (b[1] >> 1 & 3);
        const RATES: [u32; 3] = [44_100, 48_000, 32_000];
        let sample_rate = RATES.get(b[2] as usize >> 2 & 3).ok_or(Error::Invalid("sample rate"))? / lower;
        const BIT_RATES: [[u32; 14]; 5] = [
            [32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448],
            [32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384],
            [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
            [32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256],
            [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
        ];
        let table = match (lower, layer) {
            (_, 4) => return Err(Error::Invalid("MPEG layer")),
            (1, layer) => layer as usize - 1,
            (_, 1) => 3,
            _ => 4,
        };
        let index = (b[2] >> 4) as usize;
        let bit_rate = *index.checked_sub(1).and_then(|i| BIT_RATES[table].get(i)).ok_or(Error::Invalid("bit rate"))?;
        let padding = b[2] as u32 >> 1 & 1;
        let (frames, size) = match layer {
            1 => (384, (12_000 * bit_rate / sample_rate + padding) * 4),
            3 if lower > 1 => (576, 72_000 * bit_rate / sample_rate + padding),
            _ => (1152, 144_000 * bit_rate / sample_rate + padding),
        };
        let channels = if b[3] >> 6 == 3 { 1 } else { 2 };
        Ok(Self { layer, sample_rate, bit_rate, channels, size: size as usize, frames })
    }

    /// Whether they can be of the same stream. Mono and stereo can be together
    fn goes_with(&self, other: &Self) -> bool {
        (self.layer, self.sample_rate) == (other.layer, other.sample_rate)
    }

    /// Whether they are the same for who decodes them
    fn same_kind(&self, other: &Self) -> bool {
        self.goes_with(other) && self.channels == other.channels
    }
}

/// How much is looked at to find a frame. There can be a lot of other things before the first one
const WINDOW: usize = 32 * 1024;

/// How far away the first frame can be, after the tags
const FARTHEST: u64 = 1 << 20;

/// How many frames there are between two of the index
const STEP: u64 = 32;

/// Finds the frames of a file
pub struct Reader<R> {
    source: Source<R>,
    header: FrameHeader,
    counted: bool,
    uniform: bool,
    /// Where one of each [`STEP`] frames is
    index: Vec<u64>,
    count: u64,
    /// Where the frames end: there can be tags after them
    end: u64,
    /// The next frame, and where it is
    next: u64,
    at: u64,
}

impl<R: Read + Seek> Reader<R> {
    /// Opens a file and goes through all of it
    pub fn open(reader: R) -> Result<Self> {
        let mut source = Source::new(reader);
        let mut start = 0;
        while let Some(size) = id3v2(source.bytes(start, 10)?) {
            start += size;
        }
        let end = end_of_audio(&mut source)?;
        let (mut at, header) = first_frame(&mut source, start, end)?;
        let mut counted = false;
        if let Some(length) = length_frame(&header, source.bytes(at, header.size)?) {
            // It has no audio
            counted = length.counted && !more_audio(&mut source, at, end, &header, &length)?;
            at += header.size as u64;
        }
        let (mut index, mut count, start) = (Vec::new(), 0, at);
        let mut uniform = true;
        while let Some((place, h)) = next_frame(&mut source, at, end, &header)? {
            uniform &= place == at && h.channels == header.channels;
            if count % STEP == 0 {
                index.push(place);
            }
            count += 1;
            at = place + h.size as u64;
        }
        uniform &= at == end;
        Ok(Self { source, header, counted, uniform, index, count, end, next: 0, at: start })
    }

    /// The header of the first frame
    pub fn header(&self) -> &FrameHeader {
        &self.header
    }

    /// Whether the first frame said how many there are, and it is right: in several files that were put together, it only
    /// counts the ones of the first. That frame is not given
    pub fn says_its_length(&self) -> bool {
        self.counted
    }

    /// Whether all the frames have the channels of the first one, with nothing else between them. If not, [`parts`] can tell
    /// whether there are files of different kinds put together: here there are only the frames that go with the first one
    pub fn is_uniform(&self) -> bool {
        self.uniform
    }

    /// Samples of each channel in all the frames of the file, with the ones that the encoder added
    pub fn frames(&self) -> u64 {
        self.count * self.header.frames as u64
    }

    /// The next frame and its first sample, or `None` at the end
    pub fn next_packet(&mut self) -> Result<Option<(&[u8], u64)>> {
        let Some((place, h)) = next_frame(&mut self.source, self.at, self.end, &self.header)? else {
            return Ok(None);
        };
        let sample = self.next * self.header.frames as u64;
        self.next += 1;
        self.at = place + h.size as u64;
        Ok(Some((self.source.bytes(place, h.size)?, sample)))
    }

    /// Goes to the frame that has a sample, and gives its first one
    pub fn seek(&mut self, sample: u64) -> Result<u64> {
        self.walk(sample, 0)
    }

    /// The same, but as many frames before as a decoder needs to have that one right: in MP3 it can use the data of the
    /// ones before it, and each frame is completed with the last one
    pub fn seek_to_decode(&mut self, sample: u64) -> Result<u64> {
        // `main_data_begin` has 9 bits, and what is in the frames that is not data does not count
        self.walk(sample, if self.header.layer == 3 { 511 } else { 1 })
    }

    fn walk(&mut self, sample: u64, needed: usize) -> Result<u64> {
        let target = (sample / self.header.frames as u64).min(self.count);
        let mut step = target.min(self.count.saturating_sub(1)) / STEP;
        let mut places: Vec<(u64, usize)> = Vec::new();
        let first = loop {
            let Some(at) = self.index.get(step as usize) else { return Ok(0) };
            (self.next, self.at) = (step * STEP, *at);
            places.clear();
            while self.next < target {
                let Some((place, h)) = next_frame(&mut self.source, self.at, self.end, &self.header)? else { break };
                places.push((place, h.size.saturating_sub(4 + 2 + 32)));
                self.next += 1;
                self.at = place + h.size as u64;
            }
            // From the last one back, until there is enough. One more is for the overlap of the transform
            let mut enough = 0;
            let from = places.iter().rposition(|(_, size)| {
                enough += size;
                needed > 0 && enough >= needed
            });
            match from {
                _ if needed == 0 => return Ok(self.next * self.header.frames as u64),
                Some(from) if from > 0 || step == 0 => break from.saturating_sub(1),
                None if step == 0 => break 0,
                _ => step -= 1,
            }
        };
        if let Some((place, _)) = places.get(first) {
            (self.next, self.at) = (step * STEP + first as u64, *place);
        }
        Ok(self.next * self.header.frames as u64)
    }

    /// Gives back what it was reading from
    pub fn into_inner(self) -> R {
        self.source.into_inner()
    }
}

/// Whether a file says how long it is, looking only at its first frame, and at whether there is audio after what it says.
/// `None` if it does not start with a frame, after its tags
pub fn declares_its_length<R: Read + Seek>(reader: R) -> Result<Option<bool>> {
    let mut source = Source::new(reader);
    let mut start = 0;
    while let Some(size) = id3v2(source.bytes(start, 10)?) {
        start += size;
    }
    let Ok(header) = FrameHeader::parse(source.bytes(start, 4)?) else { return Ok(None) };
    let second = FrameHeader::parse(source.bytes(start + header.size as u64, 4)?);
    if !second.is_ok_and(|h| h.goes_with(&header)) {
        return Ok(None);
    }
    let Some(length) = length_frame(&header, source.bytes(start, header.size)?) else { return Ok(Some(false)) };
    if !length.counted {
        return Ok(Some(false));
    }
    let end = end_of_audio(&mut source)?;
    Ok(Some(!more_audio(&mut source, start, end, &header, &length)?))
}

/// A piece of a file whose frames are all of the same kind
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    /// Where its first frame is, which can be a `Xing`
    pub start: u64,
    /// Where its last frame ends
    pub end: u64,
    /// The header of the first frame
    pub header: FrameHeader,
}

/// The pieces of a file made of several ones put together, if the layer, the sample rate or the channels change. Goes through
/// all of it. The ones in a row that are of the same kind are only one piece, and so is a file with only one kind
///
/// A few frames of another kind in the middle are damage, and not a piece.
pub fn parts<R: Read + Seek>(reader: R) -> Result<Vec<Part>> {
    let mut source = Source::new(reader);
    let mut start = 0;
    while let Some(size) = id3v2(source.bytes(start, 10)?) {
        start += size;
    }
    let end = end_of_audio(&mut source)?;
    let (start, header) = first_frame(&mut source, start, end)?;
    let mut parts = vec![Part { start, end: start, header }];
    let mut at = start;
    while at < end {
        let part = parts.len() - 1;
        let current = parts[part].header;
        // The frames that follow
        while let Ok(h) = FrameHeader::parse(source.bytes(at, 4)?) {
            if !h.same_kind(&current) || at + h.size as u64 > end {
                break;
            }
            at += h.size as u64;
            parts[part].end = at;
        }
        // What is next: some more of the same, or enough of another kind
        loop {
            let window = source.bytes(at, WINDOW)?;
            let Some(place) = window.windows(2).position(|w| w[0] == 0xff && w[1] & 0xe0 == 0xe0) else {
                at += window.len().max(2) as u64 - 1;
                if at >= end {
                    break;
                }
                continue;
            };
            at += place as u64;
            if let Ok(h) = FrameHeader::parse(&window[place..]) {
                let needed = if h.same_kind(&current) { 3 } else { ANOTHER_SONG };
                let (count, after) = run(&mut source, at, end, &h, needed)?;
                if count == needed {
                    if !h.same_kind(&current) {
                        parts.push(Part { start: at, end: at, header: h });
                    }
                    break;
                }
                // Not one by one: the next can only be after the ones that were together
                if count > 1 {
                    at = after;
                    continue;
                }
            }
            at += 1;
        }
    }
    // The only frame of a file can be cut
    parts.retain(|part| part.start < part.end);
    Ok(parts)
}

/// How many whole frames of a kind there are in a row from a place, up to a number of them, and where the last one ends
fn run<R: Read + Seek>(
    source: &mut Source<R>,
    mut at: u64,
    end: u64,
    like: &FrameHeader,
    most: u64,
) -> Result<(u64, u64)> {
    let mut count = 0;
    while count < most {
        match FrameHeader::parse(source.bytes(at, 4)?) {
            Ok(h) if h.same_kind(like) && at + h.size as u64 <= end => at += h.size as u64,
            _ => break,
        }
        count += 1;
    }
    Ok((count, at))
}

/// How many frames there have to be after the end that the first one says, for them to be of another song: what is written
/// there can be a little wrong
const ANOTHER_SONG: u64 = 32;

/// Whether after the bytes that the first frame says there is a lot more audio, because several files were put together.
/// Only that place is read
fn more_audio<R: Read + Seek>(
    source: &mut Source<R>,
    start: u64,
    end: u64,
    header: &FrameHeader,
    length: &Length,
) -> Result<bool> {
    let Some(bytes) = length.bytes else { return Ok(false) };
    let after = start + bytes;
    if after + ANOTHER_SONG * header.size as u64 >= end {
        return Ok(false);
    }
    // There can be anything there, as an image: it has to have frames, after the tags of the next file. They can be of
    // another kind
    match first_frame(source, after, end) {
        Ok((at, found)) => Ok(at + ANOTHER_SONG * found.size as u64 <= end),
        Err(Error::Invalid(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// The size of an ID3v2 tag, if there is one
fn id3v2(start: &[u8]) -> Option<u64> {
    if start.len() < 10 || !start.starts_with(b"ID3") {
        return None;
    }
    let size = start[6..10].iter().fold(0, |size, b| size << 7 | (b & 0x7f) as u64);
    Some(10 + size + if start[5] & 0x10 != 0 { 10 } else { 0 })
}

/// Without the tags that go after the audio: ID3v1 and APE
fn end_of_audio<R: Read + Seek>(source: &mut Source<R>) -> Result<u64> {
    let mut end = source.length()?;
    if end >= 128 && source.bytes(end - 128, 3)? == b"TAG" {
        end -= 128;
    }
    if end >= 32 {
        let footer = source.bytes(end - 32, 32)?;
        if footer.starts_with(b"APETAGEX") {
            let number = |i: usize| u32::from_le_bytes([footer[i], footer[i + 1], footer[i + 2], footer[i + 3]]);
            // The size counts the footer, and not the header
            let size = number(12) as u64 + if number(20) >> 31 == 1 { 32 } else { 0 };
            end = end.checked_sub(size).unwrap_or(end);
        }
    }
    Ok(end)
}

/// Three headers in a row that go together: fewer of them can be there by chance
fn first_frame<R: Read + Seek>(source: &mut Source<R>, start: u64, end: u64) -> Result<(u64, FrameHeader)> {
    let mut at = start;
    while at < end.min(start + FARTHEST) {
        let window = source.bytes(at, WINDOW)?;
        let found = window.windows(2).position(|w| w[0] == 0xff && w[1] & 0xe0 == 0xe0);
        let Some(place) = found else {
            at += window.len().max(2) as u64 - 1;
            continue;
        };
        at += place as u64;
        if let Ok(first) = FrameHeader::parse(&window[place..]) {
            let (mut next, mut right) = (at, 0);
            while right < 3 {
                match FrameHeader::parse(source.bytes(next, 4)?) {
                    Ok(h) if h.goes_with(&first) => next += h.size as u64,
                    _ => break,
                }
                right += 1;
            }
            // In a very short file there can be fewer
            if right == 3 || right > 0 && next >= end {
                return Ok((at, first));
            }
        }
        at += 1;
    }
    Err(Error::Invalid("that is not MPEG audio"))
}

/// The next whole frame from a place on, skipping what is damaged
fn next_frame<R: Read + Seek>(
    source: &mut Source<R>,
    mut at: u64,
    end: u64,
    like: &FrameHeader,
) -> Result<Option<(u64, FrameHeader)>> {
    let mut lost = false;
    while at < end {
        if let Ok(h) = FrameHeader::parse(source.bytes(at, 4)?) {
            let after = at + h.size as u64;
            let follows = |b: &[u8]| FrameHeader::parse(b).is_ok_and(|h| h.goes_with(like));
            if h.goes_with(like) && after <= end && (!lost || after == end || follows(source.bytes(after, 4)?)) {
                // The first one of another file that was put after this one: it has no audio
                if length_frame(&h, source.bytes(at, h.size.min(64))?).is_some() {
                    at = after;
                    continue;
                }
                return Ok(Some((at, h)));
            }
            if after > end && !lost {
                return Ok(None);
            }
        }
        lost = true;
        let window = source.bytes(at + 1, WINDOW)?;
        match window.windows(2).position(|w| w[0] == 0xff && w[1] & 0xe0 == 0xe0) {
            Some(place) => at += 1 + place as u64,
            None => at += window.len().max(1) as u64,
        }
    }
    Ok(None)
}

/// What a `Xing`, `Info` or `VBRI` says
struct Length {
    /// It has how many frames there are
    counted: bool,
    /// How many bytes, from this one, which can be counted or not
    bytes: Option<u64>,
}

/// Whether the first frame is a `Xing`, `Info` or `VBRI`, and then what it says
fn length_frame(header: &FrameHeader, frame: &[u8]) -> Option<Length> {
    if header.layer != 3 {
        return None;
    }
    let (mpeg1, mono) = (header.sample_rate >= 32_000, header.channels == 1);
    // After the side information of the layer III
    let place = 4 + match (mpeg1, mono) {
        (true, false) => 32,
        (true, true) | (false, false) => 17,
        (false, true) => 9,
    };
    let tag = |at: usize, names: &[&[u8]]| {
        let has = |name: &&[u8]| frame.get(at..).is_some_and(|b| b.starts_with(name));
        names.iter().any(has)
    };
    // The ones that are zero are not known
    let number = |at: usize| {
        let bytes = frame.get(at..at + 4)?;
        Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64).filter(|n| *n > 0)
    };
    // The flags of Xing say what is there: first the frames, and then the bytes. VBRI always has the two
    if tag(place, &[b"Xing", b"Info"]) {
        let flags = number(place + 4).unwrap_or(0);
        let has = |flag: u64| flags & flag != 0;
        let bytes = place + if has(1) { 12 } else { 8 };
        return Some(Length {
            counted: has(1) && number(place + 8).is_some(),
            bytes: if has(2) { number(bytes) } else { None },
        });
    }
    tag(36, &[b"VBRI"]).then(|| Length { counted: number(50).is_some(), bytes: number(46) })
}
