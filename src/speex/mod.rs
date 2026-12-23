// Ported to Rust from libspeex 1.2.1 (speex_header.c, stereo.c, speex.c and the way speexdec.c reads files).
// Copyright 2002-2008 Xiph.org Foundation, Jean-Marc Valin, David Rowe and others. All rights reserved.
// Under their 3-clause BSD licence, which is in LICENSES/Speex.txt

//! Speex, a codec for voice: narrowband (4 kHz), wideband (8 kHz) and ultra-wideband (16 kHz), mono and stereo.
//!
//! A port of the decoder of libspeex, in its floating point version, which is under a 3-clause BSD licence and so is this
//! module. What that library has for calls is not here: hiding the packets that are lost.
//!
//! A [`Reader`] is for files (`.spx`), and a [`Decoder`] for the packets of other containers.
//!
//! ```no_run
//! use nepantla_codecs::speex::Reader;
//!
//! let mut reader = Reader::open(std::fs::File::open("voice.spx")?)?;
//! while let Some(audio) = reader.next_frame()? {
//!     println!("{} Hz, {} frames", audio.sample_rate(), audio.frames());
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod filters;
mod high;
mod narrow;
mod tables;

use std::collections::VecDeque;
use std::io::{Read, Seek};

use self::high::{Below, High};
use self::narrow::{Narrow, Start, FRAME};
use crate::bits::BitReader;
use crate::ogg::{Ogg, Page};
use crate::{AudioBuffer, Channels, Error, Result};

/// The first packet of a stream
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// Sample rate, in Hz
    pub sample_rate: u32,
    /// Mono or stereo
    pub channels: Channels,
    /// 0 is narrowband, 1 wideband and 2 ultra-wideband
    pub mode: u8,
    /// How many frames there are in each packet
    pub frames_per_packet: u32,
    /// How many packets there are between the comments, which are the second one, and the audio
    pub extra_headers: u32,
}

impl Header {
    /// Reads the first packet
    pub fn parse(packet: &[u8]) -> Result<Self> {
        if !packet.starts_with(b"Speex   ") {
            return Err(Error::Invalid("that is not Speex"));
        }
        let numbers = packet.get(28..80).ok_or(Error::Truncated)?;
        let number =
            |i: usize| u32::from_le_bytes([numbers[4 * i], numbers[4 * i + 1], numbers[4 * i + 2], numbers[4 * i + 3]]);
        // The version of the header, its size, the rate, the mode, the version of the stream, the channels, the bit rate,
        // the size of a frame, whether it is variable, the frames in a packet and the extra headers
        if number(0) > 1 || number(4) != 4 {
            return Err(Error::Unsupported("another version of Speex"));
        }
        let (sample_rate, mode, frames) = (number(2), number(3), number(9));
        if !(1..=192_000).contains(&sample_rate) || mode > 2 || frames > 1000 {
            return Err(Error::Invalid("Speex header"));
        }
        Ok(Self {
            sample_rate,
            channels: if number(5) == 2 { Channels::STEREO } else { Channels::FRONT_CENTER },
            mode: mode as u8,
            frames_per_packet: frames.max(1),
            extra_headers: number(10),
        })
    }

    /// Samples of each frame
    fn frame(&self) -> usize {
        FRAME << self.mode
    }

    fn packet_size(&self) -> u64 {
        self.frame() as u64 * self.frames_per_packet as u64
    }

    /// How many samples late the encoder and the decoder are
    fn delays(&self) -> (u64, u64) {
        [(40, 40), (143, 80), (349, 160)][self.mode as usize]
    }
}

/// Decodes the packets of a stream
pub struct Decoder {
    header: Header,
    narrow: Narrow,
    high: Vec<High>,
    stereo: Stereo,
    out: AudioBuffer,
}

impl Decoder {
    /// A decoder for the stream of a header
    pub fn new(header: &Header) -> Self {
        Self {
            header: header.clone(),
            narrow: Narrow::new(header.mode > 0),
            high: (0..header.mode).map(|i| High::new(FRAME << i)).collect(),
            stereo: Stereo::default(),
            out: AudioBuffer::default(),
        }
    }

    /// Forgets what came before. For when the next packet does not follow the last one
    pub fn reset(&mut self) {
        *self = Self::new(&self.header);
    }

