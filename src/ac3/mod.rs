// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! AC-3 (Dolby Digital) and E-AC-3 (Dolby Digital Plus).
//!
//! Written from ETSI TS 102 366 V1.4.1, and the comments point at its clauses. It decodes from mono to 7.1 and more,
//! with everything of the standard except the processing of the noise before transients, which is an improvement that
//! the encoder can suggest.
//!
//! A packet of Matroska or MP4 is an access unit, and goes to [`Decoder::decode`] as it is. A [`Reader`] is for raw files
//! (`.ac3`, `.eac3`), and [`AccessUnits`] finds them in data that is already in memory.

mod allocation;
mod frame;
mod header;
mod mantissas;
mod reader;
mod tables;
mod transform;

use crate::{AudioBuffer, Channels, Error, Result};
use frame::FrameDecoder;
pub use header::{Format, FrameHeader, StreamType};
pub use reader::Reader;

/// How to decode
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    /// How much of the dynamic range control of the stream is applied: 0.0 is the audio as it was mixed, and 1.0
    /// what the standard asks for by default, with the loud parts lower and the quiet ones louder
    pub dynamic_range_control: f32,
    /// Give an error with a frame whose check sum is wrong, instead of trying to decode it
    pub verify: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { dynamic_range_control: 1.0, verify: true }
    }
}

/// Decodes AC-3 and E-AC-3, also mixed.
///
/// Give it the access units in order. After jumping to another place, call [`reset`](Decoder::reset).
pub struct Decoder {
    options: Options,
    main: Part,
    /// The dependent substreams, which add channels to the main one
    more: Vec<Part>,
    out: AudioBuffer,
}

struct Part {
    decoder: FrameDecoder,
    /// The samples of each coded channel
    pcm: Vec<Vec<f32>>,
    positions: Vec<Channels>,
}

impl Part {
    fn new() -> Self {
        Self { decoder: FrameDecoder::new(), pcm: vec![Vec::new(); 6], positions: Vec::new() }
    }

    fn decode(&mut self, h: &FrameHeader, data: &[u8], options: &Options) -> Result<()> {
        if options.verify && crc(&data[2..]) != 0 {
            return Err(Error::Checksum);
        }
        self.pcm.iter_mut().for_each(Vec::clear);
        self.positions.clone_from(&h.positions);
        self.decoder.decode(h, data, options.dynamic_range_control.clamp(0.0, 1.0), &mut self.pcm)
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
        Self { options, main: Part::new(), more: Vec::new(), out: AudioBuffer::default() }
    }

    /// Forgets what came before. For when the next access unit does not follow the last one
    pub fn reset(&mut self) {
        self.main.decoder.reset();
        self.more.iter_mut().for_each(|p| p.decoder.reset());
    }

    /// Decodes an access unit: the main frame with the ones that add channels to it, or several of these one after
    /// the other, as in the packets of E-AC-3 with short frames. Other programmes in the stream are skipped.
    ///
    /// The first 256 samples of a stream only have half of the audio, because of the overlap of the transform.
    pub fn decode(&mut self, unit: &[u8]) -> Result<&AudioBuffer> {
        self.out.clear();
        let mut left = unit;
        loop {
            let group = first_unit(left)?;
            self.group(group)?;
            left = &left[group.len()..];
            // There can be some filling at the end
            if left.len() < 2 || u16::from_be_bytes([left[0], left[1]]) != header::SYNC_WORD {
                return Ok(&self.out);
            }
        }
    }

