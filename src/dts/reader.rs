// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::io::{Read, Seek};

use super::{frame_end, next_start, starts_something, Decoder, End, FrameHeader, Options, Packing};
use crate::source::Source;
use crate::{AudioBuffer, Channels, Error, Result};

/// How much is looked at to find a frame. The core has up to 16 KB, and the lossless part of a loud one can be longer
const WINDOW: usize = 64 * 1024;

/// The longest frame there can be, with four substreams (table 7-2)
const LONGEST: usize = 4 * (1 << 20) + WINDOW;

/// How far the first frame can be, without the silence that some files have before it
const FIRST: u64 = 64 * 1024;

/// How long that silence can be: 12 seconds of a CD
const SILENCE: u64 = 2 * 1024 * 1024;

/// How many units there are between two of the index, when it has to have their places
const STEP: u64 = 32;

/// How many units are decoded at the start to know what sounds
const FIRST_UNITS: usize = 16;

/// After a jump, it decodes this many units before the place, a third of a second: the filter needs only the last one, but
/// the prediction goes on from what it predicted. With them it is the same up to the rounding of the numbers
const RUN_UP: u64 = 32;

/// Reads a raw file (`.dts`, `.dtshd`), or a WAV that has DTS where the samples go, as the ones that come from a CD.
///
/// All that it gives has the channels and the sample rate that it says at the start.
pub struct Reader<R> {
    source: Source<R>,
    decoder: Decoder,
    packing: Packing,
    wav: bool,
    sound: Sound,
    index: Index,
    /// Where the data ends
    end: u64,
    /// Samples in the file
    frames: u64,
    /// The first sample of the next unit, and where it is
    next: u64,
    at: u64,
    /// The first sample to give
    from: u64,
    run_up: u64,
    out: AudioBuffer,
}

/// What sounds
#[derive(Clone, Copy)]
struct Sound {
    sample_rate: u32,
    channels: Channels,
    /// Samples of each unit, when it does not have a core that says it
    frames: usize,
    lossless: bool,
    bits: Option<u8>,
}

enum Index {
    /// All the units have the same size, from the first one, which is at `start`
    Even { start: u64, size: u64 },
    /// Where one of each [`STEP`] is, and its first sample
    Places(Vec<(u64, u64)>),
}

/// A frame with its extension
struct Unit {
    at: u64,
    /// Bytes in the file, up to the next one
    size: u64,
    /// As in the standard
    data: Vec<u8>,
}

impl Unit {
    fn frames(&self, sound: &Sound) -> u64 {
        FrameHeader::parse(&self.data).map_or(sound.frames, |h| h.frames) as u64
    }

    /// If it is not where it was expected, the samples that would fit in between, with units of a `size`
    fn lost(&self, expected: u64, size: u64, sound: &Sound) -> u64 {
        (self.at - expected + size / 2) / size * self.frames(sound)
    }
}

impl<R: Read + Seek> Reader<R> {
    /// Opens a file. It goes through all of it only if its frames have different sizes, as the lossless ones do
    pub fn open(reader: R) -> Result<Self> {
        Self::with_options(reader, Options::default())
    }

    /// The same, with other options
    pub fn with_options(reader: R, options: Options) -> Result<Self> {
        let mut source = Source::new(reader);
        let (from, end, wav) = data(&mut source)?;
        let (packing, start) = first_place(&mut source, from, end)?.ok_or(Error::Invalid("that is not a DTS file"))?;
        let first = unit_at(&mut source, packing, start, end, start + 1, None)?.ok_or(Error::Truncated)?;
        let mut decoder = Decoder::with_options(options);
        let (sound, wait) = listen(&mut decoder, &mut source, packing, start, end)?;
        let (index, frames) = match even(&mut source, packing, &first, end)? {
            Some(count) => (Index::Even { start, size: first.size }, count * first.frames(&sound)),
            None => {
                let (mut places, mut count, mut frames, mut at) = (Vec::new(), 0, 0, start);
                while let Some(unit) = unit_at(&mut source, packing, at, end, end, None)? {
                    frames += unit.lost(at, unit.size, &sound);
                    if count % STEP == 0 {
                        places.push((unit.at, frames));
                    }
                    count += 1;
                    frames += unit.frames(&sound);
                    at = unit.at + unit.size;
                }
                (Index::Places(places), frames)
            }
        };
        let (run_up, out) = (RUN_UP + wait, AudioBuffer::default());
        Ok(Self { source, decoder, packing, wav, sound, index, end, frames, next: 0, at: start, from: 0, run_up, out })
    }