    /// Decodes a packet, with all its frames
    pub fn decode(&mut self, packet: &[u8]) -> Result<&AudioBuffer> {
        self.out.clear();
        (self.out.sample_rate, self.out.channels) = (self.header.sample_rate, self.header.channels);
        let mut b = BitReader::new(packet);
        let mut frame = vec![0.0; self.header.frame()];
        for _ in 0..self.header.frames_per_packet {
            if !self.frame(&mut b, &mut frame)? {
                break;
            }
            // The library has the samples as whole numbers of 16 bits
            frame.iter_mut().for_each(|x| *x /= 32768.0);
            if self.header.channels == Channels::STEREO {
                self.stereo.split(&frame, &mut self.out.samples);
            } else {
                self.out.samples.extend(&frame);
            }
        }
        Ok(&self.out)
    }

    /// `false` if there are no more frames
    fn frame(&mut self, b: &mut BitReader<'_>, out: &mut [f32]) -> Result<bool> {
        let mode = loop {
            match narrow::next_start(b)? {
                Start::Mode(mode) => break mode,
                Start::Stereo(bits) => self.stereo.set(bits),
                Start::End => return Ok(false),
            }
        };
        self.narrow.decode(b, mode, &mut out[..FRAME])?;
        let mut below = Below {
            silent: self.narrow.silent,
            at_the_top: self.narrow.at_the_top,
            innovation: &self.narrow.innovation,
            loudness: self.narrow.loudness(),
        };
        for (i, high) in self.high.iter_mut().enumerate() {
            let silent = below.silent;
            high.decode(b, below, &mut out[..FRAME << (i + 1)])?;
            below =
                Below { silent, at_the_top: high.at_the_top, innovation: &high.innovation, loudness: high.loudness };
        }
        Ok(true)
    }
}

/// Stereo is mono with how loud each side is
struct Stereo {
    left: f32,
    right: f32,
    smooth: [f32; 2],
}

impl Default for Stereo {
    fn default() -> Self {
        let mut stereo = Self { left: 0.0, right: 0.0, smooth: [1.0; 2] };
        stereo.sides(1.0, 0.5);
        stereo
    }
}

impl Stereo {
    fn set(&mut self, bits: u32) {
        let more = (bits >> 2 & 31) as f64 * 0.25;
        let balance = if bits & 0x80 != 0 { -more } else { more }.exp() as f32;
        self.sides(balance, [0.25, 0.315, 0.397, 0.5][bits as usize & 3]);
    }

    fn sides(&mut self, balance: f32, ratio: f32) {
        self.right = 1.0 / (ratio * (1.0 + balance)).sqrt();
        self.left = balance.sqrt() * self.right;
    }

    fn split(&mut self, mono: &[f32], out: &mut Vec<f32>) {
        let from = out.len();
        out.resize(from + 2 * mono.len(), 0.0);
        // From the end to the start, as the library does it
        for (two, x) in out[from..].chunks_exact_mut(2).zip(mono).rev() {
            self.smooth[0] = self.smooth[0] * 0.98 + self.left * 0.02;
            self.smooth[1] = self.smooth[1] * 0.98 + self.right * 0.02;
            two.copy_from_slice(&[self.smooth[0] * x, self.smooth[1] * x]);
        }
    }
}

/// After a jump, it decodes this many samples of narrowband before the place, for the filters to have what they need
const RUN_UP: u64 = 4000;

/// Reads a Speex file, which is an Ogg
pub struct Reader<R> {
    ogg: Ogg<R>,
    header: Header,
    comments: Vec<u8>,
    decoder: Decoder,
    /// Samples of each channel in the file, if it says how many
    frames: Option<u64>,
    /// Where the first page with audio is
    start: u64,
    /// The packets that are left of the last page
    packets: VecDeque<Vec<u8>>,
    /// Which sample is the first one of the next packet: the first ones of the file are negative, and are not heard
    next: i64,
    /// The first sample to give
    from: u64,
    out: AudioBuffer,
}

