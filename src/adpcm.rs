// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! ADPCM in WAV files: the one of the IMA and the one of Microsoft. Four bits for each sample of 16.
//!
//! Written from the *Multimedia Data Standards Update* of Microsoft (1994), which describes both, and from the
//! recommended practices of the IMA (1992).
//!
//! ```no_run
//! let mut reader = nepantla_codecs::adpcm::Reader::open(std::fs::File::open("voice.wav")?)?;
//! while let Some(audio) = reader.next_frame()? {
//!     println!("{} Hz, {} frames", audio.sample_rate(), audio.frames());
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::io::{Read, Seek};

use crate::source::Source;
use crate::{AudioBuffer, Channels, Error, Result};

/// Which one of them it is
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Format 0x11, IMA or DVI
    Ima,
    /// Format 2, Microsoft
    Microsoft,
}

/// How the data is
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// Which ADPCM
    pub kind: Kind,
    /// Sample rate, in Hz
    pub sample_rate: u32,
    /// Mono or stereo
    pub channels: Channels,
    /// Bytes of each block
    pub block_size: usize,
    /// The pairs of coefficients of Microsoft
    coefficients: Vec<[i32; 2]>,
}

impl Header {
    /// Reads the `fmt ` chunk of a WAV file. `None` if it is not one of these two
    pub fn parse(chunk: &[u8]) -> Result<Option<Self>> {
        let number = |i: usize| chunk.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or(Error::Truncated);
        let kind = match number(0)? {
            0x11 => Kind::Ima,
            2 => Kind::Microsoft,
            _ => return Ok(None),
        };
        let channels = match number(2)? {
            1 => Channels::FRONT_CENTER,
            2 => Channels::STEREO,
            _ => return Err(Error::Unsupported("ADPCM with more than two channels")),
        };
        let sample_rate = number(4)? as u32 | (number(6)? as u32) << 16;
        let block_size = number(12)? as usize;
        if number(14)? != 4 {
            return Err(Error::Unsupported("ADPCM that is not of four bits"));
        }
        let mut coefficients = Vec::new();
        if kind == Kind::Microsoft {
            for i in 0..number(20)? as usize {
                coefficients.push([number(22 + 4 * i)?, number(24 + 4 * i)?].map(|x| x as i16 as i32));
            }
        }
        let header = Self { kind, sample_rate, channels, block_size, coefficients };
        if sample_rate == 0 || block_size <= header.start() {
            return Err(Error::Invalid("ADPCM header"));
        }
        Ok(Some(header))
    }

    /// Bytes at the start of each block that are not samples of four bits
    fn start(&self) -> usize {
        self.channels.count() * if self.kind == Kind::Ima { 4 } else { 7 }
    }

    /// Samples of each channel in a block, or in a part of one
    pub fn frames(&self, bytes: usize) -> usize {
        let count = self.channels.count();
        match (bytes.checked_sub(self.start()), self.kind) {
            (None, _) => 0,
            // Each channel has groups of four bytes
            (Some(rest), Kind::Ima) => 1 + rest / (4 * count) * 8,
            (Some(rest), Kind::Microsoft) => 2 + rest * 2 / count,
        }
    }

    /// Decodes a block. Each one stands on its own
    pub fn decode(&self, block: &[u8], out: &mut AudioBuffer) -> Result<()> {
        out.clear();
        (out.sample_rate, out.channels) = (self.sample_rate, self.channels);
        let frames = self.frames(block.len());
        if frames == 0 {
            return Err(Error::Truncated);
        }
        let count = self.channels.count();
        out.samples.resize(frames * count, 0.0);
        let (start, data) = block.split_at(self.start());
        match self.kind {
            Kind::Ima => ima(start, data, count, &mut out.samples),
            Kind::Microsoft => self.microsoft(start, data, count, &mut out.samples)?,
        }
        Ok(())
    }

    fn microsoft(&self, start: &[u8], data: &[u8], count: usize, out: &mut [f32]) -> Result<()> {
        const ADAPTATION: [i32; 16] = [230, 230, 230, 230, 307, 409, 512, 614, 768, 614, 512, 409, 307, 230, 230, 230];
        // First the predictor of each channel, then its step, and then its two first samples, the second one before
        let number = |i: usize| i16::from_le_bytes([start[count + 2 * i], start[count + 2 * i + 1]]) as i32;
        let mut states = [([0; 2], 0, [0; 2]); 2];
        for (c, state) in states.iter_mut().enumerate().take(count) {
            let pair = self.coefficients.get(start[c] as usize).ok_or(Error::Invalid("ADPCM predictor"))?;
            *state = (*pair, number(c), [number(count + c), number(2 * count + c)]);
            out[c] = sample(state.2[1]);
            out[count + c] = sample(state.2[0]);
        }
        let codes = data.iter().flat_map(|b| [b >> 4, b & 15]);
        for (i, (code, out)) in codes.zip(&mut out[2 * count..]).enumerate() {
            let (pair, step, last) = &mut states[i % count];
            let predicted = (last[0] * pair[0] + last[1] * pair[1]) >> 8;
            let signed = (code as i32 ^ 8) - 8;
            let x = predicted.wrapping_add(signed.wrapping_mul(*step)).clamp(-32768, 32767);
            *step = (ADAPTATION[code as usize].wrapping_mul(*step) >> 8).max(16);
            *last = [x, last[0]];
            *out = sample(x);
        }
        Ok(())
    }
}

