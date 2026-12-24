// Ported to Rust from libmpcdec r495 (mpc_demux.c, streaminfo.c and mpc_decoder.c).
// Copyright (c) 2005-2009, The Musepack Development Team. All rights reserved.
// Under their 3-clause BSD licence, which is in LICENSES/Musepack.txt

//! Musepack, stream versions 7 and 8 (`.mpc`, `.mp+`, `.mpp`).
//!
//! A port of libmpcdec, the library of the Musepack project, which is under a 3-clause BSD licence and so is this
//! module. It gives the same samples as that library.
//!
//! ```no_run
//! use nepantla_codecs::musepack::Reader;
//!
//! let mut reader = Reader::open(std::fs::File::open("song.mpc")?)?;
//! println!("{} Hz, {} frames", reader.info().sample_rate, reader.info().frames);
//! reader.seek(44_100)?;
//! while let Some(audio) = reader.next_frame()? {
//!     // audio.samples()
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod frame;
mod synthesis;
mod tables;
#[cfg(test)]
mod tests;

use std::io::{Read, Seek};

use self::frame::{FrameDecoder, SLOTS};
use self::synthesis::{Synthesis, DELAY};
use crate::bits::BitReader;
use crate::source::Source;
use crate::{AudioBuffer, Channels, Error, Result};

/// Samples in a frame
const FRAME: u64 = 32 * SLOTS as u64;

/// In version 7 the scale factors depend on the frames before, so a jump starts this many before
const RUN_UP: u64 = 32;

/// How many frames there are between two known positions of version 7, as a power of two
const KNOWN_EACH: u32 = 6;

/// What a file says about itself
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    /// 7 or 8
    pub stream_version: u8,
    /// Sample rate, in Hz
    pub sample_rate: u32,
    /// Mono or stereo
    pub channels: Channels,
    /// Samples of each channel in the whole file, without the ones that the encoder added
    pub frames: u64,
    /// How loud it is, if it was measured
    pub replay_gain: ReplayGain,
}

/// How loud a song is. The files have their own numbers, and here they are as in the ReplayGain tags
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReplayGain {
    /// What to add to the song for it to be as loud as others, in dB
    pub track_gain: Option<f32>,
    /// The highest sample of the song: 1.0 is the full scale
    pub track_peak: Option<f32>,
    /// What to add to the whole album, in dB
    pub album_gain: Option<f32>,
    /// The highest sample of the album
    pub album_peak: Option<f32>,
}

/// Reads a Musepack file
pub struct Reader<R> {
    source: Source<R>,
    info: Info,
    /// Where the first byte of the stream is, after an ID3v2 tag
    header: u64,
    /// Frames in a packet of version 8, as a power of two
    packet_power: u32,
    /// Samples of silence that were added at the start
    silence: u64,
    /// Samples with that silence
    samples: u64,
    /// Where some frames are: in version 7 in bits from the header, and in version 8 in bytes from the start
    known: Vec<u64>,
    known_power: u32,

    frames: FrameDecoder,
    synthesis: Synthesis,
    /// The next frame, and where it is
    next: u64,
    position: u64,
    /// What is left of a packet of version 8: its data, how many bits were read and how many frames it still has
    packet: Vec<u8>,
    packet_bits: usize,
    packet_frames: u64,
    /// The first sample to give
    from: u64,
    out: AudioBuffer,
}

impl<R: Read + Seek> Reader<R> {
    /// Reads the header of a file
    pub fn open(reader: R) -> Result<Self> {
        let mut source = Source::new(reader);
        let header = after_id3v2(source.bytes(0, 10)?);
        let start = source.bytes(header, 32)?;
        let h = match start.get(..4).ok_or(Error::Truncated)? {
            [b'M', b'P', b'+', version] if version & 15 == 7 => Header::read_7(&swap_words(start))?,
            [b'M', b'P', b'+', _] => return Err(Error::Unsupported("Musepack before stream version 7")),
            b"MPCK" => Header::read_8(&mut source, header)?,
            _ => return Err(Error::Invalid("that is not Musepack")),
        };
        if !(1..32).contains(&h.highest) || h.channels > 2 {
            return Err(Error::Invalid("Musepack header"));
        }
        let info = Info {
            stream_version: h.version,
            sample_rate: h.sample_rate,
            channels: if h.channels == 1 { Channels::FRONT_CENTER } else { Channels::STEREO },
            frames: h.samples.saturating_sub(h.silence),
            replay_gain: h.replay_gain,
        };
        Ok(Self {
            source,
            info,
            header,
            packet_power: h.packet_power,
            silence: h.silence,
            samples: h.samples,
            known_power: if h.version == 7 { KNOWN_EACH } else { h.known_power },
            position: h.first,
            known: if h.known.is_empty() { vec![h.first] } else { h.known },
            frames: FrameDecoder::new(h.highest, h.mid_side),
            synthesis: Synthesis::new(),
            next: 0,
            packet: Vec::new(),
            packet_bits: 0,
            packet_frames: 0,
            from: h.silence,
            out: AudioBuffer::default(),
        })
    }