    /// Sample rate, in Hz
    pub fn sample_rate(&self) -> u32 {
        self.sound.sample_rate
    }

    /// The channels of everything that it gives
    pub fn channels(&self) -> Channels {
        self.sound.channels
    }

    /// What sounds is the lossless part of DTS-HD Master Audio, and not only the core
    pub fn is_lossless(&self) -> bool {
        self.sound.lossless
    }

    /// The bits of the original samples, if what sounds is exactly them: see
    /// [`AudioBuffer::lossless_bits`](crate::AudioBuffer::lossless_bits)
    pub fn lossless_bits(&self) -> Option<u8> {
        self.sound.bits
    }

    /// It is inside a WAV file
    pub fn is_wav(&self) -> bool {
        self.wav
    }

    /// Samples of each channel in the whole file
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Which sample is the first one of what comes next. After an error it says how much was lost
    pub fn position(&self) -> u64 {
        self.next.max(self.from)
    }

    /// The next samples, or `None` at the end. After an error, the next call goes on with what follows
    pub fn next_frame(&mut self) -> Result<Option<&AudioBuffer>> {
        while self.position() < self.frames {
            let usual = match self.index {
                Index::Even { size, .. } => Some(size),
                Index::Places(_) => None,
            };
            let Some(unit) = unit_at(&mut self.source, self.packing, self.at, self.end, self.end, usual)? else {
                self.next = self.frames;
                return Ok(None);
            };
            let start = match self.index {
                Index::Even { start, size } => unit.lost(start, size, &self.sound),
                Index::Places(_) => self.next + unit.lost(self.at, unit.size, &self.sound),
            };
            self.at = unit.at;
            let before = self.position();
            // Before the place of a jump, nothing is lost
            if start > std::mem::replace(&mut self.next, start) && self.position() > before {
                return Err(Error::Invalid("frames that can not be read"));
            }
            self.at += unit.size;
            let frames = unit.frames(&self.sound);
            self.next += frames;
            if self.next + self.run_up * frames <= self.from {
                continue;
            }
            let decoded = self.decoder.decode(&unit.data);
            if self.from < self.next {
                arrange(decoded?, &self.sound, frames as usize, &mut self.out)?;
                self.out.samples.drain(..self.from.saturating_sub(start) as usize * self.sound.channels.count());
                return Ok(Some(&self.out));
            }
        }
        Ok(None)
    }

    /// Goes to a sample: the next ones will be from it on
    pub fn seek(&mut self, frame: u64) -> Result<()> {
        self.decoder.reset();
        self.from = frame.min(self.frames);
        (self.at, self.next) = match &self.index {
            Index::Even { start, size } => {
                let length = self.sound.frames as u64;
                let unit = (self.from / length).saturating_sub(self.run_up);
                (start + unit * size, unit * length)
            }
            Index::Places(places) => {
                let target = self.from.saturating_sub(self.run_up * self.sound.frames as u64);
                places[places.partition_point(|(_, frame)| *frame <= target).saturating_sub(1)]
            }
        };
        Ok(())
    }
}

/// Whether the file has DTS, in any of the ways that [`Reader`] reads. It only looks at the start: in a WAV with silence,
/// up to 2 MB
pub fn is_dts<R: Read + Seek>(reader: R) -> bool {
    let mut source = Source::new(reader);
    let place = data(&mut source).and_then(|(from, end, _)| first_place(&mut source, from, end));
    matches!(place, Ok(Some(_)))
}

