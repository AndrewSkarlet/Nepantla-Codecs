// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! AMR (adaptive multi-rate), the codec for voice of mobile phones: narrowband, up to 4 kHz, and wideband, up to 7 kHz.
//!
//! The decoders are a port of the ones of OpenCORE (opencore-amr), which are under the Apache License 2.0, and so are the
//! files that say so. They give the same samples, bit by bit, except where the original is wrong (see the README).
//!
//! A [`Reader`] is for files (`.amr` and `.awb`, and also 3GP and MP4), and a [`Decoder`] for the packets of other containers.
//!
//! ```no_run
//! use nepantla_codecs::amr::Reader;
//!
//! let mut reader = Reader::open(std::fs::File::open("voice.amr")?)?;
//! while let Some(audio) = reader.next_frame()? {
//!     println!("{} Hz, {} frames", audio.sample_rate(), audio.frames());
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod narrow;
mod ops;
mod pauses;
mod wide;

use std::io::{Read, Seek};

use self::narrow::Narrow;
use self::wide::Wide;
use crate::mp4::Samples;
use crate::source::Source;
use crate::{AudioBuffer, Channels, Error, Result};

/// What a frame is
#[derive(Clone, Copy, PartialEq)]
enum Received {
    Speech,
    SpeechBad,
    /// The first frame after the voice, which only says that there is noise
    NoiseFirst,
    /// What the noise is like
    NoiseUpdate,
    NoiseBad,
    Nothing,
    Lost,
}

/// Which one of the two codecs it is
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    /// AMR, or AMR-NB: at 8 kHz, from 4.75 to 12.2 kbit/s. It is `samr` in MP4
    Narrow,
    /// AMR-WB, or G.722.2: at 16 kHz, from 6.6 to 23.85 kbit/s. It is `sawb` in MP4
    Wide,
}

impl Band {
    /// Sample rate, in Hz
    pub fn sample_rate(self) -> u32 {
        match self {
            Self::Narrow => 8_000,
            Self::Wide => 16_000,
        }
    }

    /// Samples of each frame, which always lasts 20 ms
    pub fn frame_length(self) -> usize {
        match self {
            Self::Narrow => narrow::FRAME,
            Self::Wide => wide::FRAME_OUT,
        }
    }

    /// The size of a frame in bytes, with the first one, which is the one that says it
    pub fn frame_size(self, first: u8) -> Result<usize> {
        let sizes = match self {
            Self::Narrow => &narrow::SIZES,
            Self::Wide => &wide::SIZES,
        };
        sizes[first as usize >> 3 & 15].map(|size| 1 + size).ok_or(Error::Invalid("AMR frame type"))
    }
}

enum Inner {
    Narrow(Box<Narrow>),
    Wide(Box<Wide>),
}

/// Decodes frames
pub struct Decoder {
    band: Band,
    inner: Inner,
    out: AudioBuffer,
}

impl Decoder {
    /// A decoder that has heard nothing yet
    pub fn new(band: Band) -> Self {
        let inner = match band {
            Band::Narrow => Inner::Narrow(Box::new(Narrow::new())),
            Band::Wide => Inner::Wide(Box::new(Wide::new())),
        };
        Self { band, inner, out: AudioBuffer::default() }
    }

    /// Forgets what came before. For when the next frame does not follow the last one
    pub fn reset(&mut self) {
        *self = Self::new(self.band);
    }

    /// Decodes a frame as files have it: a byte that says which one it is, and its data. A packet of MP4 can have several
    /// of them, one after another.
    ///
    /// A frame that says that it is damaged is hidden with what came before
    pub fn decode(&mut self, packet: &[u8]) -> Result<&AudioBuffer> {
        self.start();
        let mut rest = packet;
        while let Some(first) = rest.first() {
            let size = self.band.frame_size(*first)?;
            let frame = rest.get(..size).ok_or(Error::Truncated)?;
            self.frame(*first as usize >> 3 & 15, first & 4 != 0, &frame[1..]);
            rest = &rest[size..];
        }
        Ok(&self.out)
    }

    /// Makes up a frame that never came, with what came before
    pub fn conceal(&mut self) -> &AudioBuffer {
        self.start();
        self.frame(15, false, &[]);
        &self.out
    }

    fn start(&mut self) {
        self.out.clear();
        (self.out.sample_rate, self.out.channels) = (self.band.sample_rate(), Channels::FRONT_CENTER);
    }

    fn frame(&mut self, kind: usize, good: bool, data: &[u8]) {
        let mut put = |samples: &[i16]| self.out.samples.extend(samples.iter().map(|x| *x as f32 / 32768.0));
        match &mut self.inner {
            Inner::Narrow(decoder) => {
                let mut out = [0; narrow::FRAME];
                decoder.decode(kind, good, data, &mut out);
                put(&out);
            }
            Inner::Wide(decoder) => {
                let mut out = [0; wide::FRAME_OUT];
                decoder.decode(kind, good, data, &mut out);
                put(&out);
            }
        }
    }
}

/// How many frames there are between two of the index: a second
const STEP: u64 = 50;

/// After a jump, it decodes this many frames of voice before the place, for the decoder to have what it needs. After a
/// pause, the voice starts from how loud it was before it
const RUN_UP: u64 = 50;

/// A pause longer than this, in frames, is not worth it
const LONGEST_PAUSE: u64 = 1500;