    /// The main frame and its dependent ones
    fn group(&mut self, data: &[u8]) -> Result<()> {
        let main = FrameHeader::parse(data)?;
        self.main.decode(&main, &data[..main.frame_size], &self.options)?;
        let (mut left, mut parts, mut of_main) = (&data[main.frame_size..], 0, true);
        while !left.is_empty() {
            let h = FrameHeader::parse(left)?;
            // The dependent ones of another programme go after it
            of_main &= h.stream_type == StreamType::Dependent;
            if of_main {
                if (h.sample_rate, h.frames) != (main.sample_rate, main.frames) {
                    return Err(Error::Invalid("a dependent frame that does not match"));
                }
                if self.more.len() == parts {
                    self.more.push(Part::new());
                }
                self.more[parts].decode(&h, &left[..h.frame_size], &self.options)?;
                parts += 1;
            }
            left = &left[h.frame_size..];
        }

        // Each position is of the last part that has it (E.2.8.2)
        let parts = || std::iter::once(&self.main).chain(&self.more[..parts]);
        let channels = parts().flat_map(|p| &p.positions).fold(Channels::NONE, |all, p| all | *p);
        if self.out.samples.is_empty() {
            (self.out.sample_rate, self.out.channels) = (main.sample_rate, channels);
        } else if (self.out.sample_rate, self.out.channels) != (main.sample_rate, channels) {
            return Err(Error::Invalid("the channels change inside an access unit"));
        }
        let (count, before) = (channels.count(), self.out.samples.len());
        self.out.samples.resize(before + main.frames * count, 0.0);
        for part in parts() {
            for (position, pcm) in part.positions.iter().zip(&part.pcm) {
                if let Some(index) = channels.index_of(*position) {
                    for (frame, sample) in self.out.samples[before..].chunks_exact_mut(count).zip(pcm) {
                        frame[index] = *sample;
                    }
                }
            }
        }
        Ok(())
    }
}

/// The first main frame of `data` and the ones after it that go at the same time
fn first_unit(data: &[u8]) -> Result<&[u8]> {
    let h = FrameHeader::parse(data)?;
    if !h.starts_unit() {
        return Err(Error::Invalid("the main frame is missing"));
    }
    let mut end = h.frame_size;
    if end > data.len() {
        return Err(Error::Truncated);
    }
    while let Ok(h) = FrameHeader::parse(&data[end..]) {
        if h.starts_unit() || end + h.frame_size > data.len() {
            break;
        }
        end += h.frame_size;
    }
    Ok(&data[..end])
}

/// Finds the access units of a raw file (`.ac3`, `.eac3`, `.ec3`), skipping what is not one
#[derive(Clone, Debug)]
pub struct AccessUnits<'a> {
    data: &'a [u8],
}

impl<'a> AccessUnits<'a> {
    /// The ones in `data`
    pub fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    /// What has not been given yet
    pub fn remaining(&self) -> &'a [u8] {
        self.data
    }
}

impl<'a> Iterator for AccessUnits<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        while self.data.len() > 2 {
            if let Ok(unit) = first_unit(self.data) {
                // Two bytes can look like the start of a frame by chance: another one has to go after it
                let after = &self.data[unit.len()..];
                if after.len() < 2
                    || after.starts_with(&header::SYNC_WORD.to_be_bytes())
                    || crc(&unit[2..FrameHeader::parse(unit).ok()?.frame_size]) == 0
                {
                    self.data = after;
                    return Some(unit);
                }
            }
            let next = self.data[1..].windows(2).position(|w| w == header::SYNC_WORD.to_be_bytes());
            self.data = &self.data[next.map_or(self.data.len(), |n| n + 1)..];
        }
        None
    }
}

/// x¹⁶ + x¹⁵ + x² + 1 (6.10.1). The whole frame without the sync word gives 0
fn crc(data: &[u8]) -> u16 {
    const TABLE: [u16; 256] = {
        let mut table = [0u16; 256];
        let mut i = 0;
        while i < 256 {
            let (mut c, mut bit) = ((i as u16) << 8, 0);
            while bit < 8 {
                c = c << 1 ^ if c & 0x8000 != 0 { 0x8005 } else { 0 };
                bit += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    data.iter().fold(0, |c, byte| c << 8 ^ TABLE[(c >> 8) as usize ^ *byte as usize])
}
