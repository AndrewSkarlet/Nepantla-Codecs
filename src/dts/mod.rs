// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! DTS (Coherent Acoustics): the core, up to 5.1 channels at 48 kHz, and the lossless part of DTS-HD Master Audio.
//!
//! Written from ETSI TS 102 114 V1.6.1, and the comments point at its clauses. The other extensions are skipped (DTS-ES,
//! DTS 96/24, DTS-HD High Resolution): what sounds is the core that goes with them.
//!
//! The standard leaves out two of its tables because they are too long, and so does this library: see [`Codebooks`].
//! Without them, a frame that needs the first one gives [`Error::Unsupported`], and one that needs the second one
//! loses the sub-bands coded with it. **Most files need them.**
//!
//! ```no_run
//! use nepantla_codecs::dts::{Decoder, Frames, Packing};
//!
//! let data = std::fs::read("song.dts")?;
//! let packing = Packing::detect(&data).ok_or("that is not DTS")?;
//! let mut decoder = Decoder::new();
//! for frame in Frames::new(&packing.unpack(&data)) {
//!     let audio = decoder.decode(frame)?;
//!     println!("{} Hz, {:?}, lossless: {}", audio.sample_rate(), audio.channels(), audio.lossless_bits().is_some());
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod core;
mod extension;
mod filter;
mod header;
mod tables;
#[cfg(test)]
mod tests;
mod xll;

use std::sync::Arc;

pub use self::core::Codebooks;
use self::core::CoreDecoder;
use self::extension::Lossless;
use crate::{AudioBuffer, Channels, Error, Result};
pub use header::{FrameHeader, Packing};

/// How to decode
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    /// How much of the dynamic range control of the stream is applied: 0.0 is the audio as it was mixed, and 1.0 all
    /// of it, with the loud parts lower and the quiet ones louder
    pub dynamic_range_control: f32,
}

impl Default for Options {
    fn default() -> Self {
        Self { dynamic_range_control: 1.0 }
    }
}

/// Decodes DTS and DTS-HD Master Audio.
///
/// Give it the frames in order. After jumping to another place, call [`reset`](Decoder::reset).
pub struct Decoder {
    options: Options,
    core: CoreDecoder,
    lossless: LosslessData,
    out: AudioBuffer,
}

/// The lossless data can come some frames before it is needed, so that the peaks fit in a disc (7.5.3)
#[derive(Default)]
struct LosslessData {
    data: Vec<u8>,
    synced: bool,
    wait: usize,
    stream: u32,
}