/// Where the data is, and if it is in a WAV
fn data<R: Read + Seek>(source: &mut Source<R>) -> Result<(u64, u64, bool)> {
    let length = source.length()?;
    let start = source.bytes(0, 12)?;
    let wav = (start.starts_with(b"RIFF") || start.starts_with(b"RF64")) && start.ends_with(b"WAVE");
    // The files of the encoder of DTS-HD (`.dtshd`) have names and sizes of 8 bytes. One of the chunks after the data has
    // another frame, for silence
    let (mut at, name, wanted): (_, _, &[u8]) = match wav {
        true => (12, 4, b"data"),
        false if start.starts_with(b"DTSHDHDR") => (0, 8, b"STRMDATA"),
        false => return Ok((0, length, false)),
    };
    loop {
        let chunk = source.bytes(at, 2 * name)?;
        let (id, size) = chunk.split_at_checked(name).ok_or(Error::Truncated)?;
        let found = id == wanted;
        let size = match *size {
            [a, b, c, d] => u32::from_le_bytes([a, b, c, d]) as u64,
            _ => u64::from_be_bytes(size.try_into().map_err(|_| Error::Truncated)?),
        };
        at += 2 * name as u64;
        if found {
            // The ones that were written without knowing how long they would be do not say it
            let known = size != 0 && size != u32::MAX as u64;
            return Ok((at, if known { length.min(at.saturating_add(size)) } else { length }, wav));
        }
        let filling = if wav { size % 2 } else { 0 };
        at = at.checked_add(size + filling).filter(|at| *at < length).ok_or(Error::Truncated)?;
    }
}

/// How the first frame is written, and where it is
fn first_place<R: Read + Seek>(source: &mut Source<R>, from: u64, end: u64) -> Result<Option<(Packing, u64)>> {
    let mut at = from;
    while at < end.min(from + SILENCE) {
        let window = source.bytes(at, WINDOW)?;
        match window.iter().position(|b| *b != 0) {
            Some(zeros) => {
                at += zeros as u64;
                break;
            }
            None => at += window.len().max(1) as u64,
        }
    }
    let until = end.min(at + FIRST);
    while at < until {
        let window = source.bytes(at, WINDOW)?;
        let found = (0..window.len()).find_map(|i| Some((i as u64, Packing::detect(&window[i..])?)));
        let Some((i, packing)) = found else { break };
        // The four bytes can be there by chance
        match unit_at(source, packing, at + i, end, at + i + 1, None)? {
            Some(_) if at + i < until => return Ok(Some((packing, at + i))),
            _ => at += i + 1,
        }
    }
    Ok(None)
}

/// The next unit from a place on, if it starts before `until`. The data ends at `end`, and if the units have all the same
/// size, it is `usual`
fn unit_at<R: Read + Seek>(
    source: &mut Source<R>,
    packing: Packing,
    mut at: u64,
    end: u64,
    until: u64,
    usual: Option<u64>,
) -> Result<Option<Unit>> {
    let expected = (at, usual.unwrap_or(0));
    let mut size = WINDOW;
    while at < until {
        let window = source.bytes(at, (end - at).min(size as u64) as usize)?;
        // Also if the file ends before what its header says
        let last = window.len() < size || at + window.len() as u64 == end;
        let Some(start) = (0..window.len()).find(|i| packing.starts(&window[*i..])) else {
            if last {
                break;
            }
            // A sync word can be cut by the end of the window
            at += window.len() as u64 - 5;
            continue;
        };
        if start > 0 {
            at += start as u64;
            continue;
        }
        let data = packing.unpack(window);
        let mut end = frame_end(&data, last);
        if let End::At(bytes) = end {
            let own = packing.packed_size(bytes).min(window.len());
            end = match next_start(&window[own..], last, |data| packing.starts(data)) {
                End::At(filling) => {
                    return Ok(Some(Unit { at, size: (own + filling) as u64, data: data[..bytes].to_vec() }));
                }
                end => end,
            };
            // Where another one was expected, it is enough with it: the next one can be the damaged one
            if at == expected.0 && own as u64 == expected.1 {
                return Ok(Some(Unit { at, size: own as u64, data: data[..bytes].to_vec() }));
            }
        }
        match end {
            End::Beyond if !last && size < LONGEST => size *= 4,
            _ => (at, size) = (at + 1, WINDOW),
        }
    }
    Ok(None)
}