    /// What the file says about itself
    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Which sample is the first one of what comes next. After an error it says how much was lost
    pub fn position(&self) -> u64 {
        let next = (self.next * FRAME).saturating_sub(DELAY).max(self.from);
        next.saturating_sub(self.silence).min(self.info.frames)
    }

    /// The next samples, or `None` at the end. They are never clipped, and there are not always the same number.
    ///
    /// After an error, the next call goes on with what follows
    pub fn next_frame(&mut self) -> Result<Option<&AudioBuffer>> {
        loop {
            // The filter gives each frame late
            let start = self.next * FRAME;
            if start >= self.samples + DELAY || self.from >= self.samples {
                return Ok(None);
            }
            let found = match self.info.stream_version {
                7 => self.read_7()?,
                _ => self.read_8()?,
            };
            if !found {
                return Ok(None);
            }
            // Before the place of a jump, the frames are only for what the next ones need of them
            if start + FRAME <= self.from {
                continue;
            }
            let from = (self.from + DELAY).max(start) - start;
            let to = (self.samples + DELAY).min(start + FRAME) - start;
            self.synthesize(from as usize, to as usize);
            if !self.out.samples.is_empty() {
                return Ok(Some(&self.out));
            }
        }
    }

    /// Goes to a sample: the next ones will be from it on, and the same as without the jump. Two things can be a little
    /// different, as in the original library: the noise of the lowest qualities, which is random, and, in version 7,
    /// some sub-band whose loudness has not changed much in the last 32 frames
    pub fn seek(&mut self, frame: u64) -> Result<()> {
        self.from = frame.min(self.info.frames) + self.silence;
        let wanted = self.from / FRAME;
        self.synthesis.reset();
        self.packet_frames = 0;
        if self.info.stream_version == 7 {
            let first = wanted.saturating_sub(RUN_UP);
            self.walk_7(first)?;
            self.frames.restart(self.next == 0);
        } else {
            self.walk_8(wanted >> self.packet_power << self.packet_power)?;
        }
        Ok(())
    }

    fn synthesize(&mut self, from: usize, to: usize) {
        self.out.clear();
        (self.out.sample_rate, self.out.channels) = (self.info.sample_rate, self.info.channels);
        let count = self.info.channels.count();
        self.out.samples.resize(FRAME as usize * count, 0.0);
        for (slot, out) in self.out.samples.chunks_exact_mut(32 * count).enumerate() {
            let bands = self.frames.bands(slot);
            for (channel, bands) in bands.iter().enumerate().take(count) {
                let samples = self.synthesis.run(channel, bands);
                out[channel..].iter_mut().step_by(count).zip(samples).for_each(|(o, s)| *o = s);
            }
        }
        self.out.samples.truncate(to * count);
        self.out.samples.drain(..from.min(to) * count);
    }

    /// The bits of version 7 from a position on: the bytes of each 32 are the other way round
    fn bits_7(&mut self, position: u64, bits: u64) -> Result<(Vec<u8>, usize)> {
        let word = position / 32;
        let words = (position + bits).div_ceil(32) - word;
        let bytes = self.source.bytes(self.header + word * 4, words as usize * 4)?;
        Ok((swap_words(bytes), (position % 32) as usize))
    }

    /// How many bits the frame at `position` has, after the 20 of this number. `None` at the end of the file
    fn frame_bits(&mut self, position: u64) -> Result<Option<u64>> {
        let (data, skip) = self.bits_7(position, 20)?;
        let mut b = BitReader::new(&data);
        Ok(b.skip(skip).and_then(|()| b.read(20)).ok().filter(|bits| *bits > 0).map(u64::from))
    }