fn sample(x: i32) -> f32 {
    x as f32 / 32768.0
}

fn ima(start: &[u8], data: &[u8], count: usize, out: &mut [f32]) {
    const STEPS: [i32; 89] = [
        7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97,
        107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796,
        876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871,
        5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623,
        27086, 29794, 32767,
    ];
    for c in 0..count {
        // The first sample and the step come whole
        let first = &start[4 * c..];
        let (mut x, mut index) = (i16::from_le_bytes([first[0], first[1]]) as i32, first[2].min(88) as i32);
        out[c] = sample(x);
        let groups = data.chunks_exact(4 * count).flat_map(|group| &group[4 * c..4 * c + 4]);
        for (code, out) in groups.flat_map(|b| [b & 15, b >> 4]).zip(out[count..].iter_mut().skip(c).step_by(count)) {
            let step = STEPS[index as usize];
            // step * (code + 1/2) / 4, as the first hardware did it
            let mut change = step >> 3;
            for bit in 0..3 {
                if code & 4 >> bit != 0 {
                    change += step >> bit;
                }
            }
            x = (x + if code & 8 != 0 { -change } else { change }).clamp(-32768, 32767);
            index = (index + [-1, -1, -1, -1, 2, 4, 6, 8][code as usize & 7]).clamp(0, 88);
            *out = sample(x);
        }
    }
}

/// Reads a WAV file with ADPCM
pub struct Reader<R> {
    source: Source<R>,
    header: Header,
    /// Where the data is, and how much of it the file says that there is
    start: u64,
    size: u64,
    /// The next block, and its first sample
    next: u64,
    at: u64,
    /// The first sample to give
    from: u64,
    out: AudioBuffer,
}

impl<R: Read + Seek> Reader<R> {
    /// Opens a file
    pub fn open(reader: R) -> Result<Self> {
        let mut source = Source::new(reader);
        let start = source.bytes(0, 12)?;
        if start.len() < 12 || &start[..4] != b"RIFF" || &start[8..] != b"WAVE" {
            return Err(Error::Invalid("that is not a WAV file"));
        }
        let (mut at, mut header) = (12, None);
        loop {
            let chunk: [u8; 8] = source.bytes(at, 8)?.try_into().map_err(|_| Error::Truncated)?;
            let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as u64;
            match &chunk[..4] {
                b"fmt " => header = Header::parse(source.bytes(at + 8, size.min(4096) as usize)?)?,
                b"data" => {
                    let header = header.ok_or(Error::Unsupported("a WAV file without ADPCM"))?;
                    let out = AudioBuffer::default();
                    return Ok(Self { source, header, start: at + 8, size, next: 0, at: 0, from: 0, out });
                }
                _ => {}
            }
            // They start at even places
            at += 8 + size + size % 2;
        }
    }

    /// How the data is
    pub fn header(&self) -> &Header {
        &self.header
    }

    fn frames_in(&self, bytes: u64) -> u64 {
        let block = self.header.block_size as u64;
        bytes / block * self.header.frames(block as usize) as u64 + self.header.frames((bytes % block) as usize) as u64
    }

    /// Samples of each channel that the file says it has, in whole blocks: the last one can have some filling at the end
    pub fn frames(&self) -> u64 {
        self.frames_in(self.size)
    }

    /// The ones that it really has: fewer if it is cut short
    pub fn frames_present(&mut self) -> Result<u64> {
        let left = self.source.length()?.saturating_sub(self.start);
        Ok(self.frames_in(self.size.min(left)))
    }

    /// Which sample is the first one of what comes next. After an error it says how much was lost
    pub fn position(&self) -> u64 {
        self.at.max(self.from)
    }

    /// The next samples, or `None` at the end. After an error, the next call goes on with what follows
    pub fn next_frame(&mut self) -> Result<Option<&AudioBuffer>> {
        let size = self.header.block_size as u64;
        let place = self.next * size;
        let block = self.source.bytes(self.start + place, size.min(self.size.saturating_sub(place)) as usize)?;
        let frames = self.header.frames(block.len()) as u64;
        if frames == 0 {
            return Ok(None);
        }
        let skip = self.from.saturating_sub(self.at) as usize;
        self.next += 1;
        self.at += frames;
        self.header.decode(block, &mut self.out)?;
        let skip = (skip * self.out.channels.count()).min(self.out.samples.len());
        self.out.samples.drain(..skip);
        Ok(Some(&self.out).filter(|out| !out.samples.is_empty()))
    }

    /// Goes to a sample: the next ones will be from it on
    pub fn seek(&mut self, frame: u64) -> Result<()> {
        self.from = frame.min(self.frames());
        let whole = self.header.frames(self.header.block_size) as u64;
        self.next = self.from / whole;
        self.at = self.next * whole;
        Ok(())
    }
}