impl LosslessData {
    /// Takes the data of a frame. Gives the lossless frame that sounds now, if it is whole
    fn next(&mut self, new: &Lossless<'_>) -> Option<Vec<u8>> {
        if new.stream != self.stream {
            *self = Self { stream: new.stream, ..Self::default() };
        }
        match new.sync {
            Some((at, delay)) if delay == 0 || !self.synced => {
                self.data.clear();
                self.data.extend(new.data.get(at..)?);
                (self.synced, self.wait) = (true, delay);
            }
            _ if self.synced => self.data.extend(new.data),
            _ => return None,
        }
        if self.wait > 0 {
            self.wait -= 1;
            return None;
        }
        match xll::frame_size(&self.data) {
            Ok(size) if size <= self.data.len() => {
                let rest = self.data.split_off(size);
                Some(std::mem::replace(&mut self.data, rest))
            }
            _ => {
                self.synced = false;
                None
            }
        }
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    /// A decoder with the options by default
    pub fn new() -> Self {
        Self::with_options(Options::default())
    }

    /// A decoder with other options
    pub fn with_options(options: Options) -> Self {
        let (core, lossless) = (CoreDecoder::new(), LosslessData::default());
        Self { options, core, lossless, out: AudioBuffer::default() }
    }

    /// Forgets what came before. For when the next frame does not follow the last one
    pub fn reset(&mut self) {
        self.core.reset();
        self.lossless = LosslessData::default();
    }

    /// Gives it the two tables that the standard leaves out. See [`Codebooks`]
    pub fn set_codebooks(&mut self, codebooks: Arc<Codebooks>) {
        self.core.codebooks = Some(codebooks);
    }

    /// Decodes a frame, as in the standard (see [`Packing`]), with its extension if it has one.
    ///
    /// If only the extension is damaged, or it is one that this library does not know, what it gives is the core:
    /// [`lossless_bits`](AudioBuffer::lossless_bits) says which one it is, and the channels can be others. Without a
    /// core, there can be nothing yet in the first frames.
    pub fn decode(&mut self, frame: &[u8]) -> Result<&AudioBuffer> {
        self.out.clear();
        let mut core = None;
        let mut rest = frame;
        if !frame.starts_with(&header::EXTENSION_SYNC.to_be_bytes()) {
            let h = FrameHeader::parse(frame)?;
            let (data, after) = frame.split_at_checked(h.frame_size).ok_or(Error::Truncated)?;
            rest = after;
            core = Some((h, data));
        }
        let (mut lossless, error) = match find_lossless(rest) {
            Ok(lossless) => (lossless, Error::Unsupported("this kind of DTS-HD")),
            Err(error) => (None, error),
        };
        let core_rate = core.as_ref().map(|(h, _)| h.sample_rate);
        if core.is_some() {
            // It is the difference from the core with everything that makes it better, which is not decoded
            lossless = lossless.filter(|l| l.components & extension::OTHERS == 0);
        }
        let pcm = match &core {
            Some((h, data)) => {
                // The lossless part is the difference from the core as it is
                let range = if lossless.is_some() { 0.0 } else { self.options.dynamic_range_control.clamp(0.0, 1.0) };
                self.core.decode(h, data, range)?
            }
            None => &[],
        };
        if let Some(data) = lossless.as_ref().and_then(|new| self.lossless.next(new)) {
            let whole = |x: &f32| (x * (1 << 23) as f32).round() as i32;
            let whole: Vec<Vec<i32>> = pcm.iter().map(|pcm| pcm.iter().map(whole).collect()).collect();
            let of_core = |position| {
                let (h, _) = core.as_ref()?;
                whole.get(h.coded().position(|p| p == position)?).map(Vec::as_slice)
            };
            let speakers = lossless.is_some_and(|l| l.speakers);
            match xll::decode(&data, speakers, core_rate, of_core) {
                Ok(decoded) => {
                    self.out.sample_rate = decoded.rate;
                    self.out.lossless_bits = decoded.exact.then_some(decoded.resolution as u8);
                    let scale = 1.0 / (1u32 << (decoded.resolution - 1)) as f32;
                    fill(&mut self.out, decoded.channels.iter().map(|(p, pcm)| (*p, pcm)), |x| x as f32 * scale);
                    return Ok(&self.out);
                }
                Err(error) if core.is_none() => return Err(error),
                Err(_) => {}
            }
        }
        let h = match core {
            Some((h, _)) => h,
            // The lossless data of the next frames is needed too
            None if lossless.is_some() => return Ok(&self.out),
            None => return Err(error),
        };
        self.out.sample_rate = h.sample_rate;
        fill(&mut self.out, h.coded().zip(pcm), |x| x);
        Ok(&self.out)
    }
}

/// Puts the channels in their places
fn fill<'a, T: Copy + 'a>(
    out: &mut AudioBuffer,
    channels: impl Iterator<Item = (Channels, &'a Vec<T>)> + Clone,
    convert: impl Fn(T) -> f32,
) {
    out.channels = channels.clone().fold(Channels::NONE, |all, (position, _)| all | position);
    let count = out.channels.count();
    let frames = channels.clone().map(|(_, pcm)| pcm.len()).max().unwrap_or(0);
    out.samples.resize(frames * count, 0.0);
    for (position, pcm) in channels {
        if let Some(index) = out.channels.index_of(position) {
            for (frame, sample) in out.samples.chunks_exact_mut(count).zip(pcm) {
                frame[index] = convert(*sample);
            }
        }
    }
}

/// The lossless part of the substreams after the core, which start at a multiple of 4
fn find_lossless(mut data: &[u8]) -> Result<Option<Lossless<'_>>> {
    for _ in 0..4 {
        if data.starts_with(&header::EXTENSION_SYNC.to_be_bytes()) {
            break;
        }
        data = data.get(1..).unwrap_or_default();
    }
    if data.is_empty() {
        return Ok(None);
    }
    Ok(extension::parse(data)?.1)
}

/// CRC-16-CCITT (annex B). With the checksum at the end of the data, it is 0
fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0xffff, |mut crc, byte| {
        crc ^= (*byte as u16) << 8;
        for _ in 0..8 {
            crc = crc << 1 ^ if crc & 0x8000 != 0 { 0x1021 } else { 0 };
        }
        crc
    })
}

/// Finds the frames of a raw file (`.dts`) once it is as in the standard (see [`Packing`]). With each frame goes its
/// extension, if it has one
#[derive(Clone, Debug)]
pub struct Frames<'a> {
    data: &'a [u8],
}

impl<'a> Frames<'a> {
    /// The ones in `data`
    pub fn new(data: &'a [u8]) -> Self {
        Self { data }
    }
}

impl<'a> Iterator for Frames<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        while self.data.len() > 4 {
            if let Some(end) = frame_end(self.data) {
                let (frame, rest) = self.data.split_at(end);
                self.data = rest;
                return Some(frame);
            }
            let next = (1..self.data.len()).find(|i| starts_something(&self.data[*i..]));
            self.data = &self.data[next.unwrap_or(self.data.len())..];
        }
        None
    }
}

/// Where the frame at the start of `data` ends, if there is one
fn frame_end(data: &[u8]) -> Option<usize> {
    let mut end = 0;
    if data.starts_with(&header::CORE_SYNC.to_be_bytes()) {
        end = FrameHeader::parse(data).ok()?.frame_size;
        // An extension starts at a multiple of 4
        let aligned = (end..end + 4).find(|end| data.get(*end..).is_some_and(starts_something));
        end = aligned.unwrap_or(end);
    }
    // The substreams of a frame go in order: one with an index that is not higher is of the next frame
    let mut last = None;
    while data.get(end..).is_some_and(|d| d.starts_with(&header::EXTENSION_SYNC.to_be_bytes())) {
        let (index, size) = extension::index_and_size(&data[end..])?;
        if last.is_some_and(|last| index <= last) {
            break;
        }
        last = Some(index);
        end += size;
    }
    // The sync word can be there by chance: another one has to go after the frame
    (end > 0 && end <= data.len() && (data.len() - end < 4 || starts_something(&data[end..]))).then_some(end)
}

fn starts_something(data: &[u8]) -> bool {
    data.starts_with(&header::CORE_SYNC.to_be_bytes()) || data.starts_with(&header::EXTENSION_SYNC.to_be_bytes())
}