/// How many units there are, if all of them seem to have the size of the first one
fn even<R: Read + Seek>(source: &mut Source<R>, packing: Packing, first: &Unit, end: u64) -> Result<Option<u64>> {
    let count = (end - first.at) / first.size;
    let (mut looked, mut right) = (0, 0);
    let spots = (0..8).chain((1..9).flat_map(|i| (0..3).map(move |j| count * i / 9 + j)));
    for spot in spots.filter(|spot| *spot < count) {
        let at = first.at + spot * first.size;
        let unit = unit_at(source, packing, at, end, at + 1, None)?;
        looked += 1;
        right += unit.is_some_and(|unit| {
            let frames = |unit: &Unit| FrameHeader::parse(&unit.data).map(|h| h.frames);
            unit.size == first.size && frames(&unit) == frames(first)
        }) as u32;
    }
    // Some of them can be damaged
    Ok((4 * right >= 3 * looked).then_some(count))
}

/// Decodes the start to know what sounds. Gives also how many units go before the lossless part, if there is one
fn listen<R: Read + Seek>(
    decoder: &mut Decoder,
    source: &mut Source<R>,
    packing: Packing,
    mut at: u64,
    end: u64,
) -> Result<(Sound, u64)> {
    let (mut found, mut error) = (None, Error::Truncated);
    for i in 0..FIRST_UNITS as u64 {
        let Some(unit) = unit_at(source, packing, at, end, end, None)? else { break };
        at = unit.at + unit.size;
        match decoder.decode(&unit.data) {
            Ok(audio) if audio.frames() > 0 => {
                let (sample_rate, channels, frames) = (audio.sample_rate(), audio.channels(), audio.frames());
                let bits = audio.lossless_bits();
                let lossless = decoder.is_lossless;
                let sound = Sound { sample_rate, channels, frames, lossless, bits };
                if lossless {
                    found = Some((sound, i));
                    break;
                }
                found = found.or(Some((sound, 0)));
            }
            Ok(_) => {}
            Err(e) => error = e,
        }
    }
    decoder.reset();
    found.ok_or(error)
}

/// The same with the channels of `sound`, and as many samples as the unit has: where the lossless part does not come,
/// there is only the core, or nothing
fn arrange(audio: &AudioBuffer, sound: &Sound, frames: usize, out: &mut AudioBuffer) -> Result<()> {
    out.clear();
    (out.sample_rate, out.channels) = (sound.sample_rate, sound.channels);
    out.lossless_bits = audio.lossless_bits;
    let (from, to) = (audio.channels().count(), sound.channels.count());
    if audio.frames() > 0 && audio.sample_rate() != sound.sample_rate {
        return Err(Error::Unsupported("another sample rate in the same file"));
    }
    if audio.channels() == sound.channels {
        out.samples.extend_from_slice(audio.samples());
    } else {
        let places: Vec<_> = sound.channels.iter().map(|c| audio.channels().index_of(c)).collect();
        for frame in audio.samples().chunks_exact(from.max(1)) {
            out.samples.extend(places.iter().map(|place| place.map_or(0.0, |i| frame[i])));
        }
    }
    out.samples.resize(frames * to, 0.0);
    Ok(())
}

impl Packing {
    /// Whether a frame, or an extension without one, starts there
    fn starts(self, data: &[u8]) -> bool {
        match self {
            Packing::Words => starts_something(data),
            Packing::SwappedWords => matches!(data, [0xfe, 0x7f, 0x01, 0x80, ..] | [0x58, 0x64, 0x25, 0x20, ..]),
            _ => Self::detect(data) == Some(self),
        }
    }

    /// The bytes that it takes in the file
    fn packed_size(self, bytes: usize) -> usize {
        match self {
            Packing::Words => bytes,
            Packing::SwappedWords => bytes.next_multiple_of(2),
            _ => (bytes * 8).div_ceil(14) * 2,
        }
    }
}