impl<R: Read + Seek> Reader<R> {
    /// Reads the headers of a file
    pub fn open(reader: R) -> Result<Self> {
        let ogg = Ogg::open(reader, |packet| packet.starts_with(b"Speex   "))?;
        let mut ogg = ogg.ok_or(Error::Invalid("that is not an Ogg with Speex"))?;
        let mut headers = VecDeque::new();
        let mut header = None;
        // The audio always starts in a new page
        let header = loop {
            headers.extend(ogg.next_page()?.ok_or(Error::Truncated)?.packets);
            if let (None, Some(first)) = (&header, headers.front()) {
                header = Some(Header::parse(first)?);
            }
            if let Some(h) = header.take_if(|h| headers.len() as u64 >= 2 + h.extra_headers as u64) {
                break h;
            }
        };
        let start = ogg.position();
        // The last samples can still be inside the decoder when the file ends
        let frames = ogg.end()?.filter(|end| end.granule > 0).map(|end| {
            let size = end.packets * header.packet_size();
            let (encoder, decoder) = header.delays();
            let whole = match end.before.filter(|before| *before > 0) {
                Some(before) => (before + size).saturating_sub(decoder),
                None => size.saturating_sub(encoder + decoder),
            };
            end.granule.min(whole)
        });
        let mut reader = Self {
            decoder: Decoder::new(&header),
            ogg,
            comments: headers.swap_remove_back(1).unwrap_or_default(),
            header,
            frames,
            start,
            packets: VecDeque::new(),
            next: 0,
            from: 0,
            out: AudioBuffer::default(),
        };
        reader.seek(0)?;
        Ok(reader)
    }

    /// What the file says about itself
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// The second packet, with the comments: they are like the ones of Vorbis, without anything in front
    pub fn comments(&self) -> &[u8] {
        &self.comments
    }

    /// Samples of each channel in the whole file, if it is known
    pub fn frames(&self) -> Option<u64> {
        self.frames
    }

    /// Which sample is the first one of what comes next. After an error it says how much was lost
    pub fn position(&self) -> u64 {
        let next = (self.next.max(0) as u64).max(self.from);
        next.min(self.frames.unwrap_or(u64::MAX))
    }

    /// The next samples, or `None` at the end. After an error, the next call goes on with what follows
    pub fn next_frame(&mut self) -> Result<Option<&AudioBuffer>> {
        loop {
            if self.frames.is_some_and(|frames| self.next >= frames as i64 || self.from >= frames) {
                return Ok(None);
            }
            let Some(packet) = self.packets.pop_front() else {
                match self.ogg.next_page()? {
                    Some(page) => self.packets.extend(page.packets),
                    None => return Ok(None),
                }
                continue;
            };
            let start = self.next;
            self.next += self.header.packet_size() as i64;
            let audio = self.decoder.decode(&packet)?;
            let (count, end) = (audio.channels().count(), start + audio.frames() as i64);
            let from = (self.from as i64).clamp(start, end);
            let to = self.frames.map_or(end, |frames| (frames as i64).clamp(from, end));
            if from < to {
                self.out.clear();
                (self.out.sample_rate, self.out.channels) = (audio.sample_rate(), audio.channels());
                let range = (from - start) as usize * count..(to - start) as usize * count;
                self.out.samples.extend_from_slice(&audio.samples()[range]);
                return Ok(Some(&self.out));
            }
        }
    }

    /// Goes to a sample: the next ones will be from it on. They are not exactly the ones that there would be without the
    /// jump, but the difference is only heard in noise, which is random
    pub fn seek(&mut self, frame: u64) -> Result<()> {
        let frame = frame.min(self.frames.unwrap_or(u64::MAX));
        self.decoder.reset();
        self.packets.clear();
        self.from = frame;
        let target = frame.saturating_sub(RUN_UP << self.header.mode);
        let found = if target > 0 { self.ogg.seek(target, self.start)? } else { None };
        if found.is_none() {
            self.ogg.go_to(self.start);
        }
        let Some(page) = self.ogg.next_page()? else { return Ok(()) };
        self.next = self.first_sample(&page, found);
        self.packets.extend(page.packets);
        Ok(())
    }

    /// Which sample is the first one of a page. `before` is the granule of the page before, if there is one
    fn first_sample(&self, page: &Page, before: Option<u64>) -> i64 {
        let (encoder, decoder) = self.header.delays();
        let (encoder, decoder) = (encoder as i64, decoder as i64);
        let size = (page.packets.len() as u64 * self.header.packet_size()) as i64;
        let from_the_end = page.granule.map(|granule| granule as i64 - size);
        match (before, from_the_end) {
            // The granule of the last page is where the audio ends, and not the packets
            (Some(before), _) if page.last => before as i64 - decoder,
            (Some(before), None) => before as i64 - decoder,
            (_, Some(start)) if !page.last => start.min(before.map_or(0, |_| i64::MAX)) - decoder,
            // There is only one page
            _ => -encoder - decoder,
        }
    }
}