    fn read_7(&mut self) -> Result<bool> {
        let Some(bits) = self.frame_bits(self.position)? else {
            // The last samples can still be in the filter
            let ended = self.next * FRAME >= self.samples;
            if ended {
                self.frames.silence();
                self.next += 1;
            }
            return Ok(ended);
        };
        let (data, skip) = self.bits_7(self.position + 20, bits)?;
        // After the last one there is how many samples it has, which is also in the header
        let last = (self.next + 1) * FRAME >= self.samples && self.next * FRAME < self.samples;
        self.remember();
        self.position += 20 + bits + if last { 11 } else { 0 };
        self.next += 1;
        let mut b = BitReader::new(&data);
        b.skip(skip)?;
        let left = b.left();
        self.frames.read_7(&mut b)?;
        if (left - b.left()) as u64 != bits {
            return Err(Error::Invalid("size of a frame"));
        }
        Ok(true)
    }

    /// Goes to a frame of version 7
    fn walk_7(&mut self, frame: u64) -> Result<()> {
        self.jump_to_known(frame);
        while self.next < frame {
            let Some(bits) = self.frame_bits(self.position)? else { break };
            self.remember();
            self.position += 20 + bits;
            self.next += 1;
        }
        Ok(())
    }

    /// The last known position up to a frame
    fn jump_to_known(&mut self, frame: u64) {
        let index = ((frame >> self.known_power) as usize).min(self.known.len() - 1);
        self.next = (index as u64) << self.known_power;
        self.position = self.known[index];
    }

    /// If the next position is the one that follows the known ones, keeps it
    fn remember(&mut self) {
        if self.next == (self.known.len() as u64) << self.known_power {
            self.known.push(self.position);
        }
    }

    fn read_8(&mut self) -> Result<bool> {
        if self.packet_frames == 0 {
            let packet = self.audio_packet();
            if packet.is_err() {
                // Without the size of this one there is no way to find the next one
                self.from = self.samples;
            }
            let Some((position, size)) = packet? else { return Ok(false) };
            self.remember();
            let data = self.source.bytes(position, size)?;
            self.packet.clear();
            self.packet.extend(data);
            self.packet_bits = 0;
            self.packet_frames = 1 << self.packet_power;
            self.position = position + size as u64;
        }
        let first = self.packet_bits == 0;
        let mut b = BitReader::new(&self.packet);
        b.skip(self.packet_bits)?;
        if let Err(error) = self.frames.read_8(&mut b, first) {
            // Nothing else of the packet can be read
            self.next += self.packet_frames;
            self.packet_frames = 0;
            return Err(error);
        }
        self.packet_bits = self.packet.len() * 8 - b.left();
        self.packet_frames -= 1;
        self.next += 1;
        Ok(true)
    }

    /// Where the data of the next packet with audio is, and its size. `None` if there are no more
    fn audio_packet(&mut self) -> Result<Option<(u64, usize)>> {
        loop {
            let Some(p) = Packet::read(&mut self.source, self.position)? else { return Ok(None) };
            match &p.key {
                b"AP" => return Ok(Some((p.data, p.size))),
                b"SE" => return Ok(None),
                _ => self.position = p.data + p.size as u64,
            }
        }
    }

    /// Goes to a frame of version 8, which has to be the first one of a packet
    fn walk_8(&mut self, frame: u64) -> Result<()> {
        self.jump_to_known(frame);
        // The table of the file can be wrong
        let right = Packet::read(&mut self.source, self.position).is_ok_and(|p| p.is_some());
        if !right && self.next > 0 {
            self.known.truncate(1);
            self.jump_to_known(frame);
        }
        while self.next < frame {
            let Some((position, size)) = self.audio_packet()? else { break };
            self.remember();
            self.position = position + size as u64;
            self.next += 1 << self.packet_power;
        }
        Ok(())
    }
}

/// The header of either version
struct Header {
    version: u8,
    sample_rate: u32,
    channels: u32,
    highest: usize,
    mid_side: bool,
    samples: u64,
    silence: u64,
    packet_power: u32,
    replay_gain: ReplayGain,
    /// Where the first frame is
    first: u64,
    known: Vec<u64>,
    known_power: u32,
}

const RATES: [u32; 4] = [44_100, 48_000, 37_800, 32_000];