/// Reads a file: `.amr`, `.awb`, or a 3GP or MP4 with a track of AMR
pub struct Reader<R> {
    source: Source<Samples<R>>,
    is_mp4: bool,
    decoder: Decoder,
    /// Where one of each [`STEP`] frames is
    index: Vec<u64>,
    /// How many there are
    count: u64,
    /// The next one, and where it is
    next: u64,
    at: u64,
    /// The first sample to give
    from: u64,
    out: AudioBuffer,
}

impl<R: Read + Seek> Reader<R> {
    /// Opens a file. It goes through all of it, because only so it knows how long it is. A 3GP or MP4 that was written in
    /// fragments is not supported
    pub fn open(mut reader: R) -> Result<Self> {
        let start = Source::new(&mut reader).bytes(0, 15)?.to_vec();
        let is_mp4 = matches!(start.get(4..8), Some(b"ftyp" | b"moov"));
        if is_mp4 {
            // Its samples are frames as in a file, without what goes before them (3GPP TS 26.244)
            let track = Samples::of_track(reader, &[*b"samr", *b"sawb"])?;
            let (codec, samples) = track.ok_or(Error::Invalid("an MP4 without AMR"))?;
            let band = if &codec == b"samr" { Band::Narrow } else { Band::Wide };
            return Self::of_frames(Source::new(samples), band, 0, is_mp4);
        }
        let (band, start) = if start.starts_with(b"#!AMR\n") {
            (Band::Narrow, 6)
        } else if start.starts_with(b"#!AMR-WB\n") {
            (Band::Wide, 9)
        } else if start.starts_with(b"#!AMR_MC1.0\n") || start.starts_with(b"#!AMR-WB_MC1.0\n") {
            return Err(Error::Unsupported("AMR with several channels"));
        } else {
            return Err(Error::Invalid("that is not an AMR file"));
        };
        Self::of_frames(Source::new(Samples::whole(reader)), band, start, is_mp4)
    }

    fn of_frames(mut source: Source<Samples<R>>, band: Band, start: u64, is_mp4: bool) -> Result<Self> {
        let (mut index, mut count, mut at) = (Vec::new(), 0, start);
        let length = source.length()?;
        // What comes after something that is not a frame can not be read, nor can the last one if a part of it is missing
        while let Some(size) = source.bytes(at, 1)?.first().and_then(|first| band.frame_size(*first).ok()) {
            if at + size as u64 > length {
                break;
            }
            if count % STEP == 0 {
                index.push(at);
            }
            count += 1;
            at += size as u64;
        }
        let decoder = Decoder::new(band);
        Ok(Self { source, is_mp4, decoder, index, count, next: 0, at: start, from: 0, out: AudioBuffer::default() })
    }

    /// Which one of the two codecs it is
    pub fn band(&self) -> Band {
        self.decoder.band
    }

    /// Whether it is a 3GP or MP4
    pub fn is_mp4(&self) -> bool {
        self.is_mp4
    }

    /// Samples in the whole file
    pub fn frames(&self) -> u64 {
        self.count * self.band().frame_length() as u64
    }

    /// Which sample is the first one of what comes next
    pub fn position(&self) -> u64 {
        (self.next * self.band().frame_length() as u64).max(self.from)
    }

    /// The next samples, or `None` at the end
    pub fn next_frame(&mut self) -> Result<Option<&AudioBuffer>> {
        let length = self.band().frame_length() as u64;
        while self.next < self.count {
            let first = self.source.bytes(self.at, 1)?.first().copied().ok_or(Error::Truncated)?;
            let size = self.band().frame_size(first)?;
            let frame = self.source.bytes(self.at, size)?;
            let audio = self.decoder.decode(frame)?;
            let start = self.next * length;
            self.next += 1;
            self.at += size as u64;
            if self.from < start + length {
                self.out.clear();
                (self.out.sample_rate, self.out.channels) = (audio.sample_rate(), audio.channels());
                self.out.samples.extend_from_slice(&audio.samples()[self.from.saturating_sub(start) as usize..]);
                return Ok(Some(&self.out));
            }
        }
        Ok(None)
    }

    /// Goes to a sample: the next ones will be from it on. They are not exactly the ones that there would be without the
    /// jump, but the difference is only heard in noise, which is random
    pub fn seek(&mut self, frame: u64) -> Result<()> {
        self.decoder.reset();
        self.from = frame.min(self.frames());
        let target = self.from / self.band().frame_length() as u64;
        let most = target.saturating_sub(RUN_UP + LONGEST_PAUSE) / STEP;
        for step in (most..=target / STEP).rev() {
            let Some(at) = self.index.get(step as usize) else { continue };
            (self.next, self.at) = (step * STEP, *at);
            if self.voice_until(target)? >= RUN_UP {
                break;
            }
        }
        Ok(())
    }

    /// How many frames of voice there are between the next one and another
    fn voice_until(&mut self, target: u64) -> Result<u64> {
        let (mut at, mut voice) = (self.at, 0);
        let kinds = if self.band() == Band::Narrow { 8 } else { 9 };
        for _ in self.next..target {
            let first = self.source.bytes(at, 1)?.first().copied().ok_or(Error::Truncated)?;
            voice += ((first >> 3 & 15) < kinds) as u64;
            at += self.band().frame_size(first)? as u64;
        }
        Ok(voice)
    }
}