impl Header {
    fn read_7(data: &[u8]) -> Result<Self> {
        let mut b = BitReader::new(data);
        b.skip(32)?;
        let frames = b.read(32)? as u64;
        b.skip(1)?;
        let mid_side = b.flag()?;
        let highest = b.read(6)? as usize;
        b.skip(4 + 2)?;
        let sample_rate = RATES[b.read(2)? as usize];
        b.skip(16)?;
        // In hundredths of dB, and the peak as a sample of 16 bits
        let mut gain = || -> Result<_> {
            let (gain, peak) = (b.signed(16)?, b.read(16)?);
            let gain = (gain != 0).then_some(gain as f32 / 100.0);
            Ok((gain, (peak != 0).then_some(peak as f32 / 32768.0)))
        };
        let ((track_gain, track_peak), (album_gain, album_peak)) = (gain()?, gain()?);
        let exact = b.flag()?;
        let last = match b.read(11)? as u64 {
            0 => FRAME,
            last => last,
        };
        if last > FRAME || frames == 0 {
            return Err(Error::Invalid("Musepack header"));
        }
        b.skip(1 + 19 + 8)?;
        Ok(Self {
            version: 7,
            sample_rate,
            channels: 2,
            highest,
            mid_side,
            // The old ones do not say how many samples the last frame has
            samples: frames * FRAME - if exact { FRAME - last } else { DELAY },
            silence: 0,
            packet_power: 0,
            replay_gain: ReplayGain { track_gain, track_peak, album_gain, album_peak },
            first: (data.len() * 8 - b.left()) as u64,
            known: Vec::new(),
            known_power: 0,
        })
    }

    fn read_8<R: Read + Seek>(source: &mut Source<R>, start: u64) -> Result<Self> {
        let mut header: Option<Self> = None;
        let mut gain = ReplayGain::default();
        let mut table = None;
        let mut position = start + 4;
        loop {
            let p = Packet::read(source, position)?.ok_or(Error::Truncated)?;
            if &p.key == b"AP" || &p.key == b"SE" {
                break;
            }
            let data = source.bytes(p.data, p.size)?;
            let whole = data.len() == p.size;
            match &p.key {
                b"SH" => header = Some(Self::stream_header(data)?),
                b"RG" => gain = replay_gain_8(data).unwrap_or_default(),
                b"SO" => {
                    let offset = BitReader::new(data).size().unwrap_or(0);
                    if let Ok(Some(p)) = Packet::read(source, position.saturating_add(offset)) {
                        if &p.key == b"ST" {
                            table = Some(p);
                        }
                    }
                }
                b"ST" => table = Some(Packet { key: p.key, data: p.data, size: p.size }),
                _ => {}
            }
            if !whole {
                return Err(Error::Truncated);
            }
            position = p.data + p.size as u64;
        }
        let mut h = header.ok_or(Error::Invalid("Musepack without a header"))?;
        h.replay_gain = gain;
        h.first = position;
        h.known_power = h.packet_power.max(KNOWN_EACH);
        if let Some(p) = table {
            // Without a right table, the packets are found one by one
            let most = ((h.samples / FRAME) >> h.packet_power) as usize + 2;
            if let Ok((known, power)) = seek_table(source.bytes(p.data, p.size)?, start, most) {
                if known.first() == Some(&h.first) {
                    (h.known, h.known_power) = (known, h.packet_power + power);
                }
            }
        }
        Ok(h)
    }

    fn stream_header(data: &[u8]) -> Result<Self> {
        let mut b = BitReader::new(data);
        let sum = b.read(32)?;
        if sum != crc32(&data[4..]) {
            return Err(Error::Checksum);
        }
        if b.read(8)? != 8 {
            return Err(Error::Unsupported("a later version of Musepack"));
        }
        let (samples, silence) = (b.size()?, b.size()?);
        let sample_rate = *RATES.get(b.read(3)? as usize).ok_or(Error::Invalid("sample rate"))?;
        let highest = b.read(5)? as usize + 1;
        let channels = b.read(4)? + 1;
        let mid_side = b.flag()?;
        let packet_power = b.read(3)? * 2;
        // So that nothing goes over 64 bits
        if samples > u32::MAX as u64 * FRAME {
            return Err(Error::Invalid("number of samples"));
        }
        Ok(Self {
            version: 8,
            sample_rate,
            channels,
            highest,
            mid_side,
            samples,
            silence: silence.min(samples),
            packet_power,
            replay_gain: ReplayGain::default(),
            first: 0,
            known: Vec::new(),
            known_power: 0,
        })
    }
}

/// A packet of version 8
struct Packet {
    key: [u8; 2],
    data: u64,
    size: usize,
}

impl Packet {
    /// The one at `position`, or `None` if the file ends there
    fn read<R: Read + Seek>(source: &mut Source<R>, position: u64) -> Result<Option<Self>> {
        let start = source.bytes(position, 2 + 10)?;
        if start.len() < 3 {
            return Ok(None);
        }
        let key = [start[0], start[1]];
        if !key.iter().all(u8::is_ascii_uppercase) {
            return Err(Error::Invalid("Musepack packet"));
        }
        let mut b = BitReader::new(&start[2..]);
        let whole = b.size()?;
        let header = start.len() - b.left() / 8;
        // The size is of the whole packet. The end can have one that is not, and it does not matter
        let size = usize::try_from(whole).ok().and_then(|size| size.checked_sub(header));
        let size = if &key == b"SE" { size.or(Some(0)) } else { size };
        let size = size.filter(|size| *size < 1 << 30).ok_or(Error::Invalid("Musepack packet"))?;
        Ok(Some(Self { key, data: position + header as u64, size }))
    }
}

impl BitReader<'_> {
    /// A number in groups of 7 bits, with one before each group that says if there are more
    fn size(&mut self) -> Result<u64> {
        let mut size = 0u64;
        for _ in 0..9 {
            let more = self.flag()?;
            size = size << 7 | self.read(7)? as u64;
            if !more {
                return Ok(size);
            }
        }
        Err(Error::Invalid("size"))
    }
}

/// Where some packets are, and how many of them there are between two, as a power of two
fn seek_table(data: &[u8], start: u64, most: usize) -> Result<(Vec<u64>, u32)> {
    let mut b = BitReader::new(data);
    let count = b.size()?.min(most as u64);
    let power = b.read(4)?;
    let mut table: Vec<i64> = Vec::new();
    for i in 0..count {
        let position = if i < 2 {
            start as i64 + (b.size()? as i64 & 0xffff_ffff_ffff)
        } else {
            // How different the distance is from the last one, with the sign in the lowest bit
            let code = (b.zeros()? as i64) << 12 | b.read(12)? as i64;
            let change = if code & 1 != 0 { -(code >> 1) } else { code >> 1 };
            let last = |n: usize| table[table.len() - n];
            change + 2 * last(1) - last(2)
        };
        if table.last().is_some_and(|last| position <= *last) {
            return Err(Error::Invalid("Musepack seek table"));
        }
        table.push(position);
    }
    Ok((table.into_iter().map(|p| p as u64).collect(), power))
}

/// In 2^-8 dB from an old reference, and the peak in 2^-8 dB
fn replay_gain_8(data: &[u8]) -> Result<ReplayGain> {
    const OLD_REFERENCE: f32 = 64.82;
    let mut b = BitReader::new(data);
    if b.read(8)? != 1 {
        return Ok(ReplayGain::default());
    }
    let mut next = || -> Result<_> { Ok(Some(b.read(16)? as f32 / 256.0).filter(|x| *x != 0.0)) };
    let gain = |x: Option<f32>| x.map(|x| OLD_REFERENCE - x);
    let peak = |x: Option<f32>| x.map(|x| 10f32.powf(x / 20.0) / 32768.0);
    let (track_gain, track_peak) = (gain(next()?), peak(next()?));
    let (album_gain, album_peak) = (gain(next()?), peak(next()?));
    Ok(ReplayGain { track_gain, track_peak, album_gain, album_peak })
}

/// The one of ZIP and PNG
fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |mut crc, byte| {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = crc >> 1 ^ if crc & 1 != 0 { 0xedb8_8320 } else { 0 };
        }
        crc
    })
}

fn swap_words(data: &[u8]) -> Vec<u8> {
    data.chunks_exact(4).flat_map(|w| [w[3], w[2], w[1], w[0]]).collect()
}

/// Where the file goes on after an ID3v2 tag, if it has one
fn after_id3v2(data: &[u8]) -> u64 {
    match data {
        [b'I', b'D', b'3', _, _, flags, a, b, c, d] => {
            let size = [a, b, c, d].iter().fold(0, |size, byte| size << 7 | (**byte & 0x7f) as u64);
            size + if flags & 0x10 != 0 { 20 } else { 10 }
        }
        _ => 0,
    }
}
